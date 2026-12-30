# inline-hook

Patches one instruction in the middle of a function so that, every time it
runs, one register's value gets written to a ring buffer first. The
instruction still runs, and no other register or CPU flag changes. The replay
recorder uses it on Linux to learn which objs and mobs changed
([replay-recorder README](../replay-recorder/README.md#how-it-finds-what-changed)).

```rust
static NOTES: Ring = Ring::new();

// SAFETY: see NoteHook::install
let hook = unsafe { NoteHook::install(site, Register::Esi, &NOTES) }?;
let mut cursor = NOTES.total();
// ... later, on the same thread that runs the site:
match NOTES.since(&mut cursor) {
	Some(values) => { /* every value since the last call, oldest first */ }
	None => { /* more than RING_SLOTS arrived; the oldest are gone */ }
}
drop(hook); // puts the original bytes back
```

## How it works

retour (already this repo's hooking crate) overwrites the first 5 bytes at the
site with a `jmp` to a stub, and copies the whole instructions it covered into
a trampoline that runs them and jumps back. This crate writes the stub, 36
bytes per site:

```
push  ecx
movzx ecx, word [ring.total]          ; the low 16 bits pick the slot
mov   [ring.slots + ecx*4], REGISTER
mov   ecx, [ring.total]
lea   ecx, [ecx+1]                    ; lea, so the flags stay as they were
mov   [ring.total], ecx
pop   ecx
jmp   trampoline
```

- **No call**, so the stack can be at any alignment. A mid-function site has
	whatever alignment the function left, and Rust code on i686 Linux that
	expects 16 bytes faults on its first aligned SSE spill.
- **No bounds check.** The ring has 65,536 slots and the index wraps. The
	reader compares the total with its cursor and gets `None` when more than
	that arrived since its last read.
- **One thread.** The stub writes with plain `mov`s, so everything that runs
	the site has to be on one thread, and the reader should be on it too.
- The register can be any general register except ecx (the stub's scratch)
	and esp (the push moves it).
- The encoding is hand-written rather than assembled with `iced-x86`'s
	`code_asm`: only one byte changes with the register, and it keeps iced's
	encoder out of the cdylib, as `byond-scan` does.

## What a site has to be

- The first byte of an instruction, where the instructions that start in the
	first 5 bytes are ones retour can move. A 7-byte store is one instruction;
	a 3-byte store followed by a 5-byte `mov eax, [abs]` is two, and works too.
- Nothing may jump into the middle of those 5 bytes.
- Nothing may run that code on another thread while it is being patched.

## Tests

`cargo nextest run -p inline-hook` (Windows), and under WSL with
`--target i686-unknown-linux-gnu`. Each test writes a small function into
executable memory in the shape of a real site, hooks it and calls it:

- a 7-byte `mov [reg+0A2h], ax` with the atom in each of edx, ebx, esi, edi
	and ebp: the store happens, the ring holds the register, ecx and the zero
	flag come through unchanged, and dropping the hook unpatches it. Swapping
	the `lea` for `inc ecx` fails it;
- 65,536 notes read back whole, 65,537 read as `None`, and the read after
	that starts clean;
- the two-instruction table-store shape, noting the index register.
