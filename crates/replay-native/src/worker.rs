//! A worker: a message loop whose work comes in bounded steps, so a thread can
//! host it on the desktop and a Web Worker in a browser, where nothing may
//! block. The replay worker (`source.rs`) and the icon worker (`icons.rs`) are
//! the two. The browser's host and its `Link` are in `web/worker.rs`.

#[cfg(target_arch = "wasm32")]
pub use crate::web::worker::Link;
#[cfg(not(target_arch = "wasm32"))]
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, TryRecvError};
use std::time::Duration;

pub trait Worker {
	type To;
	type From;
	fn take(&mut self, message: Self::To);
	/// One bounded piece of work. False when there is nothing to do until a
	/// message comes, or `idle` passes.
	fn step(&mut self, send: &mut dyn FnMut(Self::From)) -> bool;

	/// How long to wait for a message after a step with nothing to do before
	/// stepping again anyway. Something no message announces may change
	/// meanwhile: bytes arriving from a download.
	fn idle(&self) -> Option<Duration> {
		None
	}
}

/// Runs `worker` on this thread until the UI's end hangs up. It blocks only
/// when it has nothing to do.
#[cfg(not(target_arch = "wasm32"))]
pub fn run<W: Worker>(
	worker: &mut W,
	inbox: &Receiver<W::To>,
	outbox: &Sender<W::From>,
	wake: &dyn Fn(),
) {
	loop {
		loop {
			match inbox.try_recv() {
				Ok(message) => worker.take(message),
				Err(TryRecvError::Empty) => break,
				Err(TryRecvError::Disconnected) => return,
			}
		}
		let mut open = true;
		let worked = worker.step(&mut |message| {
			open &= outbox.send(message).is_ok();
			wake();
		});
		if !open {
			return;
		}
		if !worked {
			let message = match worker.idle() {
				Some(idle) => match inbox.recv_timeout(idle) {
					Ok(message) => Some(message),
					Err(RecvTimeoutError::Timeout) => None,
					Err(RecvTimeoutError::Disconnected) => return,
				},
				None => match inbox.recv() {
					Ok(message) => Some(message),
					Err(_) => return,
				},
			};
			if let Some(message) = message {
				worker.take(message);
			}
		}
	}
}

/// The UI's end of a worker.
#[cfg(not(target_arch = "wasm32"))]
pub struct Link<To, From> {
	to: Sender<To>,
	pub from: Receiver<From>,
}

#[cfg(not(target_arch = "wasm32"))]
impl<To, From> Link<To, From> {
	pub fn new(to: Sender<To>, from: Receiver<From>) -> Self {
		Self { to, from }
	}

	pub fn send(&self, message: To) {
		// the worker outlives the UI's end only at exit
		let _ = self.to.send(message);
	}
}
