//! An obj's or mob's `particles`. The server keeps no settings of its own for
//! a set: it reads the `/particles` datum's vars each time it sends one, in
//! `particles_write`. The recorder calls that same function into a message of
//! its own and stores the bytes a client would get.
//!
//! Setting `particles`, or any var of the datum it holds, moves the atom's
//! change counter, so the atom scan already hands over the atoms to look at.

use crate::{appearance::Written, clients, memory::read, resource, symbols};
use replay_format::{NONE, Record, Ref, particle_icons};
use rustc_hash::FxHashMap;

/// obj/mob `particles`: the `/particles` datum's id, `NONE` for none
const ATOM_PARTICLES: usize = 112;

/// Message fields, as BYOND's message constructor sets them.
const MESSAGE_SIZE: usize = 0x42C;
const WRITE_AT: usize = 4;
const CAPACITY: usize = 8;
const DATA: usize = 0x0C;
const INLINE_DATA: usize = 0x18;
const HEADER_ROOM: usize = 0x420;

#[repr(C, align(4))]
struct Message([u8; MESSAGE_SIZE]);

pub struct Sent {
	// debt: a set over 1 KiB makes BYOND move the message's data to a heap
	// block that only its own message release frees, and this never calls it,
	// so one block per recording leaks. Find the release (Linux 0x47F470,
	// Windows 0x2B7940 on 516.1687) if recordings start and stop often in one
	// process
	message: Box<Message>,
	/// The last set written for each atom: its datum and bytes.
	sent: FxHashMap<Ref, (u32, Vec<u8>)>,
}

impl Default for Sent {
	fn default() -> Self {
		let mut message = Box::new(Message([0; MESSAGE_SIZE]));
		let at = message.0.as_ptr() as usize;
		message.0[CAPACITY..CAPACITY + 4].copy_from_slice(&0x400u32.to_le_bytes());
		message.0[DATA..DATA + 4].copy_from_slice(&((at + INLINE_DATA) as u32).to_le_bytes());
		message.0[HEADER_ROOM..HEADER_ROOM + 4].copy_from_slice(&4u32.to_le_bytes());
		Self {
			message,
			sent: FxHashMap::default(),
		}
	}
}

/// Writes the particles of every atom read again this tick that differ from
/// what the file last said.
pub unsafe fn scan(
	sent: &mut Sent,
	written: &mut Written,
	reread: &[(Ref, usize)],
	freed: &clients::Freed,
	out: &mut Vec<u8>,
) {
	let Sent { message, sent } = sent;
	// the file forgot these with their AtomGone
	if freed.has_atoms() && !sent.is_empty() {
		sent.retain(|atom, _| !freed.atom_freed(*atom));
	}
	for &(owner, atom) in reread {
		let set: u32 = unsafe { read(atom + ATOM_PARTICLES) };
		if set == NONE {
			if sent.remove(&owner).is_some() {
				Record::encode_particles(owner, NONE, &[], out);
			}
			continue;
		}
		let bytes = unsafe { write_slice(message, set) };
		if sent
			.get(&owner)
			.is_some_and(|(old_set, old_bytes)| *old_set == set && old_bytes.as_slice() == bytes)
		{
			continue;
		}
		for icon in particle_icons(bytes) {
			unsafe { resource::ensure(icon, written, out) };
		}
		Record::encode_particles(owner, set, bytes, out);
		let owned = bytes.to_vec();
		sent.insert(owner, (set, owned));
	}
}

/// The set's bytes as a client gets them, after the datum id BYOND writes
/// first. Borrows from `message` until the next call.
unsafe fn write_slice(message: &mut Message, set: u32) -> &[u8] {
	let message = message.0.as_mut_ptr();
	// a malformed value makes BYOND raise a runtime error, which throws
	// only while a proc runs; only ticks between procs (`send_maps`) get
	// here (scan::tick), so it prints the error and carries on
	unsafe {
		let symbols = symbols::get();
		message.add(WRITE_AT).cast::<u32>().write(0);
		// any build at least 1561 makes particles_write send every var
		(symbols.particles_write)(set, message, symbols.build);
		let len: u32 = read(message as usize + WRITE_AT);
		let data: usize = read(message as usize + DATA);
		std::slice::from_raw_parts(data as *const u8, len as usize)
			.get(4..)
			.unwrap_or_default()
	}
}
