//! Which obj and mob slots a tick has to read, from what the patched sites
//! wrote down (`install_atom_notes`), instead of reading every slot's change
//! counter. Linux only; Windows always reads every slot.

use inline_hook::Ring;
use replay_format::AtomKind;
use rustc_hash::FxHashMap;
use std::sync::atomic::{AtomicU32, Ordering};

/// The atom pointer at every counter bump.
pub static BUMPED: Ring = Ring::new();
/// The slot id at every new obj, and every new mob.
pub static CREATED_OBJS: Ring = Ring::new();
pub static CREATED_MOBS: Ring = Ring::new();

/// Ticks that read only the noted slots, and ticks that read every slot.
pub static HOOK_TICKS: AtomicU32 = AtomicU32::new(0);
pub static SWEEP_TICKS: AtomicU32 = AtomicU32::new(0);

/// `REPLAY_ATOM_SCAN`, read when a recording starts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
	/// Read the noted slots. The Linux default.
	Hooks,
	/// Read every slot every tick, and patch nothing. Windows always does this.
	Sweep,
	/// Read the noted slots, then compare every slot against what the recorder
	/// holds and panic on a difference, which stops the recording. Costs the
	/// sweep on top.
	Check,
}

impl Mode {
	pub fn from_env() -> Result<Self, String> {
		let value = std::env::var("REPLAY_ATOM_SCAN").unwrap_or_default();
		let mode = match value.as_str() {
			"" => {
				if cfg!(unix) {
					Self::Hooks
				} else {
					Self::Sweep
				}
			}
			"hooks" => Self::Hooks,
			"sweep" => Self::Sweep,
			"check" => Self::Check,
			other => {
				return Err(format!(
					"REPLAY_ATOM_SCAN={other:?} is not hooks, sweep or check"
				));
			}
		};
		if cfg!(windows) && mode != Self::Sweep {
			return Err(format!(
				"REPLAY_ATOM_SCAN={value} needs Linux: Windows has no atom notes"
			));
		}
		Ok(mode)
	}
}

/// One recording's place in the rings, and what it needs to turn a pointer
/// into a slot.
pub struct Notes {
	pub mode: Mode,
	/// BUMPED, CREATED_OBJS, CREATED_MOBS
	cursors: [u32; 3],
	/// The next tick reads every slot. Set at start, since nothing is known
	/// yet.
	sweep_next: bool,
	/// Which slot each pointer a `Slot` holds belongs to. The atom holds no
	/// copy of its own id, and BYOND reuses both ids and addresses.
	pub slot_of: FxHashMap<usize, (AtomKind, u32)>,
	/// The slots this tick reads, sorted, kept for their memory.
	pub objs: Vec<u32>,
	pub mobs: Vec<u32>,
}

impl Notes {
	pub fn new(mode: Mode) -> Self {
		Self {
			mode,
			// whatever the rings hold from before belongs to no recording
			cursors: [BUMPED.total(), CREATED_OBJS.total(), CREATED_MOBS.total()],
			sweep_next: true,
			slot_of: FxHashMap::default(),
			objs: Vec::new(),
			mobs: Vec::new(),
		}
	}

	/// Reads the rings and fills `objs` and `mobs`. False when this tick has to
	/// read every slot instead: the first tick, sweep mode, or a ring that got
	/// more notes than it holds. Reads every ring every tick, so one overflow
	/// costs one sweep and not every tick after it.
	pub fn collect(&mut self, freed_atoms: &[(AtomKind, u32)]) -> bool {
		let [bumped, objs_made, mobs_made] = &mut self.cursors;
		let bumped = BUMPED.since(bumped);
		let objs_made = CREATED_OBJS.since(objs_made);
		let mobs_made = CREATED_MOBS.since(mobs_made);
		let sweep = std::mem::take(&mut self.sweep_next) || self.mode == Mode::Sweep;
		let (Some(bumped), Some(objs_made), Some(mobs_made)) = (bumped, objs_made, mobs_made)
		else {
			SWEEP_TICKS.fetch_add(1, Ordering::Relaxed);
			return false;
		};
		if sweep {
			SWEEP_TICKS.fetch_add(1, Ordering::Relaxed);
			return false;
		}
		HOOK_TICKS.fetch_add(1, Ordering::Relaxed);
		let Self {
			slot_of,
			objs,
			mobs,
			..
		} = self;
		objs.clear();
		mobs.clear();
		objs.extend(objs_made);
		mobs.extend(mobs_made);
		// a freed slot gets read too: the free hook runs first, so BYOND may
		// still bail out, or fill the slot again before the tick
		for &(kind, slot) in freed_atoms {
			match kind {
				AtomKind::Obj => objs.push(slot),
				AtomKind::Mob => mobs.push(slot),
			}
		}
		let mut last_pointer = 0;
		for pointer in bumped {
			if pointer == last_pointer {
				continue;
			}
			last_pointer = pointer;
			if let Some(&(kind, slot)) = slot_of.get(&(pointer as usize)) {
				match kind {
					AtomKind::Obj => objs.push(slot),
					AtomKind::Mob => mobs.push(slot),
				}
			}
		}
		// slot order, so the records come out in the order a sweep writes them
		for list in [objs, mobs] {
			list.sort_unstable();
			list.dedup();
		}
		true
	}

	/// `slot` now holds `new` (null when empty) where it held `old`.
	pub fn moved(&mut self, kind: AtomKind, slot: u32, old: usize, new: usize) {
		if old != 0 && self.slot_of.get(&old) == Some(&(kind, slot)) {
			self.slot_of.remove(&old);
		}
		if new != 0 {
			self.slot_of.insert(new, (kind, slot));
		}
	}
}

/// Resets the tick counts for a new recording.
pub fn reset_counts() {
	HOOK_TICKS.store(0, Ordering::Relaxed);
	SWEEP_TICKS.store(0, Ordering::Relaxed);
}
