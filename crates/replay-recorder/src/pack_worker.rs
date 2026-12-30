//! The thread that owns the icon pack file. The writer thread hands it compiled
//! icons the pack may not hold yet. It appends them under the file's lock and
//! reports where they landed. It runs in the OS's background mode and
//! only ever tries the lock, so a busy pack or a slow disk costs the game
//! nothing: the icons just stay inside the round.

use replay_format::pack::{self, Entries, Scanned};
use std::{
	fs::{File, OpenOptions, TryLockError},
	io::{self, BufWriter, Read, Seek, SeekFrom, Write},
	path::PathBuf,
	sync::{
		Arc, Mutex,
		atomic::{AtomicU32, AtomicUsize, Ordering},
		mpsc::{self, Receiver, RecvTimeoutError, Sender, TryRecvError},
	},
	thread,
	time::{Duration, Instant},
};

/// Bytes of icons waiting for the worker. Past this the writer keeps the next
/// icon inline: BYOND shares this process's address space, so a stuck pack
/// must not be able to grow memory without limit.
const OFFER_CAP: usize = 32 * 1024 * 1024;
const LOCK_RETRY: Duration = Duration::from_secs(5);
/// The first tick names hundreds of icons at once. Waiting this long turns them
/// into one lock and one sync instead of one each.
const COALESCE: Duration = Duration::from_millis(250);
/// How long the writer waits for the worker's first look at the pack before it
/// writes the first icons inline. A cold disk reading a big pack's entry list
/// is the slow case.
const INDEX_WAIT: Duration = Duration::from_secs(3);
const WAIT_SLICE: Duration = Duration::from_millis(100);
/// Tries at a busy lock after the writer is gone, before giving up on what is
/// left. The icons are still inside their round either way.
const LAST_TRIES: u32 = 3;

/// Compiled icons written as a pointer into the pack, and ones that stayed
/// inside the round.
pub static STORED: AtomicU32 = AtomicU32::new(0);
pub static INLINE: AtomicU32 = AtomicU32::new(0);
static ERROR: Mutex<Option<String>> = Mutex::new(None);

pub fn reset_stats() {
	STORED.store(0, Ordering::Relaxed);
	INLINE.store(0, Ordering::Relaxed);
	*ERROR.lock().unwrap() = None;
}

/// The first thing that went wrong with the pack this round.
pub fn error() -> Option<String> {
	ERROR.lock().unwrap().clone()
}

pub fn note_error(message: String) {
	ERROR.lock().unwrap().get_or_insert(message);
}

struct Offer {
	hash: [u8; 32],
	bytes: Vec<u8>,
}

/// The writer thread's end: what the pack holds as far as the worker has said,
/// and the way to hand the worker more.
pub struct Link {
	pub name: String,
	index: Entries,
	waited: bool,
	offers: Sender<Offer>,
	offered: Arc<AtomicUsize>,
	published: Receiver<Entries>,
}

impl Link {
	/// Waits, once, for the worker's first look at the pack. The first tick
	/// names most of a round's icons, and a worker that has not looked yet
	/// would leave every one of them inline. A worker that died ends the wait
	/// at once, and one stuck behind a busy lock ends it after `INDEX_WAIT`.
	///
	/// `give_up` is asked between short waits, so a writer that is falling
	/// behind stops waiting early.
	pub fn wait_for_index(&mut self, give_up: impl Fn() -> bool) {
		if std::mem::replace(&mut self.waited, true) {
			return;
		}
		let deadline = Instant::now() + INDEX_WAIT;
		while !give_up() {
			let left = deadline.saturating_duration_since(Instant::now());
			if left.is_zero() {
				return;
			}
			match self.published.recv_timeout(left.min(WAIT_SLICE)) {
				Ok(batch) => {
					self.index.extend(batch);
					return;
				}
				Err(RecvTimeoutError::Timeout) => {}
				Err(RecvTimeoutError::Disconnected) => return,
			}
		}
	}

	/// Takes in what the worker finished writing since last time.
	pub fn learn(&mut self) {
		while let Ok(batch) = self.published.try_recv() {
			self.index.extend(batch);
		}
	}

	pub fn find(&self, hash: &[u8; 32]) -> Option<(u64, u32)> {
		self.index.get(hash).copied()
	}

	/// Does nothing when the worker is gone or too far behind: the icon stays
	/// inline.
	pub fn offer(&self, hash: [u8; 32], bytes: Vec<u8>) {
		let len = bytes.len();
		if self.offered.fetch_add(len, Ordering::Relaxed) + len > OFFER_CAP
			|| self.offers.send(Offer { hash, bytes }).is_err()
		{
			self.offered.fetch_sub(len, Ordering::Relaxed);
		}
	}
}

/// Opens (or creates) the pack and starts the worker. None when either fails,
/// and the round then keeps every icon inline.
pub fn start(path: PathBuf, name: String) -> Option<Link> {
	let file = OpenOptions::new()
		.read(true)
		.write(true)
		.create(true)
		.truncate(false)
		.open(&path)
		.map_err(|err| note_error(format!("{}: {err}", path.display())))
		.ok()?;
	let (offers, offer_queue) = mpsc::channel();
	let (publish, published) = mpsc::channel();
	let offered = Arc::new(AtomicUsize::new(0));
	let worker = Worker {
		file,
		path,
		offered: Arc::clone(&offered),
		publish,
		index: Entries::new(),
		seen_len: u64::MAX,
	};
	thread::Builder::new()
		.name("replay_recorder pack".to_owned())
		.spawn(move || worker.run(&offer_queue))
		.map_err(|err| note_error(format!("could not start the pack thread: {err}")))
		.ok()?;
	Some(Link {
		name,
		index: Entries::new(),
		waited: false,
		offers,
		offered,
		published,
	})
}

struct Worker {
	file: File,
	path: PathBuf,
	offered: Arc<AtomicUsize>,
	publish: Sender<Entries>,
	/// Every entry the pack held when this last looked.
	index: Entries,
	/// The pack's length then. `u64::MAX` before the first look.
	seen_len: u64,
}

enum Batch {
	Done,
	Busy,
}

impl Worker {
	fn run(mut self, offer_queue: &Receiver<Offer>) {
		lower_priority();
		let mut pending = Vec::new();
		let mut writer_gone = false;
		let mut busy_since_gone = 0;
		loop {
			match self.batch(&mut pending) {
				Err(err) => {
					note_error(format!("{}: {err}", self.path.display()));
					return;
				}
				Ok(Batch::Busy) => {
					busy_since_gone += u32::from(writer_gone);
					if busy_since_gone >= LAST_TRIES {
						return;
					}
					thread::sleep(LOCK_RETRY);
				}
				Ok(Batch::Done) if writer_gone => return,
				Ok(Batch::Done) => {
					// nothing is pending here, so a closed queue ends the
					// thread
					let Ok(offer) = offer_queue.recv() else {
						return;
					};
					pending.push(offer);
					thread::sleep(COALESCE);
				}
			}
			loop {
				match offer_queue.try_recv() {
					Ok(offer) => pending.push(offer),
					Err(TryRecvError::Empty) => break,
					Err(TryRecvError::Disconnected) => {
						writer_gone = true;
						break;
					}
				}
			}
		}
	}

	fn batch(&mut self, pending: &mut Vec<Offer>) -> io::Result<Batch> {
		match self.file.try_lock() {
			Ok(()) => {}
			Err(TryLockError::WouldBlock) => return Ok(Batch::Busy),
			Err(TryLockError::Error(err)) => return Err(err),
		}
		let result = self.locked(pending);
		result.and(self.file.unlock()).map(|()| Batch::Done)
	}

	/// Everything that reads or writes the pack, with its lock held. Windows
	/// refuses other handles to a locked file, so all of it goes through
	/// `self.file`.
	fn locked(&mut self, pending: &mut Vec<Offer>) -> io::Result<()> {
		let len = self.file.metadata()?.len();
		let first_look = self.seen_len == u64::MAX;
		let mut fresh = Entries::new();
		if len != self.seen_len {
			for (hash, at) in self.rescan(len)? {
				if self.index.insert(hash, at).is_none() {
					fresh.insert(hash, at);
				}
			}
		}
		if !pending.is_empty() {
			let (added, end) = match write_offers(&self.file, &self.index, pending, self.seen_len) {
				Ok(written) => written,
				Err(err) => {
					// nothing points at what got written, so cutting it off
					// loses nothing
					let _ = self.file.set_len(self.seen_len);
					return Err(err);
				}
			};
			self.seen_len = end;
			self.index.extend(&added);
			fresh.extend(added);
			let waiting: usize = pending.iter().map(|offer| offer.bytes.len()).sum();
			self.offered.fetch_sub(waiting, Ordering::Relaxed);
			pending.clear();
		}
		// the first look is sent even when it found nothing, so the writer's
		// wait for it ends
		if first_look || !fresh.is_empty() {
			// only now: a round must never point at bytes that are not on disk
			let _ = self.publish.send(fresh);
		}
		Ok(())
	}

	/// Reads the pack's entries, starting it when it is new or only has half a
	/// start.
	fn rescan(&mut self, mut len: u64) -> io::Result<Entries> {
		if len < pack::START {
			let mut start = Vec::new();
			pack::write_start(&mut start)?;
			self.file.set_len(0)?;
			(&self.file).seek(SeekFrom::Start(0))?;
			(&self.file).write_all(&start)?;
			self.file.sync_all()?;
			len = pack::START;
		}
		let scanned = pack::scan_whole(&mut &self.file, len)?;
		if scanned.whole_end < len {
			self.cut_tail(&scanned, len)?;
		}
		// whoever appended what this just read may have died before its own
		// sync, and a round must not point at bytes that are not on disk
		self.file.sync_data()?;
		self.seen_len = scanned.whole_end;
		Ok(scanned.entries)
	}

	/// A server killed in the middle of an append leaves half an entry at the
	/// end, and the pack is refused until it is gone. Cutting it off is only
	/// safe when the tail really is a torn append, so every whole entry in
	/// front of it has to hash right first, and the cut-off bytes are kept
	/// beside the pack in case it was something else.
	fn cut_tail(&self, scanned: &Scanned, len: u64) -> io::Result<()> {
		for (hash, &(offset, entry_len)) in &scanned.entries {
			pack::read_verified(&mut &self.file, offset, entry_len, hash).map_err(|err| {
				io::Error::new(
					err.kind(),
					format!("{err}; the pack also ends in half an entry, so it was left as it is"),
				)
			})?;
		}
		let mut tail = vec![0; (len - scanned.whole_end) as usize];
		(&self.file).seek(SeekFrom::Start(scanned.whole_end))?;
		(&self.file).read_exact(&mut tail)?;
		let mut aside = self.path.clone().into_os_string();
		aside.push(format!(".torn-{}", scanned.whole_end));
		let mut kept = File::create(PathBuf::from(aside))?;
		kept.write_all(&tail)?;
		kept.sync_all()?;
		self.file.set_len(scanned.whole_end)?;
		self.file.sync_all()
	}
}

/// Appends the offers the pack does not hold at `start`, and syncs them to
/// disk. Returns the new entries and where the pack ends now.
fn write_offers(
	mut file: &File,
	index: &Entries,
	offers: &[Offer],
	start: u64,
) -> io::Result<(Entries, u64)> {
	let mut added = Entries::new();
	let mut at = start;
	file.seek(SeekFrom::Start(start))?;
	let mut out = BufWriter::new(file);
	for offer in offers {
		if index.contains_key(&offer.hash) || added.contains_key(&offer.hash) {
			continue;
		}
		let offset = pack::append(&mut out, at, &offer.bytes)?;
		added.insert(offer.hash, (offset, offer.bytes.len() as u32));
		at = offset + offer.bytes.len() as u64;
	}
	out.flush()?;
	if !added.is_empty() {
		file.sync_data()?;
	}
	Ok((added, at))
}

#[cfg(windows)]
fn lower_priority() {
	// also lowers the thread's disk and memory priority, which a plain thread
	// priority does not
	const THREAD_MODE_BACKGROUND_BEGIN: i32 = 0x0001_0000;
	unsafe extern "system" {
		fn GetCurrentThread() -> *mut std::ffi::c_void;
		fn SetThreadPriority(thread: *mut std::ffi::c_void, priority: i32) -> i32;
	}
	unsafe { SetThreadPriority(GetCurrentThread(), THREAD_MODE_BACKGROUND_BEGIN) };
}

#[cfg(unix)]
fn lower_priority() {
	// Linux keeps nice per thread, and setpriority takes a thread id there
	unsafe {
		let thread = libc::syscall(libc::SYS_gettid) as libc::id_t;
		libc::setpriority(libc::PRIO_PROCESS, thread, 19);
	}
}
