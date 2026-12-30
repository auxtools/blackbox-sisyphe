//! The WebAssembly face of `Viewer`, for `tools/replay-viewer/worker.mjs`. It
//! has to run in a worker: `FileReaderSync`, which reads a `Blob` without an
//! await, only exists there, and the rest of this crate reads files the plain
//! blocking way.

use crate::{Plane, Rect, Viewer};
use js_sys::Uint8Array;
use std::{
	cell::RefCell,
	io::{self, Read, Seek, SeekFrom},
	rc::Rc,
};
use wasm_bindgen::prelude::wasm_bindgen;
use web_sys::{Blob, FileReaderSync};

/// A `Blob` (a `File` the page was given, or the part of a download that has
/// arrived) read from any offset. Each read copies just its own range, so a
/// recording of hundreds of MB never sits whole in WebAssembly memory. Every
/// clone shares one `Blob` slot, so `WebViewer::grow` lengthens them all.
#[derive(Clone)]
pub struct BlobReader {
	blob: Rc<RefCell<Blob>>,
	reader: FileReaderSync,
	position: u64,
}

fn js_error(err: wasm_bindgen::JsValue) -> io::Error {
	io::Error::other(format!("{err:?}"))
}

impl BlobReader {
	pub fn new(blob: Blob) -> Result<Self, String> {
		Ok(Self {
			blob: Rc::new(RefCell::new(blob)),
			reader: FileReaderSync::new().map_err(|err| format!("{err:?}"))?,
			position: 0,
		})
	}

	fn len(&self) -> u64 {
		self.blob.borrow().size() as u64
	}

	/// Swaps in the longer `Blob` of the same file; every clone sees it.
	pub fn grow(&self, blob: Blob) {
		*self.blob.borrow_mut() = blob;
	}
}

impl Read for BlobReader {
	fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
		let end = (self.position + buf.len() as u64).min(self.len());
		if end <= self.position {
			return Ok(0);
		}
		let slice = self
			.blob
			.borrow()
			.slice_with_f64_and_f64(self.position as f64, end as f64)
			.map_err(js_error)?;
		let bytes = self.reader.read_as_array_buffer(&slice).map_err(js_error)?;
		let n = (end - self.position) as usize;
		Uint8Array::new(&bytes).copy_to(&mut buf[..n]);
		self.position = end;
		Ok(n)
	}
}

impl Seek for BlobReader {
	fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
		let position = match to {
			SeekFrom::Start(at) => Some(at),
			SeekFrom::End(by) => self.len().checked_add_signed(by),
			SeekFrom::Current(by) => self.position.checked_add_signed(by),
		};
		self.position = position
			.ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "seek before the start"))?;
		Ok(self.position)
	}
}

/// Answers come back as JSON text, which the worker parses; no serde-to-JS
/// layer to keep in step with `Viewer`.
#[wasm_bindgen]
pub struct WebViewer(Viewer<BlobReader>);

#[wasm_bindgen]
impl WebViewer {
	/// The viewer, or `undefined` while `replay` is shorter than the file
	/// header. Nothing is read until `advance`.
	pub fn start(replay: Blob) -> Result<Option<WebViewer>, String> {
		let viewer = Viewer::start(BlobReader::new(replay)?)?;
		// this page reads no icon pack, and would draw the map without them
		if let Some(viewer) = &viewer
			&& !viewer.replay().icon_pack.is_empty()
		{
			return Err(format!(
				"this round's compiled icons were moved into {}, which only the native viewer \
				 reads",
				viewer.replay().icon_pack
			));
		}
		Ok(viewer.map(WebViewer))
	}

	/// Swaps in the longer `Blob` of the same file; every reader sees it.
	pub fn grow(&self, replay: Blob) {
		self.0.source().grow(replay);
	}

	/// Reads chunks until it has read at least `record_budget` records and
	/// returns how many chunks that was. `last` says no more will arrive.
	pub fn advance(&mut self, record_budget: u32, last: bool) -> Result<u32, String> {
		self.0.advance(record_budget.into(), last)
	}

	pub fn tick_count(&self) -> usize {
		self.0.tick_count()
	}

	pub fn ended(&self) -> bool {
		self.0.ended()
	}

	/// See `Viewer::progress`.
	pub fn progress(&self, from: usize) -> String {
		self.0.progress(from).to_string()
	}

	pub fn meta(&self) -> String {
		self.0.meta().to_string()
	}

	pub fn unlock(&self, key: &str) -> Result<String, String> {
		self.0.unlock(key).map(|names| names.to_string())
	}

	/// `rect` is `[x0, y0, x1, y1]`, `runechat` `[plane, range]`.
	pub fn frame(
		&mut self,
		tick: u32,
		rect: Vec<u32>,
		z: u32,
		follow: Option<String>,
		runechat: Option<Vec<i32>>,
	) -> Result<String, String> {
		let [x0, y0, x1, y1] = rect[..] else {
			return Err("rect is [x0, y0, x1, y1]".to_owned());
		};
		let rect = Rect { x0, y0, x1, y1, z };
		let runechat = match runechat.as_deref() {
			Some(&[plane, range]) => Some(Plane { plane, range }),
			Some(_) => return Err("runechat is [plane, range]".to_owned()),
			None => None,
		};
		self.0
			.frame(tick, rect, follow.as_deref(), runechat)
			.map(|frame| frame.to_string())
	}

	pub fn chat(&self, tick: u32, ckey: Option<String>) -> String {
		self.0.chat(tick, ckey.as_deref()).to_string()
	}

	pub fn picture(&self, n: usize) -> Result<String, String> {
		self.0.picture(n).map(|picture| picture.to_string())
	}

	pub fn icon_table(&mut self, id: u32) -> Result<String, String> {
		self.0.icon_table(id).map(|table| table.to_string())
	}

	pub fn icon_png(&mut self, id: u32) -> Result<Vec<u8>, String> {
		self.0.icon_png(id).map(<[u8]>::to_vec)
	}

	pub fn resource(&self, id: u32) -> Result<Vec<u8>, String> {
		self.0.resource_bytes(id).map(<[u8]>::to_vec)
	}
}
