// SPDX-License-Identifier: MPL-2.0
//! Wayland has no X11-style child window for winit to give WebKitGTK.
//! Let GTK paint offscreen and copy only damaged frames into egui.

use crate::chat::ToPanel;
use eframe::egui::{self, PointerButton};
use gtk::{
	OffscreenWindow,
	prelude::{ContainerExt, GtkWindowExt, OffscreenWindowExt, WidgetExt},
};
use std::{
	cell::{Cell, RefCell},
	rc::Rc,
	time::Duration,
};
use webkit2gtk::{
	HardwareAccelerationPolicy, LoadEvent, PolicyDecisionExt, PolicyDecisionType, SettingsExt,
	WebContext, WebView, WebViewExt, gio,
};

pub struct ChatView {
	window: OffscreenWindow,
	view: WebView,
	loaded: Rc<Cell<bool>>,
	queue: Vec<String>,
	damaged: Rc<Cell<bool>>,
	texture: Option<egui::TextureHandle>,
	hover: Option<egui::Vec2>,
	timestamp: Rc<RefCell<String>>,
}

impl ChatView {
	pub fn new(_: &eframe::Frame, _: &egui::Context) -> Result<Self, String> {
		Self::open()
	}

	fn open() -> Result<Self, String> {
		gtk::init().map_err(|err| format!("chat panel: {err}"))?;
		let window = OffscreenWindow::new();
		let view = WebView::with_context(&WebContext::new_ephemeral());
		// An accelerated WebKit surface bypasses GTK's offscreen backing store.
		WebViewExt::settings(&view)
			.unwrap()
			.set_hardware_acceleration_policy(HardwareAccelerationPolicy::Never);
		let initial = Cell::new(true);
		view.connect_decide_policy(move |_, decision, kind| match kind {
			PolicyDecisionType::NavigationAction if initial.replace(false) => false,
			PolicyDecisionType::NavigationAction | PolicyDecisionType::NewWindowAction => {
				decision.ignore();
				true
			}
			_ => false,
		});
		let loaded = Rc::new(Cell::new(false));
		let ready = loaded.clone();
		view.connect_load_changed(move |_, event| {
			ready.set(event == LoadEvent::Finished);
		});
		let damaged = Rc::new(Cell::new(false));
		let dirty = damaged.clone();
		window.connect_damage_event(move |_, _| {
			dirty.set(true);
			false
		});
		window.add(&view);
		window.show_all();
		view.load_html(&super::page(), None);
		Ok(Self {
			window,
			view,
			loaded,
			damaged,
			queue: Vec::new(),
			texture: None,
			hover: None,
			timestamp: Rc::default(),
		})
	}

	fn evaluate(&self, script: &str) {
		self.view
			.evaluate_javascript(script, None, None, gio::Cancellable::NONE, |result| {
				if let Err(err) = result {
					eprintln!("chat panel: {err}");
				}
			});
	}

	pub fn call(&mut self, call: ToPanel) {
		let script = super::script(call);
		if self.loaded.get() {
			self.evaluate(&script);
		} else {
			self.queue.push(script);
		}
	}

	fn pump(&mut self) {
		// winit owns the main loop. Bound the work here so a busy page
		// cannot keep the next map frame waiting.
		for _ in 0..32 {
			if !gtk::events_pending() {
				break;
			}
			gtk::main_iteration_do(false);
		}
		if self.loaded.get() {
			for script in std::mem::take(&mut self.queue) {
				self.evaluate(&script);
			}
		}
	}

	// GTK never sees the pointer. Ask the page which row is under it,
	// including when a new line scrolls under a stationary pointer.
	fn timestamp(&mut self, response: &egui::Response) {
		let pos = response.hover_pos().map(|pos| pos - response.rect.min);
		if self.hover != pos || self.damaged.get() {
			self.hover = pos;
			self.timestamp = Rc::default();
			if let Some(pos) = pos
				&& self.loaded.get()
			{
				let timestamp = self.timestamp.clone();
				let script = format!(
					"document.elementFromPoint({}, {})?.closest('.ChatMessage')?.title ?? ''",
					pos.x, pos.y
				);
				self.view.evaluate_javascript(
					&script,
					None,
					None,
					gio::Cancellable::NONE,
					move |result| {
						if let Ok(value) = result {
							timestamp.replace(value.to_string());
						}
					},
				);
			}
		}
		let text = self.timestamp.borrow();
		if !text.is_empty() {
			response.clone().on_hover_text_at_pointer(text.as_str());
		}
	}

	fn scroll(&self, delta: f32) {
		if delta != 0. && self.loaded.get() {
			self.evaluate(&format!(
				"document.getElementById('chat').scrollBy(0, {})",
				-delta
			));
		}
	}

	fn selection(&self, response: &egui::Response) {
		if !self.loaded.get() {
			return;
		}
		let ctx = &response.ctx;
		let primary = PointerButton::Primary;
		let dragging = response.dragged_by(primary);
		if response.hovered() || dragging {
			ctx.set_cursor_icon(egui::CursorIcon::Text);
		}
		let select = |pos: egui::Pos2, action: &str| {
			let point = pos - response.rect.min;
			self.evaluate(&format!(
				"chat.select({}, {}, '{action}')",
				point.x, point.y
			));
		};
		if response.drag_started_by(primary)
			&& let Some(origin) = ctx.input(|i| i.pointer.press_origin())
		{
			select(origin, "start");
		}
		if (dragging || response.drag_stopped_by(primary))
			&& let Some(pos) = ctx.input(|i| i.pointer.interact_pos())
		{
			select(pos, "extend");
		} else if response.double_clicked()
			&& let Some(pos) = response.interact_pointer_pos()
		{
			select(pos, "word");
		} else if response.clicked() || response.clicked_elsewhere() {
			self.evaluate("document.getSelection().removeAllRanges()");
		}
		// Leave copy to a focused text field, e.g. the player search box.
		if !ctx.egui_wants_keyboard_input() && ctx.input(|i| i.events.contains(&egui::Event::Copy))
		{
			let ctx = ctx.clone();
			self.view.evaluate_javascript(
				"document.getSelection().toString()",
				None,
				None,
				gio::Cancellable::NONE,
				move |result| {
					if let Ok(value) = result {
						let text = value.to_string();
						if !text.is_empty() {
							ctx.copy_text(text);
						}
					}
				},
			);
		}
	}

	pub fn paint(&mut self, response: Option<egui::Response>, ctx: &egui::Context) {
		self.pump();
		let Some(response) = response else { return };
		ctx.request_repaint_after(Duration::from_millis(20));
		let rect = response.rect;
		let scale = ctx.pixels_per_point() / self.window.scale_factor() as f32;
		let size = (rect.size() * scale).round();
		self.window
			.set_size_request(size.x.max(1.) as i32, size.y.max(1.) as i32);
		self.view.set_zoom_level(scale as f64);
		let delta = if response.dragged_by(PointerButton::Middle) {
			response.drag_delta().y
		} else if response.hovered() {
			ctx.input(|i| i.smooth_scroll_delta.y)
		} else {
			0.
		};
		self.scroll(delta);
		self.selection(&response);
		if !response.dragged() {
			self.timestamp(&response);
		}
		if self.damaged.replace(false)
			&& let Some(pixels) = self.window.pixbuf()
		{
			let size = [pixels.width() as usize, pixels.height() as usize];
			let bytes = pixels.read_pixel_bytes();
			let image = egui::ColorImage::from_rgba_unmultiplied(size, &bytes);
			let options = egui::TextureOptions::LINEAR;
			match &mut self.texture {
				Some(texture) => texture.set(image, options),
				None => self.texture = Some(ctx.load_texture("chat", image, options)),
			}
		}
		if let Some(texture) = &self.texture {
			ctx.layer_painter(response.layer_id)
				.with_clip_rect(rect)
				.image(
					texture.id(),
					rect,
					egui::Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(1., 1.)),
					egui::Color32::WHITE,
				);
		}
	}
}

impl Drop for ChatView {
	fn drop(&mut self) {
		self.window.close();
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	use std::{thread, time::Instant};

	#[test]
	#[ignore = "needs a display and WebKitGTK"]
	fn chat_paints_scrolls_and_copies_across_a_feed_update() {
		let ctx = egui::Context::default();
		let mut panel = ChatView::open().unwrap();
		let payload = serde_json::json!({
			"file": 1, "title": "everyone",
			"lines": [{
				"index": 0, "ms": 0, "html": true, "images": [["icon", 7]],
				"text": concat!(
					"<div style='height:400px;background:lime;line-height:40px'>",
					"hello <b>Wayland</b></div>",
					"<div style='height:400px;background:red'>",
					"<img src='icon' width='200' height='400'></div>"
				)
			}]
		});
		panel.call(ToPanel::Show(payload.to_string()));
		let mut origin = egui::Pos2::ZERO;
		for (width, color) in [
			(320, egui::Color32::RED),
			(320, egui::Color32::BLUE),
			(240, egui::Color32::GREEN),
		] {
			let start = Instant::now();
			loop {
				let mut output = ctx.run_ui(Default::default(), |ui| {
					let (_, response) = ui.allocate_exact_size(
						egui::vec2(width as f32, 160.),
						egui::Sense::click_and_drag(),
					);
					origin = response.rect.min;
					panel.paint(Some(response), &ctx);
				});
				let found = output.textures_delta.set.iter().any(|(id, delta)| {
					let egui::ImageData::Color(image) = &delta[0].image;
					panel.texture.as_ref().is_some_and(|t| t.id() == *id)
						&& image.size == [width, 160]
						&& image[(100, 80)] == color
				});
				output.textures_delta.clear();
				if found {
					break;
				}
				assert!(
					start.elapsed() < Duration::from_secs(10),
					"waiting for {color:?}"
				);
				thread::sleep(Duration::from_millis(10));
			}
			if color == egui::Color32::RED {
				let blue = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAIAAACQd1PeAAAADElEQVR4nGNgYPgPAAEDAQAIicLsAAAAAElFTkSuQmCC";
				panel.call(ToPanel::Picture(7, Some(blue.to_owned())));
			} else {
				panel.scroll(1000.);
			}
		}
		// Drag across the formatting boundary, refresh the feed, then
		// exercise the same copy event egui-winit sends for Ctrl+C.
		let start = origin + egui::vec2(10., 50.);
		let end = origin + egui::vec2(180., 50.);
		let button = |pos, pressed| egui::Event::PointerButton {
			pos,
			button: PointerButton::Primary,
			pressed,
			modifiers: Default::default(),
		};
		let highlighted = Cell::new(false);
		let frame = |panel: &mut ChatView, events| {
			let input = egui::RawInput {
				events,
				..Default::default()
			};
			let mut output = ctx.run_ui(input, |ui| {
				let (_, response) =
					ui.allocate_exact_size(egui::vec2(240., 160.), egui::Sense::click_and_drag());
				panel.paint(Some(response), &ctx);
			});
			for delta in output.textures_delta.set.values().flatten() {
				let egui::ImageData::Color(image) = &delta.image;
				// WebKit blends the selection color with the row background.
				if image.size == [240, 160]
					&& image
						.pixels
						.iter()
						.any(|p| p.r() < 100 && p.b() > 150 && p.g() > 80)
				{
					highlighted.set(true);
				}
			}
			output.textures_delta.clear();
			output
				.platform_output
				.commands
				.into_iter()
				.find_map(|cmd| match cmd {
					egui::OutputCommand::CopyText(text) => Some(text),
					_ => None,
				})
		};
		frame(&mut panel, vec![
			egui::Event::PointerMoved(start),
			button(start, true),
		]);
		frame(&mut panel, vec![egui::Event::PointerMoved(end)]);
		frame(&mut panel, vec![button(end, false)]);
		panel.call(ToPanel::Show(payload.to_string()));
		let copy = |panel: &mut ChatView| {
			let mut copied = frame(panel, vec![egui::Event::Copy]);
			let deadline = Instant::now() + Duration::from_secs(3);
			while (copied.is_none() || !highlighted.get()) && Instant::now() < deadline {
				thread::sleep(Duration::from_millis(10));
				copied = frame(panel, vec![]).or(copied);
			}
			copied
		};
		assert_eq!(copy(&mut panel).as_deref(), Some("hello Wayland"));
		assert!(highlighted.get(), "WebKit did not paint the selection");

		let word = start + egui::vec2(14., 0.);
		for _ in 0..2 {
			frame(&mut panel, vec![
				egui::Event::PointerMoved(word),
				button(word, true),
			]);
			frame(&mut panel, vec![button(word, false)]);
		}
		assert_eq!(copy(&mut panel).as_deref(), Some("hello"));
	}
}
