//! The browser's icon cache file, kept in the origin private file system. Its
//! reads and writes are blocking only through a sync access handle, which only
//! a dedicated worker may take, so the icon worker opens the file itself.

use crate::{
	icon_store::{IconStore, StoreFile},
	web::worker::scope,
};
use std::io;
use wasm_bindgen::{JsCast, JsValue};
use wasm_bindgen_futures::JsFuture;
use web_sys::{
	FileSystemDirectoryHandle, FileSystemFileHandle, FileSystemGetFileOptions,
	FileSystemReadWriteOptions, FileSystemSyncAccessHandle,
};

const FILE: &str = "icon-cache.bin";

struct Handle(FileSystemSyncAccessHandle);

fn io_error(err: JsValue) -> io::Error {
	io::Error::other(format!("{err:?}"))
}

fn at(pos: u64) -> FileSystemReadWriteOptions {
	let options = FileSystemReadWriteOptions::new();
	options.set_at(pos as f64);
	options
}

impl StoreFile for Handle {
	fn len(&self) -> io::Result<u64> {
		self.0.get_size().map(|size| size as u64).map_err(io_error)
	}

	fn read_at(&self, pos: u64, buf: &mut [u8]) -> io::Result<()> {
		let read = self
			.0
			.read_with_u8_array_and_options(buf, &at(pos))
			.map_err(io_error)?;
		if read as usize != buf.len() {
			return Err(io::ErrorKind::UnexpectedEof.into());
		}
		Ok(())
	}

	// flushed here, since a tab closed without a flush may lose the write
	fn write_at(&self, pos: u64, bytes: &[u8]) -> io::Result<()> {
		let wrote = self
			.0
			.write_with_u8_array_and_options(bytes, &at(pos))
			.map_err(io_error)?;
		if wrote as usize != bytes.len() {
			return Err(io::ErrorKind::WriteZero.into());
		}
		self.0.flush().map_err(io_error)
	}

	fn truncate(&self, len: u64) -> io::Result<()> {
		self.0.truncate_with_f64(len as f64).map_err(io_error)
	}
}

/// Opens the cache, creating it the first time. Another tab holding it fails
/// here, and this one runs without a cache.
pub async fn open_icon_store() -> Result<IconStore, String> {
	let failed = |err: JsValue| format!("{err:?}");
	let root: FileSystemDirectoryHandle =
		JsFuture::from(scope().navigator().storage().get_directory())
			.await
			.map_err(failed)?
			.unchecked_into();
	let options = FileSystemGetFileOptions::new();
	options.set_create(true);
	let file: FileSystemFileHandle =
		JsFuture::from(root.get_file_handle_with_options(FILE, &options))
			.await
			.map_err(failed)?
			.unchecked_into();
	let handle: FileSystemSyncAccessHandle = JsFuture::from(file.create_sync_access_handle())
		.await
		.map_err(failed)?
		.unchecked_into();
	IconStore::open(Box::new(Handle(handle.clone()))).map_err(|err| {
		// the next tab to open it would be refused for as long as this one
		// lived
		handle.close();
		err.to_string()
	})
}
