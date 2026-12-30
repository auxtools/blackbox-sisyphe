//! For the live-world tests whose recording was made with a ckey key.

use replay_format::{Record, ckey_seal};
use std::collections::HashMap;

/// What the test worlds pass as `replay_recorder_start`'s `ckey_key`.
pub const KEY: &str = "replay-test-key";

pub struct Aliases {
	real: Vec<String>,
	by_alias: HashMap<Vec<u8>, Vec<u8>>,
	/// How many ckey fields were turned back into a ckey. A test that finds
	/// none checked nothing.
	pub revealed: usize,
}

impl Aliases {
	/// `real` is every ckey the world has, none of which may appear as written.
	pub fn new(real: Vec<String>) -> Self {
		Self {
			real,
			by_alias: HashMap::new(),
			revealed: 0,
		}
	}

	/// Opens an Alias record, or turns the aliases in a Client, View or Chat
	/// record back into ckeys so the test's own checks read as they always did.
	pub fn reveal(&mut self, record: &mut Record) -> Result<(), String> {
		if let Record::Alias { alias, sealed } = record {
			let ckey = ckey_seal::open(KEY, alias, sealed)
				.ok_or("an Alias record does not open with the test key")?;
			self.by_alias.insert(alias.clone(), ckey.into_bytes());
			return Ok(());
		}
		let fields: Vec<&mut Vec<u8>> = match record {
			Record::Client { ckey, .. } => vec![ckey],
			Record::View(view) => vec![&mut view.ckey],
			Record::Chat(chat) => chat.recipients.iter_mut().collect(),
			_ => return Ok(()),
		};
		for field in fields {
			if field.is_empty() {
				continue;
			}
			if self
				.real
				.iter()
				.any(|ckey| ckey.as_bytes() == field.as_slice())
			{
				return Err(format!(
					"{:?} is written in the clear",
					String::from_utf8_lossy(field)
				));
			}
			let ckey = self.by_alias.get(field.as_slice()).ok_or_else(|| {
				format!(
					"{:?} is not an alias written earlier",
					String::from_utf8_lossy(field)
				)
			})?;
			*field = ckey.clone();
			self.revealed += 1;
		}
		Ok(())
	}
}
