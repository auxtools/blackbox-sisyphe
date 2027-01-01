// SPDX-License-Identifier: MPL-2.0
use super::{
	INDEX, RESOURCES, Save, URLS, find_in, key, limit, load_snapshot, pointer_path, write_in,
};
use crate::download::Validators;
use replay_format::{Header, Platform};
use replay_view::Viewer;
use std::{
	fs,
	io::Cursor,
	path::{Path, PathBuf},
	time::{Duration, UNIX_EPOCH},
};
use tempfile::tempdir;

const URL: &str = "https://example.org/a.replay";

fn save() -> Save {
	let mut bytes = Vec::new();
	Header {
		version: replay_format::VERSION,
		byond_version: 516,
		byond_build: 1687,
		platform: Platform::Linux,
		start_unix_ns: 0,
		recorder_version: String::new(),
		recorder_commit: String::new(),
		recorder_build_id: String::new(),
		compiled_resources: 0,
		codebase: String::new(),
		map_format: None,
		icon_size: None,
		icon_pack: String::new(),
	}
	.encode(&mut bytes);
	let viewer = Viewer::open(Cursor::new(&bytes)).unwrap();
	Save::new(
		key(&bytes),
		viewer.replay(),
		viewer.map_size(),
		Vec::new(),
		None,
	)
	.unwrap()
}

fn url_save() -> Save {
	let mut save = save();
	save.url = Some((URL.to_owned(), Validators {
		length: Some(100),
		etag: Some("v1".to_owned()),
		..Validators::default()
	}));
	save
}

fn size(folder: &Path) -> u64 {
	fs::read_dir(folder)
		.unwrap()
		.map(|file| file.unwrap().metadata().unwrap().len())
		.sum()
}

fn age(folder: &Path, seconds: u64) {
	fs::File::options()
		.write(true)
		.open(folder.join(INDEX))
		.unwrap()
		.set_modified(UNIX_EPOCH + Duration::from_secs(seconds))
		.unwrap();
}

fn entry(root: &Path, seconds: u64, size: u64) -> PathBuf {
	let folder = root.join(key(&seconds.to_le_bytes()));
	fs::create_dir_all(&folder).unwrap();
	fs::File::create(folder.join(INDEX))
		.unwrap()
		.set_len(size)
		.unwrap();
	age(&folder, seconds);
	folder
}

#[test]
fn opening_a_round_makes_it_the_last_one_evicted() {
	let dir = tempdir().unwrap();
	let root = dir.path();
	let save = save();
	write_in(root, &save, u64::MAX).unwrap();
	let folder = root.join(&save.key);
	let size = size(&folder);
	age(&folder, 10);
	let old = entry(root, 20, 5);
	let newer = entry(root, 30, 10);
	let found = find_in(root, &save.key).unwrap().unwrap();
	assert_eq!(
		load_snapshot(&found.folder, 0).unwrap().info(),
		found.snapshots[0]
	);
	drop(found);

	limit::trim(root, size + 15).unwrap();
	assert!(old.exists());
	limit::trim(root, size + 9).unwrap();
	assert!(!old.exists() && !newer.exists());
	assert!(folder.exists());
}

#[test]
fn the_snapshot_loader_holds_the_index_until_it_finishes() {
	let dir = tempdir().unwrap();
	let root = dir.path();
	let save = save();
	write_in(root, &save, u64::MAX).unwrap();
	let found = find_in(root, &save.key).unwrap().unwrap();
	let index = fs::File::options()
		.write(true)
		.open(found.folder.path.join(INDEX))
		.unwrap();
	assert!(matches!(
		index.try_lock(),
		Err(fs::TryLockError::WouldBlock)
	));
	drop(found);
	index.try_lock().unwrap();
}

#[test]
fn a_round_too_large_to_keep_leaves_no_partial_or_pointer() {
	let dir = tempdir().unwrap();
	let root = dir.path();
	let save = url_save();
	let keep = entry(root, 10, 1);
	write_in(root, &save, save.index.len() as u64 + 1).unwrap();
	assert!(keep.exists());
	assert!(!root.join(&save.key).exists());
	assert!(!root.join(format!("{}.partial", save.key)).exists());
	assert!(!pointer_path(root, URL).exists());
}

#[test]
fn lowering_the_limit_skips_oversized_rounds_before_evicting_others() {
	let dir = tempdir().unwrap();
	let root = dir.path();
	let old = entry(root, 10, 5);
	let keep = entry(root, 20, 10);
	let huge = entry(root, 30, 11);
	let partial = root.join(format!("{}.partial", key(b"unfinished")));
	fs::create_dir_all(&partial).unwrap();
	fs::write(partial.join(RESOURCES), b"partial").unwrap();
	let unrelated = root.join("other");
	fs::create_dir_all(&unrelated).unwrap();
	fs::write(unrelated.join(INDEX), b"unrelated").unwrap();

	limit::trim(root, 10).unwrap();
	assert!(!old.exists() && !huge.exists() && !partial.exists());
	assert!(keep.exists() && unrelated.join(INDEX).exists());
}

#[test]
fn url_pointers_count_toward_the_limit_and_go_with_the_round() {
	let dir = tempdir().unwrap();
	let root = dir.path();
	let save = url_save();
	write_in(root, &save, u64::MAX).unwrap();
	let folder = root.join(&save.key);
	let size = size(&folder);
	assert!(pointer_path(root, URL).exists());
	limit::trim(root, size).unwrap();
	assert!(!folder.exists());
	assert!(!pointer_path(root, URL).exists());
}

#[test]
fn failing_to_save_a_url_pointer_still_trims_the_cache() {
	let dir = tempdir().unwrap();
	let root = dir.path();
	let save = url_save();
	fs::write(root.join(URLS), b"not a directory").unwrap();
	let old = entry(root, 10, 1024);
	assert!(write_in(root, &save, 1024).is_err());
	assert!(!old.exists());
	assert!(root.join(&save.key).exists());
}
