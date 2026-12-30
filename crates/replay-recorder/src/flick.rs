//! `flick()` leaves nothing on the atom to scan. BYOND builds the whole
//! type-108 message in `broadcast_message` and sends it to every client, so the
//! hook in hooks.cpp lets the build run and this copies the flick out of that
//! message before the next send reuses the buffer.

use crate::{
	appearance::Written,
	clients,
	memory::read,
	recording::{BAD_FLICKS, EVENTS, GAME_THREAD, RECORDING},
	resource, symbols,
};
use replay_format::{AtomKind, Flick, NONE, Record, Ref};
use std::sync::atomic::Ordering;

const FLICK_MESSAGE: u16 = 108;
/// The message's kind for an image, which is BYOND's Value tag for one too.
const IMAGE_TAG: u8 = 0x0D;

#[unsafe(no_mangle)]
pub extern "C" fn replay_recorder_note_flick(thread_id: u32) {
	if !RECORDING.load(Ordering::Acquire) {
		return;
	}
	// flick() is a DM instruction and DM only runs on the game thread, so this
	// never fires; EVENTS just must not be touched from anywhere else
	if thread_id != GAME_THREAD.load(Ordering::Relaxed) {
		return;
	}
	let message = symbols::get().broadcast_message;
	let (kind, len, data): (u16, u32, usize) =
		unsafe { (read(message), read(message + 4), read(message + 0x0C)) };
	let bytes = unsafe { std::slice::from_raw_parts(data as *const u8, len as usize) };
	match (kind == FLICK_MESSAGE).then(|| decode(bytes)) {
		Some(Ok(Some(flick))) => {
			let mut events = EVENTS.0.borrow_mut();
			let frees_before = events.freed_atoms.len();
			events.flicks.push((flick, frees_before));
		}
		// an area, which the file does not record
		Some(Ok(None)) => {}
		Some(Err(())) | None => {
			BAD_FLICKS.fetch_add(1, Ordering::Relaxed);
		}
	}
}

/// The type-108 body as `flick_build_message` writes it: `u8` mode, then the
/// icon_state text (NUL-terminated) for mode 0, an icon `u32` for mode 1, both
/// for mode 2. Then `u8` target kind and `u32` id. Mode 0 adds the target's
/// current icon as a `u32`, and an obj or mob may end with a `u16`.
fn decode(bytes: &[u8]) -> Result<Option<Flick>, ()> {
	let mut input = bytes;
	let mode = take::<1>(&mut input)?[0];
	let text = |input: &mut &[u8]| -> Result<Vec<u8>, ()> {
		let end = input.iter().position(|&b| b == 0).ok_or(())?;
		let text = input[..end].to_vec();
		*input = &input[end + 1..];
		Ok(text)
	};
	let u32_of = |input: &mut &[u8]| take::<4>(input).map(u32::from_le_bytes);
	let (icon_state, mut icon) = match mode {
		0 => (text(&mut input)?, NONE),
		1 => (Vec::new(), u32_of(&mut input)?),
		2 => (text(&mut input)?, u32_of(&mut input)?),
		_ => return Err(()),
	};
	let kind = take::<1>(&mut input)?[0];
	let id = u32_of(&mut input)?;
	if mode == 0 && input.len() >= 4 {
		icon = u32_of(&mut input)?;
	}
	let target = match kind {
		0 => Ref::atom(AtomKind::Mob, id),
		2 => Ref::atom(AtomKind::Obj, id),
		1 => Ref { tag: Ref::TURF, id },
		IMAGE_TAG => Ref { tag: IMAGE_TAG, id },
		4 => return Ok(None),
		_ => return Err(()),
	};
	// what is left is the obj or mob's optional u16, or nothing
	let tail_ok = match kind {
		0 | 2 => input.is_empty() || input.len() == 2,
		_ => input.is_empty(),
	};
	if !tail_ok {
		return Err(());
	}
	Ok(Some(Flick {
		target,
		icon_state,
		icon,
	}))
}

fn take<const N: usize>(input: &mut &[u8]) -> Result<[u8; N], ()> {
	let (taken, rest) = input.split_first_chunk::<N>().ok_or(())?;
	*input = rest;
	Ok(*taken)
}

/// Writes the tick's flicks, minus any whose obj or mob was freed after the
/// flick: the AtomGone for it is already in the tick, and a Flick after it
/// would land on nothing, or on whatever got the slot next. Minus one on an
/// image the file does not hold either, since no list names it.
pub fn encode(
	flicks: &mut Vec<(Flick, usize)>,
	freed: &[(AtomKind, u32)],
	images: &clients::Sent,
	written: &mut Written,
	out: &mut Vec<u8>,
) {
	for (flick, frees_before) in flicks.drain(..) {
		let freed_after = flick
			.target
			.atom_kind()
			.is_some_and(|kind| freed[frees_before..].contains(&(kind, flick.target.id)));
		let unheld_image = flick.target.tag == IMAGE_TAG && !images.holds(flick.target.id);
		if freed_after || unheld_image {
			continue;
		}
		// one that could not be read is written anyway and retried later;
		// replay-dump flags it meanwhile
		unsafe { resource::ensure(flick.icon, written, out) };
		Record::Flick(flick).encode(out);
	}
}
