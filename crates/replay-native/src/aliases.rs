//! A recording made with a ckey key names its players `anon1`, `anon2`, ...
//! and seals each real ckey under the key. This holds those sealed ckeys, the
//! key box that opens them, and the names it opens them to. The names are for
//! display only: following, the worker and the timelapse all keep the alias.

use eframe::egui::{self, Color32, Key};
use replay_format::{FastMap, ckey_seal};

#[derive(Default)]
pub struct Aliases {
	/// Every `(alias, sealed ckey)` the file has said so far.
	pairs: Vec<(Vec<u8>, Vec<u8>)>,
	/// Alias to real ckey; empty until a key opens every pair.
	names: FastMap<String, String>,
	key_text: String,
	key_wrong: bool,
}

/// None unless `key` opens every pair, same rule as the browser viewer's
/// unlock.
fn open_all(pairs: &[(Vec<u8>, Vec<u8>)], key: &str) -> Option<FastMap<String, String>> {
	pairs
		.iter()
		.map(|(alias, sealed)| {
			let ckey = ckey_seal::open(key, alias, sealed)?;
			Some((String::from_utf8_lossy(alias).into_owned(), ckey))
		})
		.collect()
}

impl Aliases {
	/// Takes in the aliases that came since the last call and tries `saved_key`
	/// on all of them. Rebuilt from every pair each time, so one that does not
	/// open puts the key box back instead of leaving half the names open.
	pub fn add(&mut self, new: Vec<(Vec<u8>, Vec<u8>)>, saved_key: Option<&str>) {
		if new.is_empty() {
			return;
		}
		self.pairs.extend(new);
		self.names = saved_key
			.and_then(|key| open_all(&self.pairs, key))
			.unwrap_or_default();
	}

	/// What to show for a ckey the file holds: the real one when a key opened
	/// it.
	pub fn label<'a>(&'a self, ckey: &'a str) -> &'a str {
		self.names.get(ckey).map_or(ckey, String::as_str)
	}

	/// The key box, drawn only while there are aliases nothing has opened.
	/// Returns the key the moment it works, for the caller to save.
	pub fn key_box(&mut self, ui: &mut egui::Ui) -> Option<String> {
		if self.pairs.is_empty() || !self.names.is_empty() {
			return None;
		}
		let edit = ui.add(
			egui::TextEdit::singleline(&mut self.key_text)
				.password(true)
				.hint_text("ckey key")
				.desired_width(90.0),
		);
		if edit.changed() {
			self.key_wrong = false;
		}
		let mut worked = None;
		// Enter also takes the focus away, same as the seek box
		if edit.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
			match open_all(&self.pairs, &self.key_text) {
				Some(names) => {
					self.names = names;
					worked = Some(std::mem::take(&mut self.key_text));
				}
				None => self.key_wrong = true,
			}
		}
		if self.key_wrong {
			ui.colored_label(Color32::LIGHT_RED, "wrong key");
		}
		worked
	}
}
