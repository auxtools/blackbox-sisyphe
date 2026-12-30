//! Rust bindings to `web/export.mjs` (WebCodecs H.264 encoder + Blob download).

use crate::mp4::{self, SampleMeta, TrackConfig};
use js_sys::{Float64Array, Uint8Array};
use wasm_bindgen::{JsValue, prelude::wasm_bindgen};

#[wasm_bindgen(module = "/web/export.mjs")]
extern "C" {
	pub fn webcodecs_supported() -> bool;
	#[wasm_bindgen(catch)]
	async fn create_encoder(
		width: u32,
		height: u32,
		fps: u32,
		bitrate: u32,
	) -> Result<JsValue, JsValue>;
	#[wasm_bindgen(catch)]
	async fn encode_rgba(
		session: &JsValue,
		rgba: &[u8],
		width: u32,
		height: u32,
		timestamp_us: f64,
		duration_us: f64,
		key_frame: bool,
	) -> Result<(), JsValue>;
	#[wasm_bindgen(catch)]
	async fn flush_encoder(session: &JsValue) -> Result<(), JsValue>;
	fn session_avcc(session: &JsValue) -> Uint8Array;
	fn session_metas(session: &JsValue) -> Float64Array;
	#[wasm_bindgen(catch)]
	fn save_mp4_download(
		session: &JsValue,
		filename: &str,
		header_bytes: &[u8],
	) -> Result<String, JsValue>;
	fn abort_encoder(session: &JsValue);
	async fn yield_macrotask();
}

fn js_err(err: JsValue) -> String {
	err.as_string()
		.or_else(|| {
			js_sys::Reflect::get(&err, &"message".into())
				.ok()
				.and_then(|v| v.as_string())
		})
		.unwrap_or_else(|| format!("{err:?}"))
}

pub struct WebEncoder {
	session: JsValue,
	width: u32,
	height: u32,
	fps: u32,
	closed: bool,
}

impl WebEncoder {
	pub async fn new(width: u32, height: u32, fps: u32, bitrate: u32) -> Result<Self, String> {
		let session = create_encoder(width, height, fps, bitrate)
			.await
			.map_err(js_err)?;
		Ok(Self {
			session,
			width,
			height,
			fps,
			closed: false,
		})
	}

	pub async fn encode(
		&mut self,
		rgba: &[u8],
		timestamp_us: u64,
		duration_us: u64,
		key_frame: bool,
	) -> Result<(), String> {
		encode_rgba(
			&self.session,
			rgba,
			self.width,
			self.height,
			timestamp_us as f64,
			duration_us as f64,
			key_frame,
		)
		.await
		.map_err(js_err)
	}

	pub async fn finish_and_save(mut self, filename: &str) -> Result<String, String> {
		flush_encoder(&self.session).await.map_err(js_err)?;
		self.closed = true;
		let avcc = session_avcc(&self.session).to_vec();
		let raw_metas = session_metas(&self.session).to_vec();
		let mut metas = Vec::with_capacity(raw_metas.len() / 4);
		for &[byte_len, ts, dur, key] in raw_metas.as_chunks::<4>().0 {
			metas.push(SampleMeta {
				byte_len: byte_len as u32,
				timestamp_us: ts as i64,
				duration_us: dur.max(0.0) as u64,
				is_key: key != 0.0,
			});
		}
		let header = mp4::mux_header(
			&TrackConfig {
				width: u16::try_from(self.width)
					.map_err(|_| "video width exceeds 65535".to_owned())?,
				height: u16::try_from(self.height)
					.map_err(|_| "video height exceeds 65535".to_owned())?,
				fps: self.fps,
				avcc,
			},
			&metas,
		)?;
		save_mp4_download(&self.session, filename, &header).map_err(js_err)
	}

	pub fn abort(mut self) {
		if !self.closed {
			abort_encoder(&self.session);
			self.closed = true;
		}
	}
}

impl Drop for WebEncoder {
	fn drop(&mut self) {
		if !self.closed {
			abort_encoder(&self.session);
			self.closed = true;
		}
	}
}

pub async fn yield_to_browser() {
	yield_macrotask().await;
}
