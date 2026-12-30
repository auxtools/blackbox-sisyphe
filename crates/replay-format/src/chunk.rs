//! Chunk framing: pieces of `u32 compressed_len, u32 raw_len` and zstd bytes.
//!
//! Up to v7 every piece is one whole zstd frame. From v8 a frame spans many
//! pieces: the writer flushes the frame at the end of each piece, so every
//! piece already written decodes, and ends the frame now and then. The top
//! bit of `raw_len` marks a piece that continues the frame of the piece before
//! it. Records in v8 decode against what came earlier in their frame
//! (`codec`), so reading may only start where a frame starts.

use crate::{Header, Record, codec, invalid, shrink_big};
use std::io::{self, Read, Write};
use zstd::zstd_safe::{
	CCtx, CParameter, DCtx, InBuffer, OutBuffer, ResetDirective, zstd_sys::ZSTD_EndDirective,
};

const CONTINUES: u32 = 0x8000_0000;

pub struct ChunkWriter<W> {
	out: W,
	compressor: CCtx<'static>,
	frame_open: bool,
	compressed: Vec<u8>,
}

impl<W: Write> ChunkWriter<W> {
	/// Writes `header`, then pieces at `level`. `window_log` sets the lookback
	/// (2^n bytes) when given.
	pub fn new(
		mut out: W,
		header: &Header,
		level: i32,
		window_log: Option<u32>,
	) -> io::Result<Self> {
		let mut bytes = Vec::new();
		header.encode(&mut bytes);
		out.write_all(&bytes)?;
		let mut compressor = CCtx::create();
		let mut set = |param| {
			compressor
				.set_parameter(param)
				.map(|_| ())
				.map_err(zstd_error)
		};
		set(CParameter::CompressionLevel(level))?;
		set(CParameter::ChecksumFlag(true))?;
		if let Some(log) = window_log {
			set(CParameter::WindowLog(log))?;
		}
		Ok(Self {
			out,
			compressor,
			frame_open: false,
			compressed: Vec::new(),
		})
	}

	/// Whether the last piece left its frame open.
	pub fn frame_open(&self) -> bool {
		self.frame_open
	}

	/// The level the next frame compresses at. zstd only applies a level when
	/// a frame starts, so it refuses while one is open.
	pub fn set_level(&mut self, level: i32) -> io::Result<()> {
		if self.frame_open {
			return Err(io::Error::other("a frame is open"));
		}
		self.compressor
			.set_parameter(CParameter::CompressionLevel(level))
			.map(|_| ())
			.map_err(zstd_error)
	}

	/// Writes `raw` as one piece of the open frame, or of a new one, and ends
	/// the frame with `end_frame`. Every piece written can be read back
	/// without the ones after it. An empty `raw` writes nothing and ends
	/// nothing: a reader would take an empty piece for one more to wait on.
	/// A frame left open at the end of a file still reads whole; only its
	/// checksum is missing.
	pub fn write_piece(&mut self, raw: &[u8], end_frame: bool) -> io::Result<()> {
		if raw.is_empty() {
			return Ok(());
		}
		let directive = if end_frame {
			ZSTD_EndDirective::ZSTD_e_end
		} else {
			ZSTD_EndDirective::ZSTD_e_flush
		};
		self.compressed.clear();
		self.compressed
			.reserve(zstd::zstd_safe::compress_bound(raw.len()) + 64);
		let mut input = InBuffer::around(raw);
		loop {
			let at = self.compressed.len();
			let mut output = OutBuffer::around_pos(&mut self.compressed, at);
			let left = self
				.compressor
				.compress_stream2(&mut output, &mut input, directive)
				.map_err(zstd_error)?;
			if left == 0 && input.pos() == raw.len() {
				break;
			}
			self.compressed.reserve(left.max(4096));
		}
		let raw_len = raw.len() as u32 | if self.frame_open { CONTINUES } else { 0 };
		self.out
			.write_all(&(self.compressed.len() as u32).to_le_bytes())?;
		self.out.write_all(&raw_len.to_le_bytes())?;
		self.out.write_all(&self.compressed)?;
		shrink_big(&mut self.compressed);
		self.frame_open = !end_frame;
		Ok(())
	}

	pub fn flush(&mut self) -> io::Result<()> {
		self.out.flush()
	}
}

/// Records into a v8 file: `codec::Encoder` into pieces of a `ChunkWriter`.
/// The caller says when a piece ends; a frame ends with the first piece that
/// takes it to `frame_target` bytes.
pub struct RecordWriter<W> {
	chunks: ChunkWriter<W>,
	encoder: codec::Encoder,
	piece: Vec<u8>,
	frame_raw: usize,
	frame_target: usize,
}

impl<W: Write> RecordWriter<W> {
	pub fn new(
		out: W,
		header: &Header,
		level: i32,
		window_log: Option<u32>,
		frame_target: usize,
	) -> io::Result<Self> {
		if header.version < codec::FIRST_VERSION {
			return Err(io::Error::other(format!(
				"this writes v{} and up, not v{}",
				codec::FIRST_VERSION,
				header.version
			)));
		}
		Ok(Self {
			chunks: ChunkWriter::new(out, header, level, window_log)?,
			encoder: codec::Encoder::default(),
			piece: Vec::new(),
			frame_raw: 0,
			frame_target,
		})
	}

	pub fn push(&mut self, record: &Record) {
		self.encoder.push(record);
	}

	pub fn push_owned(&mut self, record: Record) {
		self.encoder.push_owned(record);
	}

	/// About how many bytes the next piece holds so far.
	pub fn held(&self) -> usize {
		self.encoder.held()
	}

	/// Whether a frame is open, so `set_level` would wait for the next one.
	pub fn frame_open(&self) -> bool {
		self.chunks.frame_open() || self.held() > 0
	}

	/// The level of the next frame; refused while one is open.
	pub fn set_level(&mut self, level: i32) -> io::Result<()> {
		if self.held() > 0 {
			return Err(io::Error::other("a frame is open"));
		}
		self.chunks.set_level(level)
	}

	/// Writes what it holds as one piece, which ends the frame once the frame
	/// holds `frame_target` bytes or `end_frame` says so.
	pub fn write_piece(&mut self, end_frame: bool) -> io::Result<()> {
		if self.held() == 0 {
			return Ok(());
		}
		self.piece.clear();
		self.encoder.take_piece(&mut self.piece);
		self.frame_raw += self.piece.len();
		let end = end_frame || self.frame_raw >= self.frame_target;
		self.chunks.write_piece(&self.piece, end)?;
		shrink_big(&mut self.piece);
		if end {
			self.encoder.reset();
			self.frame_raw = 0;
		}
		Ok(())
	}

	pub fn flush(&mut self) -> io::Result<()> {
		self.chunks.flush()
	}
}

pub struct ChunkReader<R> {
	input: R,
	/// The byte offset in the file of the next piece.
	position: u64,
	/// Set once a piece at the end could not be read whole, which is what a
	/// crash mid-write leaves behind.
	pub truncated: bool,
	/// The format version the header named, which decides the record layout.
	version: u32,
	decompressor: DCtx<'static>,
	/// The last piece read ended its frame, or nothing has been read.
	frame_start: bool,
	records: codec::Decoder,
}

impl<R: Read> ChunkReader<R> {
	pub fn new(mut input: R) -> io::Result<(Header, Self)> {
		// the header is small; read enough for its fixed part plus a version
		// string, then skip whatever the stated length says is left
		let mut fixed = vec![0; 8 + 4 + 4];
		input.read_exact(&mut fixed)?;
		let len = u32::from_le_bytes(fixed[12..16].try_into().unwrap()) as usize;
		if len < fixed.len() {
			return Err(invalid("header length too short"));
		}
		fixed.resize(len, 0);
		input.read_exact(&mut fixed[16..])?;
		let (header, _) = Header::decode(&fixed)?;
		let version = u32::from_le_bytes(fixed[8..12].try_into().unwrap());
		Ok((header, Self::resume(input, len as u64, version)))
	}

	/// Reads on from a frame start `position()` gave earlier (`at_frame_start`
	/// said so), in the `version()` that reader had. `input` has to be at that
	/// offset already.
	pub fn resume(input: R, position: u64, version: u32) -> Self {
		Self {
			input,
			position,
			truncated: false,
			version,
			decompressor: DCtx::create(),
			frame_start: true,
			records: codec::Decoder::default(),
		}
	}

	/// Where the next piece starts, counted from the start of the file.
	pub fn position(&self) -> u64 {
		self.position
	}

	pub fn version(&self) -> u32 {
		self.version
	}

	/// Whether the next piece starts a frame, so reading can resume there.
	/// Always true before v8.
	pub fn at_frame_start(&self) -> bool {
		self.frame_start
	}

	/// The next piece's records, or `None` at the end of the file or at a
	/// piece cut short or one that will not decompress: a viewer keeps
	/// everything before it.
	pub fn next_chunk(&mut self) -> io::Result<Option<Vec<Record>>> {
		let starts_frame = self.frame_start;
		match self.next_raw() {
			Ok(Some(raw)) => self.decode(&raw, starts_frame).map(Some),
			Ok(None) => Ok(None),
			Err(err) if err.kind() == io::ErrorKind::InvalidData => {
				self.truncated = true;
				Ok(None)
			}
			Err(err) => Err(err),
		}
	}

	/// `next_chunk`, except that a whole piece that will not decompress is an
	/// error, so a caller that rewrites the file cannot mistake it for the
	/// end.
	pub fn read_piece(&mut self) -> io::Result<Option<Vec<Record>>> {
		let starts_frame = self.frame_start;
		match self.next_raw()? {
			Some(raw) => self.decode(&raw, starts_frame).map(Some),
			None => Ok(None),
		}
	}

	fn decode(&mut self, raw: &[u8], starts_frame: bool) -> io::Result<Vec<Record>> {
		if self.version < codec::FIRST_VERSION {
			return Record::decode_all(raw, self.version);
		}
		if starts_frame {
			self.records = codec::Decoder::default();
		}
		self.records.decode_all(raw)
	}

	/// The next piece's decompressed bytes, or `None` at the end of the file
	/// or at a piece cut short (which sets `truncated`). A piece that is all
	/// there and will not decompress is an `InvalidData` error, so a caller
	/// that rewrites the file cannot mistake it for the end.
	pub fn next_raw(&mut self) -> io::Result<Option<Vec<u8>>> {
		let mut lengths = [0; 8];
		match read_all_or_nothing(&mut self.input, &mut lengths)? {
			Fill::Empty => return Ok(None),
			Fill::Partial => {
				self.truncated = true;
				return Ok(None);
			}
			Fill::Full => {}
		}
		let compressed_len = u32::from_le_bytes(lengths[..4].try_into().unwrap()) as usize;
		let raw_len = u32::from_le_bytes(lengths[4..].try_into().unwrap());
		let continues = raw_len & CONTINUES != 0;
		let raw_len = (raw_len & !CONTINUES) as usize;
		let mut compressed = vec![0; compressed_len];
		if !matches!(
			read_all_or_nothing(&mut self.input, &mut compressed)?,
			Fill::Full
		) {
			self.truncated = true;
			return Ok(None);
		}
		if continues == self.frame_start {
			return Err(invalid(if continues {
				"a piece continues a frame that never started"
			} else {
				"a frame starts before the last one ended"
			}));
		}
		if !continues {
			self.decompressor
				.reset(ResetDirective::SessionOnly)
				.map_err(zstd_error)?;
		}
		let (raw, frame_done) = self
			.decompress(&compressed, raw_len)
			.map_err(|err| invalid(format!("chunk will not decompress: {err}")))?;
		// before v8 every chunk is a whole frame, checksum included
		if !frame_done && self.version < codec::FIRST_VERSION {
			return Err(invalid("a chunk whose zstd frame does not end"));
		}
		self.frame_start = frame_done;
		self.position += (lengths.len() + compressed_len) as u64;
		Ok(Some(raw))
	}

	/// Exactly `raw_len` bytes out of `compressed`, and whether its frame
	/// ended with it.
	fn decompress(&mut self, compressed: &[u8], raw_len: usize) -> io::Result<(Vec<u8>, bool)> {
		let mut raw = Vec::with_capacity(raw_len);
		let mut input = InBuffer::around(compressed);
		let hint = loop {
			let before = (input.pos(), raw.len());
			let at = raw.len();
			let mut output = OutBuffer::around_pos(&mut raw, at);
			let hint = self
				.decompressor
				.decompress_stream(&mut output, &mut input)
				.map_err(zstd_error)?;
			if raw.len() > raw_len {
				return Err(invalid("more bytes than the piece says it holds"));
			}
			if input.pos() == compressed.len() && raw.len() == raw_len {
				break hint;
			}
			if (input.pos(), raw.len()) == before {
				return Err(invalid("fewer bytes than the piece says it holds"));
			}
		};
		Ok((raw, hint == 0))
	}
}

fn zstd_error(code: usize) -> io::Error {
	io::Error::other(zstd::zstd_safe::get_error_name(code))
}

enum Fill {
	Empty,
	Partial,
	Full,
}

fn read_all_or_nothing(input: &mut impl Read, buf: &mut [u8]) -> io::Result<Fill> {
	let mut filled = 0;
	while filled < buf.len() {
		match input.read(&mut buf[filled..]) {
			Ok(0) => break,
			Ok(read) => filled += read,
			Err(err) if err.kind() == io::ErrorKind::Interrupted => {}
			Err(err) => return Err(err),
		}
	}
	Ok(match filled {
		0 if !buf.is_empty() => Fill::Empty,
		n if n == buf.len() => Fill::Full,
		_ => Fill::Partial,
	})
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::{Platform, VERSION};

	fn header(version: u32) -> Header {
		Header {
			version,
			byond_version: 516,
			byond_build: 1687,
			platform: Platform::Windows,
			start_unix_ns: 1,
			recorder_version: "test".to_owned(),
			recorder_commit: String::new(),
			recorder_build_id: String::new(),
			compiled_resources: 0,
			codebase: String::new(),
			map_format: None,
			icon_size: None,
			icon_pack: String::new(),
		}
	}

	fn tick(seq: u32) -> [Record; 3] {
		[
			Record::Tick {
				seq,
				unix_ns: u64::from(seq) * 50_000_000,
				world_time: seq as f32 * 0.5,
			},
			Record::Turf {
				cell: seq * 3,
				appearance: seq,
			},
			Record::TickEnd { cost_ns: seq },
		]
	}

	/// Two frames of three pieces of two ticks, and where each piece ends.
	fn two_frames() -> (Vec<u8>, Vec<Record>, Vec<usize>) {
		let mut file = Vec::new();
		let mut records = Vec::new();
		let mut writer =
			RecordWriter::new(&mut file, &header(VERSION), 3, None, usize::MAX).unwrap();
		for piece in 0..6 {
			for seq in piece * 2 + 1..=piece * 2 + 2 {
				tick(seq).iter().for_each(|record| writer.push(record));
				records.extend(tick(seq));
			}
			writer.write_piece(piece == 2).unwrap();
		}
		drop(writer);
		let (_, mut reader) = ChunkReader::new(&file[..]).unwrap();
		let mut ends = Vec::new();
		while reader.next_chunk().unwrap().is_some() {
			ends.push(reader.position() as usize);
		}
		(file, records, ends)
	}

	fn read_all(bytes: &[u8]) -> (Vec<Record>, bool) {
		let (_, mut reader) = ChunkReader::new(bytes).unwrap();
		let mut records = Vec::new();
		while let Some(chunk) = reader.next_chunk().unwrap() {
			records.extend(chunk);
		}
		(records, reader.truncated)
	}

	#[test]
	fn a_file_cut_anywhere_keeps_every_whole_piece() {
		let (file, records, ends) = two_frames();
		assert_eq!(ends.len(), 6);
		assert_eq!(read_all(&file), (records.clone(), false));
		let header_len = Header::decode(&file).unwrap().1;
		for cut in header_len..file.len() {
			let whole = ends.iter().filter(|&&end| end <= cut).count();
			let (read, truncated) = read_all(&file[..cut]);
			assert_eq!(read, records[..whole * 6], "cut at {cut}");
			assert_eq!(
				truncated,
				!ends.contains(&cut) && cut != header_len,
				"cut at {cut}"
			);
		}
	}

	#[test]
	fn reading_resumes_only_where_a_frame_starts() {
		let (file, records, ends) = two_frames();
		let (_, mut reader) = ChunkReader::new(&file[..]).unwrap();
		let mut starts = Vec::new();
		let mut read = 0;
		loop {
			if reader.at_frame_start() {
				starts.push((reader.position(), read));
			}
			match reader.next_chunk().unwrap() {
				Some(chunk) => read += chunk.len(),
				None => break,
			}
		}
		// the file's start and after the third piece; the last frame never
		// ended
		assert_eq!(starts.len(), 2);
		let (at, done) = starts[1];
		assert_eq!(at as usize, ends[2]);
		let mut resumed = ChunkReader::resume(&file[at as usize..], at, VERSION);
		let mut rest = Vec::new();
		while let Some(chunk) = resumed.next_chunk().unwrap() {
			rest.extend(chunk);
		}
		assert_eq!(rest, records[done..]);
		// one piece further on, the frame is half read
		let mid = ends[3];
		let mut wrong = ChunkReader::resume(&file[mid..], mid as u64, VERSION);
		assert!(wrong.next_chunk().unwrap().is_none());
		assert!(wrong.truncated);
	}

	/// A v7 file: each chunk one whole frame, records in their stateless
	/// layout.
	#[test]
	fn a_v7_file_still_reads() {
		let mut file = Vec::new();
		header(7).encode(&mut file);
		let mut records = Vec::new();
		for seq in 1..=3 {
			let mut raw = Vec::new();
			tick(seq).iter().for_each(|record| record.encode(&mut raw));
			records.extend(tick(seq));
			let compressed = zstd::bulk::compress(&raw, 3).unwrap();
			file.extend((compressed.len() as u32).to_le_bytes());
			file.extend((raw.len() as u32).to_le_bytes());
			file.extend(compressed);
		}
		let (_, mut reader) = ChunkReader::new(&file[..]).unwrap();
		let mut read = Vec::new();
		while let Some(chunk) = reader.next_chunk().unwrap() {
			assert!(reader.at_frame_start());
			read.extend(chunk);
		}
		assert_eq!(read, records);
	}

	/// A v7 chunk always ended its frame, so one that stops short of its
	/// checksum is damaged even when every record came out.
	#[test]
	fn a_v7_chunk_missing_its_frame_end_is_refused() {
		let mut file = Vec::new();
		header(7).encode(&mut file);
		let mut raw = Vec::new();
		tick(1).iter().for_each(|record| record.encode(&mut raw));
		let mut compressor = zstd::bulk::Compressor::new(3).unwrap();
		compressor.include_checksum(true).unwrap();
		let mut compressed = compressor.compress(&raw).unwrap();
		compressed.truncate(compressed.len() - 4);
		file.extend((compressed.len() as u32).to_le_bytes());
		file.extend((raw.len() as u32).to_le_bytes());
		file.extend(compressed);
		let (_, mut reader) = ChunkReader::new(&file[..]).unwrap();
		assert!(reader.read_piece().is_err());
	}

	#[test]
	fn the_level_changes_only_between_frames() {
		let mut file = Vec::new();
		let mut writer =
			RecordWriter::new(&mut file, &header(VERSION), 3, None, usize::MAX).unwrap();
		tick(1).iter().for_each(|record| writer.push(record));
		assert!(writer.set_level(9).is_err());
		writer.write_piece(false).unwrap();
		assert!(writer.set_level(9).is_err());
		tick(2).iter().for_each(|record| writer.push(record));
		writer.write_piece(true).unwrap();
		writer.set_level(9).unwrap();
	}
}
