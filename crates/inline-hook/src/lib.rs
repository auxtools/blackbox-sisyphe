//! Patches one instruction in the middle of a function so that, every time it
//! runs, the value of one register gets written to a ring buffer first. The
//! instruction itself still runs, and no register or CPU flag changes.
//!
//! retour does the patching and moves the overwritten instructions into a
//! trampoline. This crate adds the stub the patch jumps to and the ring it
//! writes into. See the README for what a site has to look like.

#[cfg(not(target_arch = "x86"))]
compile_error!("inline-hook writes 32-bit x86 machine code");

mod error;
mod note_hook;
mod ring;

pub use error::{Error, Result};
pub use note_hook::{NoteHook, Register};
pub use ring::{RING_SLOTS, Ring};
