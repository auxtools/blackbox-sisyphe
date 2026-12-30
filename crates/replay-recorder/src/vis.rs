//! `vis_contents` lists. Every change to an obj's or mob's list moves its
//! change counter, so the atom scan already hands over the holders to read
//! again. Every change to a turf's list puts its cell in `map_changed_cells`,
//! which `send_maps` consumes right after the recorder's tick runs.

use crate::{memory::read, recording::Recording, symbols};
use byond_heap::raw_types::Value;
use replay_format::{AtomKind, Record, Ref};
use rustc_hash::FxHashMap;

/// obj/mob `vis_contents`, a `ValueVector*`
const ATOM_VIS_CONTENTS: usize = 80;
/// The same pointer in a turf's cell-tracking node
const NODE_VIS_CONTENTS: usize = 0x14;
const IMAGE_TAG: u8 = 0x0D;

/// The last VisContents written for each holder, non-empty lists only, and how
/// many of those lists name each image. The image pass keeps an image the file
/// holds for as long as that count is not 0.
#[derive(Default)]
pub struct Sent {
	lists: FxHashMap<Ref, Vec<Ref>>,
	images: FxHashMap<u32, u32>,
}

impl Sent {
	fn members(&self, holder: Ref) -> &[Ref] {
		self.lists.get(&holder).map_or(&[][..], Vec::as_slice)
	}

	fn set(&mut self, holder: Ref, members: Vec<Ref>) {
		self.remove(holder);
		if members.is_empty() {
			return;
		}
		for member in members.iter().filter(|member| member.tag == IMAGE_TAG) {
			*self.images.entry(member.id).or_default() += 1;
		}
		self.lists.insert(holder, members);
	}

	/// The file forgot this holder's list, as it does with an AtomGone.
	pub fn remove(&mut self, holder: Ref) {
		let Some(old) = self.lists.remove(&holder) else {
			return;
		};
		for member in old.iter().filter(|member| member.tag == IMAGE_TAG) {
			if let Some(count) = self.images.get_mut(&member.id) {
				*count -= 1;
				if *count == 0 {
					self.images.remove(&member.id);
				}
			}
		}
	}

	fn clear(&mut self) {
		self.lists.clear();
		self.images.clear();
	}

	/// Every image some list names.
	pub fn images(&self) -> impl Iterator<Item = u32> + '_ {
		self.images.keys().copied()
	}
}

/// Writes every holder whose list changed this tick. `reread` is every obj and
/// mob the scan read again. After a MapSize the cell numbers mean something
/// else, so the file forgets every list and this sends all of them again.
/// `out` is not the tick's own buffer: a list can name an image, and the Image
/// record has to come first, so the tick appends `out` after the image pass.
pub unsafe fn scan(
	recording: &mut Recording,
	reread: &[(Ref, usize)],
	resized: bool,
	out: &mut Vec<u8>,
) {
	let sent = &mut recording.vis_sent;
	if resized {
		sent.clear();
		for (kind, slots) in [
			(AtomKind::Obj, &recording.objs),
			(AtomKind::Mob, &recording.mobs),
		] {
			for (slot, seen) in slots
				.iter()
				.enumerate()
				.filter(|(_, seen)| seen.pointer != 0)
			{
				let holder = Ref::atom(kind, slot as u32);
				unsafe { diff(sent, holder, read(seen.pointer + ATOM_VIS_CONTENTS), out) };
			}
		}
		unsafe { every_turf(sent, out) };
		return;
	}
	for &(holder, atom) in reread {
		unsafe { diff(sent, holder, read(atom + ATOM_VIS_CONTENTS), out) };
	}
	let symbols = symbols::get();
	let entries: usize = unsafe { read(symbols.map_changed_cells) };
	let count: u32 = unsafe { read(symbols.map_changed_cells_count) };
	let (buckets, mask) = unsafe { buckets() };
	for entry in (0..count as usize).map(|i| entries + 8 * i) {
		// (u32 cell, u8 state); bit 0 is "changed since the last send"
		let state: u8 = unsafe { read(entry + 4) };
		if state & 1 == 0 {
			continue;
		}
		let cell: u32 = unsafe { read(entry) };
		let node = unsafe { turf_node_in(buckets, mask, cell) };
		let vector = if node == 0 {
			0
		} else {
			unsafe { read(node + NODE_VIS_CONTENTS) }
		};
		unsafe {
			diff(
				sent,
				Ref {
					tag: Ref::TURF,
					id: cell,
				},
				vector,
				out,
			)
		};
	}
}

/// The bucket array of cell-tracking nodes, and the mask BYOND's lookups use:
/// only its low 16 bits.
pub unsafe fn buckets() -> (usize, u32) {
	let symbols = symbols::get();
	unsafe {
		(
			read(symbols.cell_image_tracking_buckets),
			read::<u32>(symbols.cell_hash_bucket_mask) & 0xFFFF,
		)
	}
}

/// The cell's tracking node in `buckets`, or 0. BYOND's own lookup, minus its
/// per-cell flag check: a cell without the flag has no node in the chain
/// either.
pub unsafe fn turf_node_in(buckets: usize, mask: u32, cell: u32) -> usize {
	let mut node: usize = unsafe { read(buckets + 4 * (cell & mask) as usize) };
	while node != 0 && unsafe { read::<u32>(node) } != cell {
		node = unsafe { read(node + 4) };
	}
	node
}

/// Every cell that has a tracking node, with the node.
pub unsafe fn turf_nodes() -> Vec<(u32, usize)> {
	let (buckets, mask) = unsafe { buckets() };
	let mut nodes = Vec::new();
	for bucket in 0..=mask as usize {
		let mut node: usize = unsafe { read(buckets + 4 * bucket) };
		while node != 0 {
			nodes.push((unsafe { read(node) }, node));
			node = unsafe { read(node + 4) };
		}
	}
	nodes
}

unsafe fn every_turf(sent: &mut Sent, out: &mut Vec<u8>) {
	for (cell, node) in unsafe { turf_nodes() } {
		let holder = Ref {
			tag: Ref::TURF,
			id: cell,
		};
		unsafe { diff(sent, holder, read(node + NODE_VIS_CONTENTS), out) };
	}
}

/// Writes `holder`'s list when it is not what the file last said.
unsafe fn diff(sent: &mut Sent, holder: Ref, vector: usize, out: &mut Vec<u8>) {
	if unsafe { members_eq(vector, sent.members(holder)) } {
		return;
	}
	let members = unsafe { members(vector) };
	Record::encode_vis_contents(holder, &members, out);
	sent.set(holder, members);
}

/// Whether a `ValueVector` holds `expected`, without allocating.
pub unsafe fn members_eq(vector: usize, expected: &[Ref]) -> bool {
	if vector == 0 {
		return expected.is_empty();
	}
	let (data, count): (usize, u32) = unsafe { (read(vector), read(vector + 4)) };
	if count as usize != expected.len() {
		return false;
	}
	expected.iter().enumerate().all(|(i, want)| {
		let value: Value = unsafe { read(data + 8 * i) };
		value.tag as u8 == want.tag && value.data == want.id
	})
}

/// A `ValueVector`: the Value array at `+0`, its count at `+4`.
pub unsafe fn members(vector: usize) -> Vec<Ref> {
	if vector == 0 {
		return Vec::new();
	}
	let (data, count): (usize, u32) = unsafe { (read(vector), read(vector + 4)) };
	(0..count as usize)
		.map(|i| {
			let value: Value = unsafe { read(data + 8 * i) };
			// only the low byte of the tag dword is the tag
			Ref {
				tag: value.tag as u8,
				id: value.data,
			}
		})
		.collect()
}

#[cfg(test)]
mod tests {
	use super::*;

	fn obj(slot: u32) -> Ref {
		Ref::atom(AtomKind::Obj, slot)
	}

	fn image(id: u32) -> Ref {
		Ref { tag: IMAGE_TAG, id }
	}

	fn named(sent: &Sent) -> Vec<u32> {
		let mut ids: Vec<u32> = sent.images().collect();
		ids.sort_unstable();
		ids
	}

	#[test]
	fn an_image_stays_named_until_the_last_list_naming_it_goes() {
		let mut sent = Sent::default();
		sent.set(obj(1), vec![image(3), obj(9)]);
		sent.set(obj(2), vec![image(3), image(4)]);
		assert_eq!(named(&sent), [3, 4]);

		sent.set(obj(2), vec![image(5)]);
		assert_eq!(named(&sent), [3, 5]);

		sent.remove(obj(1));
		assert_eq!(named(&sent), [5]);

		sent.set(obj(2), vec![]);
		assert_eq!(named(&sent), Vec::<u32>::new());
	}
}
