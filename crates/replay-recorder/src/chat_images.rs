//! The pictures in a chat message, worked out when the message goes out.
//! `ma2html`'s screen object is gone seconds later and an obj's slot gets
//! reused, so the map at playback time cannot say what `\ref[thing]` showed.

use crate::{
	appearance::{self, Written},
	memory::read,
	recording::GameThreadOnly,
	resource,
};
use byond_heap::globals;
use replay_format::{AtomKind, ChatImage, ChatPicture, NONE, chat_images::img_srcs};
use rustc_hash::FxHashMap;
use std::cell::RefCell;

/// BYOND's Value tag for a resource, the top byte of `\ref[icon]`.
const RESOURCE_TAG: u32 = 0x0C;

/// The resource behind each asset URL the game registered (`icon2html`'s
/// `asset.<hash>.png`). Kept while nothing records too, since most assets are
/// registered before a round's recording starts.
pub static ASSETS: GameThreadOnly<RefCell<FxHashMap<Vec<u8>, u32>>> = GameThreadOnly(RefCell::new(
	FxHashMap::with_hasher(rustc_hash::FxBuildHasher),
));

/// Every img in `html` whose picture could be written to `out`, and so is
/// in the file before the Chat record that names it.
pub unsafe fn resolve(html: &[u8], written: &mut Written, out: &mut Vec<u8>) -> Vec<ChatImage> {
	let assets = ASSETS.0.borrow();
	img_srcs(html)
		.filter_map(|found| {
			let picture = match found.value {
				Some(value) if value >> 24 == RESOURCE_TAG => ChatPicture::Icon {
					resource: value & 0x00FF_FFFF,
					state: found.state,
					dir: found.dir,
					frame: found.frame,
				},
				Some(value) => {
					let kind = match value >> 24 {
						2 => AtomKind::Obj,
						3 => AtomKind::Mob,
						// a turf, image or bare appearance: not something the
						// game sends in chat
						_ => return None,
					};
					ChatPicture::Appearance(unsafe { atom_appearance(kind, value & 0x00FF_FFFF) }?)
				}
				None => ChatPicture::Icon {
					resource: *assets.get(found.src)?,
					state: Vec::new(),
					dir: 0,
					frame: 0,
				},
			};
			let in_file = match &picture {
				ChatPicture::Icon { resource, .. } => unsafe {
					resource::ensure(*resource, written, out)
				},
				ChatPicture::Appearance(id) => {
					unsafe { appearance::ensure(*id, written, out) };
					written.appearances.contains(*id)
				}
			};
			in_file.then(|| ChatImage {
				src: found.src.to_vec(),
				picture,
			})
		})
		.collect()
}

/// The appearance an obj or mob shows, or None for an empty slot.
unsafe fn atom_appearance(kind: AtomKind, slot: u32) -> Option<u32> {
	let (table, count) = match kind {
		AtomKind::Obj => (globals::atom_a_table_ptr(), globals::atom_a_table_count()),
		AtomKind::Mob => (globals::atom_b_table_ptr(), globals::atom_b_table_count()),
	};
	let (table, count) = unsafe { (*table, *count as usize) };
	if slot as usize >= count {
		return None;
	}
	let atom = unsafe { *table.add(slot as usize) } as usize;
	if atom == 0 {
		return None;
	}
	// the field scan.rs's read_atom reads
	let id: u32 = unsafe { read(atom + 100) };
	(id != NONE).then_some(id)
}
