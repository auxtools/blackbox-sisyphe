//! `animate()` chains. Every `animate()` call ends in `animate_add_step`, which
//! the hook in hooks.cpp reports, but finite chains also end without one:
//! BYOND's expiry sweep clears a finished chain 3.5 ds after its `chain_end`,
//! and on Linux both the sweep and atom deletion go through
//! `animation_chain_clear` instead of `animate_add_step`. Loop-forever chains
//! have `chain_end` -1 and are never swept, so only finite chains are tracked
//! by expiry time, and only checked once `world_time` is within 0.5 ds of the
//! sweep. Layout: reference/structs/animation_node.md, the same on both
//! platforms.

use crate::{
	appearance::{self, Written},
	clients,
	memory::read,
	recording::{BAD_ANIMATE_TARGETS, EVENTS, GAME_THREAD, RECORDING},
	vis,
};
use byond_heap::globals;
use replay_format::{AnimationStep, AtomKind, Record, Ref};
use rustc_hash::FxHashMap;
use std::{cmp::Ordering as CmpOrdering, collections::BinaryHeap, sync::atomic::Ordering};

const NULL_TAG: u8 = 0;
const IMAGE_TAG: u8 = 0x0D;
const AREA_TAG: u8 = 4;
const CLIENT_TAG: u8 = 5;

/// Chain heads: obj and mob `+44`, image `+32`, a turf's cell node `+0x28`.
const ATOM_CHAIN: usize = 44;
const IMAGE_CHAIN: usize = 32;
const NODE_CHAIN: usize = 0x28;
/// Head node's `chain_end` (`f32`), `-1.0` for loop-forever chains.
const CHAIN_END: usize = 36;
/// BYOND sweeps when `world_time - 3.5 >= chain_end`; start watching 0.5 ds
/// early so float rounding never misses the tick it disappears.
const EXPIRY_LEAD_DS: f32 = 3.0;

/// Node flags (reference/structs/animation_node.md).
const PARALLEL: u32 = 0x4;
const SLICE: u32 = 0x8;
const REPLACES: u32 = 0x4000_0000;
const SEND_BIT: u32 = 0x8000_0000;

struct Entry {
	steps: Vec<AnimationStep>,
	chain_end: f32,
}

#[derive(Clone, Copy)]
struct Expiring {
	chain_end: f32,
	target: Ref,
}

impl PartialEq for Expiring {
	fn eq(&self, other: &Self) -> bool {
		self.chain_end.to_bits() == other.chain_end.to_bits() && self.target == other.target
	}
}

impl Eq for Expiring {}

impl PartialOrd for Expiring {
	fn partial_cmp(&self, other: &Self) -> Option<CmpOrdering> {
		Some(self.cmp(other))
	}
}

impl Ord for Expiring {
	fn cmp(&self, other: &Self) -> CmpOrdering {
		// reversed so BinaryHeap pops the earliest chain_end first
		other
			.chain_end
			.total_cmp(&self.chain_end)
			.then_with(|| other.target.cmp(&self.target))
	}
}

/// Active animation chains in the file, plus the min-heap of finite chains
/// waiting for BYOND's expiry sweep.
#[derive(Default)]
pub struct Sent {
	chains: FxHashMap<Ref, Entry>,
	expiring: BinaryHeap<Expiring>,
	/// Chains whose `chain_end` already crossed `world_time - EXPIRY_LEAD_DS`
	/// and are checked each tick until BYOND sweeps them or DM replaces them.
	due: Vec<Ref>,
	/// Targets inspected on one tick, kept for its allocation.
	targets: Vec<Ref>,
}

#[unsafe(no_mangle)]
pub extern "C" fn replay_recorder_note_animate(tag: u32, id: u32, thread_id: u32) {
	if !RECORDING.load(Ordering::Acquire) {
		return;
	}
	// animate() is DM and DM only runs on the game thread
	if thread_id != GAME_THREAD.load(Ordering::Relaxed) {
		return;
	}
	let target = Ref { tag: tag as u8, id };
	match target.tag {
		Ref::TURF | 2 | 3 | IMAGE_TAG => EVENTS.0.borrow_mut().animated.push(target),
		// areas and clients are not in the file; a null comes once in the
		// probe, from a caller not tracked down, and has no chain to read
		NULL_TAG | AREA_TAG | CLIENT_TAG => {}
		_ => {
			BAD_ANIMATE_TARGETS.fetch_add(1, Ordering::Relaxed);
		}
	}
}

/// Writes every chain that changed or expired this tick. `reread` is every obj
/// and mob the scan read again, which on the first tick is all of them.
/// `resized` means the cell numbers changed, which the first tick also counts
/// as. Runs after clients::scan, so the images the file holds are this tick's.
/// An image nobody lists is not in the file, so an `animate()` on it is
/// dropped.
#[allow(clippy::too_many_arguments)]
pub unsafe fn scan(
	sent: &mut Sent,
	written: &mut Written,
	animated: &mut Vec<Ref>,
	reread: &[(Ref, usize)],
	changed_cells: &[u32],
	freed: &clients::Freed,
	images: &clients::Sent,
	world_time: f32,
	resized: bool,
	out: &mut Vec<u8>,
) {
	let tables = unsafe { Tables::load() };
	let extra_turfs = if resized {
		unsafe { vis::turf_nodes() }
	} else {
		Vec::new()
	};
	let mut reread_targets = Vec::new();
	for &(target, atom) in reread {
		if unsafe { read::<usize>(atom + ATOM_CHAIN) } != 0 || sent.chains.contains_key(&target) {
			reread_targets.push(target);
		}
	}
	scan_with(
		sent,
		animated,
		&reread_targets,
		changed_cells,
		&extra_turfs,
		freed.atoms(),
		images.gone(),
		images.rewritten(),
		|id| images.holds(id),
		world_time,
		resized,
		|target, old, out| {
			let node = unsafe { tables.head(target) };
			if let Some(old) = old
				&& unsafe { chain_is(node, &old.steps) }
			{
				let chain_end = if node == 0 {
					-1.0
				} else {
					unsafe { read(node + CHAIN_END) }
				};
				return ChainCheck::Unchanged(chain_end);
			}
			if node == 0 && old.is_none() {
				return ChainCheck::Unchanged(-1.0);
			}
			let mut steps = Vec::new();
			unsafe { chain(node, &mut steps) };
			let chain_end = if node == 0 {
				-1.0
			} else {
				unsafe { read(node + CHAIN_END) }
			};
			for id in steps.iter().flat_map(AnimationStep::appearances) {
				unsafe { appearance::ensure(id, written, out) };
			}
			ChainCheck::Changed(steps, chain_end)
		},
		out,
	);
}

enum ChainCheck {
	Unchanged(f32),
	Changed(Vec<AnimationStep>, f32),
}

#[allow(clippy::too_many_arguments)]
fn scan_with(
	sent: &mut Sent,
	animated: &mut Vec<Ref>,
	reread_targets: &[Ref],
	changed_cells: &[u32],
	resized_turfs: &[(u32, usize)],
	freed_atoms: &[Ref],
	gone_images: &[u32],
	rewritten_images: &[u32],
	holds_image: impl Fn(u32) -> bool,
	world_time: f32,
	resized: bool,
	mut check: impl FnMut(Ref, Option<&Entry>, &mut Vec<u8>) -> ChainCheck,
	out: &mut Vec<u8>,
) {
	// the file forgot these with their AtomGone, ImageGone or MapSize
	if !sent.chains.is_empty() {
		for &atom in freed_atoms {
			sent.chains.remove(&atom);
		}
		for &id in gone_images {
			sent.chains.remove(&Ref { tag: IMAGE_TAG, id });
		}
		if resized {
			sent.chains.retain(|target, _| target.tag != Ref::TURF);
		}
	}

	let due_cutoff = world_time - EXPIRY_LEAD_DS;
	while let Some(&top) = sent.expiring.peek() {
		if top.chain_end > due_cutoff {
			break;
		}
		sent.expiring.pop();
		if sent
			.chains
			.get(&top.target)
			.is_some_and(|entry| entry.chain_end.to_bits() == top.chain_end.to_bits())
		{
			sent.due.push(top.target);
		}
	}
	if !sent.due.is_empty() {
		sent.due.retain(|target| {
			sent.chains.get(target).is_some_and(|entry| {
				is_finite_end(entry.chain_end) && entry.chain_end <= due_cutoff
			})
		});
		sent.due.sort_unstable();
		sent.due.dedup();
	}

	sent.targets.clear();
	sent.targets.extend_from_slice(&sent.due);
	sent.targets.extend(
		animated
			.drain(..)
			.filter(|target| target.tag != IMAGE_TAG || holds_image(target.id)),
	);
	sent.targets.extend_from_slice(reread_targets);
	for &cell in changed_cells {
		let turf = Ref {
			tag: Ref::TURF,
			id: cell,
		};
		if sent.chains.contains_key(&turf) {
			sent.targets.push(turf);
		}
	}
	sent.targets.extend(
		rewritten_images
			.iter()
			.map(|&id| Ref { tag: IMAGE_TAG, id }),
	);
	if resized {
		sent.targets
			.extend(resized_turfs.iter().map(|&(cell, _)| Ref {
				tag: Ref::TURF,
				id: cell,
			}));
	}
	if sent.targets.is_empty() {
		return;
	}
	// sorted, so the records come out in one order whatever found the target
	sent.targets.sort_unstable();
	sent.targets.dedup();

	let targets = std::mem::take(&mut sent.targets);
	for &target in &targets {
		let result = check(target, sent.chains.get(&target), out);
		match result {
			ChainCheck::Unchanged(chain_end) => {
				if let Some(entry) = sent.chains.get_mut(&target)
					&& entry.chain_end.to_bits() != chain_end.to_bits()
				{
					entry.chain_end = chain_end;
					if is_finite_end(chain_end) {
						sent.expiring.push(Expiring { chain_end, target });
					}
				}
			}
			ChainCheck::Changed(steps, chain_end) => {
				Record::encode_animation(target, &steps, out);
				if steps.is_empty() {
					sent.chains.remove(&target);
				} else {
					sent.chains.insert(target, Entry { steps, chain_end });
					if is_finite_end(chain_end) {
						if chain_end <= due_cutoff {
							sent.due.push(target);
						} else {
							sent.expiring.push(Expiring { chain_end, target });
						}
					}
				}
			}
		}
	}
	sent.targets = targets;
	if !sent.due.is_empty() {
		sent.due.retain(|target| {
			sent.chains.get(target).is_some_and(|entry| {
				is_finite_end(entry.chain_end) && entry.chain_end <= due_cutoff
			})
		});
	}
}

fn is_finite_end(chain_end: f32) -> bool {
	chain_end.is_finite() && chain_end >= 0.0
}

struct Tables {
	objs: *const *const u8,
	obj_count: u32,
	mobs: *const *const u8,
	mob_count: u32,
	images: *const *const u8,
	image_count: u32,
	turf_buckets: usize,
	turf_mask: u32,
}

impl Tables {
	unsafe fn load() -> Self {
		let (turf_buckets, turf_mask) = unsafe { vis::buckets() };
		unsafe {
			Self {
				objs: *globals::atom_a_table_ptr(),
				obj_count: *globals::atom_a_table_count(),
				mobs: *globals::atom_b_table_ptr(),
				mob_count: *globals::atom_b_table_count(),
				images: *globals::image_table_ptr(),
				image_count: *globals::image_table_count(),
				turf_buckets,
				turf_mask,
			}
		}
	}

	/// The first node of the target's chain, or 0 when it has none or is gone.
	unsafe fn head(&self, target: Ref) -> usize {
		let slot = match target.tag {
			Ref::TURF => {
				// BYOND frees an emptied node, so it is looked up fresh every
				// time
				let node =
					unsafe { vis::turf_node_in(self.turf_buckets, self.turf_mask, target.id) };
				if node == 0 {
					return 0;
				}
				node + NODE_CHAIN
			}
			IMAGE_TAG => match unsafe { table_entry(self.images, self.image_count, target.id) } {
				0 => return 0,
				image => image + IMAGE_CHAIN,
			},
			_ => {
				let (table, count) = match target.atom_kind() {
					Some(AtomKind::Obj) => (self.objs, self.obj_count),
					Some(AtomKind::Mob) => (self.mobs, self.mob_count),
					None => unreachable!("only turfs, objs, mobs and images are read"),
				};
				match unsafe { table_entry(table, count, target.id) } {
					0 => return 0,
					atom => atom + ATOM_CHAIN,
				}
			}
		};
		unsafe { read(slot) }
	}
}

unsafe fn table_entry(table: *const *const u8, count: u32, id: u32) -> usize {
	if id >= count {
		return 0;
	}
	unsafe { *table.add(id as usize) as usize }
}

/// Whether the chain at `node` is exactly `steps`, stopping at the first
/// difference. Most chains the tick looks at are unchanged, so this is the
/// read that runs for nearly all of them.
unsafe fn chain_is(mut node: usize, steps: &[AnimationStep]) -> bool {
	for (index, step) in steps.iter().enumerate() {
		let head = index == 0 || steps[index - 1].flags & SLICE != 0;
		if node == 0 || unsafe { read_step(node, head) } != *step {
			return false;
		}
		node = unsafe { read(node + 56) };
	}
	node == 0
}

unsafe fn chain(mut node: usize, steps: &mut Vec<AnimationStep>) {
	while node != 0 {
		let head = steps.last().is_none_or(|before| before.flags & SLICE != 0);
		steps.push(unsafe { read_step(node, head) });
		node = unsafe { read(node + 56) };
	}
}

/// What the viewers can see of a node, minus two things that change without
/// the chain changing. BYOND sets `SEND_BIT` on an image chain's head when it
/// sends the image to a client. A step added to a sequence keeps whatever the
/// memory held in `sequence_id`, so it reads 0.
/// `head` is the chain's first node, or the first one after a slice node,
/// which is where the viewers start the first sequence.
unsafe fn read_step(node: usize, head: bool) -> AnimationStep {
	unsafe {
		let flags: u32 = read(node + 48);
		let joins_sequence = !head && flags & (PARALLEL | REPLACES) == 0;
		AnimationStep {
			from: read(node + 20),
			to: read(node + 24),
			time: read(node + 8),
			loop_count: read(node + 16),
			start: read(node + 28),
			slice_delay: read(node + 40),
			flags: flags & !SEND_BIT,
			sequence_id: if joins_sequence { 0 } else { read(node + 52) },
			easing: read(node + 54),
		}
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	fn obj(id: u32) -> Ref {
		Ref::atom(AtomKind::Obj, id)
	}

	fn step(start: f32, time: f32, loop_count: i32) -> AnimationStep {
		AnimationStep {
			from: 1,
			to: 2,
			time,
			loop_count,
			start,
			slice_delay: 0.0,
			flags: 0,
			sequence_id: 1,
			easing: 0,
		}
	}

	fn run_tick(
		sent: &mut Sent,
		live: &FxHashMap<Ref, (Vec<AnimationStep>, f32)>,
		animated: Vec<Ref>,
		freed_atoms: &[Ref],
		world_time: f32,
	) -> (Vec<Record>, usize) {
		let mut animated = animated;
		let mut out = Vec::new();
		let mut checked = 0;
		scan_with(
			sent,
			&mut animated,
			&[],
			&[],
			&[],
			freed_atoms,
			&[],
			&[],
			|_| true,
			world_time,
			false,
			|target, old, _| {
				checked += 1;
				match live.get(&target) {
					Some((steps, end)) => {
						if old.is_some_and(|e| e.steps == *steps) {
							ChainCheck::Unchanged(*end)
						} else {
							ChainCheck::Changed(steps.clone(), *end)
						}
					}
					None => {
						if old.is_none() {
							ChainCheck::Unchanged(-1.0)
						} else {
							ChainCheck::Changed(Vec::new(), -1.0)
						}
					}
				}
			},
			&mut out,
		);
		let records = Record::decode_all(&out, replay_format::VERSION).unwrap();
		(records, checked)
	}

	#[test]
	fn looping_chain_is_not_polled_on_idle_ticks() {
		let mut sent = Sent::default();
		let mut live = FxHashMap::default();
		live.insert(obj(1), (vec![step(0.0, 10.0, -1)], -1.0));

		let (records, checked) = run_tick(&mut sent, &live, vec![obj(1)], &[], 0.0);
		assert_eq!(checked, 1);
		assert_eq!(records.len(), 1);

		let (records, checked) = run_tick(&mut sent, &live, vec![], &[], 500.0);
		assert_eq!(checked, 0);
		assert!(records.is_empty());
	}

	#[test]
	fn finite_chain_is_watched_only_near_expiry_until_swept() {
		let mut sent = Sent::default();
		let mut live = FxHashMap::default();
		live.insert(obj(2), (vec![step(10.0, 2.0, 1)], 12.0));

		let (records, checked) = run_tick(&mut sent, &live, vec![obj(2)], &[], 10.0);
		assert_eq!(checked, 1);
		assert_eq!(records.len(), 1);

		// before chain_end + 3.0, nothing polls it
		let (records, checked) = run_tick(&mut sent, &live, vec![], &[], 14.5);
		assert_eq!(checked, 0);
		assert!(records.is_empty());

		// at chain_end + 3.0, watched while BYOND has not swept it yet
		let (records, checked) = run_tick(&mut sent, &live, vec![], &[], 15.0);
		assert_eq!(checked, 1);
		assert!(records.is_empty());

		// BYOND sweeps at chain_end + 3.5 -> empty animation emitted, then no
		// longer polled
		live.remove(&obj(2));
		let (records, checked) = run_tick(&mut sent, &live, vec![], &[], 15.5);
		assert_eq!(checked, 1);
		assert_eq!(records, [Record::Animation {
			target: obj(2),
			steps: vec![],
		}]);

		let (records, checked) = run_tick(&mut sent, &live, vec![], &[], 16.0);
		assert_eq!(checked, 0);
		assert!(records.is_empty());
	}

	#[test]
	fn due_chain_replaced_by_loop_leaves_due_list() {
		let mut sent = Sent::default();
		let mut live = FxHashMap::default();
		live.insert(obj(3), (vec![step(10.0, 2.0, 1)], 12.0));
		run_tick(&mut sent, &live, vec![obj(3)], &[], 10.0);
		// enters due list at 15.0
		run_tick(&mut sent, &live, vec![], &[], 15.0);

		// replaced by loop-forever before sweep
		live.insert(obj(3), (vec![step(15.5, 5.0, -1)], -1.0));
		let (records, checked) = run_tick(&mut sent, &live, vec![obj(3)], &[], 15.5);
		assert_eq!(checked, 1);
		assert_eq!(records.len(), 1);

		let (records, checked) = run_tick(&mut sent, &live, vec![], &[], 16.0);
		assert_eq!(checked, 0);
		assert!(records.is_empty());
	}

	#[test]
	fn freed_atom_drops_its_chain_and_ignores_stale_heap_entry() {
		let mut sent = Sent::default();
		let mut live = FxHashMap::default();
		live.insert(obj(4), (vec![step(10.0, 2.0, 1)], 12.0));
		run_tick(&mut sent, &live, vec![obj(4)], &[], 10.0);

		live.remove(&obj(4));
		let (records, checked) = run_tick(&mut sent, &live, vec![], &[obj(4)], 11.0);
		assert_eq!(checked, 0);
		assert!(records.is_empty());

		// when the old chain_end expires, the stale heap entry is discarded
		// quietly
		let (records, checked) = run_tick(&mut sent, &live, vec![], &[], 16.0);
		assert_eq!(checked, 0);
		assert!(records.is_empty());
	}
}
