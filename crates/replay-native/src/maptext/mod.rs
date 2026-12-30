mod effects;
mod glyph;
mod linked;
mod markup;
mod raster;
mod style;

use crate::{
	drawlist::DrawList,
	icons::IconSlot,
	sheets::{Sheet, cell_of},
	types::{FastMap, FastSet},
};
use dmi::icon::{Icon, IconState};
use image::RgbaImage;
pub use raster::Images;
use std::{
	hash::{Hash, Hasher},
	sync::Arc,
};

#[derive(Clone, Debug)]
pub struct Link {
	pub id: u32,
	pub href: Arc<str>,
	pub bounds: [i32; 4],
}

#[derive(Clone)]
pub struct Text {
	pub id: u32,
	pub sheet: Arc<Sheet>,
	pub origin: [i32; 2],
	pub links: Arc<[Link]>,
}

/// The client's own rule, under every map style: `\icon[x]` draws 16x16
/// unless the game says otherwise (tgstation's `width: auto` keeps its size).
const CLIENT_RULES: &str = "img.icon {width: 16px; height: 16px}\n";

pub struct Maptext {
	fonts: raster::Fonts,
	css: String,
	sheet: style::Sheet,
	cache: FastMap<u64, Text>,
	waiting: FastSet<u64>,
	next: u32,
}

/// A draw list entry's box, whose zero sides the draw list already filled.
pub fn size(boxed: [i16; 4]) -> [u32; 2] {
	[boxed[0], boxed[1]].map(|v| v.max(1) as u32)
}

/// The picture an `<img src=[0xc000NNN]>` in maptext draws: None while its
/// icon has not decoded, so the text is drawn again once it has. A failed one
/// is None too, since an icon pack dropped in later can still bring it; until
/// then the text leaves an empty square, as a missing icon does on the map.
fn inline_icon(
	slots: &FastMap<u32, IconSlot>,
	src: &str,
	state: &str,
	dir: u8,
	frame: u32,
) -> Option<RgbaImage> {
	let id = replay_format::maptext_icons(format!("src={src}").as_bytes()).next()?;
	let hole = || Some(RgbaImage::new(16, 16));
	let IconSlot::Ready(sheet) = slots.get(&id)? else {
		return None;
	};
	let Some(index) = sheet.state_of(state) else {
		return hole();
	};
	let cell = cell_of(&sheet.states[index], dir, None, Some(frame));
	sheet.cells(index).get(cell).cloned().or_else(hole)
}

pub fn key(text: &str, size: [u32; 2]) -> u64 {
	let mut h = rustc_hash::FxHasher::default();
	text.hash(&mut h);
	size.hash(&mut h);
	h.finish()
}

impl Default for Maptext {
	fn default() -> Self {
		Self {
			fonts: raster::Fonts::default(),
			css: String::new(),
			sheet: style::Sheet::parse(CLIENT_RULES),
			cache: FastMap::default(),
			waiting: FastSet::default(),
			next: 0,
		}
	}
}

impl Maptext {
	pub fn set_stylesheet(&mut self, css: &str) -> bool {
		if self.css == css {
			return false;
		}
		self.css = css.to_owned();
		self.sheet = style::Sheet::parse(&format!("{CLIENT_RULES}{css}"));
		self.clear();
		true
	}

	pub fn add_font(&mut self, bytes: &[u8]) -> bool {
		let font = bytes.starts_with(&[0, 1, 0, 0])
			|| bytes.starts_with(b"OTTO")
			|| bytes.starts_with(b"true");
		if font && self.fonts.add(bytes) {
			self.clear();
			return true;
		}
		false
	}

	pub fn retry(&mut self) {
		for key in self.waiting.drain() {
			self.cache.remove(&key);
		}
	}

	fn clear(&mut self) {
		self.cache.clear();
		self.waiting.clear();
	}

	pub fn get(&self, key: u64) -> Option<&Text> {
		self.cache.get(&key)
	}

	pub fn ensure(&mut self, text: &str, size: [u32; 2], images: Images) {
		let key = key(text, size);
		if self.cache.contains_key(&key) {
			return;
		}
		let items = markup::parse(text, &self.sheet);
		let rendered = raster::render(&self.fonts, &items, size, images);
		let icon = Icon {
			width: rendered.image.width(),
			height: rendered.image.height(),
			states: vec![IconState {
				images: vec![rendered.image],
				..IconState::default()
			}],
			..Icon::default()
		};
		self.next = self.next.wrapping_add(1);
		let id = 0x8000_0000 | (self.next & 0x7FFF_FFFF);
		if rendered.waiting {
			self.waiting.insert(key);
		}
		self.cache.insert(key, Text {
			id,
			sheet: Arc::new(Sheet::new(Arc::new(icon))),
			origin: rendered.origin,
			links: rendered.links.into(),
		});
	}

	/// Renders every text `list` draws that is not cached yet. Compose only
	/// reads the cache, so this runs before it.
	pub fn prepare(&mut self, list: &DrawList, slots: &FastMap<u32, IconSlot>) {
		let images = |src: &str, state: &str, dir: u8, frame: u32| {
			inline_icon(slots, src, state, dir, frame)
		};
		for entry in &list.arena {
			if let Some((text, boxed, _)) = &entry.text {
				self.ensure(text, size(*boxed), &images);
			}
		}
	}
}
