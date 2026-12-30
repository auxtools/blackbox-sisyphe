//! Every area's look, read each tick. Weather and some games' base lighting are
//! overlays on an area, drawn on every cell in it.
//!
//! debt: this reads every slot of the area table every tick, one pointer chase
//! each. A station round has a few thousand areas, which has not been timed.
//! If it shows up in the Turfs zone, hook the function both runtime writers of
//! an area's look call (W 0x184600 / L 0x2CC4C0 on 516.1687) and read only
//! the areas it names, plus an area's look when a TurfArea first names it.

use crate::{appearance, memory::read, recording::Recording, scan::prefetch};
use byond_heap::globals;
use replay_format::{NONE, Record};

const PREFETCH_AHEAD: u32 = 8;

pub unsafe fn scan(recording: &mut Recording, out: &mut Vec<u8>) {
	let table: usize = unsafe { read(globals::area_table_ptr() as usize) };
	let count: u32 = unsafe { read(globals::area_table_count() as usize) };
	// the table only grows; a slot nobody has used yet starts as an area
	// that is gone, so the first tick writes only live ones
	if recording.areas.len() < count as usize {
		recording.areas.resize(count as usize, NONE);
	}
	for area in 0..count {
		if area + PREFETCH_AHEAD < count {
			let ahead: usize = unsafe { read(table + 4 * (area + PREFETCH_AHEAD) as usize) };
			if ahead != 0 {
				prefetch(ahead + 4);
			}
		}
		// the table grows in chunks and a deleted area leaves its slot null, so
		// null slots sit below the count
		let pointer: usize = unsafe { read(table + 4 * area as usize) };
		let id = if pointer == 0 {
			NONE
		} else {
			unsafe { read(pointer + 4) }
		};
		// same as a turf: the id may have been freed and handed to a new look
		// since the file last named it
		let still_known = id == NONE || recording.written.appearances.contains(id);
		let seen = &mut recording.areas[area as usize];
		if *seen == id && still_known {
			continue;
		}
		*seen = id;
		unsafe { appearance::ensure(id, &mut recording.written, out) };
		Record::AreaAppearance {
			area,
			appearance: id,
		}
		.encode(out);
	}
}
