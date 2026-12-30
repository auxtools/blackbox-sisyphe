//! Web Workers: the browser's host for a `Worker`, and the UI's end of one.
//! Every message but the replay worker's first (the file to open) crosses as
//! postcard bytes.

use crate::worker::Worker;
use js_sys::{Array, Uint8Array};
use serde::Serialize;
use std::{
	cell::RefCell,
	marker::PhantomData,
	rc::Rc,
	sync::mpsc::{self, Receiver},
	time::Duration,
};
use wasm_bindgen::{JsCast, JsValue, closure::Closure};
use web_sys::{
	DedicatedWorkerGlobalScope, MessageChannel, MessageEvent, WorkerOptions, WorkerType,
};
use web_time::Instant;

/// How long a worker steps before it lets messages in. One step can run past
/// it: a seek or a big made-at-run-time icon holds its own worker for a
/// second or more, never the UI.
const SLICE: Duration = Duration::from_millis(50);

pub fn scope() -> DedicatedWorkerGlobalScope {
	js_sys::global().unchecked_into()
}

/// The bytes as a message, and the buffer to hand over with it rather than
/// copy again.
fn message_of(bytes: &[u8]) -> (Uint8Array, Array) {
	let array = Uint8Array::from(bytes);
	let transfer = Array::of1(&array.buffer());
	(array, transfer)
}

pub fn bytes_of(data: JsValue) -> Vec<u8> {
	data.unchecked_into::<Uint8Array>().to_vec()
}

/// Posts bytes from inside a worker to the UI.
pub fn post(bytes: &[u8]) {
	let (array, transfer) = message_of(bytes);
	scope()
		.post_message_with_transfer(&array, &transfer)
		.expect("a worker can post to the UI");
}

/// Runs `worker` inside this Web Worker: it starts stepping at once, takes
/// `early` (what came before the WebAssembly was ready) and then every
/// message, and between slices of steps lets messages in. `decode` gets each
/// message as posted, postcard bytes or a raw value.
pub fn host<W: Worker + 'static>(
	worker: W,
	early: impl IntoIterator<Item = JsValue>,
	decode: fn(JsValue) -> W::To,
	send: impl FnMut(W::From) + 'static,
) {
	struct Hosted<W: Worker> {
		worker: W,
		send: Box<dyn FnMut(W::From)>,
		running: bool,
		/// A `Worker::idle` timer is set; one is enough.
		timer: bool,
	}
	let hosted = Rc::new(RefCell::new(Hosted {
		worker,
		send: Box::new(send),
		running: true,
		timer: false,
	}));
	// a message to itself yields to the event loop without setTimeout's 4 ms
	// clamp
	let channel = MessageChannel::new().expect("a MessageChannel");
	let again = channel.port2();
	let slice = {
		let hosted_rc = hosted.clone();
		let again = again.clone();
		Closure::<dyn FnMut()>::new(move || {
			let mut hosted = hosted_rc.borrow_mut();
			let Hosted {
				worker,
				send,
				running,
				timer,
			} = &mut *hosted;
			let started = Instant::now();
			while started.elapsed() < SLICE {
				if !worker.step(&mut **send) {
					*running = false;
					if let Some(idle) = worker.idle()
						&& !*timer
					{
						*timer = true;
						let hosted = hosted_rc.clone();
						let again = again.clone();
						let wake = Closure::once_into_js(move || {
							let mut hosted = hosted.borrow_mut();
							hosted.timer = false;
							if !hosted.running {
								hosted.running = true;
								again
									.post_message(&JsValue::NULL)
									.expect("a port can post to itself");
							}
						});
						scope()
							.set_timeout_with_callback_and_timeout_and_arguments_0(
								wake.unchecked_ref(),
								idle.as_millis() as i32,
							)
							.expect("a worker can set a timer");
					}
					return;
				}
			}
			again
				.post_message(&JsValue::NULL)
				.expect("a port can post to itself");
		})
	};
	channel
		.port1()
		.set_onmessage(Some(slice.as_ref().unchecked_ref()));
	slice.forget();
	again
		.post_message(&JsValue::NULL)
		.expect("a port can post to itself");
	let take = move |data: JsValue| {
		let mut hosted = hosted.borrow_mut();
		hosted.worker.take(decode(data));
		if !hosted.running {
			hosted.running = true;
			again
				.post_message(&JsValue::NULL)
				.expect("a port can post to itself");
		}
	};
	for data in early {
		take(data);
	}
	let on_message = Closure::<dyn FnMut(MessageEvent)>::new(move |event: MessageEvent| {
		take(event.data());
	});
	scope().set_onmessage(Some(on_message.as_ref().unchecked_ref()));
	on_message.forget();
}

/// The UI's end of a Web Worker. Dropping it ends the worker.
pub struct Link<To, From> {
	worker: web_sys::Worker,
	_on_message: Closure<dyn FnMut(MessageEvent)>,
	pub from: Receiver<From>,
	to: PhantomData<fn(To)>,
}

impl<To: Serialize, From: 'static> Link<To, From> {
	/// Starts `worker.js` as the `kind` worker. `decode` reads each message it
	/// posts.
	pub fn spawn(
		kind: &str,
		mut decode: impl FnMut(&[u8]) -> From + 'static,
		wake: impl Fn() + 'static,
	) -> Self {
		let options = WorkerOptions::new();
		options.set_type(WorkerType::Module);
		let worker = web_sys::Worker::new_with_options(&format!("worker.js?kind={kind}"), &options)
			.expect("the page can start a worker");
		let (outbox, from) = mpsc::channel();
		let on_message = Closure::<dyn FnMut(MessageEvent)>::new(move |event: MessageEvent| {
			let bytes = bytes_of(event.data());
			// what it decodes to takes about as much again, in many small
			// pieces (an icon's cells). Growing the WebAssembly memory once for
			// all of them beats the allocator's 64 KiB at a time: each grow
			// costs the page about half a millisecond, and a seek's icons froze
			// it 0.4 s
			drop(std::hint::black_box(Vec::<u8>::with_capacity(bytes.len())));
			let _ = outbox.send(decode(&bytes));
			wake();
		});
		worker.set_onmessage(Some(on_message.as_ref().unchecked_ref()));
		Self {
			worker,
			_on_message: on_message,
			from,
			to: PhantomData,
		}
	}

	pub fn send(&self, message: To) {
		let bytes = postcard::to_allocvec(&message).expect("a message encodes");
		let (array, transfer) = message_of(&bytes);
		self.worker
			.post_message_with_transfer(&array, &transfer)
			.expect("the page can post to its worker");
	}

	/// Posts a value as it is, for what postcard cannot carry: a `File` or a
	/// `Blob`.
	pub fn post(&self, value: &JsValue) {
		self.worker
			.post_message(value)
			.expect("the page can post to its worker");
	}
}

impl<To, From> Drop for Link<To, From> {
	fn drop(&mut self) {
		// a message the worker already posted would land in the dropped closure
		self.worker.set_onmessage(None);
		self.worker.terminate();
	}
}
