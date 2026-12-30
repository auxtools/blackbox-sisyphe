//! What the page holds already, so a frame answer carries only the bodies it
//! lacks. Appearances, atoms and images are most of an answer (2.5 MB a tick
//! on a busy round), and nearly all of them are the same as the tick before.
//! The answer still lists every member in full (`shown`, `atom_keys`,
//! `image_ids`), so nothing ever has to say what went away.
//!
//! Keyed by what the page holds, not by tick or rect: following a player moves
//! the rect every tick, and a seek can still reuse most of what was sent.

use replay_format::{Appearance, FastMap, state::State};
use serde_json::{Value, json};
use std::sync::Arc;

// debt: never shrinks, and neither does the page's copy, so a long session
// holds every appearance, atom and image it was ever sent. Fine for a round
// (126k atoms, a few hundred thousand appearances); revisit if a page's memory
// climbs past a few hundred MB
#[derive(Default)]
pub struct Sent {
	appearances: FastMap<u32, Arc<Appearance>>,
	atoms: FastMap<String, Value>,
	images: FastMap<u64, Value>,
}

impl Sent {
	/// Whether the page has `body` as appearance `id`. An id can be released
	/// and defined again with another body, so the id alone does not say; the
	/// `==` catches the same body read again after a seek restored a snapshot.
	/// The held `Arc` keeps its pointer from going to another body meanwhile.
	pub fn has_appearance(&self, id: u32, body: &Arc<Appearance>) -> bool {
		self.appearances
			.get(&id)
			.is_some_and(|held| Arc::ptr_eq(held, body) || held == body)
	}

	/// Cuts `frame`, a full answer except for the appearances `has_appearance`
	/// said the page has, down to what the page lacks, and notes it as held.
	/// Only call it with an answer that goes out.
	pub fn trim(&mut self, frame: &mut Value, state: &State) {
		for id in frame["appearances"]
			.as_object()
			.into_iter()
			.flat_map(|map| map.keys())
		{
			let id: u32 = id.parse().expect("appearance ids are numbers");
			self.appearances.insert(id, state.appearances[&id].clone());
		}
		let (keys, atoms) = changed(&mut self.atoms, frame["atoms"].take(), |atom| {
			format!("{}:{}", atom["kind"].as_str().unwrap(), atom["slot"])
		});
		frame["atom_keys"] = json!(keys);
		frame["atoms"] = Value::Array(atoms);
		let (ids, images) = changed(&mut self.images, frame["images"].take(), |image| {
			image["id"].as_u64().unwrap()
		});
		frame["image_ids"] = json!(ids);
		frame["images"] = Value::Array(images);
	}
}

/// Every entry's key, and the entries `held` did not have as they are now.
fn changed<K: Clone + Eq + std::hash::Hash>(
	held: &mut FastMap<K, Value>,
	entries: Value,
	key_of: impl Fn(&Value) -> K,
) -> (Vec<K>, Vec<Value>) {
	let Value::Array(entries) = entries else {
		unreachable!("atoms and images always go out as arrays");
	};
	let mut keys = Vec::with_capacity(entries.len());
	let mut new = Vec::new();
	for entry in entries {
		let key = key_of(&entry);
		keys.push(key.clone());
		if held.get(&key) != Some(&entry) {
			held.insert(key, entry.clone());
			new.push(entry);
		}
	}
	(keys, new)
}
