//! A recording fetched from a URL while it plays: the first response as it
//! arrives, then, for a round still being recorded, a poll every second for
//! what was appended since (`Range: bytes=<received>-`). Same rules as the old
//! page's `tools/replay-viewer/download.mjs`. The browser's half is
//! `web/download.rs`; this file holds what both share and the desktop's.

use serde::{Deserialize, Serialize};

pub const POLL_MS: u64 = 1000;
/// The recorder writes at least once a second while the game ticks, so a
/// minute of nothing means it stopped ticking or died. It may start again, so
/// polling only slows down.
pub const STALL_MS: u64 = 60_000;
pub const STALLED_POLL_MS: u64 = 10_000;
pub const NO_RANGES: &str =
	"the host does not answer Range requests, so this recording can't be followed live";

/// Where a download stands, for the UI.
#[derive(Clone, Copy, PartialEq, Debug, Serialize, Deserialize)]
pub enum NetState {
	/// The first response has not all been read yet.
	Loading,
	/// Caught up, asking the host whether more is coming.
	Checking,
	/// A poll brought new bytes: the round is being recorded.
	Live,
	/// Nothing new for a minute.
	Stalled,
	/// Nothing more will arrive, and all of it has been read.
	Done,
}

#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
pub struct Net {
	pub received: u64,
	/// The first response's `Content-Length`.
	pub total: Option<u64>,
	pub state: NetState,
}

/// Why a download's first response failed.
#[derive(Clone, PartialEq, Debug)]
pub enum Fail {
	/// The host answered 401 Unauthorized.
	AuthRequired,
	Other(String),
}

/// What the host said a file is, to know it again: a URL's read-in cache is
/// used only when these match.
#[cfg(not(target_arch = "wasm32"))]
#[derive(Clone, PartialEq, Debug, Default, Serialize, Deserialize)]
pub struct Validators {
	pub length: Option<u64>,
	pub etag: Option<String>,
	pub last_modified: Option<String>,
}

#[cfg(target_arch = "wasm32")]
pub use crate::web::download::Download;
#[cfg(not(target_arch = "wasm32"))]
pub use native::{Download, Growing};

#[cfg(not(target_arch = "wasm32"))]
mod native {
	use super::{Fail, NO_RANGES, POLL_MS, STALL_MS, STALLED_POLL_MS, Validators};
	use parking_lot::{Condvar, Mutex};
	use std::{
		io::{self, Read, Seek, SeekFrom},
		sync::Arc,
		thread,
		time::{Duration, Instant},
	};

	/// How often a sleeping download looks whether it was closed or told to
	/// stop.
	const NAP: Duration = Duration::from_millis(250);
	/// Bytes read from the first response before readers are told.
	const BATCH: usize = 1 << 20;

	#[derive(Default)]
	struct State {
		/// Shared only while the read-in cache's key is worked out from it,
		/// once nothing more arrives, so that hash holds no lock.
		bytes: Arc<Vec<u8>>,
		total: Option<u64>,
		/// The first response arrived: its status and headers are in.
		answered: bool,
		/// Its body has been read to the end, or broke off.
		first_done: bool,
		/// Nothing more will arrive. Set after the last bytes are in.
		last: bool,
		/// A poll brought new bytes.
		live: bool,
		stalled: bool,
		/// It stopped on an error rather than being told to.
		broke: bool,
		failed: Option<Fail>,
		warnings: Vec<String>,
		/// Validators of the newest response that carried any.
		validators: Validators,
		tail: bool,
		finish: bool,
		closed: bool,
	}

	struct Shared {
		state: Mutex<State>,
		changed: Condvar,
	}

	impl Shared {
		fn change(&self, edit: impl FnOnce(&mut State)) {
			edit(&mut self.state.lock());
			self.changed.notify_all();
		}

		/// Sleeps `ms`, or less when it is closed or told to finish. True when
		/// it should stop.
		fn nap(&self, ms: u64) -> bool {
			let until = Instant::now() + Duration::from_millis(ms);
			let mut state = self.state.lock();
			loop {
				if state.closed || state.finish {
					return true;
				}
				let now = Instant::now();
				if now >= until {
					return false;
				}
				self.changed.wait_for(&mut state, (until - now).min(NAP));
			}
		}
	}

	/// The UI's and the replay thread's end of one URL's download, which runs
	/// on a thread of its own.
	#[derive(Clone)]
	pub struct Download(Arc<Shared>);

	impl Download {
		pub fn start(url: String, auth: Option<String>) -> Self {
			let shared = Arc::new(Shared {
				state: Mutex::new(State::default()),
				changed: Condvar::new(),
			});
			let download = Self(shared.clone());
			thread::Builder::new()
				.name("download".to_owned())
				.spawn(move || fetch(&url, auth.as_deref(), &shared))
				.expect("the download thread starts");
			download
		}

		/// Waits for the first response's headers. An error when there was
		/// no good answer (a bad URL, a 401, a 404) or it was closed.
		pub fn answered(&self) -> Result<Validators, Fail> {
			let mut state = self.0.state.lock();
			loop {
				if let Some(err) = &state.failed {
					return Err(err.clone());
				}
				if state.closed {
					return Err(Fail::Other("closed".to_owned()));
				}
				if state.answered {
					return Ok(state.validators.clone());
				}
				self.0.changed.wait(&mut state);
			}
		}

		/// For reading in: a read past what has arrived comes back short, as
		/// a browser `Blob`'s does.
		pub fn reader(&self) -> Growing {
			Growing {
				shared: self.0.clone(),
				position: 0,
				wait: false,
			}
		}

		/// For a round opened from its read-in cache, whose seeks may reach
		/// past what has arrived: a read there waits for the bytes.
		pub fn waiting_reader(&self) -> Growing {
			Growing {
				shared: self.0.clone(),
				position: 0,
				wait: true,
			}
		}

		pub fn received(&self) -> u64 {
			self.0.state.lock().bytes.len() as u64
		}

		pub fn total(&self) -> Option<u64> {
			self.0.state.lock().total
		}

		/// Nothing more will arrive. Read it before reading the bytes: every
		/// byte is in by the time it says so.
		pub fn last(&self) -> bool {
			self.0.state.lock().last
		}

		/// The first response has been read to its end.
		pub fn first_done(&self) -> bool {
			self.0.state.lock().first_done
		}

		pub fn live(&self) -> bool {
			self.0.state.lock().live
		}

		pub fn stalled(&self) -> bool {
			self.0.state.lock().stalled
		}

		/// It ended because it was told to, with every byte the host had:
		/// not cut off by an error, and not still going.
		pub fn complete(&self) -> bool {
			let state = self.0.state.lock();
			state.last && !state.broke
		}

		/// Why the first response was no good.
		pub fn failed(&self) -> Option<Fail> {
			self.0.state.lock().failed.clone()
		}

		pub fn validators(&self) -> Validators {
			self.0.state.lock().validators.clone()
		}

		pub fn take_warnings(&self) -> Vec<String> {
			std::mem::take(&mut self.0.state.lock().warnings)
		}

		/// Starts polling for appended bytes once the first response is over.
		pub fn tail(&self) {
			self.0.change(|state| state.tail = true);
		}

		/// No more polls: the recording is complete, its End record read.
		pub fn finish(&self) {
			self.0.change(|state| state.finish = true);
		}

		/// The UI dropped this file: stop, and wake any reader waiting for
		/// bytes.
		pub fn close(&self) {
			self.0.change(|state| state.closed = true);
		}

		pub fn closed(&self) -> bool {
			self.0.state.lock().closed
		}

		/// Waits until `len` bytes have arrived, or no more will.
		pub fn wait_for(&self, len: u64) {
			let mut state = self.0.state.lock();
			while (state.bytes.len() as u64) < len
				&& !state.last
				&& !state.closed
				&& state.failed.is_none()
			{
				self.0.changed.wait(&mut state);
			}
		}

		/// Waits until anything changes, or `at_most` passes.
		pub fn wait_change(&self, at_most: Duration) {
			let mut state = self.0.state.lock();
			self.0.changed.wait_for(&mut state, at_most);
		}

		/// The whole download, for the read-in cache's key once it is over.
		pub fn with_bytes<T>(&self, read: impl FnOnce(&[u8]) -> T) -> T {
			let bytes = self.0.state.lock().bytes.clone();
			read(&bytes)
		}
	}

	/// The bytes that have arrived, read from any offset.
	#[derive(Clone)]
	pub struct Growing {
		shared: Arc<Shared>,
		position: u64,
		/// A read past what has arrived waits until more arrives, the
		/// download ends, or it is closed.
		wait: bool,
	}

	impl Read for Growing {
		fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
			let mut state = self.shared.state.lock();
			while self.wait
				&& state.bytes.len() as u64 <= self.position
				&& !state.last
				&& !state.closed
				&& state.failed.is_none()
			{
				self.shared.changed.wait(&mut state);
			}
			let from = (self.position as usize).min(state.bytes.len());
			let n = buf.len().min(state.bytes.len() - from);
			buf[..n].copy_from_slice(&state.bytes[from..from + n]);
			self.position += n as u64;
			Ok(n)
		}
	}

	impl Seek for Growing {
		fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
			let position = match to {
				SeekFrom::Start(at) => Some(at),
				SeekFrom::End(by) => {
					(self.shared.state.lock().bytes.len() as u64).checked_add_signed(by)
				}
				SeekFrom::Current(by) => self.position.checked_add_signed(by),
			};
			self.position = position.ok_or_else(|| {
				io::Error::new(io::ErrorKind::InvalidInput, "seek before the start")
			})?;
			Ok(self.position)
		}
	}

	fn agent() -> ureq::Agent {
		ureq::Agent::config_builder()
			// a 416 is an answer here, not an error
			.http_status_as_error(false)
			.timeout_connect(Some(Duration::from_secs(15)))
			// a connection that goes quiet errors instead of holding the
			// thread past a close
			.timeout_per_read(Some(Duration::from_secs(30)))
			.build()
			.new_agent()
	}

	fn header(response: &ureq::http::Response<ureq::Body>, name: &str) -> Option<String> {
		response
			.headers()
			.get(name)
			.and_then(|value| value.to_str().ok())
			.map(str::to_owned)
	}

	fn validators_of(
		response: &ureq::http::Response<ureq::Body>,
		length: Option<u64>,
	) -> Validators {
		Validators {
			length,
			etag: header(response, "etag"),
			last_modified: header(response, "last-modified"),
		}
	}

	fn fetch(url: &str, auth: Option<&str>, shared: &Shared) {
		let agent = agent();
		let mut request = agent.get(url).header("Cache-Control", "no-cache");
		if let Some(auth) = auth {
			request = request.header("Authorization", auth);
		}
		let response = match request.call() {
			Ok(response) if response.status() == 200 => response,
			Ok(response) if response.status() == 401 => {
				return shared.change(|state| state.failed = Some(Fail::AuthRequired));
			}
			Ok(response) => {
				let status = response.status();
				return shared.change(|state| {
					state.failed = Some(Fail::Other(format!("{url}: HTTP {status}")));
				});
			}
			Err(err) => {
				return shared
					.change(|state| state.failed = Some(Fail::Other(format!("{url}: {err}"))));
			}
		};
		let total = header(&response, "content-length").and_then(|length| length.parse().ok());
		shared.change(|state| {
			state.total = total;
			state.validators = validators_of(&response, total);
			Arc::make_mut(&mut state.bytes).reserve(total.unwrap_or(0) as usize);
			state.answered = true;
		});
		let mut body = response.into_body().into_reader();
		let mut piece = vec![0; 64 << 10];
		let mut batch = Vec::with_capacity(BATCH);
		let broke = loop {
			if shared.state.lock().closed {
				return;
			}
			match body.read(&mut piece) {
				Ok(0) => break None,
				Ok(n) => batch.extend_from_slice(&piece[..n]),
				Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
				Err(err) => break Some(err),
			}
			if batch.len() >= BATCH {
				shared.change(|state| Arc::make_mut(&mut state.bytes).append(&mut batch));
			}
		};
		shared.change(|state| {
			Arc::make_mut(&mut state.bytes).append(&mut batch);
			state.first_done = true;
			if let Some(err) = broke {
				state.warnings.push(format!("the download stopped: {err}"));
				state.broke = true;
				state.last = true;
			}
		});
		// polls start once reading in has caught up and found no End record,
		// as the old page's do
		{
			let mut state = shared.state.lock();
			while !state.tail && !state.finish && !state.closed && !state.last {
				shared.changed.wait(&mut state);
			}
			if state.last || state.closed {
				return;
			}
		}
		poll(&agent, url, auth, shared);
		shared.change(|state| state.last = true);
	}

	/// Asks for what was appended since, until told to finish.
	fn poll(agent: &ureq::Agent, url: &str, auth: Option<&str>, shared: &Shared) {
		let mut last_growth = Instant::now();
		let mut retrying = false;
		loop {
			let stalled = shared.state.lock().stalled;
			if shared.nap(if stalled { STALLED_POLL_MS } else { POLL_MS }) {
				return;
			}
			let received = shared.state.lock().bytes.len();
			let mut request = agent
				.get(url)
				.header("Range", &format!("bytes={received}-"))
				.header("Cache-Control", "no-cache");
			if let Some(auth) = auth {
				request = request.header("Authorization", auth);
			}
			let asked = request
				.config()
				.timeout_global(Some(Duration::from_secs(60)))
				.build()
				.call();
			// all or nothing: a body that breaks off counts as a failed poll,
			// and the next one asks from `received` again
			let answer = asked.map_err(|err| err.to_string()).and_then(|response| {
				let status = response.status().as_u16();
				let range = header(&response, "content-range");
				let validators = validators_of(&response, None);
				let mut body = Vec::new();
				if status == 206 {
					response
						.into_body()
						.into_reader()
						.read_to_end(&mut body)
						.map_err(|err| err.to_string())?;
				}
				Ok((status, range, validators, (status == 206).then_some(body)))
			});
			let (status, range, validators, body) = match answer {
				Ok(answer) => answer,
				Err(err) => {
					if !retrying {
						shared.change(|state| {
							state
								.warnings
								.push(format!("lost the connection ({err}), trying again"));
						});
					}
					retrying = true;
					stall_check(shared, last_growth);
					continue;
				}
			};
			retrying = false;
			if validators.etag.is_some() || validators.last_modified.is_some() {
				shared.change(|state| {
					state.validators.etag = validators.etag;
					state.validators.last_modified = validators.last_modified;
				});
			}
			match (status, body) {
				(206, Some(bytes)) => {
					if range.is_some_and(|range| !range.starts_with(&format!("bytes {received}-")))
					{
						return stop(shared, NO_RANGES);
					}
					if !bytes.is_empty() {
						shared.change(|state| {
							Arc::make_mut(&mut state.bytes).extend_from_slice(&bytes);
							state.live = true;
							state.stalled = false;
						});
						last_growth = Instant::now();
						continue;
					}
				}
				(416, _) => {}
				// a 200 is the whole file again: the host ignored the Range
				_ => return stop(shared, NO_RANGES),
			}
			stall_check(shared, last_growth);
		}
	}

	fn stall_check(shared: &Shared, last_growth: Instant) {
		if last_growth.elapsed() > Duration::from_millis(STALL_MS) {
			shared.change(|state| state.stalled = true);
		}
	}

	fn stop(shared: &Shared, warning: &str) {
		shared.change(|state| {
			state.warnings.push(warning.to_owned());
			state.broke = true;
		});
	}

	#[cfg(test)]
	mod tests {
		use super::{Download, Fail};
		use crate::auth::Credentials;
		use std::{
			io::{Read, Write},
			net::TcpListener,
			thread,
		};

		/// Tiny one-shot HTTP server that requires `expected` as its
		/// `Authorization` header and answers 401 otherwise.
		fn serve_once(expected: &'static str, body: &'static [u8]) -> String {
			let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
			let addr = listener.local_addr().expect("local addr");
			thread::spawn(move || {
				let (mut stream, _) = listener.accept().expect("accept");
				let mut buf = [0u8; 4096];
				let n = stream.read(&mut buf).unwrap_or(0);
				let req = String::from_utf8_lossy(&buf[..n]);
				let authed = req.lines().any(|line| {
					line.split_once(':').is_some_and(|(k, v)| {
						k.eq_ignore_ascii_case("authorization") && v.trim() == expected
					})
				});
				if authed {
					let header = format!(
						"HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
						body.len()
					);
					let _ = stream.write_all(header.as_bytes());
					let _ = stream.write_all(body);
				} else {
					let _ = stream.write_all(
						b"HTTP/1.1 401 Unauthorized\r\nWWW-Authenticate: Basic realm=\"test\"\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
					);
				}
			});
			format!("http://{addr}/test.replay")
		}

		#[test]
		fn unauthorized_reports_auth_required_and_valid_auth_downloads() {
			let creds = Credentials {
				username: "lucy".to_owned(),
				password: "secret".to_owned(),
			};
			let header = Box::leak(creds.header_value().into_boxed_str());

			let url = serve_once(header, b"hello");
			let denied = Download::start(url, None);
			assert_eq!(denied.answered(), Err(Fail::AuthRequired));
			denied.close();

			let url = serve_once(header, b"hello");
			let ok = Download::start(url, Some(creds.header_value()));
			let validators = ok.answered().expect("authorized");
			assert_eq!(validators.length, Some(5));
			ok.finish();
			ok.wait_for(5);
			let mut got = Vec::new();
			ok.reader().read_to_end(&mut got).expect("read body");
			assert_eq!(got, b"hello");
			ok.close();
		}
	}
}
