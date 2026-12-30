//! Hooks hand-assembled functions shaped like the BYOND sites the replay
//! recorder patches, then calls them.

use inline_hook::{NoteHook, RING_SLOTS, Register, Ring};
use region::{Allocation, Protection};
use std::sync::atomic::{AtomicU32, Ordering};

/// Copies `code` into executable memory. Keep the allocation alive while the
/// code can run.
fn executable(code: &[u8]) -> Allocation {
	let mut memory = region::alloc(code.len(), Protection::READ_WRITE_EXECUTE).expect("alloc");
	unsafe {
		memory
			.as_mut_ptr::<u8>()
			.copy_from_nonoverlapping(code.as_ptr(), code.len())
	};
	memory
}

type BumpFn = extern "C" fn(atom: *mut u8, value: u32) -> u32;

/// `fn(atom, value)`: loads `atom` into `base`, sets ZF and ecx = 0x1234, does
/// the 7-byte `mov [base+0A2h], ax` the bump sites end in, then returns ecx,
/// plus 0x10000 if ZF survived. So 0x11234 means ecx and the flags came
/// through the stub. Returns the code and the site's offset in it.
fn bump_shape(base: Register) -> (Vec<u8>, usize) {
	let reg = base as u8;
	let mut code = vec![
		0x55,
		0x53,
		0x56,
		0x57, // push ebp, ebx, esi, edi
		0x8B,
		0x44 | reg << 3,
		0x24,
		0x14, // mov base, [esp+20]
		0x8B,
		0x44,
		0x24,
		0x18, // mov eax, [esp+24]
		0xB9,
		0x34,
		0x12,
		0x00,
		0x00, // mov ecx, 0x1234
		0x39,
		0xC0, // cmp eax, eax
	];
	let site = code.len();
	code.extend([0x66, 0x89, 0x80 | reg, 0xA2, 0x00, 0x00, 0x00]); // mov [base+0A2h], ax
	code.extend([
		0x89, 0xC8, // mov eax, ecx
		0x75, 0x05, // jnz +5
		0x05, 0x00, 0x00, 0x01, 0x00, // add eax, 0x10000
		0x5F, 0x5E, 0x5B, 0x5D, // pop edi, esi, ebx, ebp
		0xC3, // ret
	]);
	(code, site)
}

fn notes(ring: &Ring, cursor: &mut u32) -> Option<Vec<u32>> {
	ring.since(cursor).map(Iterator::collect)
}

#[test]
fn a_bump_site_notes_its_base_register_and_keeps_ecx_and_flags() {
	static RING: Ring = Ring::new();
	let mut cursor = RING.total();
	for base in [
		Register::Edx,
		Register::Ebx,
		Register::Esi,
		Register::Edi,
		Register::Ebp,
	] {
		let (code, site) = bump_shape(base);
		let function = executable(&code);
		let entry = function.as_ptr::<u8>();
		let call: BumpFn = unsafe { std::mem::transmute(entry) };
		let mut atom = [0u8; 0x100];
		let atom_ptr = atom.as_mut_ptr();

		let hook =
			unsafe { NoteHook::install(entry as usize + site, base, &RING) }.expect("install");
		assert_eq!(
			call(atom_ptr, 0xBEEF),
			0x11234,
			"{base:?}: ecx or ZF changed"
		);
		assert_eq!(
			atom[0xA2..0xA4],
			[0xEF, 0xBE],
			"{base:?}: the store did not happen"
		);
		assert_eq!(
			notes(&RING, &mut cursor),
			Some(vec![atom_ptr as u32]),
			"{base:?}"
		);

		drop(hook);
		assert_eq!(call(atom_ptr, 0x1111), 0x11234);
		assert_eq!(atom[0xA2..0xA4], [0x11, 0x11]);
		assert_eq!(
			notes(&RING, &mut cursor),
			Some(vec![]),
			"{base:?}: dropping did not unpatch"
		);
	}
}

#[test]
fn more_notes_than_the_ring_holds_reads_as_overflow_once() {
	static RING: Ring = Ring::new();
	let (code, site) = bump_shape(Register::Esi);
	let function = executable(&code);
	let entry = function.as_ptr::<u8>();
	let call: BumpFn = unsafe { std::mem::transmute(entry) };
	let mut atom = [0u8; 0x100];
	let _hook =
		unsafe { NoteHook::install(entry as usize + site, Register::Esi, &RING) }.expect("install");

	let mut cursor = RING.total();
	for _ in 0..RING_SLOTS {
		call(atom.as_mut_ptr(), 1);
	}
	assert_eq!(notes(&RING, &mut cursor).map(|n| n.len()), Some(RING_SLOTS));

	for _ in 0..=RING_SLOTS {
		call(atom.as_mut_ptr(), 1);
	}
	assert_eq!(notes(&RING, &mut cursor), None);
	assert_eq!(notes(&RING, &mut cursor), Some(vec![]));
	call(atom.as_mut_ptr(), 1);
	assert_eq!(
		notes(&RING, &mut cursor),
		Some(vec![atom.as_mut_ptr() as u32])
	);
}

static AFTER_STORE: AtomicU32 = AtomicU32::new(0xC0FFEE);

#[test]
fn a_table_store_site_notes_the_index_and_runs_both_moved_instructions() {
	static RING: Ring = Ring::new();
	// fn(table, id, pointer): table[id] = pointer, then returns AFTER_STORE.
	// The store is 3 bytes, so retour has to move the 5-byte load after it too.
	let after = (AFTER_STORE.as_ptr() as u32).to_le_bytes();
	let mut code = vec![
		0x53, 0x57, // push ebx, edi
		0x8B, 0x44, 0x24, 0x0C, // mov eax, [esp+12]
		0x8B, 0x5C, 0x24, 0x10, // mov ebx, [esp+16]
		0x8B, 0x7C, 0x24, 0x14, // mov edi, [esp+20]
	];
	let site = code.len();
	code.extend([0x89, 0x3C, 0x98]); // mov [eax+ebx*4], edi
	code.extend([0xA1, after[0], after[1], after[2], after[3]]); // mov eax, [AFTER_STORE]
	code.extend([0x5F, 0x5B, 0xC3]); // pop edi, ebx; ret
	let function = executable(&code);
	let entry = function.as_ptr::<u8>();
	let call: extern "C" fn(*mut u32, u32, u32) -> u32 = unsafe { std::mem::transmute(entry) };
	let mut table = [0u32; 8];
	let mut cursor = RING.total();

	let _hook =
		unsafe { NoteHook::install(entry as usize + site, Register::Ebx, &RING) }.expect("install");
	assert_eq!(
		call(table.as_mut_ptr(), 5, 0xABCD),
		AFTER_STORE.load(Ordering::Relaxed)
	);
	assert_eq!(table[5], 0xABCD);
	assert_eq!(notes(&RING, &mut cursor), Some(vec![5]));
}
