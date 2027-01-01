// SPDX-License-Identifier: MPL-2.0
//! The desktop replay cache's size limit, shared by the window and exports.

use super::{INDEX, URLS, UrlPointer, read, root};
use replay_format::FastMap;
use std::{
	fs::{self, File, TryLockError},
	io,
	num::NonZeroU32,
	path::{Path, PathBuf},
	sync::atomic::{AtomicU32, Ordering},
	thread,
	time::SystemTime,
};

pub const DEFAULT_MIB: u32 = 2048;
static LIMIT_MIB: AtomicU32 = AtomicU32::new(DEFAULT_MIB);
/// Headless exports need the same setting without starting eframe.
const SETTING: &str = "cache-size-mib";

pub fn limit_mib() -> u32 {
	LIMIT_MIB.load(Ordering::Relaxed)
}

pub(super) fn bytes() -> u64 {
	u64::from(limit_mib()) << 20
}

pub fn configure(size: Option<NonZeroU32>) {
	let saved = || {
		let path = eframe::storage_dir("replay-native")?.join(SETTING);
		fs::read_to_string(path).ok()?.trim().parse().ok()
	};
	let mib = size.or_else(saved).map_or(DEFAULT_MIB, NonZeroU32::get);
	LIMIT_MIB.store(mib, Ordering::Relaxed);
	// Switching to a smaller limit should work even on a cache hit.
	trim_existing();
}

pub fn set_limit_mib(mib: u32) {
	LIMIT_MIB.store(mib, Ordering::Relaxed);
	if let Some(dir) = eframe::storage_dir("replay-native")
		&& let Err(err) =
			fs::create_dir_all(&dir).and_then(|()| fs::write(dir.join(SETTING), mib.to_string()))
	{
		eprintln!("could not save the replay cache size: {err}");
	}
	// A writer or snapshot loader may still be using the cache.
	thread::spawn(trim_existing);
}

/// One writer across viewers, so a trim can clean up interrupted saves
/// without deleting another writer's work.
pub(super) fn writer_file(root: &Path) -> io::Result<File> {
	File::options()
		.read(true)
		.write(true)
		.create(true)
		.truncate(false)
		.open(root.join(".writer"))
}

fn trim_existing() {
	if let Some(root) = root().filter(|root| root.is_dir()) {
		trim_at(&root);
	}
}

fn trim_at(root: &Path) {
	let result = writer_file(root).and_then(|file| {
		let Some(_writer) = try_lock(root, file)? else {
			return Ok(());
		};
		trim(root, bytes())
	});
	if let Err(err) = result {
		eprintln!("could not trim the replay cache: {err}");
	}
}

/// A URL open can be waiting on the network with the index still in use.
/// Let the viewer start, then check the sizes and open times again when
/// the writer or snapshot loader finishes.
fn try_lock(root: &Path, file: File) -> io::Result<Option<File>> {
	match file.try_lock() {
		Ok(()) => Ok(Some(file)),
		Err(TryLockError::Error(err)) => Err(err),
		Err(TryLockError::WouldBlock) => {
			let root = root.to_owned();
			thread::spawn(move || {
				if file.lock().is_ok() {
					drop(file);
					trim_at(&root);
				}
			});
			Ok(None)
		}
	}
}

pub(super) fn is_key(name: &str) -> bool {
	name.len() == 64 && name.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

struct Entry {
	folder: PathBuf,
	opened: SystemTime,
	size: u64,
	pointers: Vec<PathBuf>,
}

fn folder_size(folder: &Path) -> io::Result<u64> {
	fs::read_dir(folder)?.try_fold(0, |size, entry| Ok(size + entry?.metadata()?.len()))
}

/// A URL pointer belongs to the recording it finds. Several URLs can point
/// to one recording, and an old pointer can outlive a broken recording.
fn add_pointers(root: &Path, entries: &mut FastMap<String, Entry>) -> io::Result<()> {
	let urls = root.join(URLS);
	if !urls.is_dir() || urls.is_symlink() {
		return Ok(());
	}
	for item in fs::read_dir(urls)? {
		let item = item?;
		let path = item.path();
		let name = item.file_name();
		let Some(hash) = name.to_str().and_then(|name| name.strip_suffix(".bin")) else {
			continue;
		};
		if !is_key(hash) || !item.file_type()?.is_file() {
			continue;
		}
		if let Ok(pointer) = read::<UrlPointer>(&path)
			&& let Some(entry) = entries.get_mut(&pointer.key)
		{
			entry.size += item.metadata()?.len();
			entry.pointers.push(path);
		} else {
			let _ = fs::remove_file(path);
		}
	}
	Ok(())
}

/// Called with the writer lock held. Remove any rounds too large to keep
/// first, then the least recently opened of the rest.
pub(super) fn trim(root: &Path, cap: u64) -> io::Result<()> {
	let mut entries = FastMap::default();
	for item in fs::read_dir(root)? {
		let item = item?;
		if !item.file_type()?.is_dir() {
			continue;
		}
		let name = item.file_name();
		let Some(name) = name.to_str() else { continue };
		let folder = item.path();
		if name.strip_suffix(".partial").is_some_and(is_key) {
			if let Err(err) = fs::remove_dir_all(&folder) {
				eprintln!("could not remove {}: {err}", folder.display());
			}
			continue;
		}
		if !is_key(name) {
			continue;
		}
		let index = folder.join(INDEX);
		if !index.is_file() || index.is_symlink() {
			continue;
		}
		entries.insert(name.to_owned(), Entry {
			opened: index.metadata()?.modified()?,
			size: folder_size(&folder)?,
			folder,
			pointers: Vec::new(),
		});
	}
	add_pointers(root, &mut entries)?;
	let mut total: u64 = entries.values().map(|entry| entry.size).sum();
	if total <= cap {
		return Ok(());
	}
	let mut entries: Vec<_> = entries.into_values().collect();
	entries.sort_unstable_by_key(|entry| (entry.size <= cap, entry.opened));
	for entry in entries {
		if total <= cap {
			break;
		}
		let path = entry.folder.join(INDEX);
		let index = match File::options().write(true).open(&path) {
			Ok(file) => file,
			Err(err) if err.kind() == io::ErrorKind::NotFound => {
				// A reader may already have discarded a broken recording.
				total -= entry.size;
				continue;
			}
			Err(err) => {
				eprintln!("could not open {}: {err}", path.display());
				continue;
			}
		};
		let Some(index) = try_lock(root, index)? else {
			return Ok(());
		};
		if entry.size <= cap && index.metadata()?.modified()? != entry.opened {
			continue;
		}
		if let Err(err) = fs::remove_dir_all(&entry.folder) {
			eprintln!("could not remove {}: {err}", entry.folder.display());
			continue;
		}
		for path in entry.pointers {
			let _ = fs::remove_file(path);
		}
		total -= entry.size;
	}
	Ok(())
}
