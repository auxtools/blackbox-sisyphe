//! Zones in byond-tracy for the recorder's tick, when a byond-tracy is loaded
//! in this process. It might be this library's own copy, `byond_tracy.dll`,
//! `prof.dll` or dmeow with its `tracy` feature, so this looks for the two
//! exports in every loaded module rather than for a file name.

use crate::recording::GameThreadOnly;
use std::{
	cell::Cell,
	ffi::{CStr, c_void},
	mem::transmute,
};

type Begin = unsafe extern "C" fn(u32) -> u64;
type End = unsafe extern "C" fn(u64);

const BEGIN: &CStr = c"byond_tracy_replay_begin";
const END: &CStr = c"byond_tracy_replay_end";

/// The numbers are byond-tracy's engine locations, in `format.rs` there.
#[derive(Clone, Copy)]
pub enum Phase {
	Tick = 16,
	Atoms = 17,
	Turfs = 18,
	Vis = 19,
	Clients = 20,
	Animations = 21,
}

static PROFILER: GameThreadOnly<Cell<Option<(Begin, End)>>> = GameThreadOnly(Cell::new(None));

/// Looked up on every start, so a profiler loaded after an earlier recording
/// is still found.
pub fn find() {
	PROFILER.0.set(lookup());
}

/// Open from `open`, closed on drop, so a panic the tick catches still ends it.
pub struct Zone(Option<(End, u64)>);

impl Zone {
	#[must_use]
	pub fn open(phase: Phase) -> Self {
		Self(
			PROFILER
				.0
				.get()
				.map(|(begin, end)| (end, unsafe { begin(phase as u32) })),
		)
	}
}

impl Drop for Zone {
	fn drop(&mut self) {
		if let Some((end, token)) = self.0 {
			unsafe { end(token) };
		}
	}
}

fn exports(get: impl Fn(&CStr) -> *const c_void) -> Option<(Begin, End)> {
	let (begin, end) = (get(BEGIN), get(END));
	if begin.is_null() || end.is_null() {
		return None;
	}
	// SAFETY: byond-tracy exports these two with exactly these signatures
	Some(unsafe {
		(
			transmute::<*const c_void, Begin>(begin),
			transmute::<*const c_void, End>(end),
		)
	})
}

#[cfg(windows)]
fn lookup() -> Option<(Begin, End)> {
	use std::ffi::c_char;

	unsafe extern "system" {
		fn GetCurrentProcess() -> isize;
		fn K32EnumProcessModules(
			process: isize,
			modules: *mut usize,
			bytes: u32,
			needed: *mut u32,
		) -> i32;
		fn GetProcAddress(module: usize, name: *const c_char) -> *const c_void;
	}

	let mut modules = vec![0usize; 512];
	let mut needed = 0u32;
	// a second pass when the first guess was too small
	for _ in 0..2 {
		let bytes = (modules.len() * size_of::<usize>()) as u32;
		if unsafe {
			K32EnumProcessModules(
				GetCurrentProcess(),
				modules.as_mut_ptr(),
				bytes,
				&mut needed,
			)
		} == 0
		{
			return None;
		}
		if needed <= bytes {
			break;
		}
		modules.resize(needed as usize / size_of::<usize>(), 0);
	}
	modules.truncate(needed as usize / size_of::<usize>());
	modules
		.into_iter()
		.find_map(|module| exports(|name| unsafe { GetProcAddress(module, name.as_ptr()) }))
}

#[cfg(unix)]
fn lookup() -> Option<(Begin, End)> {
	let mut found: Option<(Begin, End)> = None;
	unsafe { libc::dl_iterate_phdr(Some(visit), (&raw mut found).cast()) };
	found
}

/// Opening a module with `RTLD_NOLOAD` finds the copy that is already loaded
/// without loading anything, and works whatever flags BYOND loaded it with.
#[cfg(unix)]
unsafe extern "C" fn visit(
	info: *mut libc::dl_phdr_info,
	_size: libc::size_t,
	found: *mut c_void,
) -> libc::c_int {
	let path = unsafe { (*info).dlpi_name };
	// the program itself has an empty name
	if path.is_null() || unsafe { *path } == 0 {
		return 0;
	}
	let handle = unsafe { libc::dlopen(path, libc::RTLD_NOLOAD | libc::RTLD_LAZY) };
	if handle.is_null() {
		return 0;
	}
	let pair = exports(|name| unsafe { libc::dlsym(handle, name.as_ptr()) }.cast_const());
	unsafe { libc::dlclose(handle) };
	let Some(pair) = pair else {
		return 0;
	};
	unsafe { *found.cast::<Option<(Begin, End)>>() = Some(pair) };
	// nonzero stops the walk
	1
}
