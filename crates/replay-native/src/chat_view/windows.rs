// SPDX-License-Identifier: MPL-2.0
//! The chat panel on the desktop: a WebView2 child window over an egui side
//! panel, the engine BYOND 516 draws its own chat in, showing `web/chat.mjs`.

use crate::chat::ToPanel;
use eframe::egui;
use std::{
	cell::Cell,
	rc::Rc,
	sync::atomic::{AtomicBool, Ordering},
};
use wry::{
	NewWindowResponse, PageLoadEvent, Rect, WebContext, WebView, WebViewBuilder,
	dpi::{PhysicalPosition, PhysicalSize},
};

pub struct ChatView {
	webview: WebView,
	rect: Option<egui::Rect>,
	visible: bool,
	loaded: Rc<Cell<bool>>,
	/// Calls made before the page loaded, sent once it has.
	queue: Vec<String>,
}

impl ChatView {
	pub fn new(frame: &eframe::Frame, ctx: &egui::Context) -> Result<Self, String> {
		let loaded = Rc::new(Cell::new(false));
		let on_load = {
			let loaded = loaded.clone();
			let ctx = ctx.clone();
			move |event, _url| {
				if matches!(event, PageLoadEvent::Finished) {
					loaded.set(true);
					ctx.request_repaint();
				}
			}
		};
		let first = AtomicBool::new(true);
		// beside the read-in cache, rather than WebView2's default beside the
		// exe
		let mut context =
			WebContext::new(crate::cache::root().map(|root| root.with_file_name("webview")));
		let webview = WebViewBuilder::new_with_web_context(&mut context)
			.with_html(super::page())
			// only the page itself: a link in a message goes nowhere
			.with_navigation_handler(move |_url| first.swap(false, Ordering::Relaxed))
			.with_new_window_req_handler(|_url, _features| NewWindowResponse::Deny)
			.with_on_page_load_handler(on_load)
			.with_devtools(false)
			.with_focused(false)
			.build_as_child(frame)
			.map_err(|err| format!("chat panel: {err}"))?;
		Ok(Self {
			webview,
			rect: None,
			visible: true,
			loaded,
			queue: Vec::new(),
		})
	}

	pub fn call(&mut self, call: ToPanel) {
		self.queue.push(super::script(call));
		self.flush();
	}

	fn flush(&mut self) {
		if !self.loaded.get() {
			return;
		}
		for script in self.queue.drain(..) {
			let _ = self.webview.evaluate_script(&script);
		}
	}

	/// Puts the panel over `rect` (egui points), or hides it for `None`.
	pub fn place(&mut self, rect: Option<egui::Rect>, ctx: &egui::Context) {
		self.flush();
		let visible = rect.is_some();
		if visible != self.visible {
			let _ = self.webview.set_visible(visible);
			self.visible = visible;
		}
		let Some(rect) = rect.filter(|rect| Some(*rect) != self.rect) else {
			return;
		};
		self.rect = Some(rect);
		let physical = rect * ctx.pixels_per_point();
		let _ = self.webview.set_bounds(Rect {
			position: PhysicalPosition::new(
				physical.min.x.round() as i32,
				physical.min.y.round() as i32,
			)
			.into(),
			size: PhysicalSize::new(
				physical.width().round().max(1.0) as u32,
				physical.height().round().max(1.0) as u32,
			)
			.into(),
		});
	}
}
