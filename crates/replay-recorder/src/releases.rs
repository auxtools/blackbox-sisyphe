//! Where the C++ hooks report ids BYOND just freed. They only queue: the
//! tables are half updated while BYOND is inside the free, so nothing here
//! reads them.

use crate::{
	appearance::Written,
	clients::Freed,
	recording::{EVENTS, Events, GAME_THREAD, OFF_THREAD, OFF_THREAD_COUNT, RECORDING},
};
use replay_format::{AtomKind, Record, ReleaseKind};
use std::sync::atomic::Ordering;

// Must match the KIND_ constants in hooks.cpp.
const KIND_APPEARANCE: u8 = 0;
const KIND_STRING: u8 = 1;
const KIND_OBJ: u8 = 2;
const KIND_MOB: u8 = 3;

#[unsafe(no_mangle)]
pub extern "C" fn replay_recorder_note_free(kind: u8, id: u32, thread_id: u32) {
	if !RECORDING.load(Ordering::Acquire) {
		return;
	}
	if thread_id != GAME_THREAD.load(Ordering::Relaxed) {
		OFF_THREAD_COUNT.fetch_add(1, Ordering::Relaxed);
		OFF_THREAD.lock().unwrap().push((kind, id));
		return;
	}
	queue(&mut EVENTS.0.borrow_mut(), kind, id);
}

/// Writes a Release for each queued id the file defined and clears its mark,
/// so the next thing that shows the id writes it again. Chats call this too,
/// ahead of their pictures: a freed id can be handed out again before the tick.
pub fn write(
	queued: &mut Vec<(ReleaseKind, u32)>,
	written: &mut Written,
	freed: &mut Freed,
	out: &mut Vec<u8>,
) {
	for (kind, id) in queued.drain(..) {
		let was_written = match kind {
			ReleaseKind::Appearance => written.appearances.remove(id),
			ReleaseKind::String => written.strings.remove(id),
		};
		if was_written {
			Record::Release { kind, id }.encode(out);
			if kind == ReleaseKind::Appearance {
				freed.free_appearance(id);
			}
		}
	}
}

pub fn queue(events: &mut Events, kind: u8, id: u32) {
	match kind {
		KIND_APPEARANCE => events.releases.push((ReleaseKind::Appearance, id)),
		KIND_STRING => events.releases.push((ReleaseKind::String, id)),
		KIND_OBJ => events.freed_atoms.push((AtomKind::Obj, id)),
		KIND_MOB => events.freed_atoms.push((AtomKind::Mob, id)),
		other => unreachable!("hooks.cpp only sends kinds 0..=3, got {other}"),
	}
}
