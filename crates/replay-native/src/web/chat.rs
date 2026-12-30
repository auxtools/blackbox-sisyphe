//! The chat panel in a browser: `web/chat.mjs` on the page's `aside#chat`,
//! placed over the egui panel beside the canvas.

use crate::chat::ToPanel;
use eframe::egui;
use wasm_bindgen::prelude::wasm_bindgen;

#[wasm_bindgen(module = "/web/chat.mjs")]
extern "C" {
	fn show(payload: &str);
	fn picture(n: usize, url: Option<String>);
	fn place(x: f32, y: f32, width: f32, height: f32);
}

#[derive(Default)]
pub struct ChatPanel {
	/// Where it was last put, in CSS pixels; None while hidden.
	placed: Option<Option<egui::Rect>>,
}

impl ChatPanel {
	pub fn call(&mut self, call: ToPanel) {
		match call {
			ToPanel::Show(payload) => show(&payload),
			ToPanel::Picture(n, url) => picture(n, url),
		}
	}

	/// Puts the panel over `rect` (egui points), or hides it for `None`.
	pub fn place(&mut self, rect: Option<egui::Rect>, ctx: &egui::Context) {
		let rect = rect.map(|rect| rect * ctx.zoom_factor());
		if self.placed == Some(rect) {
			return;
		}
		self.placed = Some(rect);
		match rect {
			Some(rect) => place(rect.min.x, rect.min.y, rect.width(), rect.height()),
			None => place(0.0, 0.0, 0.0, 0.0),
		}
	}
}
