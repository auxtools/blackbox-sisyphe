//! One tick inside a rectangle, copied out of `State` the way the draw list
//! reads it: what `replay_world.mjs` builds from a worker answer, without the
//! JSON. It also does the work of replay-view's `frame.rs` (`select`) and the
//! player logic in `Viewer::frame`. Tiles count from 0 with y going up.

use crate::anim::{AnimRec, message};
use replay_format::{
	Appearance, AtomKind, FastMap, FastSet, Filter, NO_MOB, NONE, Ref,
	state::{Animated, State},
};
use replay_view::{Players, Rect, Replay, cell_of, thing_tile, tile_of};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeSet, sync::Arc};

const IMAGE_TAG: u8 = 0x0D;
const DIR_SET: u64 = 0x200;
const OVERRIDE: u64 = 0x40000;
pub const OPAQUE: u64 = 0x1;

/// An appearance as the draw list reads it, its strings looked up. Fields
/// keep their defaults where the browser's `appearanceOf` leaves them off.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Look {
	pub name: Arc<str>,
	pub icon: Option<u32>,
	pub icon_state: Arc<str>,
	pub maptext: Arc<str>,
	/// maptext_width, maptext_height, maptext_x, maptext_y
	pub maptext_box: [i16; 4],
	pub dir: u8,
	/// opacity, appearance_flags and the rest, as BYOND packs them.
	pub flags: u64,
	pub layer: f32,
	pub plane: i32,
	/// In the order BYOND sends them, sorted by layer.
	pub overlays: Arc<[u32]>,
	pub underlays: Arc<[u32]>,
	pub screen_loc: Arc<str>,
	pub invisibility: i32,
	/// 0xAABBGGRR; white when it has no color.
	pub rgba: u32,
	pub cm: Option<[f32; 20]>,
	/// pixel_x, pixel_y, pixel_w, pixel_z
	pub offset: [i32; 4],
	pub icon_wz: [i32; 2],
	pub transform: Option<[f32; 6]>,
	pub blend_mode: u8,
	pub glide_size: f32,
	pub render_source: Option<Arc<str>>,
	pub render_target: Option<Arc<str>>,
	pub filters: Arc<[Filter]>,
	pub vis_flags: u16,
}

pub const WHITE: u32 = 0xFFFF_FFFF;

impl Look {
	/// DM's appearance_flags: bits 21 up of the low word, TILE_MOVER in bit 0
	/// of the high one.
	pub fn appearance_flags(&self) -> u32 {
		((self.flags as u32) >> 21) | (((self.flags >> 32) as u32) << 11)
	}

	pub fn dir_set(&self) -> bool {
		self.flags & DIR_SET != 0
	}

	pub fn overrides(&self) -> bool {
		self.flags & OVERRIDE != 0
	}
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Member {
	Atom(AtomKind, u32),
	Turf { cell: u32, x: u32, y: u32, z: u32 },
	Image(u32),
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct FlickInfo {
	pub state: Arc<str>,
	pub icon: Option<u32>,
	/// Unix ms of its tick.
	pub t: f64,
}

/// An obj or mob in the World.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Thing {
	pub kind: AtomKind,
	pub id: u32,
	pub app: u32,
	pub dir: u8,
	pub pixel: [i32; 4],
	pub step: [f32; 2],
	/// bound_x, bound_y, bound_width, bound_height. None in a file from before
	/// v4.
	pub bounds: Option<[i32; 4]>,
	/// When its icon or icon_state last changed, unix ms.
	pub app_t: Option<f64>,
	/// The tile it stands on, None when it is inside something or nowhere.
	pub tile: Option<(u32, u32, u32)>,
	pub vis: Vec<Member>,
	pub glide: Option<crate::glide::Glide>,
	pub particles: Option<Arc<crate::particles::Set>>,
}

impl Thing {
	pub fn cardinal(&self) -> Option<u8> {
		(self.dir != 0 && self.dir & (self.dir - 1) == 0).then_some(self.dir)
	}
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ImageInfo {
	pub id: u32,
	pub app: u32,
	pub loc: Member,
	pub vis: Vec<Member>,
}

/// An `/image` a `vis_contents` list names.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct VisImage {
	pub app: u32,
	pub tile: Option<(u32, u32, u32)>,
	pub vis: Vec<Member>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ViewInfo {
	pub mob: u32,
	pub eye: Ref,
	pub virtual_eye: Ref,
	pub virtual_eye_tile: Option<(u32, u32, u32)>,
	pub size: [u16; 2],
	pub margins: [u16; 4],
	pub pixel: [i16; 4],
	pub flags: u64,
	pub glide: [f32; 2],
	pub perspective: u8,
	pub sight: u16,
	pub see_invisible: u8,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ClientInfo {
	pub ckey: String,
	pub online: bool,
	pub mob: Option<u32>,
	/// The name game code gave the mob, else the one its appearance carries.
	pub name: Option<String>,
	/// The appearance's name, only when `name` is a given one that differs.
	pub game_name: Option<String>,
	pub tile: Option<(u32, u32, u32)>,
}

/// What a World is built for.
#[derive(Clone, Debug, PartialEq)]
pub struct Request {
	pub tick: u32,
	pub rect: Rect,
	pub follow: Option<String>,
	/// The free camera draws through a borrowed player's plane masters instead
	/// of the game's built-in ones (`planecube.rs`).
	pub player_planes: bool,
}

#[derive(Serialize, Deserialize)]
pub struct World {
	pub tick: u32,
	pub time_ms: f64,
	pub map: (u32, u32, u32),
	/// From the world's `map_format`; a file from before v4 does not say, and
	/// is top-down.
	pub map_type: crate::map_types::MapType,
	/// The rect it holds, moved onto the followed player's view.
	pub rect: Rect,
	pub follow: Option<String>,
	pub player_planes: bool,
	/// To a Web Worker it crosses on its own (`wire.rs`).
	#[serde(skip)]
	pub appearances: FastMap<u32, Arc<Look>>,
	pub client_app: Option<u32>,
	/// cell -> appearance: the rect's own turfs, and the ones its vis_contents
	/// show from elsewhere.
	pub cells: FastMap<u32, u32>,
	/// cell -> area id, for the cells above whose area the file knows.
	pub areas: FastMap<u32, u32>,
	/// area id -> appearance.
	pub area_apps: FastMap<u32, u32>,
	pub turf_vis: FastMap<u32, Vec<Member>>,
	pub turf_apps: FastMap<u32, u32>,
	pub objs: FastMap<u32, Thing>,
	pub mobs: FastMap<u32, Thing>,
	/// Each cell's objs and mobs, by slot.
	pub on_cell: FastMap<u32, Vec<(AtomKind, u32)>>,
	pub images: Vec<ImageInfo>,
	pub images_on: FastMap<(AtomKind, u32), Vec<usize>>,
	pub turf_images: FastMap<u32, Vec<usize>>,
	pub vis_images: FastMap<u32, VisImage>,
	/// animate() chains by target, as the message the server sent for them.
	pub anims: FastMap<Ref, Arc<AnimRec>>,
	/// The latest flick on each obj, mob, turf and image it holds.
	pub flicks: FastMap<Ref, FlickInfo>,
	/// The client.screen objects drawn.
	pub screen: Vec<(AtomKind, u32)>,
	pub view: Option<ViewInfo>,
	pub camera: Option<crate::glide::Glide>,
	pub clients: Vec<ClientInfo>,
	/// Every icon the World's appearances and flicks name.
	pub icons: BTreeSet<u32>,
	/// The world's `icon_size`, None for a file from before v4.
	pub icon_size: Option<[u16; 2]>,
}

/// The tile size in pixels: the header's `icon_size`, else `fallback` (the
/// `--tile` flag). The draw list and the camera take square tiles only, so a
/// world shaped otherwise is refused rather than drawn wrong.
pub fn tile_size(icon_size: Option<[u16; 2]>, fallback: f32) -> Result<f32, String> {
	match icon_size {
		Some([width, height]) if width == height => Ok(f32::from(width)),
		Some([width, height]) => Err(format!(
			"icon_size {width}x{height}: the viewer draws square tiles only"
		)),
		None => Ok(fallback),
	}
}

impl World {
	pub fn tile(&self, fallback: f32) -> Result<f32, String> {
		tile_size(self.icon_size, fallback)
	}

	pub fn get(&self, kind: AtomKind, id: u32) -> Option<&Thing> {
		match kind {
			AtomKind::Obj => self.objs.get(&id),
			AtomKind::Mob => self.mobs.get(&id),
		}
	}

	pub fn get_mut(&mut self, kind: AtomKind, id: u32) -> Option<&mut Thing> {
		match kind {
			AtomKind::Obj => self.objs.get_mut(&id),
			AtomKind::Mob => self.mobs.get_mut(&id),
		}
	}

	pub fn app(&self, id: u32) -> Option<&Arc<Look>> {
		self.appearances.get(&id)
	}

	pub fn cell(&self, x: u32, y: u32, z: u32) -> u32 {
		x + self.map.0 * (y + self.map.1 * z)
	}

	/// The turf's appearance on a tile, None for no turf or one not held.
	pub fn turf_at(&self, x: u32, y: u32, z: u32) -> Option<u32> {
		let cell = self.cell(x, y, z);
		self.turf_apps
			.get(&cell)
			.or_else(|| self.cells.get(&cell))
			.copied()
			.filter(|&app| app != NONE)
	}

	pub fn name_of(&self, member: Member) -> Arc<str> {
		let (app, images) = match member {
			Member::Atom(kind, id) => (
				self.get(kind, id).map(|t| t.app),
				self.images_on.get(&(kind, id)),
			),
			Member::Turf { cell, .. } => {
				(self.cells.get(&cell).copied(), self.turf_images.get(&cell))
			}
			Member::Image(id) => (self.vis_images.get(&id).map(|img| img.app), None),
		};
		images
			.into_iter()
			.flatten()
			.filter_map(|&i| self.app(self.images[i].app))
			.find(|a| a.overrides() && !a.name.is_empty())
			.or_else(|| app.and_then(|id| self.app(id)))
			.map_or_else(|| Arc::from(""), |a| a.name.clone())
	}

	/// The view the HUD lays out over: the followed player's, else the rect.
	pub fn view_size(&self) -> (i32, i32) {
		match &self.view {
			Some(view) => (i32::from(view.size[0]), i32::from(view.size[1])),
			None => (
				(self.rect.x1 - self.rect.x0 + 1) as i32,
				(self.rect.y1 - self.rect.y0 + 1) as i32,
			),
		}
	}

	pub fn things(&self) -> impl Iterator<Item = &Thing> {
		self.objs.values().chain(self.mobs.values())
	}

	/// The obj or mob is here and has a particle set.
	pub fn has_particles(&self, owner: Ref) -> bool {
		owner
			.atom_kind()
			.and_then(|kind| self.get(kind, owner.id))
			.is_some_and(|thing| thing.particles.is_some())
	}
}

/// Keeps converted appearances from tick to tick: an appearance never changes
/// once defined, so one with the same body keeps its `Look`.
#[derive(Default)]
pub struct Looks {
	held: FastMap<u32, (Arc<Appearance>, Arc<Look>)>,
	/// What `planecube::add` made, by id.
	pub(crate) made: FastMap<u32, Arc<Look>>,
}

impl Looks {
	fn get(&mut self, id: u32, body: &Arc<Appearance>, state: &State) -> Arc<Look> {
		if let Some((was, look)) = self.held.get(&id)
			&& Arc::ptr_eq(was, body)
		{
			return look.clone();
		}
		let look = Arc::new(convert(state, body));
		self.held.insert(id, (body.clone(), look.clone()));
		look
	}
}

fn text(state: &State, id: u32) -> Arc<str> {
	state.string(id).map_or_else(
		|| Arc::from(""),
		|bytes| String::from_utf8_lossy(bytes).into(),
	)
}

fn some_text(state: &State, id: u32) -> Option<Arc<str>> {
	Some(text(state, id)).filter(|text| !text.is_empty())
}

/// BYOND sorts these lists by raw layer when it sends an appearance, stably
/// (frame.rs `by_layer`).
fn by_layer(state: &State, mut ids: Vec<u32>) -> Arc<[u32]> {
	let layer = |id: &u32| state.appearances.get(id).map_or(0.0, |body| body.layer);
	ids.sort_by(|a, b| layer(a).total_cmp(&layer(b)));
	ids.into()
}

fn convert(state: &State, body: &Appearance) -> Look {
	Look {
		name: text(state, body.name),
		icon: (body.icon != NONE).then_some(body.icon),
		icon_state: text(state, body.icon_state),
		maptext: text(state, body.maptext),
		maptext_box: [
			body.maptext_width as i16,
			body.maptext_height as i16,
			body.maptext_x,
			body.maptext_y,
		],
		dir: body.dir,
		flags: body.flags,
		layer: body.layer,
		plane: i32::from(body.plane),
		overlays: by_layer(state, body.overlays.clone()),
		underlays: by_layer(state, body.underlays.iter().rev().copied().collect()),
		screen_loc: text(state, body.screen_loc),
		invisibility: i32::from(body.invisibility),
		rgba: body.color,
		cm: body.color_matrix,
		offset: body.pixel.map(i32::from),
		icon_wz: [i32::from(body.icon_w), i32::from(body.icon_z)],
		transform: body.transform,
		blend_mode: body.blend_mode,
		glide_size: body.glide_size,
		render_source: some_text(state, body.render_source),
		render_target: some_text(state, body.render_target),
		filters: body.filters.as_slice().into(),
		vis_flags: body.vis_flags,
	}
}

fn member(state: &State, thing: Ref) -> Option<Member> {
	match thing.atom_kind() {
		Some(kind) => Some(Member::Atom(kind, thing.id)),
		None if thing.tag == Ref::TURF => {
			let (x, y, z) = tile_of(state, thing.id);
			Some(Member::Turf {
				cell: thing.id,
				x,
				y,
				z,
			})
		}
		None if thing.tag == IMAGE_TAG => Some(Member::Image(thing.id)),
		None => None,
	}
}

fn members(state: &State, list: &[Ref]) -> Vec<Member> {
	list.iter()
		.filter_map(|&thing| member(state, thing))
		.collect()
}

#[derive(Default)]
struct Selected {
	cells: BTreeSet<u32>,
	atoms: BTreeSet<(u8, u32)>,
	vis_images: BTreeSet<u32>,
}

/// What the rect draws, as `frame.rs`'s `select`: its turfs and the objs and
/// mobs on them, and everything a vis_contents list among those pulls in.
/// `seeds` are drawn wherever they are.
fn select(state: &State, rect: Rect, seeds: &[Ref]) -> Selected {
	let (maxx, maxy, maxz) = state.map_size;
	let mut pending = seeds.to_vec();
	if rect.z < u32::from(maxz) {
		for y in rect.y0..=rect.y1.min(u32::from(maxy).saturating_sub(1)) {
			for x in rect.x0..=rect.x1.min(u32::from(maxx).saturating_sub(1)) {
				pending.push(Ref {
					tag: Ref::TURF,
					id: cell_of(state, x, y, rect.z),
				});
			}
		}
	}
	let mut out = Selected::default();
	let mut seen = FastSet::default();
	while let Some(thing) = pending.pop() {
		if !seen.insert(thing) {
			continue;
		}
		match thing.atom_kind() {
			Some(kind) if state.atoms.contains_key(&(kind, thing.id)) => {
				out.atoms.insert((thing.tag, thing.id));
			}
			Some(_) => continue,
			None if thing.tag == Ref::TURF && (thing.id as usize) < state.cells.len() => {
				out.cells.insert(thing.id);
				pending.extend(state.on_cell.get(&thing.id).into_iter().flatten());
			}
			None if thing.tag == IMAGE_TAG => {
				let Some(image) = state.images.get(&thing.id) else {
					continue;
				};
				out.vis_images.insert(thing.id);
				pending.extend(&image.vis);
			}
			None => continue,
		}
		pending.extend(state.vis_contents.get(&thing).into_iter().flatten());
	}
	out
}

/// The appearances the World shows, through overlays and underlays too.
fn reachable(
	state: &State,
	looks: &mut Looks,
	start: impl Iterator<Item = u32>,
) -> FastMap<u32, Arc<Look>> {
	let mut shown = FastMap::default();
	let mut pending: Vec<u32> = start.collect();
	while let Some(id) = pending.pop() {
		if shown.contains_key(&id) {
			continue;
		}
		let Some(body) = state.appearances.get(&id) else {
			continue;
		};
		pending.extend(body.overlays.iter().chain(&body.underlays));
		shown.insert(id, looks.get(id, body, state));
	}
	shown
}

fn anim_steps(animated: &Animated) -> impl Iterator<Item = u32> + '_ {
	replay_view::animation_appearances(animated)
}

pub fn build(
	state: &State,
	replay: &Replay,
	players: &Players,
	request: &Request,
	looks: &mut Looks,
) -> World {
	let follow = request.follow.as_deref();
	let view_of = |ckey: &str| {
		state
			.views
			.values()
			.find(|view| view.ckey == ckey.as_bytes())
	};
	// the View says what BYOND had; a Client record is what DM said
	let mob_of = |ckey: &str| {
		view_of(ckey)
			.map(|view| view.mob)
			.or_else(|| players.get(ckey).copied().filter(|&slot| slot != NO_MOB))
	};
	let tile = |ckey: &str| thing_tile(state, Ref::atom(AtomKind::Mob, mob_of(ckey)?));
	let followed = follow.and_then(view_of);
	let center = match followed {
		Some(view) => thing_tile(state, view.virtual_eye),
		None => follow.and_then(tile),
	};
	let mut rect = request.rect;
	if let Some((x, y, z)) = center {
		let (w, h) = (rect.x1 - rect.x0, rect.y1 - rect.y0);
		rect = Rect {
			x0: x.saturating_sub(w / 2),
			y0: y.saturating_sub(h / 2),
			x1: x.saturating_sub(w / 2) + w,
			y1: y.saturating_sub(h / 2) + h,
			z,
		};
	}
	let given_name = |slot: u32| {
		let given = state.mob_names.get(&slot)?;
		Some(String::from_utf8_lossy(given).into_owned())
	};
	let game_name = |slot: u32| {
		let atom = state.atoms.get(&(AtomKind::Mob, slot))?;
		let name = state.appearances.get(&atom.appearance)?.name;
		Some(String::from_utf8_lossy(state.string(name)?).into_owned()).filter(|n| !n.is_empty())
	};
	let clients = replay
		.ckeys
		.iter()
		.map(|ckey| {
			let slot = mob_of(ckey);
			let given = slot.and_then(given_name);
			let game = slot.and_then(game_name);
			ClientInfo {
				ckey: ckey.clone(),
				online: players.contains_key(ckey) || view_of(ckey).is_some(),
				mob: slot,
				game_name: game
					.clone()
					.filter(|game| given.as_ref().is_some_and(|given| given != game)),
				name: given.or(game),
				tile: tile(ckey),
			}
		})
		.collect();

	// the screen of the followed player, else the first whose eye is on the
	// rect's level, else the first in the game, else the first with a View
	let eye_z = |view: &replay_format::View| thing_tile(state, view.eye).map(|(_, _, z)| z);
	let borrowed = followed.or_else(|| {
		let views = || replay.ckeys.iter().filter_map(|ckey| view_of(ckey));
		views()
			.find(|view| eye_z(view) == Some(rect.z))
			.or_else(|| {
				views().find(|view| thing_tile(state, Ref::atom(AtomKind::Mob, view.mob)).is_some())
			})
			.or_else(|| views().next())
	});
	let screen_mob = borrowed
		.map(|view| view.mob)
		.or_else(|| state.screens.keys().min().copied());
	let screen: Vec<Ref> = screen_mob
		.and_then(|mob| state.screens.get(&mob))
		.cloned()
		.unwrap_or_default();
	// with nobody followed, one copy of each speaker's runechat, when the game
	// says which plane that is
	let listed: Vec<u32> = match (followed, replay_view::game(&replay.codebase)) {
		(Some(view), _) => state
			.client_images
			.get(&view.mob)
			.cloned()
			.unwrap_or_default(),
		(None, Some(game)) => replay_view::runechat_images(state, game.runechat, rect),
		(None, None) => Vec::new(),
	};
	let images: Vec<&replay_format::Image> = listed
		.iter()
		.filter_map(|id| state.images.get(id))
		.collect();
	let mut seeds = screen.clone();
	for image in &images {
		seeds.extend(image.vis.iter().copied());
		seeds.extend(Some(image.loc).filter(|loc| loc.atom_kind().is_some()));
	}
	seeds.extend(followed.map(|view| Ref::atom(AtomKind::Mob, view.mob)));

	let Selected {
		cells,
		atoms,
		vis_images: vis_image_ids,
	} = select(state, rect, &seeds);
	let image_ids: BTreeSet<u32> = images
		.iter()
		.map(|image| image.id)
		.chain(vis_image_ids.iter().copied())
		.collect();
	let areas: FastMap<u32, u32> = cells
		.iter()
		.map(|&cell| (cell, state.cell_areas[cell as usize]))
		.filter(|(_, area)| state.areas.contains_key(area))
		.collect();
	let area_apps: FastMap<u32, u32> = areas
		.values()
		.map(|area| (*area, state.areas[area]))
		.collect();
	let unix_ms = |time: f32| replay.unix_ms(time);
	let mut anims: FastMap<Ref, Arc<AnimRec>> = FastMap::default();
	let targets = atoms
		.iter()
		.map(|&(tag, id)| Ref { tag, id })
		.chain(cells.iter().map(|&cell| Ref {
			tag: Ref::TURF,
			id: cell,
		}))
		.chain(image_ids.iter().map(|&id| Ref { tag: IMAGE_TAG, id }));
	for target in targets {
		if let Some(animated) = state.animations.get(&target) {
			anims.insert(target, Arc::new(message(animated, unix_ms)));
		}
	}
	let appearances = reachable(
		state,
		looks,
		cells
			.iter()
			.map(|&cell| state.cells[cell as usize])
			.chain(area_apps.values().copied())
			.chain(atoms.iter().map(|&(tag, slot)| {
				let kind = Ref { tag, id: slot }.atom_kind().expect("selected an atom");
				state.atoms[&(kind, slot)].appearance
			}))
			.chain(
				image_ids
					.iter()
					.filter_map(|id| Some(state.images.get(id)?.appearance)),
			)
			.chain(
				targets_animated(state, &anims)
					.flat_map(|animated| anim_steps(animated).collect::<Vec<_>>()),
			),
	);

	let mut objs = FastMap::default();
	let mut mobs = FastMap::default();
	let mut on_cell: FastMap<u32, Vec<(AtomKind, u32)>> = FastMap::default();
	let mut icons: BTreeSet<u32> = appearances
		.values()
		.flat_map(|look| {
			look.filters
				.iter()
				.filter_map(Filter::icon_used)
				.chain(look.icon)
		})
		.collect();
	let flick_targets = atoms
		.iter()
		.map(|&(tag, id)| Ref { tag, id })
		.chain(cells.iter().map(|&cell| Ref {
			tag: Ref::TURF,
			id: cell,
		}))
		.chain(image_ids.iter().map(|&id| Ref { tag: IMAGE_TAG, id }));
	let mut flicks = FastMap::default();
	for target in flick_targets {
		let Some((flick, time_ns)) = state.flicks.get(&target) else {
			continue;
		};
		let icon = (flick.icon != NONE).then_some(flick.icon);
		// a flick that names only an icon plays its "" state, as seeker's own
		// client does
		if flick.icon_state.is_empty() && icon.is_none() {
			continue;
		}
		icons.extend(icon);
		flicks.insert(target, FlickInfo {
			state: String::from_utf8_lossy(&flick.icon_state).into(),
			icon,
			t: *time_ns as f64 / 1e6,
		});
	}
	for &(tag, slot) in &atoms {
		let me = Ref { tag, id: slot };
		let kind = me.atom_kind().expect("selected an atom");
		let atom = &state.atoms[&(kind, slot)];
		let tile = (atom.loc_tag == Ref::TURF).then(|| tile_of(state, atom.loc_data));
		let particles = state.particles.get(&me).and_then(|held| {
			crate::particles::read_set(&held.bytes, held.set, held.since_ns as f64 / 1e6)
		});
		icons.extend(particles.iter().flat_map(crate::particles::Set::icons));
		let thing = Thing {
			kind,
			id: slot,
			app: atom.appearance,
			dir: atom.dir,
			pixel: atom.pixel.map(i32::from),
			step: atom.step,
			bounds: atom.bounds.map(|b| b.map(i32::from)),
			app_t: unix_ms(atom.appearance_time),
			tile,
			vis: state
				.vis_contents
				.get(&me)
				.map(|list| members(state, list))
				.unwrap_or_default(),
			glide: None,
			particles: particles.map(Arc::new),
		};
		if atom.loc_tag == Ref::TURF {
			on_cell.entry(atom.loc_data).or_default();
		}
		match kind {
			AtomKind::Obj => objs.insert(slot, thing),
			AtomKind::Mob => mobs.insert(slot, thing),
		};
	}
	// objs then mobs, each in the order BYOND draws ties in
	for (cell, things) in &mut on_cell {
		let list = state
			.on_cell
			.get(cell)
			.map(Vec::as_slice)
			.unwrap_or_default();
		for kind in [AtomKind::Obj, AtomKind::Mob] {
			things.extend(
				list.iter()
					.filter(|thing| thing.atom_kind() == Some(kind))
					.filter(|thing| atoms.contains(&(thing.tag, thing.id)))
					.map(|thing| (kind, thing.id)),
			);
		}
	}

	let turf_vis = cells
		.iter()
		.filter_map(|&cell| {
			let list = state.vis_contents.get(&Ref {
				tag: Ref::TURF,
				id: cell,
			})?;
			Some((cell, members(state, list)))
		})
		.collect();
	let cells_held = cells
		.iter()
		.map(|&cell| (cell, state.cells[cell as usize]))
		.collect();

	let screen_things: Vec<(AtomKind, u32)> = screen
		.iter()
		.filter_map(|thing| Some((thing.atom_kind()?, thing.id)))
		.filter(|&(kind, id)| match kind {
			AtomKind::Obj => objs.contains_key(&id),
			AtomKind::Mob => mobs.contains_key(&id),
		})
		.collect();
	// The free camera draws through the game's own planes and keeps only the
	// borrowed screen's parallax, so no player's night vision, glasses or
	// filters tint it.
	// With the player's planes asked for, a borrowed screen draws a lower deck
	// only when its player's eye is on it (anyone else has it shrunk or
	// hidden, so it comes out black): there the cube stands in too.
	let cube = crate::planecube::cube(&replay.codebase);
	let free_cube = cube.filter(|_| followed.is_none());
	let lower_deck = || {
		free_cube.is_some_and(|cube| {
			borrowed.and_then(eye_z) != Some(rect.z)
				&& cells.iter().any(|&cell| {
					appearances
						.get(&state.cells[cell as usize])
						.is_some_and(|look| look.plane < cube.lowest)
				})
		})
	};
	let own_planes = free_cube.is_some() && !request.player_planes;
	let screen_things = if !own_planes && lower_deck() {
		Vec::new()
	} else {
		screen_things
	};
	let screen_things = keep_screen(
		&screen_things,
		followed.is_some(),
		!own_planes,
		|kind, id| {
			let thing = match kind {
				AtomKind::Obj => objs.get(&id),
				AtomKind::Mob => mobs.get(&id),
			}?;
			appearances.get(&thing.app).cloned()
		},
	);

	let image_infos: Vec<ImageInfo> = images
		.iter()
		.filter_map(|image| {
			// an image on an area draws nowhere: the file has which cells an
			// area covers, but nothing here puts an image on each of them yet
			let loc = member(state, image.loc)?;
			(!matches!(loc, Member::Image(_))).then(|| ImageInfo {
				id: image.id,
				app: image.appearance,
				loc,
				vis: members(state, &image.vis),
			})
		})
		.collect();
	let mut images_on: FastMap<(AtomKind, u32), Vec<usize>> = FastMap::default();
	let mut turf_images: FastMap<u32, Vec<usize>> = FastMap::default();
	for (index, image) in image_infos.iter().enumerate() {
		match image.loc {
			Member::Atom(kind, id) => images_on.entry((kind, id)).or_default().push(index),
			Member::Turf { cell, .. } => turf_images.entry(cell).or_default().push(index),
			Member::Image(_) => {}
		}
	}
	let vis_images = vis_image_ids
		.iter()
		.filter_map(|id| {
			let image = state.images.get(id)?;
			Some((*id, VisImage {
				app: image.appearance,
				tile: thing_tile(state, image.loc),
				vis: members(state, &image.vis),
			}))
		})
		.collect();

	let view = followed.map(|view| ViewInfo {
		mob: view.mob,
		eye: view.eye,
		virtual_eye: view.virtual_eye,
		virtual_eye_tile: center,
		size: view.view,
		margins: [1; 4],
		pixel: view.pixel,
		flags: 0,
		glide: [0.0; 2],
		perspective: view.perspective,
		sight: view.sight,
		see_invisible: view.see_invisible,
	});
	let (maxx, maxy, maxz) = state.map_size;
	let mut world = World {
		tick: request.tick,
		time_ms: state.time_ns as f64 / 1e6,
		map: (u32::from(maxx), u32::from(maxy), u32::from(maxz)),
		map_type: crate::map_types::MapType::from_format(replay.map_format.unwrap_or(0)),
		rect,
		follow: request.follow.clone(),
		player_planes: request.player_planes,
		appearances,
		client_app: None,
		cells: cells_held,
		areas,
		area_apps,
		turf_vis,
		turf_apps: FastMap::default(),
		objs,
		mobs,
		on_cell,
		images: image_infos,
		images_on,
		turf_images,
		vis_images,
		anims,
		flicks,
		screen: screen_things,
		icon_size: replay.icon_size,
		view,
		camera: None,
		clients,
		icons,
	};
	// the built-in planes also stand in when nobody's screen was recorded
	if let Some(cube) = cube
		&& (own_planes || world.screen.is_empty())
	{
		crate::planecube::add(&mut world, cube, 0.0, looks);
	}
	world
}

fn targets_animated<'a>(
	state: &'a State,
	anims: &'a FastMap<Ref, Arc<AnimRec>>,
) -> impl Iterator<Item = &'a Animated> {
	anims
		.keys()
		.filter_map(|target| state.animations.get(target))
}

/// The free camera borrows a player's plane masters and relays when
/// `screen_planes`, and the screen objects below plane 0 (parallax), not their
/// HUD: tgstation's family puts the HUD, fullscreen overlays and splash
/// screens above it.
/// A relay whose plane master the player hid (a lower deck's) names nothing
/// among them, so without the planes anything with a render_source goes too.
fn keep_screen(
	screen: &[(AtomKind, u32)],
	following: bool,
	screen_planes: bool,
	look_of: impl Fn(AtomKind, u32) -> Option<Arc<Look>>,
) -> Vec<(AtomKind, u32)> {
	if following {
		return screen.to_vec();
	}
	let looks: Vec<((AtomKind, u32), Arc<Look>)> = screen
		.iter()
		.filter_map(|&(kind, id)| Some(((kind, id), look_of(kind, id)?)))
		.collect();
	let is_master = |look: &Look| look.appearance_flags() & crate::drawlist::AF_PLANE_MASTER != 0;
	let targets: Vec<&Arc<str>> = looks
		.iter()
		.filter(|(_, look)| is_master(look))
		.filter_map(|(_, look)| look.render_target.as_ref())
		.collect();
	looks
		.iter()
		.filter(|(_, look)| {
			let relay = look
				.render_source
				.as_ref()
				.is_some_and(|source| targets.contains(&source));
			if is_master(look) || relay {
				return screen_planes;
			}
			look.plane < 0 && (screen_planes || look.render_source.is_none())
		})
		.map(|&(thing, _)| thing)
		.collect()
}

#[cfg(test)]
mod tests {
	use super::*;
	use replay_format::{
		AnimationStep, Atom, EndReason, Flick, Header, Image, Platform, Record, chunk::RecordWriter,
	};
	use replay_view::Viewer;
	use std::io::Cursor;

	fn appearance(icon: u32, state: u32) -> Box<Appearance> {
		Box::new(Appearance {
			name: NONE,
			icon_state: state,
			maptext: NONE,
			screen_loc: NONE,
			render_source: NONE,
			render_target: NONE,
			icon,
			flags: 0,
			dir: 2,
			invisibility: 0,
			pixel: [0; 4],
			icon_w: 0,
			icon_z: 0,
			glide_size: 0.0,
			layer: 3.0,
			maptext_x: 0,
			maptext_y: 0,
			maptext_width: 0,
			maptext_height: 0,
			color: WHITE,
			blend_mode: 0,
			plane: 0,
			vis_flags: 0,
			transform: None,
			color_matrix: None,
			overlays: Vec::new(),
			underlays: Vec::new(),
			filters: Vec::new(),
		})
	}

	fn obj(slot: u32, loc_tag: u8, loc_data: u32, appearance: u32) -> Atom {
		Atom {
			kind: AtomKind::Obj,
			slot,
			loc_tag,
			loc_data,
			appearance,
			dir: 2,
			pixel: [0; 4],
			step: [0.0; 2],
			bounds: Some([0, 0, 32, 32]),
			appearance_time: 1.0,
			next: Some(NONE),
		}
	}

	#[test]
	fn vis_contents_images_bring_their_appearances_animations_flicks_and_nested_members() {
		let header = Header {
			version: replay_format::VERSION,
			byond_version: 516,
			byond_build: 1687,
			platform: Platform::Linux,
			start_unix_ns: 1_000_000_000,
			recorder_version: "test".to_owned(),
			recorder_commit: String::new(),
			recorder_build_id: String::new(),
			compiled_resources: 10,
			codebase: String::new(),
			map_format: Some(0),
			icon_size: Some([32, 32]),
			icon_pack: String::new(),
		};
		let mut bytes = Vec::new();
		let mut writer = RecordWriter::new(&mut bytes, &header, 3, None, usize::MAX).unwrap();
		let holder = Ref::atom(AtomKind::Obj, 1);
		let nested = Ref::atom(AtomKind::Obj, 9);
		let glow = Ref {
			tag: IMAGE_TAG,
			id: 7,
		};
		let turf_glow = Ref {
			tag: IMAGE_TAG,
			id: 8,
		};
		writer.push(&Record::Tick {
			seq: 1,
			unix_ns: 1_000_000_000,
			world_time: 1.0,
		});
		for id in 1..=6 {
			writer.push(&Record::Resource {
				id,
				kind: replay_format::RESOURCE_DMI,
				bytes: Vec::new(),
			});
		}
		let records = [
			Record::MapSize {
				maxx: 3,
				maxy: 3,
				maxz: 1,
			},
			Record::String {
				id: 1,
				bytes: b"telelight".to_vec(),
			},
			Record::Appearance {
				id: 1,
				body: appearance(1, NONE),
			},
			Record::Appearance {
				id: 2,
				body: appearance(2, 1),
			},
			Record::Appearance {
				id: 3,
				body: appearance(3, 1),
			},
			Record::Appearance {
				id: 4,
				body: appearance(4, 1),
			},
			Record::Appearance {
				id: 5,
				body: appearance(6, NONE),
			},
			Record::Turf {
				cell: 4,
				appearance: 1,
			},
			Record::Atom(obj(1, Ref::TURF, 4, 1)),
			// Nowhere on the map; only the vis_contents image's own vis list
			// pulls it in.
			Record::Atom(obj(9, 0, 0, 5)),
			Record::Image(Image {
				id: 7,
				appearance: 2,
				loc: holder,
				vis: vec![nested],
			}),
			Record::Image(Image {
				id: 8,
				appearance: 2,
				loc: Ref { tag: 0, id: 0 },
				vis: Vec::new(),
			}),
			Record::VisContents {
				holder,
				members: vec![glow],
			},
			Record::VisContents {
				holder: Ref {
					tag: Ref::TURF,
					id: 4,
				},
				members: vec![turf_glow],
			},
			Record::Animation {
				target: glow,
				steps: vec![AnimationStep {
					from: 2,
					to: 3,
					time: 5.0,
					loop_count: 1,
					start: 1.0,
					slice_delay: 0.0,
					flags: 0,
					sequence_id: 1,
					easing: 0,
				}],
			},
			Record::Flick(Flick {
				target: glow,
				icon_state: b"pulse".to_vec(),
				icon: 5,
			}),
			Record::TickEnd { cost_ns: 0 },
			Record::End {
				reason: EndReason::Stopped,
				off_thread_releases: 0,
			},
		];
		for record in &records {
			writer.push(record);
		}
		writer.write_piece(true).unwrap();
		drop(writer);

		let mut viewer = Viewer::open(Cursor::new(bytes)).unwrap();
		viewer.seek(1).unwrap();
		assert!(
			viewer.state().errors.is_empty(),
			"{:?}",
			viewer.state().errors
		);

		let request = Request {
			tick: 1,
			rect: Rect {
				x0: 0,
				y0: 0,
				x1: 2,
				y1: 2,
				z: 0,
			},
			follow: None,
			player_planes: false,
		};
		let mut looks = Looks::default();
		let world = build(
			viewer.state(),
			viewer.replay(),
			viewer.players(),
			&request,
			&mut looks,
		);

		assert_eq!(world.objs[&1].vis, vec![Member::Image(7)]);
		assert_eq!(world.turf_vis[&4], vec![Member::Image(8)]);
		assert!(world.objs.contains_key(&9));
		assert_eq!(world.vis_images[&7].tile, Some((1, 1, 0)));
		assert_eq!(world.vis_images[&7].vis, vec![Member::Atom(
			AtomKind::Obj,
			9
		)]);
		assert_eq!(world.vis_images[&8].tile, None);
		// Neither image is in client.images, so neither attaches through
		// images_on.
		assert!(world.images.is_empty());
		assert!(world.images_on.is_empty());
		assert!(world.appearances.contains_key(&2));
		assert!(world.appearances.contains_key(&3));
		assert!(world.appearances.contains_key(&5));
		assert!(!world.appearances.contains_key(&4));
		assert!(world.anims.contains_key(&glow));
		assert!(world.flicks.contains_key(&glow));
		assert_eq!(world.icons, BTreeSet::from([1, 2, 3, 5, 6]));

		let decoded: World = postcard::from_bytes(&postcard::to_allocvec(&world).unwrap()).unwrap();
		assert_eq!(decoded.objs[&1].vis, vec![Member::Image(7)]);
		assert_eq!(decoded.vis_images[&7].app, 2);
	}
}
