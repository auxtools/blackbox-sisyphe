//! Writes a finished recording again as v8 in big frames, at a higher level
//! than the live writer can afford, whatever version it was. With
//! `--share-icons`, each compiled `.dmi` moves into the icon pack beside the
//! recording and a StoredResource stands in for it. Then both files are read
//! again from the start and their records compared one by one.

use replay_format::{
	Header, RESOURCE_DMI, Record, VERSION,
	chunk::{ChunkReader, RecordWriter},
	codec, pack,
};
use std::{
	collections::{HashMap, VecDeque},
	ffi::OsString,
	fs::{self, File, OpenOptions},
	io::{self, BufReader, BufWriter, Read, Seek, SeekFrom, Write},
	path::{Path, PathBuf},
};

/// 2^24 bytes of lookback, matching the 16 MiB frames.
const WINDOW_LOG: u32 = 24;

#[derive(Debug)]
pub struct Outcome {
	pub old_bytes: u64,
	pub new_bytes: u64,
	/// Bytes of a cut-short tail piece that `--unfinished` left out.
	pub dropped_bytes: u64,
	/// Compiled icons moved into the pack, and how many bytes the pack grew.
	pub shared: Option<(u32, u64)>,
}

/// Moving compiled icons into one pack. Holds the pack locked, and every read
/// and write of it goes through this handle: on Windows the lock keeps other
/// handles out, ours included.
struct Sharing {
	name: String,
	pack: File,
	/// Where the next entry goes.
	pack_end: u64,
	pack_start_len: u64,
	entries: HashMap<[u8; 32], (u64, u32)>,
	compiled_resources: u32,
	moved: u32,
}

/// `None` when there is nothing to do: the file is v8 already, and has its
/// icons in a pack or was not asked to move them. `target` is how many raw
/// bytes a frame holds; each frame is one piece.
pub fn repack(
	path: &Path,
	level: i32,
	target: usize,
	unfinished: bool,
	share_icons: Option<&str>,
) -> Result<Option<Outcome>, String> {
	let fail = |err: io::Error| format!("{}: {err}", path.display());
	let file_len = fs::metadata(path).map_err(fail)?.len();
	let (header, header_bytes) = read_header(path).map_err(fail)?;
	// a header with bytes past the fields this knows would lose them
	let mut known = Vec::new();
	header.encode(&mut known);
	if known != header_bytes {
		return Err(format!(
			"{}: the header holds bytes this does not know, so it cannot be written again",
			path.display()
		));
	}
	let share = share_icons.filter(|_| header.icon_pack.is_empty());
	if header.version >= codec::FIRST_VERSION && share.is_none() {
		return Ok(None);
	}
	let mut sharing = share
		.map(|name| Sharing::open(path, name, header.compiled_resources))
		.transpose()?;
	let out_header = Header {
		version: VERSION,
		icon_pack: sharing
			.as_ref()
			.map_or_else(|| header.icon_pack.clone(), |sharing| sharing.name.clone()),
		..header.clone()
	};

	let temp = temp_path(path);
	let out = OpenOptions::new()
		.write(true)
		.create_new(true)
		.open(&temp)
		.map_err(|err| match err.kind() {
			io::ErrorKind::AlreadyExists => format!(
				"{}: a repack is running, or one was killed (delete the file if none is running)",
				temp.display()
			),
			_ => format!("{}: {err}", temp.display()),
		})?;
	// a round still being written can grow meanwhile: read only what was there
	// at the start, and refuse to replace a file that grew
	let built = write(
		out,
		&out_header,
		path,
		file_len,
		level,
		target,
		sharing.as_mut(),
	)
	.and_then(|written| match written.ended || unfinished {
		true => Ok(written),
		false => Err(
			"no End record, so it may still be recording (--unfinished if it crashed)".to_owned(),
		),
	})
	.and_then(|written| {
		if let Some(sharing) = &sharing {
			sharing.pack.sync_all().map_err(|err| err.to_string())?;
		}
		check(path, file_len, &temp, &out_header, sharing.as_ref())?;
		Ok(written)
	})
	// a pack made by this run is a new name in the folder, which has to be on
	// disk before a round that needs it is
	.and_then(|written| sync_folder(path).map(|()| written))
	.and_then(|written| {
		if fs::metadata(path).map_err(|err| err.to_string())?.len() != file_len {
			return Err("the file changed while it was being repacked".to_owned());
		}
		fs::rename(&temp, path)
			.map(|()| written)
			.map_err(|err| err.to_string())
	});
	let written = match built {
		Ok(written) => written,
		Err(err) => {
			let _ = fs::remove_file(&temp);
			return Err(format!("{}: {err}", path.display()));
		}
	};
	sync_folder(path)?;
	let new_bytes = fs::metadata(path).map_err(fail)?.len();
	// the pack's lock goes with it, after the rename
	Ok(Some(Outcome {
		old_bytes: file_len,
		new_bytes,
		dropped_bytes: file_len - written.whole_end,
		shared: sharing.map(|sharing| (sharing.moved, sharing.pack_end - sharing.pack_start_len)),
	}))
}

fn read_header(path: &Path) -> io::Result<(Header, Vec<u8>)> {
	let mut file = File::open(path)?;
	let mut fixed = [0; 16];
	file.read_exact(&mut fixed)?;
	let len = u32::from_le_bytes(fixed[12..16].try_into().unwrap()) as usize;
	let mut bytes = vec![0; len.max(16)];
	file.seek(SeekFrom::Start(0))?;
	file.read_exact(&mut bytes)?;
	let (header, _) = Header::decode(&bytes)?;
	Ok((header, bytes))
}

impl Sharing {
	fn open(recording: &Path, name: &str, compiled_resources: u32) -> Result<Self, String> {
		pack::check_name(name)?;
		let path = recording.with_file_name(name);
		let fail = |err: io::Error| format!("{}: {err}", path.display());
		let mut pack = OpenOptions::new()
			.read(true)
			.write(true)
			.create(true)
			.truncate(false)
			.open(&path)
			.map_err(fail)?;
		pack.lock().map_err(fail)?;
		let start_len = pack.metadata().map_err(fail)?.len();
		let mut len = start_len;
		if len == 0 {
			pack::write_start(&mut pack).map_err(fail)?;
			len = pack::START;
		}
		let entries = pack::scan(&mut pack, len).map_err(fail)?;
		Ok(Self {
			name: name.to_owned(),
			pack,
			pack_end: len,
			pack_start_len: start_len,
			entries,
			compiled_resources,
			moved: 0,
		})
	}

	/// The record to write for `record`: a compiled `.dmi` becomes a
	/// StoredResource, its bytes appended to the pack unless the pack already
	/// holds them.
	fn swap(&mut self, record: Record) -> Result<Record, String> {
		let Record::Resource { id, kind, bytes } = record else {
			return Ok(record);
		};
		if kind != RESOURCE_DMI || id >= self.compiled_resources {
			return Ok(Record::Resource { id, kind, bytes });
		}
		let hash = pack::hash(&bytes);
		let (offset, len) = match self.entries.get(&hash) {
			Some(&entry) => entry,
			None => {
				let entry = self.append(&bytes)?;
				self.entries.insert(hash, entry);
				entry
			}
		};
		self.moved += 1;
		Ok(Record::StoredResource {
			id,
			kind,
			hash,
			offset,
			len,
		})
	}

	fn append(&mut self, bytes: &[u8]) -> Result<(u64, u32), String> {
		let len = u32::try_from(bytes.len()).map_err(|_| "an icon over 4 GiB".to_owned())?;
		self.pack
			.seek(SeekFrom::Start(self.pack_end))
			.map_err(|err| err.to_string())?;
		let mut out = BufWriter::new(&self.pack);
		let offset = pack::append(&mut out, self.pack_end, bytes)
			.and_then(|offset| out.flush().map(|()| offset))
			.map_err(|err| format!("writing the icon pack: {err}"))?;
		self.pack_end = offset + u64::from(len);
		Ok((offset, len))
	}
}

/// Writes the folder holding `path` to disk: on Linux a new or renamed file's
/// name is not, until its folder is.
#[cfg(unix)]
fn sync_folder(path: &Path) -> Result<(), String> {
	let folder = match path.parent() {
		Some(folder) if !folder.as_os_str().is_empty() => folder,
		_ => Path::new("."),
	};
	File::open(folder)
		.and_then(|folder| folder.sync_all())
		.map_err(|err| format!("{}: {err}", folder.display()))
}

/// Windows will not open a folder as a `File`, so there is no folder to sync.
#[cfg(not(unix))]
fn sync_folder(_: &Path) -> Result<(), String> {
	Ok(())
}

fn temp_path(path: &Path) -> PathBuf {
	let mut name: OsString = path.as_os_str().to_owned();
	name.push(".repack.tmp");
	name.into()
}

struct Written {
	/// The last record was an End.
	ended: bool,
	/// Where the last whole piece of the original ends.
	whole_end: u64,
}

/// `path` read up to `len` bytes.
fn open(path: &Path, len: u64) -> Result<ChunkReader<BufReader<io::Take<File>>>, String> {
	let file = File::open(path).map_err(|err| err.to_string())?;
	ChunkReader::new(BufReader::new(file.take(len)))
		.map(|(_, reader)| reader)
		.map_err(|err| err.to_string())
}

/// Every whole piece of `path` written again into `out`, a frame of about
/// `target` raw bytes at a time, each ending after a tick.
fn write(
	out: File,
	header: &Header,
	path: &Path,
	len: u64,
	level: i32,
	target: usize,
	mut sharing: Option<&mut Sharing>,
) -> Result<Written, String> {
	let mut reader = open(path, len)?;
	let mut out = BufWriter::new(out);
	let mut writer = RecordWriter::new(&mut out, header, level, Some(WINDOW_LOG), usize::MAX)
		.map_err(|err| err.to_string())?;
	let mut ended = false;
	while let Some(records) = reader.read_piece().map_err(|err| err.to_string())? {
		for record in records {
			let record = match sharing.as_deref_mut() {
				Some(sharing) => sharing.swap(record)?,
				None => record,
			};
			writer.push(&record);
			ended = matches!(record, Record::End { .. });
			let tick_over = matches!(record, Record::TickEnd { .. } | Record::End { .. });
			if tick_over && writer.held() >= target {
				writer.write_piece(true).map_err(|err| err.to_string())?;
			}
		}
	}
	writer.write_piece(true).map_err(|err| err.to_string())?;
	drop(writer);
	out.flush().map_err(|err| err.to_string())?;
	out.get_ref().sync_all().map_err(|err| err.to_string())?;
	Ok(Written {
		ended,
		whole_end: reader.position(),
	})
}

/// Reads both files again from the start, on their own, and requires the
/// header `header` in the new one and the same records in both once
/// `codec::normalize` has had them, compared bit for bit, tick by tick. With
/// `sharing`, each StoredResource the new file holds is read back out of the
/// pack, its hash checked, and compared as the Resource it stood in for, so an
/// entry the pack already held is checked too, never trusted.
fn check(
	original: &Path,
	original_len: u64,
	new: &Path,
	header: &Header,
	sharing: Option<&Sharing>,
) -> Result<(), String> {
	let (written, _) = read_header(new).map_err(|err| err.to_string())?;
	if written != *header {
		return Err("the new file's header is not the one written".to_owned());
	}
	let mut old = Ticks::new(open(original, original_len)?);
	let mut now = Ticks::new(open(new, u64::MAX)?);
	let mut pack = sharing.map(|sharing| &sharing.pack);
	let (mut a, mut b) = (Vec::new(), Vec::new());
	loop {
		let more = old.next(&mut a)?;
		if more != now.next(&mut b)? {
			return Err("the new file holds a different number of ticks".to_owned());
		}
		if !more {
			break;
		}
		if let Some(pack) = pack.as_mut() {
			for record in &mut b {
				if let Record::StoredResource {
					id,
					kind,
					hash,
					offset,
					len,
				} = *record
				{
					let bytes = pack::read_verified(pack, offset, len, &hash)
						.map_err(|err| format!("resource {id}: {err}"))?;
					*record = Record::Resource { id, kind, bytes };
				}
			}
		}
		codec::normalize(&mut a);
		codec::normalize(&mut b);
		if bytes(&a) != bytes(&b) {
			return Err("the new file's records differ from the original's".to_owned());
		}
	}
	if now.reader.truncated {
		return Err("the new file ends in a cut-short piece".to_owned());
	}
	Ok(())
}

/// Bit for bit, which PartialEq on floats is not. An Atom's encoding writes a
/// missing bounds or link as zeros and `NONE`, and a reader treats a missing
/// link differently, so those two say whether they are there as well.
fn bytes(records: &[Record]) -> Vec<u8> {
	let mut out = Vec::new();
	for record in records {
		record.encode(&mut out);
		if let Record::Atom(atom) = record {
			out.extend([
				u8::from(atom.bounds.is_some()),
				u8::from(atom.next.is_some()),
			]);
		}
	}
	out
}

/// Records up to each TickEnd or End: no run of Release records crosses one,
/// so normalizing a group at a time is the same as the whole file at once.
struct Ticks<R> {
	reader: ChunkReader<R>,
	pending: VecDeque<Record>,
}

impl<R: Read> Ticks<R> {
	fn new(reader: ChunkReader<R>) -> Self {
		Self {
			reader,
			pending: VecDeque::new(),
		}
	}

	/// Fills `group` with the next tick's records; false at the end.
	fn next(&mut self, group: &mut Vec<Record>) -> Result<bool, String> {
		group.clear();
		loop {
			if self.pending.is_empty() {
				match self.reader.read_piece().map_err(|err| err.to_string())? {
					Some(records) => self.pending.extend(records),
					None => return Ok(!group.is_empty()),
				}
				continue;
			}
			let record = self.pending.pop_front().unwrap();
			let over = matches!(record, Record::TickEnd { .. } | Record::End { .. });
			group.push(record);
			if over {
				return Ok(true);
			}
		}
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	use replay_format::{EndReason, Platform};
	use std::process;

	fn header(version: u32) -> Header {
		Header {
			version,
			byond_version: 516,
			byond_build: 1687,
			platform: Platform::Linux,
			start_unix_ns: 1,
			recorder_version: "test".to_owned(),
			recorder_commit: String::new(),
			recorder_build_id: String::new(),
			compiled_resources: 0,
			codebase: String::new(),
			map_format: Some(0),
			icon_size: Some([32, 32]),
			icon_pack: String::new(),
		}
	}

	fn ticks(first: u32, count: u32, end: bool) -> Vec<Record> {
		let mut records = Vec::new();
		for seq in first..first + count {
			records.push(Record::Tick {
				seq,
				unix_ns: u64::from(seq) * 50_000_000,
				world_time: seq as f32 * 0.5,
			});
			records.push(Record::TickEnd { cost_ns: seq });
		}
		if end {
			records.push(Record::End {
				reason: EndReason::Stopped,
				off_thread_releases: 0,
			});
		}
		records
	}

	/// A file as a v1 to v7 recorder wrote it: each chunk one zstd frame of
	/// records in that version's layout.
	fn old_file(name: &str, header: &Header, chunks: &[Vec<Record>]) -> PathBuf {
		let path = std::env::temp_dir().join(format!("repack-test-{}-{name}", process::id()));
		let mut file = Vec::new();
		header.encode(&mut file);
		for chunk in chunks {
			let mut raw = Vec::new();
			chunk.iter().for_each(|record| record.encode(&mut raw));
			// as the old writer had it: checksum and size in every frame
			let mut compressor = zstd::bulk::Compressor::new(3).unwrap();
			compressor.include_checksum(true).unwrap();
			compressor.include_contentsize(true).unwrap();
			let compressed = compressor.compress(&raw).unwrap();
			file.extend((compressed.len() as u32).to_le_bytes());
			file.extend((raw.len() as u32).to_le_bytes());
			file.extend(compressed);
		}
		fs::write(&path, file).unwrap();
		path
	}

	/// Six v7 chunks of ticks.
	fn recording(name: &str, end: bool) -> PathBuf {
		let mut chunks: Vec<_> = [(1, 1), (2, 1), (3, 5), (8, 1), (9, 1)]
			.into_iter()
			.map(|(first, count)| ticks(first, count, false))
			.collect();
		chunks.push(ticks(10, 1, end));
		old_file(name, &header(7), &chunks)
	}

	fn records_of(path: &Path) -> Vec<Record> {
		let mut reader = open(path, u64::MAX).unwrap();
		let mut records = Vec::new();
		while let Some(chunk) = reader.read_piece().unwrap() {
			records.extend(chunk);
		}
		records
	}

	#[test]
	fn a_v7_file_becomes_v8_with_the_same_records_and_header() {
		let path = recording("convert", true);
		let records = records_of(&path);
		let outcome = repack(&path, 3, 60, false, None).unwrap().unwrap();
		assert_eq!(outcome.dropped_bytes, 0);
		assert_eq!(records_of(&path), records);
		assert_eq!(read_header(&path).unwrap().0, header(VERSION));
		assert!(repack(&path, 3, 60, false, None).unwrap().is_none());
		assert!(!temp_path(&path).exists());
		fs::remove_file(&path).unwrap();
	}

	#[test]
	fn a_file_with_no_end_is_refused_unless_unfinished() {
		let path = recording("no-end", false);
		let mut cut = fs::read(&path).unwrap();
		let whole = cut.len();
		cut.extend([200, 0, 0, 0, 0, 1, 0, 0, 1, 2, 3]);
		fs::write(&path, &cut).unwrap();
		let records = records_of(&path);

		assert!(repack(&path, 3, 60, false, None).is_err());
		assert_eq!(fs::read(&path).unwrap(), cut);
		assert!(!temp_path(&path).exists());

		let outcome = repack(&path, 3, 60, true, None).unwrap().unwrap();
		assert_eq!(outcome.dropped_bytes, (cut.len() - whole) as u64);
		assert_eq!(records_of(&path), records);
		fs::remove_file(&path).unwrap();
	}

	#[test]
	fn a_whole_chunk_that_will_not_decompress_stops_the_repack() {
		let path = recording("corrupt", true);
		let mut bytes = fs::read(&path).unwrap();
		let header_len = Header::decode(&bytes).unwrap().1;
		let first = u32::from_le_bytes(bytes[header_len..header_len + 4].try_into().unwrap());
		let second = header_len + 8 + first as usize;
		let second_len = u32::from_le_bytes(bytes[second..second + 4].try_into().unwrap());
		bytes[second + 8 + second_len as usize / 2] ^= 0xFF;
		fs::write(&path, &bytes).unwrap();

		for unfinished in [false, true] {
			assert!(repack(&path, 3, 60, unfinished, None).is_err());
			assert_eq!(fs::read(&path).unwrap(), bytes);
			assert!(!temp_path(&path).exists());
		}
		fs::remove_file(&path).unwrap();
	}

	/// The check is what stands between a bug and a lost round, so it has to
	/// notice one record changed.
	#[test]
	fn the_check_tells_a_missing_link_or_bounds_from_zeros() {
		let atom = replay_format::Atom {
			kind: replay_format::AtomKind::Obj,
			slot: 1,
			loc_tag: 1,
			loc_data: 2,
			appearance: 3,
			dir: 2,
			pixel: [0; 4],
			step: [0.0; 2],
			bounds: Some([0; 4]),
			appearance_time: 0.0,
			next: Some(replay_format::NONE),
		};
		let bare = Record::Atom(replay_format::Atom {
			bounds: None,
			next: None,
			..atom.clone()
		});
		assert_ne!(bytes(&[Record::Atom(atom)]), bytes(&[bare]));
	}

	#[test]
	fn the_check_notices_one_changed_record() {
		let original = recording("check-a", true);
		let header = header(VERSION);
		let write = |name: &str, seq: u32| {
			let path = std::env::temp_dir().join(format!("repack-test-{}-{name}", process::id()));
			let mut out = Vec::new();
			let mut writer = RecordWriter::new(&mut out, &header, 3, None, usize::MAX).unwrap();
			for (at, record) in records_of(&original).into_iter().enumerate() {
				let record = match record {
					Record::TickEnd { .. } if at == 7 => Record::TickEnd { cost_ns: seq },
					other => other,
				};
				writer.push(&record);
			}
			writer.write_piece(true).unwrap();
			drop(writer);
			fs::write(&path, out).unwrap();
			path
		};
		let same = write("check-b", 4);
		let changed = write("check-c", 99);
		check(&original, u64::MAX, &same, &header, None).unwrap();
		assert!(check(&original, u64::MAX, &changed, &header, None).is_err());
		cleanup(&[&original, &same, &changed]);
	}

	const ICON: &[u8] = b"\x89PNG a compiled icon";

	/// Compiled icon 0, compiled font 1 and run-time icon 2 in the first
	/// chunk, then five small chunks of ticks, laid out as `version` would.
	fn round_with_icons_at(name: &str, version: u32) -> PathBuf {
		let mut first = vec![Record::Tick {
			seq: 1,
			unix_ns: 0,
			world_time: 0.0,
		}];
		for (id, kind, bytes) in [
			(0, 3, ICON),
			(1, 14, b"a font".as_slice()),
			(2, 3, b"made at run time"),
		] {
			first.push(Record::Resource {
				id,
				kind,
				bytes: bytes.to_vec(),
			});
		}
		first.push(Record::TickEnd { cost_ns: 1 });
		let mut chunks = vec![first];
		chunks.extend((2..6).map(|seq| ticks(seq, 1, false)));
		chunks.push(ticks(6, 1, true));
		old_file(
			name,
			&Header {
				version,
				compiled_resources: 2,
				map_format: (version >= 4).then_some(0),
				icon_size: (version >= 4).then_some([32, 32]),
				..header(version)
			},
			&chunks,
		)
	}

	fn round_with_icons(name: &str) -> PathBuf {
		round_with_icons_at(name, 7)
	}

	/// The records with every StoredResource read back out of the pack.
	fn expanded(path: &Path, pack: &Path) -> Vec<Record> {
		let mut pack = File::open(pack).unwrap();
		records_of(path)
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
					bytes: pack::read_verified(&mut pack, offset, len, &hash).unwrap(),
				},
				other => other,
			})
			.collect()
	}

	fn cleanup(paths: &[&Path]) {
		for path in paths {
			let _ = fs::remove_file(path);
		}
	}

	#[test]
	fn sharing_moves_only_compiled_icons_and_keeps_every_record() {
		for version in [3, 4, 7] {
			let path = round_with_icons_at(&format!("share-v{version}"), version);
			let pack_name = format!("repack-test-{}-share-v{version}.pack", process::id());
			let pack_path = path.with_file_name(&pack_name);
			let _ = fs::remove_file(&pack_path);
			let records = records_of(&path);

			let outcome = repack(&path, 3, 60, false, Some(&pack_name))
				.unwrap()
				.unwrap();
			assert_eq!(
				outcome.shared,
				Some((1, 36 + ICON.len() as u64 + pack::START))
			);
			let converted = records_of(&path);
			let stored: Vec<_> = converted
				.iter()
				.filter_map(|record| match record {
					Record::StoredResource { id, .. } => Some(*id),
					_ => None,
				})
				.collect();
			assert_eq!(stored, [0]);
			let kept = converted
				.iter()
				.filter(|record| matches!(record, Record::Resource { .. }))
				.count();
			assert_eq!(kept, 2, "the font and the run-time icon stay inside");
			assert_eq!(expanded(&path, &pack_path), records);

			let header = read_header(&path).unwrap().0;
			assert_eq!(header.icon_pack, pack_name);
			assert_eq!(header.version, VERSION);
			let mut state = replay_format::state::State::default();
			converted.iter().for_each(|record| state.apply(record));
			assert_eq!(state.errors, Vec::<String>::new());

			// converted, so a second run has nothing to do
			assert!(
				repack(&path, 3, 60, false, Some(&pack_name))
					.unwrap()
					.is_none()
			);
			cleanup(&[&path, &pack_path]);
		}
	}

	/// A round repacked without the flag still converts when it arrives.
	#[test]
	fn a_repacked_round_still_converts() {
		let path = round_with_icons("repacked-first");
		let pack_name = format!("repack-test-{}-repacked-first.pack", process::id());
		let pack_path = path.with_file_name(&pack_name);
		let _ = fs::remove_file(&pack_path);
		repack(&path, 3, 1 << 20, false, None).unwrap().unwrap();
		let records = records_of(&path);

		let outcome = repack(&path, 3, 1 << 20, false, Some(&pack_name))
			.unwrap()
			.unwrap();
		assert_eq!(outcome.shared.unwrap().0, 1);
		assert_eq!(expanded(&path, &pack_path), records);
		cleanup(&[&path, &pack_path]);
	}

	#[test]
	fn a_second_round_with_the_same_icon_adds_nothing_to_the_pack() {
		let first = round_with_icons("dedup-a");
		let second = round_with_icons("dedup-b");
		let pack_name = format!("repack-test-{}-dedup.pack", process::id());
		let pack_path = first.with_file_name(&pack_name);
		let _ = fs::remove_file(&pack_path);
		repack(&first, 3, 60, false, Some(&pack_name))
			.unwrap()
			.unwrap();
		let pack_before = fs::read(&pack_path).unwrap();
		let records = records_of(&second);

		let outcome = repack(&second, 3, 60, false, Some(&pack_name))
			.unwrap()
			.unwrap();
		assert_eq!(outcome.shared, Some((1, 0)));
		assert_eq!(fs::read(&pack_path).unwrap(), pack_before);
		assert_eq!(expanded(&second, &pack_path), records);
		cleanup(&[&first, &second, &pack_path]);
	}

	#[test]
	fn a_damaged_icon_already_in_the_pack_stops_the_conversion() {
		let first = round_with_icons("damaged-a");
		let second = round_with_icons("damaged-b");
		let pack_name = format!("repack-test-{}-damaged.pack", process::id());
		let pack_path = first.with_file_name(&pack_name);
		let _ = fs::remove_file(&pack_path);
		repack(&first, 3, 60, false, Some(&pack_name))
			.unwrap()
			.unwrap();
		let mut pack_bytes = fs::read(&pack_path).unwrap();
		*pack_bytes.last_mut().unwrap() ^= 1;
		fs::write(&pack_path, &pack_bytes).unwrap();
		let before = fs::read(&second).unwrap();

		let err = repack(&second, 3, 60, false, Some(&pack_name)).unwrap_err();
		assert!(err.contains("resource 0"), "{err}");
		assert_eq!(fs::read(&second).unwrap(), before);
		assert!(!temp_path(&second).exists());
		cleanup(&[&first, &second, &pack_path]);
	}

	#[test]
	fn a_pack_name_a_url_would_misread_is_refused() {
		let path = round_with_icons("bad-name");
		let before = fs::read(&path).unwrap();
		for name in [
			"icons#1.pack",
			"a b.pack",
			"icons%20.pack",
			"../icons.pack",
			"x.replay",
		] {
			assert!(repack(&path, 3, 60, false, Some(name)).is_err(), "{name}");
		}
		assert_eq!(fs::read(&path).unwrap(), before);
		cleanup(&[&path]);
	}

	#[test]
	fn a_pack_ending_in_half_an_entry_is_left_alone() {
		let path = round_with_icons("half-entry");
		let pack_name = format!("repack-test-{}-half-entry.pack", process::id());
		let pack_path = path.with_file_name(&pack_name);
		let mut pack_bytes = Vec::new();
		pack::write_start(&mut pack_bytes).unwrap();
		pack_bytes.extend([7; 10]);
		fs::write(&pack_path, &pack_bytes).unwrap();
		let before = fs::read(&path).unwrap();

		let err = repack(&path, 3, 60, false, Some(&pack_name)).unwrap_err();
		assert!(err.contains("ends at byte 12"), "{err}");
		assert_eq!(fs::read(&pack_path).unwrap(), pack_bytes);
		assert_eq!(fs::read(&path).unwrap(), before);
		cleanup(&[&path, &pack_path]);
	}
}
