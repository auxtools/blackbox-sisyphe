//! The camera: the tile at the centre of the view (from 0, y up, fractions
//! allowed), its level, its zoom (screen pixels a map pixel) and the player
//! it follows. From `tools/replay-viewer/camera.mjs`, with the follow camera
//! and the view's placement from `main.mjs`'s `draw()` and `viewSetup`.

use crate::{
	drawlist::{Setup, screen_layout},
	glide,
	icons::IconSlot,
	world::World,
};
use replay_format::{AtomKind, FastMap};

pub const MIN_ZOOM: f32 = 0.5;
pub const MAX_ZOOM: f32 = 8.0;

pub struct Camera {
	pub x: f32,
	pub y: f32,
	pub z: u32,
	pub zoom: f32,
	/// Someone picked the zoom; until then it fits the view to the window.
	pub zoomed: bool,
	pub follow: Option<String>,
}

/// What shows, map pixels from the World's rect's bottom-left.
#[derive(Clone, Copy, Debug)]
pub struct ViewBox {
	pub x: f32,
	pub y: f32,
	pub w: f32,
	pub h: f32,
}

/// The followed player's screen in tiles from the view's bottom-left: HUD
/// objects outside the view widen it.
pub fn screen_of(world: &World, icons: &FastMap<u32, IconSlot>, tile: f32) -> Option<[i32; 4]> {
	let view = world.view.as_ref()?;
	let size = (i32::from(view.size[0]), i32::from(view.size[1]));
	Some(screen_layout(world, icons, size, (tile, tile), None).unwrap_or([0, 0, size.0, size.1]))
}

/// Where the HUD and the client's view sit, as `viewSetup`.
pub fn setup(world: &World, tile: f32) -> Setup {
	let Some(view) = &world.view else {
		return Setup::default();
	};
	let Some((vx, vy, _)) = view.virtual_eye_tile else {
		return Setup {
			sight: true,
			..Setup::default()
		};
	};
	let mid = [
		(vx as f32 - world.rect.x0 as f32) * tile,
		(vy as f32 - world.rect.y0 as f32) * tile,
	];
	let (w, h) = (i32::from(view.size[0]), i32::from(view.size[1]));
	let [px, py, pw, pz] = view.pixel.map(f32::from);
	Setup {
		screen_origin: [
			mid[0] - (w >> 1) as f32 * tile,
			mid[1] - (h >> 1) as f32 * tile,
		],
		shift: Some([px + pw, py + pz]),
		sight: true,
		..Setup::default()
	}
}

/// The follow camera: the middle of the followed player's screen, HUD
/// included, on the eye's tile with its glide. Returns the camera's tile and
/// the glide, which the HUD moves with so it stays put on screen.
pub fn follow(
	world: &World,
	icons: &FastMap<u32, IconSlot>,
	now: f64,
	tile: f32,
	tick_ms: f64,
) -> Option<(f32, f32, Option<[f32; 2]>)> {
	let client = world
		.follow
		.as_deref()
		.and_then(|ckey| world.clients.iter().find(|client| client.ckey == ckey));
	let center = world
		.view
		.as_ref()
		.and_then(|view| view.virtual_eye_tile)
		.or_else(|| client.and_then(|client| client.tile))?;
	let mover = match &world.view {
		Some(view) => view
			.virtual_eye
			.atom_kind()
			.and_then(|kind| world.get(kind, view.virtual_eye.id)),
		None => client
			.and_then(|client| client.mob)
			.and_then(|mob| world.get(AtomKind::Mob, mob)),
	};
	let glide = mover.and_then(|mover| glide::offset(world, mover, now, tile, tick_ms));
	let (vw, vh) = world.view.as_ref().map_or((1, 1), |view| {
		(i32::from(view.size[0]), i32::from(view.size[1]))
	});
	let [sx0, sy0, sx1, sy1] = screen_of(world, icons, tile).unwrap_or([0, 0, 1, 1]);
	// the view starts (size >> 1) tiles left of the eye's tile, so an even size
	// centres on the tile's edge
	let x = center.0 as f32 - (vw >> 1) as f32
		+ (sx0 + sx1) as f32 / 2.0
		+ glide.map_or(0.0, |g| g[0]) / tile;
	let y = center.1 as f32 - (vh >> 1) as f32
		+ (sy0 + sy1) as f32 / 2.0
		+ glide.map_or(0.0, |g| g[1]) / tile;
	Some((x, y, glide))
}

/// With no recorded view the screen spans the World's whole rect
/// (`World::view_size`), so the free camera's borrowed parallax sits at the
/// rect's middle: it scrolls with the map, then jumps back each time a new
/// rect arrives. This moves the screen's middle onto the camera's.
pub fn screen_shift(world: &World, x: f32, y: f32, tile: f32) -> Option<[f32; 2]> {
	if world.view.is_some() {
		return None;
	}
	let (w, h) = world.view_size();
	Some([
		(x - world.rect.x0 as f32 - w as f32 / 2.0) * tile,
		(y - world.rect.y0 as f32 - h as f32 / 2.0) * tile,
	])
}

/// The view's box in map pixels from the World's rect, for a camera at
/// (x, y) showing `screen` tiles.
pub fn view_box(world: &World, x: f32, y: f32, screen: (f32, f32), tile: f32) -> ViewBox {
	ViewBox {
		x: (x - screen.0 / 2.0 - world.rect.x0 as f32) * tile,
		y: (y - screen.1 / 2.0 - world.rect.y0 as f32) * tile,
		w: screen.0 * tile,
		h: screen.1 * tile,
	}
}
