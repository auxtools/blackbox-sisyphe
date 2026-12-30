//! Hashes the reading code (replay-format's and replay-view's sources) into
//! REPLAY_CODE_HASH, part of the read-in cache's key: a fix to how a
//! recording is read must not load snapshots the old code built. On Windows
//! it also gives the exe its icon.

use sha2::{Digest, Sha256};
use std::{fs, path::Path};

fn add_folder(hash: &mut Sha256, folder: &Path) {
	let mut entries: Vec<_> = fs::read_dir(folder)
		.unwrap_or_else(|err| panic!("{}: {err}", folder.display()))
		.flatten()
		.map(|entry| entry.path())
		.collect();
	entries.sort();
	for path in entries {
		if path.is_dir() {
			add_folder(hash, &path);
			continue;
		}
		println!("cargo:rerun-if-changed={}", path.display());
		hash.update(path.file_name().expect("a file").as_encoded_bytes());
		hash.update(fs::read(&path).expect("a readable source file"));
	}
}

fn main() {
	let mut hash = Sha256::new();
	for crate_name in ["replay-format", "replay-view"] {
		for part in ["src", "Cargo.toml"] {
			let path = Path::new("..").join(crate_name).join(part);
			if path.is_dir() {
				add_folder(&mut hash, &path);
			} else {
				println!("cargo:rerun-if-changed={}", path.display());
				hash.update(fs::read(&path).expect("a readable manifest"));
			}
		}
	}
	let hex: String = hash
		.finalize()
		.iter()
		.map(|byte| format!("{byte:02x}"))
		.collect();
	println!("cargo:rustc-env=REPLAY_CODE_HASH={hex}");

	// the window's title bar takes the icon from main.rs; the taskbar, Alt-Tab
	// and Explorer take the exe's own
	println!("cargo:rerun-if-changed=icon.ico");
	// embed-resource asks the host, not the target, so the wasm build would
	// get a Windows resource its linker cannot read
	if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
		return;
	}
	embed_resource::compile("icon.rc", embed_resource::NONE)
		.manifest_optional()
		.expect("icon.rc compiles");
}
