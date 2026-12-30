//! The thread that owns the replay file. The game thread hands it each tick's
//! records in `Record::encode`'s layout; it reads them back one at a time,
//! writes them out as v8 (`replay_format::codec`), and compresses them into
//! pieces of long zstd frames. It never reads BYOND memory.

use crate::{icon_swap, pack_worker};
use replay_format::{Header, Record, VERSION, chunk::RecordWriter};
use std::{
	fs::File,
	io::{self, BufWriter},
	path::PathBuf,
	sync::{
		Arc, Mutex,
		atomic::{AtomicBool, AtomicUsize, Ordering},
		mpsc::{self, Receiver, RecvTimeoutError, Sender, SyncSender},
	},
	thread,
	time::{Duration, Instant},
};

/// A piece goes out once this many bytes of records wait.
const PIECE_TARGET: usize = 1024 * 1024;
/// A quiet recording still reaches the disk this often, so a crash loses at
/// most this much.
const IDLE_WRITE: Duration = Duration::from_secs(1);
/// Raw bytes in one zstd frame. A viewer can only start reading where a
/// frame starts. `history/replay_v8_layout_2026_12_06.md` measured this, the
/// level and the window.
const FRAME_TARGET: usize = 16 << 20;
/// With `WINDOW_LOG`, about 17 MiB for the whole writer, steady, on round
/// 19786; level 9 with a 16 MiB window made files 1.7% smaller for twice the
/// memory, which a 32-bit server cannot spare.
const LEVEL: i32 = 8;
/// What a frame starts at when the writer is behind: about four times as
/// fast.
const BEHIND_LEVEL: i32 = 3;
/// 4 MiB of lookback.
const WINDOW_LOG: u32 = 22;
/// Ticks up to this size decode once into a reused `Vec<Record>` instead of
/// running a separate validation pass before streaming. Larger ticks (such as
/// tick 1 with tens of MiB of icons) keep the 1-record-at-a-time path so a
/// 32-bit process does not hold two copies at once.
const BATCH_DECODE_MAX: usize = 2 << 20;
/// Buffers above this capacity are dropped instead of recycled back to the
/// game thread, so tick 1's buffer is not kept alive.
const RECYCLE_MAX: usize = 4 << 20;

enum Message {
	/// `icons`: the tick wrote a compiled `.dmi`, so it is worth decoding.
	Tick {
		bytes: Vec<u8>,
		icons: bool,
	},
	Finish(Sender<()>),
}

#[derive(Default)]
struct Shared {
	has_error: AtomicBool,
	error: Mutex<Option<String>>,
	queued_bytes: AtomicUsize,
}

pub struct Writer {
	sender: Sender<Message>,
	recycled: Receiver<Vec<u8>>,
	shared: Arc<Shared>,
	thread: Option<thread::JoinHandle<()>>,
}

impl Writer {
	/// `icon_pack` is the pack's path and its name for the header. The writer
	/// leaves compiled icons inside the round whenever more than half of
	/// `budget_bytes` is waiting, so the pack can never be why it falls behind.
	pub fn spawn(
		file: File,
		header: Header,
		budget_bytes: usize,
		icon_pack: Option<(PathBuf, String)>,
	) -> std::io::Result<Self> {
		let (sender, receiver) = mpsc::channel();
		let (recycle_tx, recycled) = mpsc::sync_channel(4);
		let shared = Arc::new(Shared::default());
		let thread_shared = Arc::clone(&shared);
		let thread = thread::Builder::new()
			.name("replay_recorder writer".to_owned())
			.spawn(move || {
				if let Err(err) = run(
					file,
					header,
					budget_bytes,
					icon_pack,
					&receiver,
					&recycle_tx,
					&thread_shared,
				) {
					*thread_shared.error.lock().unwrap() = Some(err.to_string());
					thread_shared.has_error.store(true, Ordering::Release);
				}
			})?;
		Ok(Self {
			sender,
			recycled,
			shared,
			thread: Some(thread),
		})
	}

	/// Takes a buffer the writer thread finished with, or allocates one.
	pub fn take_buffer(&self, capacity: usize) -> Vec<u8> {
		match self.recycled.try_recv() {
			Ok(mut buf) => {
				buf.clear();
				buf
			}
			Err(_) => Vec::with_capacity(capacity),
		}
	}

	/// Returns how many bytes were waiting before this tick, so a tick bigger
	/// than the budget does not count against itself.
	pub fn push(&self, tick: Vec<u8>, icons: bool) -> usize {
		let waiting = self
			.shared
			.queued_bytes
			.fetch_add(tick.len(), Ordering::Relaxed);
		// a failed send means the thread already stopped, and it stored why
		let _ = self.sender.send(Message::Tick { bytes: tick, icons });
		waiting
	}

	/// Bytes handed over and not yet compressed.
	pub fn queued_bytes(&self) -> usize {
		self.shared.queued_bytes.load(Ordering::Relaxed)
	}

	pub fn has_error(&self) -> bool {
		self.shared.has_error.load(Ordering::Acquire)
	}

	pub fn error(&self) -> Option<String> {
		if !self.has_error() {
			return None;
		}
		self.shared.error.lock().unwrap().clone()
	}

	/// Writes everything pushed so far and waits for the thread to exit.
	pub fn finish(mut self) -> Result<(), String> {
		let (reply, done) = mpsc::channel();
		let sent = self.sender.send(Message::Finish(reply)).is_ok() && done.recv().is_ok();
		if let Some(thread) = self.thread.take() {
			let _ = thread.join();
		}
		match self.error() {
			Some(err) => Err(err),
			None if !sent => Err("the writer thread exited".to_owned()),
			None => Ok(()),
		}
	}
}

fn run(
	file: File,
	mut header: Header,
	budget_bytes: usize,
	icon_pack: Option<(PathBuf, String)>,
	receiver: &Receiver<Message>,
	recycle_tx: &SyncSender<Vec<u8>>,
	shared: &Shared,
) -> std::io::Result<()> {
	// the pack exists before the header names it, so a viewer that finds the
	// name finds the file
	let mut link = icon_pack.and_then(|(path, name)| pack_worker::start(path, name));
	if let Some(link) = &link {
		header.icon_pack.clone_from(&link.name);
	}
	// a test world is far smaller than a frame, and a viewer test needs frame
	// starts to seek to
	let frame_target = std::env::var("REPLAY_FRAME_BYTES")
		.ok()
		.and_then(|bytes| bytes.parse().ok())
		.unwrap_or(FRAME_TARGET);
	let mut records = RecordWriter::new(
		BufWriter::new(file),
		&header,
		LEVEL,
		Some(WINDOW_LOG),
		frame_target,
	)?;
	let mut last_write = Instant::now();
	let mut tick_records = Vec::new();
	// the last record pushed was the End
	let mut ended = false;
	loop {
		match receiver.recv_timeout(IDLE_WRITE) {
			Ok(Message::Tick { mut bytes, icons }) => {
				shared
					.queued_bytes
					.fetch_sub(bytes.len(), Ordering::Relaxed);
				let queued = shared.queued_bytes.load(Ordering::Relaxed);
				if !records.frame_open() {
					records.set_level(if queued > budget_bytes / 4 {
						BEHIND_LEVEL
					} else {
						LEVEL
					})?;
				}
				let mut swap = match &mut link {
					Some(link) if icons && queued <= budget_bytes / 2 => {
						link.wait_for_index(|| {
							shared.queued_bytes.load(Ordering::Relaxed) > budget_bytes / 4
						});
						link.learn();
						Some(link)
					}
					_ => None,
				};
				if bytes.len() <= BATCH_DECODE_MAX {
					tick_records.clear();
					let mut at = 0;
					while at < bytes.len() {
						match Record::decode_one(&bytes[at..], VERSION) {
							Ok((record, used)) => {
								at += used;
								tick_records.push(record);
							}
							Err(err) => {
								tick_records.clear();
								records.write_piece(false)?;
								records.flush()?;
								return Err(io::Error::new(
									err.kind(),
									format!("a tick would not decode: {err}"),
								));
							}
						}
					}
					for record in tick_records.drain(..) {
						ended = matches!(record, Record::End { .. });
						let record = match swap.as_deref_mut() {
							Some(link) => icon_swap::swap(record, header.compiled_resources, link),
							None => record,
						};
						records.push_owned(record);
					}
				} else {
					// a tick that will not decode is a bug: the ticks before it
					// still go out whole, and none of it does
					if let Err(err) = decodes(&bytes) {
						records.write_piece(false)?;
						records.flush()?;
						return Err(io::Error::new(
							err.kind(),
							format!("a tick would not decode: {err}"),
						));
					}
					// one record at a time: the first tick can be tens of MiB,
					// and this is a 32-bit process
					let mut at = 0;
					while at < bytes.len() {
						let (record, used) = Record::decode_one(&bytes[at..], VERSION)?;
						at += used;
						ended = matches!(record, Record::End { .. });
						let record = match swap.as_deref_mut() {
							Some(link) => icon_swap::swap(record, header.compiled_resources, link),
							None => record,
						};
						records.push_owned(record);
					}
				}
				if bytes.capacity() <= RECYCLE_MAX {
					bytes.clear();
					let _ = recycle_tx.try_send(bytes);
				}
				// ticks arrive far more often than IDLE_WRITE, so the timeout
				// below alone would leave a quiet round in memory until a piece
				// fills. The End stays for the finish, whose piece ends the
				// frame with its checksum
				if !ended && (records.held() >= PIECE_TARGET || last_write.elapsed() >= IDLE_WRITE)
				{
					records.write_piece(false)?;
					records.flush()?;
					last_write = Instant::now();
				}
			}
			Ok(Message::Finish(reply)) => {
				records.write_piece(true)?;
				records.flush()?;
				let _ = reply.send(());
				return Ok(());
			}
			Err(RecvTimeoutError::Timeout) => {
				if records.held() > 0 && !ended {
					records.write_piece(false)?;
					records.flush()?;
					last_write = Instant::now();
				}
			}
			// dropped without finishing: keep what there is
			Err(RecvTimeoutError::Disconnected) => {
				records.write_piece(true)?;
				return records.flush();
			}
		}
	}
}

/// Whether every record in `bytes` reads back, without keeping any of them.
fn decodes(bytes: &[u8]) -> io::Result<()> {
	let mut at = 0;
	while at < bytes.len() {
		at += Record::decode_one(&bytes[at..], VERSION)?.1;
	}
	Ok(())
}

#[cfg(test)]
mod tests {
	use super::*;
	use replay_format::{EndReason, Platform, Record, chunk::ChunkReader, pack};
	use std::{
		fs::{self, OpenOptions},
		io::BufReader,
		path::Path,
		process,
	};

	const ICON_A: &[u8] = b"\x89PNG compiled icon a";
	const ICON_B: &[u8] = b"\x89PNG compiled icon b";
	const ICON_C: &[u8] = b"\x89PNG compiled icon c";
	const FONT: &[u8] = b"a font";
	const MADE_AT_RUN_TIME: &[u8] = b"made at run time";

	/// Ids 0 to 3 are compiled: 0 and 2 hold the same icon, 3 is a font. 4 was
	/// made at run time.
	const ROUND: [(u32, u8, &[u8]); 5] = [
		(0, 3, ICON_A),
		(1, 3, ICON_B),
		(2, 3, ICON_A),
		(3, 14, FONT),
		(4, 3, MADE_AT_RUN_TIME),
	];

	fn scratch(name: &str) -> PathBuf {
		let dir =
			std::env::temp_dir().join(format!("replay-recorder-pack-{}-{name}", process::id()));
		let _ = fs::remove_dir_all(&dir);
		fs::create_dir_all(&dir).unwrap();
		dir
	}

	fn header() -> Header {
		Header {
			version: replay_format::VERSION,
			byond_version: 516,
			byond_build: 1687,
			platform: Platform::Linux,
			start_unix_ns: 1,
			recorder_version: "test".to_owned(),
			recorder_commit: String::new(),
			recorder_build_id: String::new(),
			compiled_resources: 4,
			codebase: String::new(),
			map_format: None,
			icon_size: None,
			icon_pack: String::new(),
		}
	}

	/// Records one round into `dir`, with a pack named `icons.pack` beside it.
	fn record_round(dir: &Path, name: &str, resources: &[(u32, u8, &[u8])]) -> PathBuf {
		let path = dir.join(name);
		let writer = Writer::spawn(
			File::create_new(&path).unwrap(),
			header(),
			64 << 20,
			Some((dir.join("icons.pack"), "icons.pack".to_owned())),
		)
		.unwrap();
		let mut tick = Vec::new();
		Record::Tick {
			seq: 1,
			unix_ns: 0,
			world_time: 0.0,
		}
		.encode(&mut tick);
		for &(id, kind, bytes) in resources {
			Record::Resource {
				id,
				kind,
				bytes: bytes.to_vec(),
			}
			.encode(&mut tick);
		}
		Record::TickEnd { cost_ns: 1 }.encode(&mut tick);
		writer.push(tick, true);
		let mut end = Vec::new();
		Record::End {
			reason: EndReason::Stopped,
			off_thread_releases: 0,
		}
		.encode(&mut end);
		writer.push(end, false);
		writer.finish().unwrap();
		path
	}

	fn records_of(path: &Path) -> (Header, Vec<Record>) {
		let (header, mut reader) =
			ChunkReader::new(BufReader::new(File::open(path).unwrap())).unwrap();
		let mut records = Vec::new();
		while let Some(chunk) = reader.next_chunk().unwrap() {
			records.extend(chunk);
		}
		(header, records)
	}

	/// The records with every StoredResource read back out of the pack.
	fn expanded(records: Vec<Record>, pack_path: &Path) -> Vec<Record> {
		let mut pack_file = File::open(pack_path).unwrap();
		records
			.into_iter()
			.map(|record| match record {
				Record::StoredResource {
					id,
					kind,
					hash,
					offset,
					len,
				} => Record::Resource {
					id,
					kind,
					bytes: pack::read_verified(&mut pack_file, offset, len, &hash).unwrap(),
				},
				other => other,
			})
			.collect()
	}

	fn ids(records: &[Record], stored: bool) -> Vec<u32> {
		records
			.iter()
			.filter_map(|record| match record {
				Record::StoredResource { id, .. } if stored => Some(*id),
				Record::Resource { id, .. } if !stored => Some(*id),
				_ => None,
			})
			.collect()
	}

	/// The worker has no way to say it is done, so the tests watch the file.
	fn wait_until(what: &str, mut done: impl FnMut() -> bool) {
		let started = Instant::now();
		while !done() {
			assert!(
				started.elapsed() < Duration::from_secs(30),
				"gave up waiting for {what}"
			);
			thread::sleep(Duration::from_millis(50));
		}
	}

	/// How many entries a pack that ends on a whole one holds. Zero while the
	/// worker is mid-append, or holds the lock, which Windows enforces on
	/// reads.
	fn entries_in(pack_path: &Path) -> usize {
		let Ok(mut file) = File::open(pack_path) else {
			return 0;
		};
		let len = file.metadata().map_or(0, |meta| meta.len());
		pack::scan(&mut file, len).map_or(0, |entries| entries.len())
	}

	fn unlocked(pack_path: &Path) -> bool {
		let file = OpenOptions::new()
			.read(true)
			.write(true)
			.open(pack_path)
			.unwrap();
		file.try_lock().is_ok()
	}

	/// A pack holding `icons`, as bytes.
	fn pack_of(icons: &[&[u8]]) -> Vec<u8> {
		let mut out = Vec::new();
		pack::write_start(&mut out).unwrap();
		for icon in icons {
			let at = out.len() as u64;
			pack::append(&mut out, at, icon).unwrap();
		}
		out
	}

	/// What a server killed mid-append leaves: an entry's whole head and part
	/// of its bytes.
	fn torn_entry(icon: &[u8]) -> Vec<u8> {
		let mut out = Vec::new();
		out.extend(pack::hash(icon));
		out.extend((icon.len() as u32).to_le_bytes());
		out.extend(&icon[..4]);
		out
	}

	#[test]
	fn a_second_round_points_into_the_pack_instead_of_holding_the_icons() {
		let dir = scratch("second-round");
		let pack_path = dir.join("icons.pack");
		let first = record_round(&dir, "one.replay", &ROUND);
		let (first_header, first_records) = records_of(&first);
		assert_eq!(first_header.icon_pack, "icons.pack");
		assert!(
			ids(&first_records, true).is_empty(),
			"an empty pack has nothing to point at"
		);
		wait_until("both icons in the pack", || {
			entries_in(&pack_path) == 2 && unlocked(&pack_path)
		});
		let size = fs::metadata(&pack_path).unwrap().len();

		let second = record_round(&dir, "two.replay", &ROUND);
		let (_, records) = records_of(&second);
		assert_eq!(ids(&records, true), [0, 1, 2]);
		assert_eq!(
			ids(&records, false),
			[3, 4],
			"the font and the run-time icon stay inside"
		);
		assert_eq!(expanded(records, &pack_path), first_records);
		assert_eq!(fs::metadata(&pack_path).unwrap().len(), size);
		fs::remove_dir_all(&dir).unwrap();
	}

	#[test]
	fn a_pack_held_locked_leaves_the_icons_inside_until_it_frees_up() {
		let dir = scratch("locked");
		let pack_path = dir.join("icons.pack");
		let holder = OpenOptions::new()
			.read(true)
			.write(true)
			.create(true)
			.truncate(false)
			.open(&pack_path)
			.unwrap();
		holder.lock().unwrap();

		let round = record_round(&dir, "locked.replay", &ROUND);
		let (_, records) = records_of(&round);
		assert!(ids(&records, true).is_empty());
		assert_eq!(ids(&records, false), [0, 1, 2, 3, 4]);
		assert!(matches!(records.last(), Some(Record::End { .. })));

		holder.unlock().unwrap();
		wait_until("the worker to get the icons in", || {
			entries_in(&pack_path) == 2
		});
		fs::remove_dir_all(&dir).unwrap();
	}

	#[test]
	fn half_an_entry_at_the_end_is_cut_off_and_kept_beside_the_pack() {
		let dir = scratch("torn");
		let pack_path = dir.join("icons.pack");
		let mut bytes = pack_of(&[ICON_A, ICON_B]);
		let whole_end = bytes.len();
		let torn = torn_entry(ICON_C);
		bytes.extend(&torn);
		fs::write(&pack_path, bytes).unwrap();

		let round = record_round(&dir, "torn.replay", &[(0, 3, ICON_A), (1, 3, ICON_C)]);
		let (_, records) = records_of(&round);
		assert_eq!(ids(&records, true), [0]);
		assert_eq!(ids(&records, false), [1]);

		wait_until("the new icon after the cut", || {
			entries_in(&pack_path) == 3 && unlocked(&pack_path)
		});
		let whole = expanded(records, &pack_path);
		assert!(whole.iter().any(|record| matches!(
			record,
			Record::Resource { id: 0, bytes, .. } if bytes == ICON_A
		)));
		let aside = dir.join(format!("icons.pack.torn-{whole_end}"));
		assert_eq!(fs::read(aside).unwrap(), torn);
		fs::remove_dir_all(&dir).unwrap();
	}

	#[test]
	fn a_damaged_entry_and_a_half_entry_leave_the_pack_exactly_as_it_was() {
		let dir = scratch("damaged");
		let pack_path = dir.join("icons.pack");
		let mut bytes = pack_of(&[ICON_A, ICON_B]);
		let whole_end = bytes.len();
		bytes.extend(torn_entry(ICON_C));
		// one byte inside the first icon
		bytes[pack::START as usize + 36] ^= 1;
		fs::write(&pack_path, &bytes).unwrap();

		let round = record_round(&dir, "damaged.replay", &[(0, 3, ICON_A)]);
		let (_, records) = records_of(&round);
		assert!(ids(&records, true).is_empty());
		assert_eq!(ids(&records, false), [0]);

		wait_until("the worker to report the pack", || {
			pack_worker::error().is_some()
		});
		assert!(
			pack_worker::error().is_some_and(|text| text.contains("left as it is")),
			"the error should say the pack was left alone"
		);
		assert_eq!(fs::read(&pack_path).unwrap(), bytes);
		assert!(!dir.join(format!("icons.pack.torn-{whole_end}")).exists());
		fs::remove_dir_all(&dir).unwrap();
	}

	fn tick(seq: u32) -> Vec<u8> {
		let mut tick = Vec::new();
		Record::Tick {
			seq,
			unix_ns: 0,
			world_time: 0.0,
		}
		.encode(&mut tick);
		Record::TickEnd { cost_ns: seq }.encode(&mut tick);
		tick
	}

	#[test]
	fn a_tick_that_will_not_decode_stops_the_writer_after_the_good_ones() {
		let dir = scratch("bad-tick");
		let path = dir.join("bad.replay");
		let writer =
			Writer::spawn(File::create_new(&path).unwrap(), header(), 64 << 20, None).unwrap();
		writer.push(tick(1), false);
		// a whole tick, then a record with no tag this knows
		let mut bad = tick(2);
		bad.push(200);
		writer.push(bad, false);
		assert!(writer.finish().is_err());
		let (_, records) = records_of(&path);
		assert_eq!(records, [
			Record::Tick {
				seq: 1,
				unix_ns: 0,
				world_time: 0.0
			},
			Record::TickEnd { cost_ns: 1 }
		]);
		fs::remove_dir_all(&dir).unwrap();
	}

	/// The End arriving after a quiet second still goes out in the piece
	/// that ends the frame, so the frame's checksum is there.
	#[test]
	fn the_end_goes_out_in_the_piece_that_ends_the_frame() {
		let dir = scratch("end-frame");
		let path = dir.join("end.replay");
		let writer =
			Writer::spawn(File::create_new(&path).unwrap(), header(), 64 << 20, None).unwrap();
		writer.push(tick(1), false);
		thread::sleep(IDLE_WRITE + Duration::from_millis(200));
		let mut end = Vec::new();
		Record::End {
			reason: EndReason::Stopped,
			off_thread_releases: 0,
		}
		.encode(&mut end);
		writer.push(end, false);
		thread::sleep(IDLE_WRITE + Duration::from_millis(200));
		writer.finish().unwrap();
		let (_, mut reader) = ChunkReader::new(BufReader::new(File::open(&path).unwrap())).unwrap();
		let mut last = Vec::new();
		while let Some(records) = reader.next_chunk().unwrap() {
			last = records;
		}
		assert!(matches!(last.last(), Some(Record::End { .. })));
		assert!(reader.at_frame_start(), "the last frame never ended");
		fs::remove_dir_all(&dir).unwrap();
	}
}
