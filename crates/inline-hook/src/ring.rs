use std::sync::atomic::{AtomicU32, Ordering};

/// How many notes a ring holds before it starts overwriting the oldest. The
/// stub takes the low 16 bits of the total as the slot, so this is fixed.
pub const RING_SLOTS: usize = 1 << 16;

/// Where the stubs write. A running total plus the last [`RING_SLOTS`] values.
///
/// The stub writes with plain `mov`s and no lock, so all writers have to be on
/// one thread, and the reader should be on that same thread too.
#[repr(C)]
pub struct Ring {
	// the stub reads this word and the slots by absolute address
	pub(crate) total: AtomicU32,
	pub(crate) slots: [AtomicU32; RING_SLOTS],
}

impl Ring {
	#[must_use]
	pub const fn new() -> Self {
		Self {
			total: AtomicU32::new(0),
			slots: [const { AtomicU32::new(0) }; RING_SLOTS],
		}
	}

	/// How many notes were ever written, wrapping at `u32::MAX`. Start a
	/// cursor here to skip everything written so far.
	#[must_use]
	pub fn total(&self) -> u32 {
		self.total.load(Ordering::Relaxed)
	}

	/// The notes written since `cursor`, oldest first, and moves `cursor` to
	/// the current total. `None` when more than [`RING_SLOTS`] arrived, since
	/// the oldest of them are gone. The cursor moves either way, so one
	/// overflow does not make every later call overflow too.
	pub fn since<'ring>(
		&'ring self,
		cursor: &mut u32,
	) -> Option<impl Iterator<Item = u32> + use<'ring>> {
		let start = *cursor;
		let total = self.total();
		*cursor = total;
		let count = total.wrapping_sub(start);
		if count as usize > RING_SLOTS {
			return None;
		}
		Some((0..count).map(move |i| {
			let slot = start.wrapping_add(i) as usize % RING_SLOTS;
			self.slots[slot].load(Ordering::Relaxed)
		}))
	}
}

impl Default for Ring {
	fn default() -> Self {
		Self::new()
	}
}
