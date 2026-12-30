//! The icon pack: one file of compiled `.dmi` files that converted recordings
//! share, so each round stops carrying its own copy. `replay-dump repack
//! --share-icons` fills it; a StoredResource record names where its bytes sit.
//! `demowriter/replay_format.md` is the contract.
//!
//! Entries are only ever appended. Recordings hold byte offsets into the file,
//! so rewriting or trimming it breaks every round that points past the change.

use sha2::{Digest, Sha256};
use std::{
	collections::HashMap,
	io::{self, Read, Seek, SeekFrom, Write},
};

pub const MAGIC: [u8; 8] = *b"byondicn";
pub const VERSION: u32 = 1;
/// Where the first entry starts.
pub const START: u64 = 12;
/// An entry's hash and length, in front of its bytes.
const ENTRY_HEAD: u64 = 36;

/// A browser finds the pack by resolving its name as a URL beside the
/// recording, where `#`, `?` or `%` would mean something else; a viewer tells
/// a dropped pack from a recording by the `.replay` ending.
pub fn check_name(name: &str) -> Result<(), String> {
	let plain = !name.is_empty()
		&& name
			.chars()
			.all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
		&& !matches!(name, "." | "..")
		&& !name.ends_with(".replay");
	if plain {
		return Ok(());
	}
	Err(format!(
		"{name:?}: the icon pack has to be a file name of letters, digits, '.', '_' and '-', not \
		 ending in .replay"
	))
}

pub fn hash(bytes: &[u8]) -> [u8; 32] {
	Sha256::digest(bytes).into()
}

/// The magic and version a new pack starts with.
pub fn write_start(out: &mut impl Write) -> io::Result<()> {
	out.write_all(&MAGIC)?;
	out.write_all(&VERSION.to_le_bytes())
}

pub type Entries = HashMap<[u8; 32], (u64, u32)>;

/// The whole entries at the front of a pack, and where the last one ends.
pub struct Scanned {
	pub entries: Entries,
	pub whole_end: u64,
}

/// Every entry in a pack of `file_len` bytes, as hash -> (offset of its bytes,
/// length). Refuses a pack that does not end on a whole entry: a half-written
/// tail and a damaged length in the middle look the same from here.
pub fn scan(reader: &mut (impl Read + Seek), file_len: u64) -> io::Result<Entries> {
	let scanned = scan_whole(reader, file_len)?;
	if scanned.whole_end < file_len {
		return Err(cut_short(scanned.whole_end));
	}
	Ok(scanned.entries)
}

/// Like `scan`, but stops at a tail that is not a whole entry instead of
/// refusing it, and says where that tail starts.
pub fn scan_whole(reader: &mut (impl Read + Seek), file_len: u64) -> io::Result<Scanned> {
	reader.seek(SeekFrom::Start(0))?;
	let mut start = [0; START as usize];
	reader.read_exact(&mut start)?;
	if start[..8] != MAGIC {
		return Err(invalid("not an icon pack".to_owned()));
	}
	let version = u32::from_le_bytes(start[8..].try_into().unwrap());
	if version != VERSION {
		return Err(invalid(format!(
			"icon pack v{version}, this reads v{VERSION}"
		)));
	}
	let mut entries = HashMap::new();
	let mut at = START;
	while at < file_len {
		if file_len - at < ENTRY_HEAD {
			break;
		}
		let mut head = [0; ENTRY_HEAD as usize];
		reader.read_exact(&mut head)?;
		let hash: [u8; 32] = head[..32].try_into().unwrap();
		let len = u32::from_le_bytes(head[32..].try_into().unwrap());
		if file_len - at - ENTRY_HEAD < u64::from(len) {
			break;
		}
		entries.entry(hash).or_insert((at + ENTRY_HEAD, len));
		at += ENTRY_HEAD + u64::from(len);
		reader.seek(SeekFrom::Start(at))?;
	}
	Ok(Scanned {
		entries,
		whole_end: at,
	})
}

fn cut_short(at: u64) -> io::Error {
	invalid(format!(
		"the icon pack does not end on a whole entry: the last whole one ends at byte {at}"
	))
}

/// Writes one entry at the pack's end, `at`, and returns where its bytes start.
pub fn append(out: &mut impl Write, at: u64, bytes: &[u8]) -> io::Result<u64> {
	out.write_all(&hash(bytes))?;
	out.write_all(&(bytes.len() as u32).to_le_bytes())?;
	out.write_all(bytes)?;
	Ok(at + ENTRY_HEAD)
}

/// The `len` bytes at `offset`, refused unless they hash to `hash`.
pub fn read_verified(
	reader: &mut (impl Read + Seek),
	offset: u64,
	len: u32,
	hash: &[u8; 32],
) -> io::Result<Vec<u8>> {
	reader.seek(SeekFrom::Start(offset))?;
	let mut bytes = vec![0; len as usize];
	reader.read_exact(&mut bytes)?;
	if self::hash(&bytes) != *hash {
		return Err(invalid(format!(
			"the {len} bytes at {offset} in the icon pack are not the icon the recording names"
		)));
	}
	Ok(bytes)
}

fn invalid(message: String) -> io::Error {
	io::Error::new(io::ErrorKind::InvalidData, message)
}

#[cfg(test)]
mod tests {
	use super::*;
	use std::io::Cursor;

	fn pack_of(icons: &[&[u8]]) -> (Vec<u8>, Vec<u64>) {
		let mut out = Vec::new();
		write_start(&mut out).unwrap();
		let offsets = icons
			.iter()
			.map(|icon| {
				let at = out.len() as u64;
				append(&mut out, at, icon).unwrap()
			})
			.collect();
		(out, offsets)
	}

	#[test]
	fn an_appended_icon_reads_back_from_where_the_scan_says() {
		let (pack, offsets) = pack_of(&[b"first", b"second icon"]);
		let mut reader = Cursor::new(&pack);
		let entries = scan(&mut reader, pack.len() as u64).unwrap();
		assert_eq!(entries[&hash(b"second icon")], (offsets[1], 11));
		let bytes = read_verified(&mut reader, offsets[1], 11, &hash(b"second icon")).unwrap();
		assert_eq!(bytes, b"second icon");
	}

	#[test]
	fn bytes_that_do_not_match_their_hash_are_refused() {
		let (mut pack, offsets) = pack_of(&[b"first"]);
		pack[offsets[0] as usize] ^= 1;
		assert!(read_verified(&mut Cursor::new(&pack), offsets[0], 5, &hash(b"first")).is_err());
	}

	#[test]
	fn a_pack_cut_part_way_through_an_entry_is_refused() {
		let (pack, offsets) = pack_of(&[b"first", b"second"]);
		let whole_end = offsets[0] + 5;
		for len in [whole_end + 10, pack.len() as u64 - 1] {
			let err = scan(&mut Cursor::new(&pack), len).unwrap_err();
			assert!(
				err.to_string()
					.contains(&format!("ends at byte {whole_end}")),
				"{err}"
			);
		}
	}
}
