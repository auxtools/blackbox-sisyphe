//! `--still`: one picture, drawn with no window, for the checks. Time is set
//! up exactly as the page's `?still` does it: the recording's first tick is
//! the clock's origin, and the picture is at the tick's time plus `--ms`. The
//! ticks before it are built too, so glides land where they would after the
//! page's seek.

use crate::{
	TickPick,
	glide::{self, SEEK_GLIDE_TICKS},
	offscreen::{self, Cache, Drawer, Shot},
	world::{self, Looks, Request, World},
};
use std::{collections::BTreeMap, path::Path, time::Instant};

pub struct Still<'a> {
	pub file: &'a Path,
	pub tick: TickPick,
	pub ms: f64,
	/// 0-based tiles, both corners in; None for the whole map.
	pub rect: Option<[u32; 4]>,
	pub z: u32,
	pub follow: Option<String>,
	pub player_planes: bool,
	pub night_vision: bool,
	pub out: &'a Path,
	/// The icon size for a file whose header does not say (before v4).
	pub tile: f32,
	/// Leaves out what the browser leaves out: icons whose sheet is over 4096.
	pub browser_sheet_limit: bool,
	pub no_maptext: bool,
	pub no_particles: bool,
	/// Opens from the read-in cache when there is one, and saves one when not.
	pub cache: bool,
}

pub fn run(still: &Still) -> Result<(), String> {
	let cache = if still.cache {
		Cache::ReadAndSave
	} else {
		Cache::Off
	};
	let mut viewer = offscreen::open(still.file, cache)?;
	let ticks = viewer.replay().ticks.clone();
	let index = still.tick.index(&ticks)?;
	let clock0 = ticks[0].time_ms;
	let tick_ms = viewer.replay().tick_ms();
	let tile = world::tile_size(viewer.replay().icon_size, still.tile)?;
	viewer.seek(ticks[index].seq)?;
	let (maxx, maxy, _) = viewer.state().map_size;
	let (maxx, maxy) = (u32::from(maxx), u32::from(maxy));
	let [x0, y0, x1, y1] =
		still
			.rect
			.unwrap_or([0, 0, maxx.saturating_sub(1), maxy.saturating_sub(1)]);
	let screen = ((x1 - x0 + 1) as f32, (y1 - y0 + 1) as f32);
	let cam = ((x0 + x1 + 1) as f32 / 2.0, (y0 + y1 + 1) as f32 / 2.0);
	// a still picture of the map needs no margin, one following a player
	// does: client.pixel_* moves the map under the screen
	let margin = if still.follow.is_some() { 4 } else { 0 };
	let rect = offscreen::rect_around(cam, screen, margin, (maxx, maxy), still.z);
	let mut looks = Looks::default();
	let mut last: Option<World> = None;
	for tick in &ticks[index.saturating_sub(SEEK_GLIDE_TICKS)..=index] {
		viewer.seek(tick.seq)?;
		let request = Request {
			tick: tick.seq,
			rect,
			follow: still.follow.clone(),
			player_planes: still.player_planes,
		};
		let mut next = world::build(
			viewer.state(),
			viewer.replay(),
			viewer.players(),
			&request,
			&mut looks,
		);
		if let Some(last) = &last
			&& last.rect.z == next.rect.z
		{
			glide::carry(last, &mut next, tick.time_ms, tile, tick_ms);
		}
		last = Some(next);
	}
	let mut world = last.expect("built at least one tick");
	if still.no_particles {
		for thing in world.objs.values_mut().chain(world.mobs.values_mut()) {
			thing.particles = None;
		}
	}

	let mut drawer = Drawer::new(&mut viewer, still.file)?;
	drawer.draw_text = !still.no_maptext;
	if still.browser_sheet_limit {
		drawer.skipped = world
			.icons
			.iter()
			.copied()
			.filter(|&id| viewer.icon_table(id).is_err())
			.collect();
	}
	eprintln!("adapter: {}", drawer.adapter);
	let started = Instant::now();
	let drawn = drawer.draw(&Shot {
		world: &world,
		now: ticks[index].time_ms + still.ms,
		clock0,
		tick_ms,
		tile,
		screen,
		camera: cam,
		follow: still.follow.is_some(),
		night_vision: still.night_vision,
	})?;
	let (cx, cy) = drawn.camera;
	eprintln!("camera on tile {cx:.1},{cy:.1} of level {}", world.rect.z);
	for note in &drawn.notes {
		eprintln!("{note}");
	}
	eprintln!(
		"icons: {} decoded in {:.0} ms ({:.0} ms waiting)",
		drawer.icons.decoded,
		drawer.icons.decode_ms,
		started.elapsed().as_secs_f64() * 1e3
	);
	// a big picture is drawn in pieces that overlap, so a count is the most any
	// one piece had, not their sum
	let mut failures = BTreeMap::new();
	let mut notes = BTreeMap::new();
	for composed in &drawn.composed {
		for (key, &count) in &composed.failures {
			let most = failures.entry(key).or_insert(0);
			*most = count.max(*most);
		}
		for (key, &count) in &composed.notes {
			let most = notes.entry(key).or_insert(0);
			*most = count.max(*most);
		}
	}
	for ((icon, why), count) in failures {
		eprintln!("icon {icon} drew nothing: {why} ({count} entries)");
	}
	for (note, count) in notes {
		eprintln!("{note} (x{count})");
	}
	drawn
		.picture
		.save(still.out)
		.map_err(|err| format!("{}: {err}", still.out.display()))?;
	if let [composed] = &drawn.composed[..] {
		eprintln!(
			"{} entries, {} sprites in {} runs, {} surfaces",
			composed.sprites.len(),
			composed.sprites.len(),
			composed.runs,
			composed.surfaces
		);
	} else {
		let most = drawn.composed.iter().map(|c| c.surfaces).max().unwrap_or(0);
		eprintln!(
			"drawn in {} pieces of up to {} surfaces",
			drawn.composed.len(),
			most
		);
	}
	Ok(())
}
