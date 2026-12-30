//! Swaps each ckey for an alias when `replay_recorder_start` was given a key.

use crate::recording::GameThreadOnly;
use replay_format::{Record, ckey_seal};
use rustc_hash::FxHashMap;
use std::cell::RefCell;

struct Aliases {
	key: String,
	by_ckey: FxHashMap<Vec<u8>, Vec<u8>>,
}

static ALIASES: GameThreadOnly<RefCell<Option<Aliases>>> = GameThreadOnly(RefCell::new(None));

/// An empty `key` leaves ckeys as they are.
pub fn begin(key: String) {
	*ALIASES.0.borrow_mut() = (!key.is_empty()).then(|| Aliases {
		key,
		by_ckey: FxHashMap::default(),
	});
}

pub fn end() {
	*ALIASES.0.borrow_mut() = None;
}

impl Aliases {
	fn ensure(&mut self, ckey: &[u8], out: &mut Vec<u8>) {
		if self.by_ckey.contains_key(ckey) {
			return;
		}
		let alias = format!("anon{}", self.by_ckey.len() + 1).into_bytes();
		let mut nonce = [0; ckey_seal::NONCE_LEN];
		getrandom::fill(&mut nonce).expect("the OS has a random source");
		Record::Alias {
			sealed: ckey_seal::seal(&self.key, nonce, &alias, ckey),
			alias: alias.clone(),
		}
		.encode(out);
		self.by_ckey.insert(ckey.to_vec(), alias);
	}
}

/// What the file should say instead of `ckey`. The first time a ckey comes
/// through, its Alias record goes into `out` ahead of whatever uses the alias.
pub fn alias(ckey: &[u8], out: &mut Vec<u8>) -> Vec<u8> {
	with_alias(ckey, out, |resolved, _| resolved.to_vec())
}

/// Calls `use_alias` with the alias (or `ckey` itself when no key is set),
/// writing any new `Alias` record into `out` first.
pub fn with_alias<R>(
	ckey: &[u8],
	out: &mut Vec<u8>,
	use_alias: impl FnOnce(&[u8], &mut Vec<u8>) -> R,
) -> R {
	let mut guard = ALIASES.0.borrow_mut();
	let Some(aliases) = guard.as_mut().filter(|_| !ckey.is_empty()) else {
		return use_alias(ckey, out);
	};
	aliases.ensure(ckey, out);
	let resolved = aliases.by_ckey[ckey].as_slice();
	use_alias(resolved, out)
}

/// Resolves every comma-separated ckey in `raw`, writing any new `Alias`
/// records into `out` first, then passes the resolved slices to `encode`.
pub fn with_csv_aliases<R>(
	raw: &[u8],
	out: &mut Vec<u8>,
	encode: impl FnOnce(&[&[u8]], &mut Vec<u8>) -> R,
) -> R {
	let mut guard = ALIASES.0.borrow_mut();
	let mut resolved: Vec<&[u8]> = Vec::new();
	match guard.as_mut() {
		None => {
			resolved.extend(raw.split(|&b| b == b',').filter(|ckey| !ckey.is_empty()));
			encode(&resolved, out)
		}
		Some(aliases) => {
			for ckey in raw.split(|&b| b == b',').filter(|ckey| !ckey.is_empty()) {
				aliases.ensure(ckey, out);
			}
			// immutable borrow so the slice references can live across `encode`
			let map = &aliases.by_ckey;
			resolved.extend(
				raw.split(|&b| b == b',')
					.filter(|ckey| !ckey.is_empty())
					.map(|ckey| map[ckey].as_slice()),
			);
			encode(&resolved, out)
		}
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn a_ckey_gets_one_alias_and_one_record() {
		begin("hunter2".to_owned());
		let mut out = Vec::new();
		let first = alias(b"alice", &mut out);
		let second = alias(b"alice", &mut out);
		let other = alias(b"bob", &mut Vec::new());
		end();

		assert_eq!(first, b"anon1");
		assert_eq!(second, first);
		assert_eq!(other, b"anon2");
		let records = Record::decode_all(&out, replay_format::VERSION).unwrap();
		let [Record::Alias { alias, sealed }] = &records[..] else {
			panic!("expected one Alias record, got {records:?}");
		};
		assert_eq!(
			ckey_seal::open("hunter2", alias, sealed).as_deref(),
			Some("alice")
		);
	}

	#[test]
	fn no_key_leaves_the_ckey_alone() {
		begin(String::new());
		let mut out = Vec::new();
		assert_eq!(alias(b"alice", &mut out), b"alice");
		assert!(out.is_empty());
	}

	#[test]
	fn csv_aliases_emit_alias_records_ahead_of_the_message() {
		begin("hunter2".to_owned());
		let mut out = Vec::new();
		let got = with_csv_aliases(b"alice,,bob,alice", &mut out, |aliases, out| {
			Record::encode_chat(
				false,
				aliases.iter().copied(),
				b"say",
				b"hi",
				b"hi",
				&[],
				out,
			);
			aliases.iter().map(|s| s.to_vec()).collect::<Vec<_>>()
		});
		end();

		assert_eq!(got, vec![
			b"anon1".to_vec(),
			b"anon2".to_vec(),
			b"anon1".to_vec()
		]);
		let records = Record::decode_all(&out, replay_format::VERSION).unwrap();
		assert_eq!(records.len(), 3, "{records:?}");
		assert!(matches!(records[0], Record::Alias { .. }));
		assert!(matches!(records[1], Record::Alias { .. }));
		assert!(matches!(records[2], Record::Chat(_)));
	}
}
