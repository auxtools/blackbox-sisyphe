//! The read-in cache: everything reading a recording in builds, saved so the
//! next open of the same file skips it. One folder per recording, named by
//! its key: an index file (everything but the snapshots and resources), a
//! resources file, and one file per snapshot, so a seek loads only the one it
//! needs. Each file is a format version, then postcard compressed with zstd,
//! its frame checksum on, so a flipped bit fails to load rather than decoding
//! into a wrong map.
//!
//! The cache is read like any other outside file: anything that fails to load
//! deletes that recording's cache, and the file is read in again.

mod limit;
#[cfg(test)]
mod tests;

use crate::download::Validators;
pub use limit::{DEFAULT_MIB, configure, limit_mib, set_limit_mib};
use replay_view::{Replay, Snapshot, SnapshotInfo};
use serde::{Serialize, de::DeserializeOwned};
use sha2::{Digest, Sha256};
use std::{
	fs,
	io::Write,
	path::{Path, PathBuf},
	sync::{
		Arc,
		mpsc::{self, Receiver, Sender},
	},
	thread,
	time::SystemTime,
};

/// Bumped when what is saved changes shape. The code hash below already
/// changes with every edit to the reading code; this says the same thing
/// twice on purpose, for a change to this file alone.
const FORMAT: u32 = 1;
/// replay-format's and replay-view's sources, hashed by build.rs: a cache
/// built by other reading code holds snapshots that code built.
const CODE: &str = env!("REPLAY_CODE_HASH");

const INDEX: &str = "index.bin";
const RESOURCES: &str = "resources.bin";
/// The URL pointers' folder.
const URLS: &str = "urls";

/// `%LOCALAPPDATA%\replay-native\cache` on Windows, `$XDG_CACHE_HOME` or
/// `~/.cache` elsewhere.
pub fn root() -> Option<PathBuf> {
	let base = cfg_select! {
		windows => std::env::var_os("LOCALAPPDATA").map(PathBuf::from),
		_ => std::env::var_os("XDG_CACHE_HOME")
			.map(PathBuf::from)
			.or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".cache"))),
	};
	Some(base?.join("replay-native").join("cache"))
}

/// A recording's key: its whole file, the reading code and the format. Any
/// changed byte gives a new key, so a stale cache is never used.
pub fn key(bytes: &[u8]) -> String {
	let mut hash = Sha256::new();
	hash.update(FORMAT.to_le_bytes());
	hash.update(CODE.as_bytes());
	hash.update(bytes);
	hash.finalize()
		.iter()
		.map(|byte| format!("{byte:02x}"))
		.collect()
}

fn encode<T: Serialize + ?Sized>(value: &T) -> Result<Vec<u8>, String> {
	let raw = postcard::to_allocvec(value).map_err(|err| err.to_string())?;
	let mut out = FORMAT.to_le_bytes().to_vec();
	let mut encoder = zstd::Encoder::new(&mut out, 3).map_err(|err| err.to_string())?;
	encoder
		.include_checksum(true)
		.map_err(|err| err.to_string())?;
	encoder.write_all(&raw).map_err(|err| err.to_string())?;
	encoder.finish().map_err(|err| err.to_string())?;
	Ok(out)
}

fn decode<T: DeserializeOwned>(bytes: &[u8]) -> Result<T, String> {
	let (version, body) = bytes.split_at_checked(4).ok_or("cut short")?;
	let version = u32::from_le_bytes(version.try_into().expect("four bytes"));
	if version != FORMAT {
		return Err(format!("format {version}, not {FORMAT}"));
	}
	let raw = zstd::decode_all(body).map_err(|err| err.to_string())?;
	postcard::from_bytes(&raw).map_err(|err| err.to_string())
}

fn read<T: DeserializeOwned>(path: &Path) -> Result<T, String> {
	let bytes = fs::read(path).map_err(|err| err.to_string())?;
	decode(&bytes).map_err(|err| format!("{}: {err}", path.display()))
}

fn snapshot_file(index: usize) -> String {
	format!("snapshot-{index}.bin")
}

/// What the index file holds.
#[derive(serde::Serialize, serde::Deserialize)]
struct Index {
	replay: Replay,
	snapshots: Vec<SnapshotInfo>,
	/// The map's size at the end, which snapshot 0 does not know yet.
	map: (u16, u16, u16),
}

/// A recording's cache as an open finds it: the read-in, its resources, and
/// where its snapshots are.
pub struct Found {
	pub replay: Replay,
	pub snapshots: Vec<SnapshotInfo>,
	pub map: (u16, u16, u16),
	pub resources: Vec<(u32, u8, Arc<[u8]>)>,
	pub folder: Folder,
}

/// Keep the index locked until the last snapshot has loaded. A smaller limit
/// can take effect while the snapshot thread is still reading the folder.
pub struct Folder {
	pub path: PathBuf,
	_index: fs::File,
}

/// The cache for `key`, or None when there is none. An error means a broken
/// one, which is gone by the time this returns.
pub fn find(key: &str) -> Result<Option<Found>, String> {
	let Some(root) = root() else {
		return Ok(None);
	};
	find_in(&root, key)
}

fn find_in(root: &Path, key: &str) -> Result<Option<Found>, String> {
	let folder = root.join(key);
	let path = folder.join(INDEX);
	let Ok(file) = fs::File::options()
		.read(true)
		.write(true)
		.open(&path)
		.or_else(|_| fs::File::open(&path))
	else {
		return Ok(None);
	};
	file.lock_shared().map_err(|err| err.to_string())?;
	if !path.exists() {
		return Ok(None);
	}
	let loaded = (|| {
		let index: Index = read(&folder.join(INDEX))?;
		let resources: Vec<(u32, u8, Vec<u8>)> = read(&folder.join(RESOURCES))?;
		Ok::<_, String>((index, resources))
	})();
	match loaded {
		Ok((index, resources)) => {
			// opened now: the size cap keeps the ones opened most recently
			let _ = file.set_modified(SystemTime::now());
			Ok(Some(Found {
				replay: index.replay,
				snapshots: index.snapshots,
				map: index.map,
				resources: resources
					.into_iter()
					.map(|(id, kind, bytes)| (id, kind, bytes.into()))
					.collect(),
				folder: Folder {
					path: folder,
					_index: file,
				},
			}))
		}
		Err(err) => {
			remove(&folder);
			Err(err)
		}
	}
}

pub fn remove(folder: &Path) {
	let _ = fs::remove_dir_all(folder);
}

/// One snapshot of a found cache.
pub fn load_snapshot(folder: &Folder, index: usize) -> Result<Snapshot, String> {
	read(&folder.path.join(snapshot_file(index)))
}

/// A finished read-in to save, handed over whole so the replay thread never
/// waits on the disk.
pub struct Save {
	pub key: String,
	/// The index file, encoded on the replay thread, which owns the `Replay`.
	pub index: Vec<u8>,
	pub resources: Vec<(u32, u8, Arc<[u8]>)>,
	pub snapshots: Vec<Arc<Snapshot>>,
	/// The URL it was downloaded from, and what the host said the file was.
	pub url: Option<(String, Validators)>,
}

impl Save {
	pub fn new(
		key: String,
		replay: &Replay,
		map: (u16, u16, u16),
		resources: Vec<(u32, u8, Arc<[u8]>)>,
		url: Option<(String, Validators)>,
	) -> Result<Self, String> {
		let index = encode(&IndexRef {
			replay,
			snapshots: replay.snapshot_infos(),
			map,
		})?;
		Ok(Self {
			key,
			index,
			resources,
			snapshots: replay.snapshots.clone(),
			url,
		})
	}
}

/// A URL's pointer to the cache of what it served: `urls/<hash of the URL>`.
/// A URL's bytes are not known until they have all downloaded, so this is how
/// an open finds its cache before then.
#[derive(serde::Serialize, serde::Deserialize)]
struct UrlPointer {
	key: String,
	validators: Validators,
}

fn pointer_path(root: &Path, url: &str) -> PathBuf {
	let hash: String = Sha256::digest(url.as_bytes())
		.iter()
		.map(|byte| format!("{byte:02x}"))
		.collect();
	root.join(URLS).join(format!("{hash}.bin"))
}

/// The cache key `url` pointed to, when the host still says the file is the
/// one it was: the same length, and the same `ETag`, or when neither time had
/// one the same `Last-Modified`. A host that sends neither never matches.
pub fn url_key(url: &str, now: &Validators) -> Option<String> {
	let pointer: UrlPointer = read(&pointer_path(&root()?, url)).ok()?;
	if !limit::is_key(&pointer.key) {
		return None;
	}
	let then = &pointer.validators;
	let same = match (&then.etag, &now.etag) {
		(Some(then), Some(now)) => then == now,
		(None, None) => then.last_modified.is_some() && then.last_modified == now.last_modified,
		(Some(_), None) | (None, Some(_)) => false,
	};
	(same && then.length.is_some() && then.length == now.length).then_some(pointer.key)
}

/// Deletes `url`'s pointer and the cache it points to.
pub fn forget_url(url: &str, key: &str) {
	let Some(root) = root() else {
		return;
	};
	let _ = fs::remove_file(pointer_path(&root, url));
	remove(&root.join(key));
}

fn write_pointer(root: &Path, save: &Save) -> Result<(), String> {
	let Some((url, validators)) = &save.url else {
		return Ok(());
	};
	// Without a validator a later open can never use this pointer.
	if validators.etag.is_none() && validators.last_modified.is_none() {
		return Ok(());
	}
	let pointer = UrlPointer {
		key: save.key.clone(),
		validators: validators.clone(),
	};
	let path = pointer_path(root, url);
	fs::create_dir_all(path.parent().expect("under urls/")).map_err(|err| err.to_string())?;
	fs::write(&path, encode(&pointer)?).map_err(|err| format!("{}: {err}", path.display()))
}

#[derive(serde::Serialize)]
struct IndexRef<'a> {
	replay: &'a Replay,
	snapshots: Vec<SnapshotInfo>,
	map: (u16, u16, u16),
}

/// The writer thread: saves each read-in it gets into a temporary folder,
/// renamed into place at the end, so a crash halfway leaves nothing that
/// looks complete.
pub fn writer() -> Sender<Save> {
	let (to, inbox): (Sender<Save>, Receiver<Save>) = mpsc::channel();
	thread::Builder::new()
		.name("cache writer".to_owned())
		.spawn(move || {
			for save in inbox {
				if let Err(err) = write(&save) {
					eprintln!("the read-in cache was not saved: {err}");
				}
			}
		})
		.expect("the cache writer starts");
	to
}

/// A recording's whole cache in one go, every snapshot loaded, for a
/// `--still` that draws once. None when there is none; a broken one is
/// deleted and counts as none.
pub fn open_whole<R: std::io::Read + std::io::Seek + Clone>(
	key: &str,
	source: R,
) -> Option<replay_view::Viewer<R>> {
	let found = match find(key) {
		Ok(found) => found?,
		Err(err) => {
			eprintln!("the read-in cache was broken and is gone: {err}");
			return None;
		}
	};
	let folder = found.folder;
	let loaded = (|| {
		let mut viewer = replay_view::Viewer::from_cache(
			source,
			found.replay,
			&found.snapshots,
			found.resources,
		)?;
		let pending: Vec<usize> = viewer.pending().map(|(index, _)| index).collect();
		for index in pending {
			viewer.add_snapshot(load_snapshot(&folder, index)?);
		}
		Ok::<_, String>(viewer)
	})();
	match loaded {
		Ok(viewer) => Some(viewer),
		Err(err) => {
			eprintln!("the read-in cache was broken and is gone: {err}");
			remove(&folder.path);
			None
		}
	}
}

pub fn write(save: &Save) -> Result<(), String> {
	let root = root().ok_or("no cache folder: LOCALAPPDATA is not set")?;
	fs::create_dir_all(&root).map_err(|err| err.to_string())?;
	let writer = limit::writer_file(&root).map_err(|err| err.to_string())?;
	writer.lock().map_err(|err| err.to_string())?;
	write_in(&root, save, limit::bytes())
}

fn write_in(root: &Path, save: &Save, cap: u64) -> Result<(), String> {
	let folder = root.join(&save.key);
	if folder.join(INDEX).exists() {
		// A different URL can serve a recording we already have.
		let _ = fs::File::options()
			.write(true)
			.open(folder.join(INDEX))
			.and_then(|file| file.set_modified(SystemTime::now()));
	} else if !save_files(root, &folder, save, cap)? {
		return Ok(());
	}
	// The round is on disk even if writing its pointer fails.
	let pointer = write_pointer(root, save);
	limit::trim(root, cap).map_err(|err| err.to_string())?;
	pointer
}

/// Stop as soon as the compressed files can't fit even in an empty cache.
/// Otherwise one large round would evict every other round, then itself.
fn save_files(root: &Path, folder: &Path, save: &Save, cap: u64) -> Result<bool, String> {
	let Some(mut left) = cap.checked_sub(save.index.len() as u64) else {
		return Ok(false);
	};
	let temporary = tempfile::Builder::new()
		.prefix(&save.key)
		.suffix(".partial")
		.rand_bytes(0)
		.tempdir_in(root)
		.map_err(|err| err.to_string())?;
	let mut put = |name: &str, bytes: &[u8]| {
		if bytes.len() as u64 > left {
			return Ok(false);
		}
		left -= bytes.len() as u64;
		fs::write(temporary.path().join(name), bytes).map_err(|err| format!("{name}: {err}"))?;
		Ok::<_, String>(true)
	};
	let resources: Vec<(u32, u8, &[u8])> = save
		.resources
		.iter()
		.map(|(id, kind, bytes)| (*id, *kind, &bytes[..]))
		.collect();
	if !put(RESOURCES, &encode(&resources)?)? {
		return Ok(false);
	}
	for (index, snapshot) in save.snapshots.iter().enumerate() {
		if !put(&snapshot_file(index), &encode(&**snapshot)?)? {
			return Ok(false);
		}
	}
	fs::write(temporary.path().join(INDEX), &save.index).map_err(|err| err.to_string())?;
	fs::rename(temporary.path(), folder).map_err(|err| err.to_string())?;
	let _ = temporary.keep();
	Ok(true)
}
