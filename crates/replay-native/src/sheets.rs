//! Icons as the draw list and compose read them: which state an icon_state
//! shows, which cell a dir and frame show, and which frame a state is on at a
//! moment. From `vendor/seeker/web/renderer/sheets.mjs`, with the `frameAt` it
//! borrows from `core/view/anim.mjs` and the `dirIndex` from `icons.mjs`.

pub use crate::icons::IconSlot;
use crate::types::FastMap;
use dmi::icon::Icon;
use image::RgbaImage;
use std::sync::Arc;

/// One icon, decoded: its cell size, its states, and every state's pixels.
pub struct Sheet {
	pub width: u32,
	pub height: u32,
	pub states: Vec<SheetState>,
	by_name: FastMap<Box<str>, usize>,
	icon: Arc<Icon>,
}

pub struct SheetState {
	pub dirs: u8,
	pub frames: u32,
	/// Deciseconds a frame, one per frame; empty when the file gave none.
	pub delays: Vec<f32>,
	/// How many times it plays, 0 for forever.
	pub loop_count: u32,
	pub rewind: bool,
	/// A movement state, which only plays while its atom moves.
	pub movement: bool,
}

impl Sheet {
	pub fn new(icon: Arc<Icon>) -> Self {
		let mut by_name: FastMap<Box<str>, usize> = FastMap::default();
		// a name used twice (a movement state beside the still one) gives the
		// still one, else the first
		for (index, state) in icon.states.iter().enumerate() {
			let keep = match by_name.get(state.name.as_str()) {
				None => true,
				Some(&was) => icon.states[was].movement && !state.movement,
			};
			if keep {
				by_name.insert(state.name.as_str().into(), index);
			}
		}
		let states = icon
			.states
			.iter()
			.map(|state| SheetState {
				dirs: state.dirs,
				frames: state.frames,
				delays: state.delay.clone().unwrap_or_default(),
				loop_count: state.loop_flag.unwrap_or_default(),
				rewind: state.rewind,
				movement: state.movement,
			})
			.collect();
		Self {
			width: icon.width,
			height: icon.height,
			states,
			by_name,
			icon,
		}
	}

	pub fn state_name(&self, state: usize) -> &str {
		&self.icon.states[state].name
	}

	pub fn hotspot(&self, state: usize) -> Option<[u32; 2]> {
		self.icon.states[state].hotspot.as_ref().map(|h| [h.x, h.y])
	}

	/// A state's cells: frame-major, each frame's dirs in DMI order (S, N, E,
	/// W, SE, SW, NE, NW).
	pub fn cells(&self, state: usize) -> &[RgbaImage] {
		&self.icon.states[state].images
	}

	/// The state an icon_state shows: its own, else the default "" one.
	pub fn state_of(&self, name: &str) -> Option<usize> {
		self.by_name
			.get(name)
			.or_else(|| self.by_name.get(""))
			.copied()
	}

	/// A state by its exact name, as a flick looks its state up.
	pub fn state_named(&self, name: &str) -> Option<usize> {
		self.by_name.get(name).copied()
	}

	pub fn state_moving(&self, name: &str, moving: bool) -> Option<usize> {
		self.icon
			.states
			.iter()
			.position(|s| s.name == name && s.movement == moving)
	}

	pub fn bytes(&self) -> usize {
		icon_bytes(&self.icon)
	}

	pub fn save(&self, mut writer: impl std::io::Write) -> std::io::Result<()> {
		self.icon
			.save(&mut writer)
			.map(|_| ())
			.map_err(std::io::Error::other)
	}
}

pub fn icon_bytes(icon: &Icon) -> usize {
	icon.states
		.iter()
		.flat_map(|state| &state.images)
		.map(|cell| cell.as_raw().len())
		.sum()
}

/// Which of a state's dirs a DM dir shows. With 4 dirs a diagonal shows one
/// of its two cardinals: the one it was facing before, else east or west.
pub fn dir_slot(dirs: u8, dir: u8, prev: Option<u8>) -> usize {
	let index = |dir: u8| match dir {
		2 => Some(0),
		1 => Some(1),
		4 => Some(2),
		8 => Some(3),
		6 => Some(4),
		10 => Some(5),
		5 => Some(6),
		9 => Some(7),
		_ => None,
	};
	if dirs < 4 {
		return 0;
	}
	let dir = if index(dir).is_some() { dir } else { 2 };
	if dirs >= 8 || dir & (dir - 1) == 0 {
		return index(dir).unwrap_or(0);
	}
	let (ns, ew) = (dir & 3, dir & 12);
	index(if prev == Some(ns) { ns } else { ew }).unwrap_or(0)
}

/// The cell a dir and frame show, as an index into `cells`. No frame means
/// the start is not known: the first frame, or the last of one that plays a
/// set number of times.
pub fn cell_of(state: &SheetState, dir: u8, prev: Option<u8>, frame: Option<u32>) -> usize {
	let frames = state.frames.max(1);
	let frame = frame.map_or_else(|| rest_frame(state), |frame| frame % frames);
	frame as usize * usize::from(state.dirs.max(1)) + dir_slot(state.dirs, dir, prev)
}

fn rest_frame(state: &SheetState) -> u32 {
	if state.loop_count >= 1 && state.frames > 1 {
		state.frames - 1
	} else {
		0
	}
}

/// One pass of a state's frames as (frame, deciseconds); rewind plays them
/// back down again without repeating the ends. A delay missing or not above
/// 0 counts as 1.
fn pass(state: &SheetState) -> impl Iterator<Item = (u32, f64)> + Clone + '_ {
	let delay = move |k: u32| {
		state
			.delays
			.get(k as usize)
			.copied()
			.filter(|&d| d > 0.0)
			.map_or(1.0, f64::from)
	};
	let forward = (0..state.frames.max(1)).map(move |k| (k, delay(k)));
	let back = (1..state.frames.saturating_sub(1))
		.rev()
		.filter(move |_| state.rewind)
		.map(move |k| (k, delay(k)));
	forward.chain(back)
}

/// How long a state takes to play once, in ms: a flick lasts this long.
pub fn pass_ms(state: &SheetState) -> f64 {
	pass(state).map(|(_, d)| d).sum::<f64>() * 100.0
}

/// The frame a state shows `ms` after its animation started. It loops
/// forever (`loop_count` 0), or plays that many times and stays on its last
/// frame (frame 0 with rewind). `once` plays it once whatever it says, as a
/// flick does.
pub fn frame_at(state: &SheetState, ms: f64, once: bool) -> u32 {
	if state.frames < 2 {
		return 0;
	}
	let loops = if once { 1 } else { state.loop_count };
	let pass = pass(state);
	let total: f64 = pass.clone().map(|(_, d)| d).sum();
	// one that loops forever runs on a clock, which may be before its origin:
	// wrapped either way
	let mut e = if loops >= 1 { ms.max(0.0) } else { ms } / 100.0;
	// a hair short of a frame's end counts as its end: fractional delays leave
	// float error at the boundaries
	if loops >= 1 && e >= f64::from(loops) * total - 1e-9 {
		return if state.rewind { 0 } else { state.frames - 1 };
	}
	e = e.rem_euclid(total);
	for (frame, delay) in pass {
		if e < delay - 1e-9 {
			return frame;
		}
		e -= delay;
	}
	0
}

/// When an entry's icon animation started: a flick's or a state played a set
/// number of times from its atom (`t0`), one that loops forever from the
/// clock's origin.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Timing {
	pub t0: Option<f64>,
	pub clock0: Option<f64>,
	pub flick: bool,
}

/// The frame an entry shows at `now` (unix ms), or None when its start is not
/// known. `moving` is whether the atom is gliding right now.
pub fn entry_frame(state: &SheetState, timing: Timing, now: f64, moving: bool) -> Option<u32> {
	if state.frames < 2 {
		return None;
	}
	// DreamSeeker parks a movement state on its first frame until the atom
	// actually moves
	if state.movement && !moving {
		return Some(0);
	}
	let start = if timing.flick || state.loop_count >= 1 {
		timing.t0
	} else {
		timing.clock0
	};
	Some(frame_at(state, now - start?, timing.flick))
}

#[cfg(test)]
mod tests {
	use super::*;

	fn state(frames: u32, delays: &[f32], loop_count: u32, rewind: bool) -> SheetState {
		SheetState {
			dirs: 1,
			frames,
			delays: delays.to_vec(),
			loop_count,
			rewind,
			movement: false,
		}
	}

	const LOOPING: Timing = Timing {
		t0: Some(10_000.0),
		clock0: Some(0.0),
		flick: false,
	};

	#[test]
	fn a_state_that_loops_forever_runs_on_the_clock_not_the_atom() {
		let st = state(3, &[1.0, 2.0, 1.0], 0, false);
		// 400 ms a pass: 0..100 frame 0, 100..300 frame 1, 300..400 frame 2
		assert_eq!(entry_frame(&st, LOOPING, 50.0, false), Some(0));
		assert_eq!(entry_frame(&st, LOOPING, 250.0, false), Some(1));
		assert_eq!(entry_frame(&st, LOOPING, 4_350.0, false), Some(2));
		// before the clock's origin it still wraps
		assert_eq!(entry_frame(&st, LOOPING, -50.0, false), Some(2));
	}

	#[test]
	fn a_movement_state_sits_on_frame_0_until_the_atom_moves() {
		let st = SheetState {
			movement: true,
			..state(4, &[], 0, false)
		};
		for now in [50.0, 150.0, 250.0, 350.0] {
			assert_eq!(entry_frame(&st, LOOPING, now, false), Some(0));
		}
		assert_eq!(entry_frame(&st, LOOPING, 250.0, true), Some(2));
	}

	#[test]
	fn rewind_plays_back_down_without_repeating_the_ends() {
		let st = state(4, &[], 0, true);
		let frames: Vec<u32> = (0..7)
			.map(|k| frame_at(&st, f64::from(k) * 100.0 + 50.0, false))
			.collect();
		assert_eq!(frames, [0, 1, 2, 3, 2, 1, 0]);
	}

	#[test]
	fn a_state_played_twice_counts_from_the_atom_and_stays_on_its_last_frame() {
		let st = state(3, &[], 2, false);
		let at = |ms| entry_frame(&st, LOOPING, 10_000.0 + ms, false);
		assert_eq!(at(150.0), Some(1));
		assert_eq!(at(450.0), Some(1));
		assert_eq!(at(650.0), Some(2));
		assert_eq!(at(5_000.0), Some(2));
		let rewound = state(3, &[], 1, true);
		assert_eq!(entry_frame(&rewound, LOOPING, 15_000.0, false), Some(0));
	}

	#[test]
	fn a_flick_plays_once_from_its_own_start_even_on_a_looping_state() {
		let st = state(2, &[], 0, false);
		let flick = Timing {
			t0: Some(1_000.0),
			clock0: Some(0.0),
			flick: true,
		};
		assert_eq!(entry_frame(&st, flick, 1_150.0, false), Some(1));
		assert_eq!(entry_frame(&st, flick, 9_000.0, false), Some(1));
		let unknown = Timing { t0: None, ..flick };
		assert_eq!(entry_frame(&st, unknown, 1_150.0, false), None);
	}

	#[test]
	fn a_diagonal_on_four_dirs_keeps_the_cardinal_it_faced() {
		// northeast after facing north shows north, else east
		assert_eq!(dir_slot(4, 5, Some(1)), 1);
		assert_eq!(dir_slot(4, 5, Some(2)), 2);
		assert_eq!(dir_slot(8, 5, None), 6);
		assert_eq!(dir_slot(1, 4, None), 0);
	}
}
