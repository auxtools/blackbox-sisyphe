use crate::{error::Result, ring::Ring};
use region::{Allocation, Protection};
use retour::RawDetour;

/// A register the stub can note, numbered as x86 encodes it. ecx is missing
/// because the stub uses it as scratch, and esp because the stub pushes
/// before it reads the register.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Register {
	Eax = 0,
	Edx = 2,
	Ebx = 3,
	Ebp = 5,
	Esi = 6,
	Edi = 7,
}

const STUB_SIZE: usize = 36;

/// One patched site. Dropping it puts the original bytes back.
pub struct NoteHook {
	// declared before `_stub` so the jump to the stub is gone before the stub
	// is freed
	_detour: RawDetour,
	_stub: Allocation,
}

impl NoteHook {
	/// Patches `site` so that each time it runs, `register` gets written to
	/// `ring` first.
	///
	/// # Safety
	///
	/// - `site` is the first byte of an instruction, and the instructions that
	///   start in its first 5 bytes are ones retour can move.
	/// - Nothing jumps into the middle of those instructions.
	/// - Nothing runs that code on another thread while this patches it, and
	///   everything that does run it later runs on one thread (see [`Ring`]).
	pub unsafe fn install(site: usize, register: Register, ring: &'static Ring) -> Result<Self> {
		// retour refuses a destination that is not executable yet, so the
		// stub has to exist before the detour does
		let mut stub = region::alloc(STUB_SIZE, Protection::READ_WRITE_EXECUTE)?;
		let stub_ptr = stub.as_mut_ptr::<u8>();
		let detour = unsafe { RawDetour::new(site as *const (), stub_ptr as *const ()) }?;
		let code = encode_stub(
			stub_ptr as usize,
			register,
			ring,
			detour.trampoline() as *const () as usize,
		);
		unsafe { stub_ptr.copy_from_nonoverlapping(code.as_ptr(), STUB_SIZE) };
		unsafe { detour.enable() }?;
		Ok(Self {
			_detour: detour,
			_stub: stub,
		})
	}
}

/// Machine code that appends `register` to `ring` and jumps to `trampoline`.
/// No call (so the stack can be at any alignment) and no instruction that
/// writes the CPU flags (`lea` does the add).
fn encode_stub(stub: usize, register: Register, ring: &Ring, trampoline: usize) -> [u8; STUB_SIZE] {
	let total = ((&raw const ring.total) as u32).to_le_bytes();
	let slots = (ring.slots.as_ptr() as u32).to_le_bytes();
	let jump = (trampoline.wrapping_sub(stub + STUB_SIZE) as u32).to_le_bytes();
	// ModRM: mod 00, reg = the noted register, rm 100 (a SIB byte follows)
	let modrm = (register as u8) << 3 | 0b100;
	// SIB: scale 4, index ecx, no base (disp32 follows)
	let sib = 0b10_001_101;
	#[rustfmt::skip]
	let code = [
		0x51, // push ecx
		0x0F, 0xB7, 0x0D, total[0], total[1], total[2], total[3], // movzx ecx, word [total]
		0x89, modrm, sib, slots[0], slots[1], slots[2], slots[3], // mov [slots + ecx*4], register
		0x8B, 0x0D, total[0], total[1], total[2], total[3], // mov ecx, [total]
		0x8D, 0x49, 0x01, // lea ecx, [ecx + 1]
		0x89, 0x0D, total[0], total[1], total[2], total[3], // mov [total], ecx
		0x59, // pop ecx
		0xE9, jump[0], jump[1], jump[2], jump[3], // jmp trampoline
	];
	code
}
