//! The browser's half of `download.rs`, in the replay worker: `fetch` reads
//! the first response as it arrives into a `Blob` rebuilt from its pieces
//! about once a MiB, as the old page's `download.mjs` does, and polls for
//! appended bytes once reading in asks. Reading in looks at it every step; no
//! message announces new bytes.

use crate::{
	download::{Fail, NO_RANGES, POLL_MS, STALL_MS, STALLED_POLL_MS},
	web::worker::scope,
};
use js_sys::{Array, Promise, Reflect, Uint8Array};
use replay_view::web::BlobReader;
use std::{cell::RefCell, rc::Rc};
use wasm_bindgen::{JsCast, JsValue};
use wasm_bindgen_futures::JsFuture;
use web_sys::{Blob, Headers, ReadableStreamDefaultReader, RequestCache, RequestInit, Response};
use web_time::Instant;

/// Bytes gathered before the `Blob` is rebuilt, so a long download makes
/// thousands of reads but only hundreds of parts.
const PART_BYTES: usize = 1 << 20;
/// How often a download waiting to be told to poll looks again.
const NAP_MS: u64 = 250;

struct State {
	/// Shares its `Blob` slot with every reader reading in has.
	reader: BlobReader,
	parts: Array,
	waiting: Array,
	waiting_bytes: usize,
	received: u64,
	total: Option<u64>,
	first_done: bool,
	/// Nothing more will arrive. Set only after the last bytes are in the
	/// `Blob`.
	last: bool,
	/// The first response broke off, so no poll follows.
	broke: bool,
	live: bool,
	stalled: bool,
	failed: Option<Fail>,
	warnings: Vec<String>,
	tail: bool,
	finish: bool,
}

#[derive(Clone)]
pub struct Download(Rc<RefCell<State>>);

fn js_err(err: JsValue) -> String {
	format!("{err:?}")
}

fn sleep(ms: u64) -> JsFuture {
	JsFuture::from(Promise::new(&mut |resolve, _| {
		let _ = scope().set_timeout_with_callback_and_timeout_and_arguments_0(&resolve, ms as i32);
	}))
}

/// `url`, from byte `from` on when given, never from a cache.
async fn fetch(url: &str, from: Option<u64>, auth: Option<&str>) -> Result<Response, String> {
	let init = RequestInit::new();
	init.set_cache(RequestCache::NoStore);
	if from.is_some() || auth.is_some() {
		let headers = Headers::new().map_err(js_err)?;
		if let Some(from) = from {
			headers
				.set("Range", &format!("bytes={from}-"))
				.map_err(js_err)?;
		}
		if let Some(auth) = auth {
			headers.set("Authorization", auth).map_err(js_err)?;
		}
		init.set_headers(&headers);
	}
	let response = JsFuture::from(scope().fetch_with_str_and_init(url, &init))
		.await
		.map_err(|err| format!("{url}: {}", js_err(err)))?;
	Ok(response.unchecked_into())
}

impl Download {
	pub fn start(url: String, auth: Option<String>) -> Result<Self, String> {
		let state = State {
			reader: BlobReader::new(Blob::new().map_err(js_err)?)?,
			parts: Array::new(),
			waiting: Array::new(),
			waiting_bytes: 0,
			received: 0,
			total: None,
			first_done: false,
			last: false,
			broke: false,
			live: false,
			stalled: false,
			failed: None,
			warnings: Vec::new(),
			tail: false,
			finish: false,
		};
		let download = Self(Rc::new(RefCell::new(state)));
		let task = download.clone();
		wasm_bindgen_futures::spawn_local(async move {
			if let Err(err) = task.first(&url, auth.as_deref()).await {
				task.0.borrow_mut().failed = Some(err);
			}
			task.flush();
			task.0.borrow_mut().first_done = true;
			// polls start once reading in has caught up and found no End
			// record, as the old page's do
			loop {
				let (stop, tail) = {
					let state = task.0.borrow();
					(
						state.broke || state.failed.is_some() || state.finish,
						state.tail,
					)
				};
				if stop {
					break;
				}
				if tail {
					task.poll(&url, auth.as_deref()).await;
					break;
				}
				let _ = sleep(NAP_MS).await;
			}
			// after every byte is in the Blob
			task.0.borrow_mut().last = true;
		});
		Ok(download)
	}

	/// The first response, as it arrives.
	async fn first(&self, url: &str, auth: Option<&str>) -> Result<(), Fail> {
		let response = fetch(url, None, auth).await.map_err(Fail::Other)?;
		let status = response.status();
		if status == 401 {
			return Err(Fail::AuthRequired);
		}
		if status != 200 {
			return Err(Fail::Other(format!("{url}: HTTP {status}")));
		}
		self.0.borrow_mut().total = response
			.headers()
			.get("content-length")
			.ok()
			.flatten()
			.and_then(|length| length.parse().ok());
		let Some(body) = response.body() else {
			return Ok(());
		};
		let reader: ReadableStreamDefaultReader = body.get_reader().unchecked_into();
		loop {
			let piece = match JsFuture::from(reader.read()).await {
				Ok(piece) => piece,
				Err(err) => {
					let mut state = self.0.borrow_mut();
					state
						.warnings
						.push(format!("the download stopped: {}", js_err(err)));
					state.broke = true;
					return Ok(());
				}
			};
			if Reflect::get(&piece, &"done".into()).is_ok_and(|done| done.is_truthy()) {
				return Ok(());
			}
			if let Ok(value) = Reflect::get(&piece, &"value".into()) {
				self.add(value.unchecked_into());
			}
		}
	}

	/// Asks for what was appended since, until told to finish.
	async fn poll(&self, url: &str, auth: Option<&str>) {
		let mut last_growth = Instant::now();
		let mut retrying = false;
		loop {
			let stalled = self.0.borrow().stalled;
			let wait = if stalled { STALLED_POLL_MS } else { POLL_MS };
			// in naps, so a finish is noticed soon
			let started = Instant::now();
			while (started.elapsed().as_millis() as u64) < wait {
				if self.0.borrow().finish {
					return;
				}
				let _ = sleep(NAP_MS.min(wait)).await;
			}
			let received = self.0.borrow().received;
			// all or nothing: a body that breaks off counts as a failed poll,
			// and the next one asks from `received` again
			let answer = async {
				let response = fetch(url, Some(received), auth).await?;
				let status = response.status();
				let range = response.headers().get("content-range").ok().flatten();
				let body = if status == 206 {
					let buffer = JsFuture::from(response.array_buffer().map_err(js_err)?)
						.await
						.map_err(js_err)?;
					Some(Uint8Array::new(&buffer))
				} else {
					None
				};
				Ok::<_, String>((status, range, body))
			}
			.await;
			let (status, range, body) = match answer {
				Ok(answer) => answer,
				Err(err) => {
					if !retrying {
						self.0
							.borrow_mut()
							.warnings
							.push(format!("lost the connection ({err}), trying again"));
					}
					retrying = true;
					self.stall_check(last_growth);
					continue;
				}
			};
			retrying = false;
			match (status, body) {
				(206, Some(bytes)) => {
					// cross-origin, Content-Range is hidden unless the host
					// exposes it, so only a visible one that disagrees counts
					if range.is_some_and(|range| !range.starts_with(&format!("bytes {received}-")))
					{
						return self.stop(NO_RANGES);
					}
					if bytes.length() > 0 {
						self.add(bytes);
						self.flush();
						let mut state = self.0.borrow_mut();
						state.live = true;
						state.stalled = false;
						last_growth = Instant::now();
						continue;
					}
				}
				(416, _) => {}
				// a 200 is the whole file again: the host ignored the Range
				_ => return self.stop(NO_RANGES),
			}
			self.stall_check(last_growth);
		}
	}

	fn stall_check(&self, last_growth: Instant) {
		if last_growth.elapsed().as_millis() as u64 > STALL_MS {
			self.0.borrow_mut().stalled = true;
		}
	}

	fn stop(&self, warning: &str) {
		self.0.borrow_mut().warnings.push(warning.to_owned());
	}

	fn add(&self, bytes: Uint8Array) {
		let full = {
			let mut state = self.0.borrow_mut();
			state.received += u64::from(bytes.length());
			state.waiting_bytes += bytes.length() as usize;
			state.waiting.push(&bytes);
			state.waiting_bytes >= PART_BYTES
		};
		if full {
			self.flush();
		}
	}

	fn flush(&self) {
		let mut state = self.0.borrow_mut();
		if state.waiting.length() == 0 {
			return;
		}
		let Ok(part) = Blob::new_with_u8_array_sequence(&state.waiting) else {
			return;
		};
		state.parts.push(&part);
		state.waiting = Array::new();
		state.waiting_bytes = 0;
		if let Ok(blob) = Blob::new_with_blob_sequence(&state.parts) {
			state.reader.grow(blob);
		}
	}

	pub fn reader(&self) -> BlobReader {
		self.0.borrow().reader.clone()
	}

	/// What `Blob` reading in sees: the bytes gathered but not yet in it are
	/// not counted, so the UI's figure never runs ahead of what can be read.
	pub fn received(&self) -> u64 {
		let state = self.0.borrow();
		state.received - state.waiting_bytes as u64
	}

	pub fn total(&self) -> Option<u64> {
		self.0.borrow().total
	}

	pub fn last(&self) -> bool {
		self.0.borrow().last
	}

	pub fn first_done(&self) -> bool {
		self.0.borrow().first_done
	}

	pub fn live(&self) -> bool {
		self.0.borrow().live
	}

	pub fn stalled(&self) -> bool {
		self.0.borrow().stalled
	}

	pub fn failed(&self) -> Option<Fail> {
		self.0.borrow().failed.clone()
	}

	pub fn take_warnings(&self) -> Vec<String> {
		std::mem::take(&mut self.0.borrow_mut().warnings)
	}

	pub fn tail(&self) {
		self.0.borrow_mut().tail = true;
	}

	pub fn finish(&self) {
		self.0.borrow_mut().finish = true;
	}
}
