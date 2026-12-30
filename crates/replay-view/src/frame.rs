//! One tick of a recording as JSON for the browser viewer in
//! `tools/replay-viewer`: a rectangle of the map, everything drawn inside it,
//! and every appearance those use. The JSON keeps the file's own field names;
//! the viewer maps them to what seeker's draw list reads.

use dmi::icon::Icon;
use image::{ImageFormat, RgbaImage};
use replay_format::{
	Appearance, AtomKind, FastMap, Filter, Flick, NONE, Ref, maptext_icons,
	state::{Animated, State},
};
use serde_json::{Map, Value, json};
use std::{collections::BTreeSet, io::Cursor, sync::Arc};

/// The biggest sheet seeker's renderer takes whole. Bigger ones are split
/// across pages, which this does not do.
const MAX_SHEET: u32 = 4096;

/// Tiles from 0 with y going up, both corners included, on level `z` (from 0).
#[derive(Clone, Copy, Debug, PartialEq)]
#[cfg_attr(feature = "cache", derive(serde::Serialize, serde::Deserialize))]
pub struct Rect {
	pub x0: u32,
	pub y0: u32,
	pub x1: u32,
	pub y1: u32,
	pub z: u32,
}

/// The map cell of tile `(x, y, z)`, all from 0.
pub fn cell_of(state: &State, x: u32, y: u32, z: u32) -> u32 {
	let (maxx, maxy, _) = state.map_size;
	x + u32::from(maxx) * (y + u32::from(maxy) * z)
}

pub fn tile_of(state: &State, cell: u32) -> (u32, u32, u32) {
	let (maxx, maxy, _) = state.map_size;
	let (maxx, maxy) = (u32::from(maxx), u32::from(maxy));
	(cell % maxx, cell / maxx % maxy, cell / (maxx * maxy))
}

/// The tile a turf, obj or mob is on, through any objs or mobs holding it.
pub fn thing_tile(state: &State, mut thing: Ref) -> Option<(u32, u32, u32)> {
	loop {
		match thing.atom_kind() {
			Some(kind) => {
				let atom = state.atoms.get(&(kind, thing.id))?;
				thing = Ref {
					tag: atom.loc_tag,
					id: atom.loc_data,
				};
			}
			None if thing.tag == Ref::TURF => return Some(tile_of(state, thing.id)),
			None => return None,
		}
	}
}

/// What the rect draws: its turfs and the objs and mobs standing on them, and
/// everything a `vis_contents` list among those pulls in, from anywhere on the
/// map or from nowhere.
pub(crate) struct Selection {
	pub(crate) cells: BTreeSet<u32>,
	pub(crate) atoms: BTreeSet<(u8, u32)>,
}

/// `seeds` are drawn wherever they are: a player's screen objects, what their
/// images sit on and show, and their own mob.
pub(crate) fn select(state: &State, rect: Rect, seeds: &[Ref]) -> Selection {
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
	let mut selection = Selection {
		cells: BTreeSet::new(),
		atoms: BTreeSet::new(),
	};
	let mut seen = BTreeSet::new();
	while let Some(thing) = pending.pop() {
		if !seen.insert(thing) {
			continue;
		}
		match thing.atom_kind() {
			Some(kind) if state.atoms.contains_key(&(kind, thing.id)) => {
				selection.atoms.insert((thing.tag, thing.id));
			}
			Some(_) => continue,
			None if thing.tag == Ref::TURF && (thing.id as usize) < state.cells.len() => {
				selection.cells.insert(thing.id);
				pending.extend(state.on_cell.get(&thing.id).into_iter().flatten());
			}
			None => continue,
		}
		pending.extend(state.vis_contents.get(&thing).into_iter().flatten());
	}
	selection
}

/// Appearance ids the selection and `more` show, directly or through overlays
/// and underlays. A recording keeps appearances nothing shows any more.
pub(crate) fn reachable(state: &State, selection: &Selection, more: &[u32]) -> BTreeSet<u32> {
	let mut seen = BTreeSet::new();
	let mut pending: Vec<u32> = selection
		.cells
		.iter()
		.map(|&cell| state.cells[cell as usize])
		.chain(selection.atoms.iter().map(|&(tag, slot)| {
			let kind = Ref { tag, id: slot }.atom_kind().unwrap();
			state.atoms[&(kind, slot)].appearance
		}))
		.chain(more.iter().copied())
		.collect();
	while let Some(id) = pending.pop() {
		let Some(body) = state.appearances.get(&id) else {
			continue;
		};
		if seen.insert(id) {
			pending.extend(body.overlays.iter().chain(&body.underlays));
		}
	}
	seen
}

/// `seeds` are drawn wherever they are, and `more` are appearances to send
/// besides what the selection shows (a player's images). `app_time` turns an
/// atom's `appearance_time` (world time) into unix ms, or None when the file
/// cannot say. `held` says the page has an appearance already, so its body is
/// left out; `shown` lists every id either way.
pub fn export(
	state: &State,
	tick: u32,
	rect: Rect,
	seeds: &[Ref],
	more: &[u32],
	app_time: impl Fn(f32) -> Option<f64>,
	held: impl Fn(u32, &Arc<Appearance>) -> bool,
) -> Value {
	let selection = select(state, rect, seeds);
	let animated: Vec<(Ref, &Animated)> = selection
		.atoms
		.iter()
		.map(|&(tag, id)| Ref { tag, id })
		.chain(selection.cells.iter().map(|&cell| Ref {
			tag: Ref::TURF,
			id: cell,
		}))
		.filter_map(|target| Some((target, state.animations.get(&target)?)))
		.collect();
	// a step can show an appearance nothing on the map shows any more
	let more: Vec<u32> = more
		.iter()
		.copied()
		.chain(
			animated
				.iter()
				.flat_map(|(_, animated)| animation_appearances(animated)),
		)
		.collect();
	let shown = reachable(state, &selection, &more);
	let turf_ref = |cell: u32| Ref {
		tag: Ref::TURF,
		id: cell,
	};
	let flick_icons = selection
		.atoms
		.iter()
		.map(|&(tag, id)| Ref { tag, id })
		.chain(selection.cells.iter().map(|&cell| turf_ref(cell)))
		.filter_map(|target| Some(state.flicks.get(&target)?.0.icon));
	let icons: BTreeSet<u32> = icons_of(state, &shown)
		.chain(flick_icons)
		.filter(|&icon| icon != NONE)
		.collect();
	let turf_flicks: Vec<Value> = selection
		.cells
		.iter()
		.filter_map(|&cell| {
			let (flick, time_ns) = state.flicks.get(&turf_ref(cell))?;
			Some(json!([cell, flick_json(flick, *time_ns)]))
		})
		.collect();

	let notes: Vec<String> = Vec::new();
	// each tile's things in the order BYOND draws ties in, which the page
	// keeps; what is not on a tile after them
	let place: FastMap<Ref, usize> = selection
		.cells
		.iter()
		.filter_map(|cell| state.on_cell.get(cell))
		.flat_map(|list| list.iter().enumerate().map(|(at, &thing)| (thing, at)))
		.collect();
	let mut ordered: Vec<(u8, u32)> = selection.atoms.iter().copied().collect();
	ordered.sort_by_key(|&(tag, id)| place.get(&Ref { tag, id }).copied().unwrap_or(usize::MAX));
	let atoms: Vec<Value> = ordered
		.iter()
		.map(|&(tag, slot)| {
			let me = Ref { tag, id: slot };
			let atom = &state.atoms[&(me.atom_kind().unwrap(), slot)];
			let mut entry = json!({
				"kind": match atom.kind {
					AtomKind::Obj => "obj",
					AtomKind::Mob => "mob",
				},
				"slot": atom.slot,
				"loc": [atom.loc_tag, atom.loc_data],
				"appearance": atom.appearance,
				"dir": atom.dir,
				"pixel": atom.pixel,
				"step": atom.step,
				"bounds": atom.bounds,
				"app_t": app_time(atom.appearance_time),
			});
			if let Some(members) = state.vis_contents.get(&me) {
				entry["vis"] = json!(refs(members));
			}
			if let Some((flick, time_ns)) = state.flicks.get(&me) {
				entry["flick"] = flick_json(flick, *time_ns);
			}
			entry
		})
		.collect();

	let turfs: Vec<[u32; 2]> = selection
		.cells
		.iter()
		.map(|&cell| [cell, state.cells[cell as usize]])
		.collect();
	let turf_vis: Vec<Value> = selection
		.cells
		.iter()
		.filter_map(|&cell| {
			let members = state.vis_contents.get(&Ref {
				tag: Ref::TURF,
				id: cell,
			})?;
			Some(json!([cell, refs(members)]))
		})
		.collect();
	let appearances: Map<String, Value> = shown
		.iter()
		.filter(|&&id| !held(id, &state.appearances[&id]))
		.map(|id| (id.to_string(), appearance(state, &state.appearances[id])))
		.collect();
	let anims: Map<String, Value> = animated
		.iter()
		.filter_map(|&(target, animated)| {
			Some((anim_key(target)?, animation_message(animated, &app_time)))
		})
		.collect();
	let (maxx, maxy, maxz) = state.map_size;
	let mut frame = json!({
		"tick": tick,
		"time_ms": state.time_ns as f64 / 1e6,
		"map": [maxx, maxy, maxz],
		"rect": [rect.x0, rect.y0, rect.x1, rect.y1],
		"z": rect.z,
		"turfs": turfs,
		"icons": icons,
		"notes": notes,
	});
	// moved in: json! copies every value it is handed, and these are most of a
	// tick
	frame["atoms"] = Value::Array(atoms);
	frame["turf_vis"] = Value::Array(turf_vis);
	frame["turf_flicks"] = Value::Array(turf_flicks);
	frame["anims"] = Value::Object(anims);
	frame["appearances"] = Value::Object(appearances);
	frame["shown"] = json!(shown);
	frame
}

/// A flick as the page reads it; `time_ns` is its tick's.
pub fn flick_json(flick: &Flick, time_ns: u64) -> Value {
	json!({
		"state": String::from_utf8_lossy(&flick.icon_state),
		"icon": (flick.icon != NONE).then_some(flick.icon),
		"t": time_ns as f64 / 1e6,
	})
}

/// The icons appearances `shown` draw with: their own, their filters' and the
/// ones their maptext names. `NONE` included.
fn icons_of<'a>(state: &'a State, shown: &'a BTreeSet<u32>) -> impl Iterator<Item = u32> + 'a {
	shown.iter().flat_map(|id| {
		let body = &state.appearances[id];
		let inline = state
			.string(body.maptext)
			.into_iter()
			.flat_map(maptext_icons);
		body.filters
			.iter()
			.filter_map(Filter::icon_used)
			.chain([body.icon])
			.chain(inline)
	})
}

/// One chat picture of an obj or mob: `appearance` and every appearance and
/// icon it draws with, in `export`'s shapes, as they are in `state` now. Taken
/// when the chat is read, since the appearance can be released soon after.
pub fn picture(state: &State, appearance: u32) -> Value {
	let nothing = Selection {
		cells: BTreeSet::new(),
		atoms: BTreeSet::new(),
	};
	let shown = reachable(state, &nothing, &[appearance]);
	let icons: BTreeSet<u32> = icons_of(state, &shown)
		.filter(|&icon| icon != NONE)
		.collect();
	let appearances: Map<String, Value> = shown
		.iter()
		.map(|id| {
			(
				id.to_string(),
				self::appearance(state, &state.appearances[id]),
			)
		})
		.collect();
	let mut picture = json!({
		"appearance": appearance,
		"icons": icons,
	});
	picture["appearances"] = Value::Object(appearances);
	picture
}

pub fn animation_appearances(animated: &Animated) -> impl Iterator<Item = u32> + '_ {
	animated.steps.iter().flat_map(|step| step.appearances())
}

/// The key seeker's looker asks `world.anims` for, or None for a target the
/// viewer does not draw.
pub fn anim_key(target: Ref) -> Option<String> {
	let kind = match target.tag {
		Ref::TURF => "turf",
		2 => "obj",
		3 => "mob",
		0x0D => "image",
		_ => return None,
	};
	Some(format!("{kind}:{}", target.id))
}

/// A chain as the type-240 message BYOND built from it on its tick, in the
/// shape seeker's protocol reader leaves one (`{t, t0, steps}`), which is what
/// its `anim.mjs` plays. Delays count from the tick, and only a step that
/// starts a sequence, or follows a slice, carries one. The tag and command are
/// left out; nothing draws them. `unix_ms` puts a world time on the wall clock.
pub fn animation_message(animated: &Animated, unix_ms: impl Fn(f32) -> Option<f64>) -> Value {
	let t = animated.unix_ns as f64 / 1e6;
	// BYOND counts a delay in world time from the tick it sends the chain on,
	// as if world time kept pace with the wall clock. Fine for a start still to
	// come, which a client times from the message too. But world time drifts (a
	// few ms on Windows, seconds on a server running slow), so a chain sent
	// again long after a sequence began would play it shifted; one that already
	// began goes on the wall time of its own tick instead
	let since = |start: f32| {
		let delay = f64::from(start - animated.world_time);
		if start >= animated.world_time {
			return delay;
		}
		unix_ms(start).map_or(delay, |ms| (ms - t) / 100.0)
	};
	let mut after_slice = false;
	let steps: Vec<Value> = animated
		.steps
		.iter()
		.map(|step| {
			// 0x8000 and the top bit are BYOND's own bookkeeping; the low byte
			// goes out, then the high half after a 0x80 that says it follows.
			// Bits 8..14 (ANIMATION_RELATIVE among them) never do
			let flags = step.flags & !0x8000_8000;
			let high = flags >> 16;
			let sent = (flags & 0xFF) | if high != 0 { 0x80 | high << 16 } else { 0 };
			let mut out = json!({
				"from": step.from,
				"to": step.to,
				"time": step.time,
				"loop": step.loop_count,
				"easing": step.easing,
				"flags": sent,
				"w30": step.sequence_id,
			});
			if step.flags & 0x4000_0004 != 0 || after_slice {
				out["delay"] = json!(since(step.start));
			}
			after_slice = step.flags & 0x8 != 0;
			if after_slice {
				out["u28"] = json!(step.slice_delay.to_bits());
			}
			out
		})
		.collect();
	json!({
		"t": t,
		"t0": animated.steps.first().map_or(0.0, |first| since(first.start)),
		"steps": steps,
	})
}

/// Refs as the page reads them: `[tag, id]` pairs.
pub fn refs(members: &[Ref]) -> Vec<[u32; 2]> {
	members
		.iter()
		.map(|member| [u32::from(member.tag), member.id])
		.collect()
}

fn text(state: &State, id: u32) -> Option<String> {
	state
		.string(id)
		.map(|bytes| String::from_utf8_lossy(bytes).into_owned())
}

/// What the mob is called right now: the name game code gave it, else the
/// `name` of its appearance.
pub fn mob_name(state: &State, slot: u32) -> Option<String> {
	if let Some(given) = state.mob_names.get(&slot) {
		return Some(String::from_utf8_lossy(given).into_owned());
	}
	let atom = state.atoms.get(&(AtomKind::Mob, slot))?;
	text(state, state.appearances.get(&atom.appearance)?.name).filter(|name| !name.is_empty())
}

/// BYOND sorts these lists by raw layer when it sends an appearance, stably,
/// and the client keeps that order (byondcore.dll 516.1687 W,
/// `appearance_send_to_client` RVA 0x1E0DE0). Memory holds them in the order
/// things were added, which is what a recording has. An id with no appearance
/// sorts as layer 0.
fn by_layer(state: &State, mut ids: Vec<u32>) -> Vec<u32> {
	let layer = |id: &u32| state.appearances.get(id).map_or(0.0, |body| body.layer);
	ids.sort_by(|a, b| layer(a).total_cmp(&layer(b)));
	ids
}

fn appearance(state: &State, body: &Appearance) -> Value {
	json!({
		"name": text(state, body.name),
		"icon": (body.icon != NONE).then_some(body.icon),
		"icon_state": text(state, body.icon_state),
		"maptext": text(state, body.maptext),
		"screen_loc": text(state, body.screen_loc),
		"render_source": text(state, body.render_source),
		"render_target": text(state, body.render_target),
		// JavaScript numbers are exact to 2^53, so the u64 goes out as two halves
		"flags": [body.flags as u32, (body.flags >> 32) as u32],
		"dir": body.dir,
		"invisibility": body.invisibility,
		"pixel": body.pixel,
		"icon_w": body.icon_w,
		"icon_z": body.icon_z,
		"glide_size": body.glide_size,
		"layer": body.layer,
		"maptext_box": [
			body.maptext_x,
			body.maptext_y,
			body.maptext_width,
			body.maptext_height,
		],
		"color": body.color,
		"blend_mode": body.blend_mode,
		"plane": body.plane,
		"vis_flags": body.vis_flags,
		"transform": body.transform,
		"color_matrix": body.color_matrix,
		"overlays": by_layer(state, body.overlays.clone()),
		"underlays": by_layer(state, body.underlays.iter().rev().copied().collect()),
		"filters": body.filters.iter().map(|filter| json!({
			"kind": filter.kind,
			"flags": filter.flags,
			"values": filter.values,
			"color": filter.color,
			"icon": filter.icon_used(),
			"render_source": (!filter.render_source.is_empty())
				.then(|| String::from_utf8_lossy(&filter.render_source)),
			"color_matrix": filter.color_matrix,
			"transform": filter.transform,
			"blend_mode": filter.blend_mode,
		})).collect::<Vec<_>>(),
	})
}

/// A `.dmi`'s sheet (the file itself, which is a PNG) and its table, or None
/// for a file with no DMI text to read states from.
pub fn dmi_files(dmi: Vec<u8>) -> Result<Option<(Vec<u8>, Value)>, String> {
	let Ok(icon) = Icon::load_meta(Cursor::new(&dmi)) else {
		return Ok(None);
	};
	let table = table(&icon, &dmi)?;
	Ok(Some((dmi, table)))
}

/// An icon built in memory, saved as a `.dmi` for its sheet. The table comes
/// from the icon itself: the dmi crate's save leaves `movement` out of a
/// state with one frame.
pub fn icon_sheet(icon: &Icon) -> Result<(Vec<u8>, Value), String> {
	let mut sheet = Cursor::new(Vec::new());
	if icon.states.is_empty() {
		// an icon() that kept nothing; the dmi crate cannot save a sheet of no
		// cells, so this is one clear one, as seeker lays it out
		RgbaImage::new(icon.width, icon.height)
			.write_to(&mut sheet, ImageFormat::Png)
			.map_err(|err| err.to_string())?;
	} else {
		icon.save(&mut sheet).map_err(|err| err.to_string())?;
	}
	let sheet = sheet.into_inner();
	let table = table(icon, &sheet)?;
	Ok((sheet, table))
}

/// An icon as seeker's icon table: its states in sheet order, each with the
/// index of its first cell. `sheet` is the PNG laid out in that order.
fn table(icon: &Icon, sheet: &[u8]) -> Result<Value, String> {
	// PNG: 8 signature bytes, a 4 byte chunk length, "IHDR", then width and
	// height as big-endian u32
	let size = |at: usize| -> Result<u32, String> {
		let bytes = sheet.get(at..at + 4).ok_or("too short to be a PNG")?;
		Ok(u32::from_be_bytes(bytes.try_into().unwrap()))
	};
	let (sheet_width, sheet_height) = (size(16)?, size(20)?);
	if sheet_width > MAX_SHEET || sheet_height > MAX_SHEET {
		return Err(format!(
			"the sheet is {sheet_width}x{sheet_height}, over {MAX_SHEET}, which needs paging"
		));
	}
	let mut first_cell = 0;
	let states: Vec<Value> = icon
		.states
		.iter()
		.map(|state| {
			let mut entry = Map::new();
			entry.insert("name".to_owned(), json!(state.name));
			entry.insert("dirs".to_owned(), json!(state.dirs));
			entry.insert("frames".to_owned(), json!(state.frames));
			entry.insert("index".to_owned(), json!(first_cell));
			if let Some(delay) = &state.delay {
				entry.insert("delays".to_owned(), json!(delay));
			}
			entry.insert(
				"loop".to_owned(),
				json!(state.loop_flag.unwrap_or_default()),
			);
			entry.insert("rewind".to_owned(), json!(state.rewind));
			entry.insert("movement".to_owned(), json!(state.movement));
			first_cell += u32::from(state.dirs) * state.frames;
			Value::Object(entry)
		})
		.collect();
	Ok(json!({
		"v": 1,
		"w": icon.width,
		"h": icon.height,
		"cols": sheet_width / icon.width,
		"states": states,
	}))
}

#[cfg(test)]
mod tests {
	use super::*;
	use replay_format::AnimationStep;

	#[test]
	fn a_dmi_becomes_a_table_with_each_states_first_cell() {
		let dmi = include_bytes!("../../replay-recorder/test/demo/thing.dmi").to_vec();
		let (_, table) = dmi_files(dmi).unwrap().unwrap();
		assert_eq!(table["cols"], 3);
		let first_cells: Vec<_> = table["states"]
			.as_array()
			.unwrap()
			.iter()
			.map(|state| {
				(
					state["name"].as_str().unwrap(),
					state["index"].as_u64().unwrap(),
				)
			})
			.collect();
		// arrow has four directions, so mark starts at cell 4
		assert_eq!(first_cells, [
			("arrow", 0),
			("mark", 4),
			("mob", 5),
			("flash", 6)
		]);
	}

	fn step(
		from: u32,
		to: u32,
		time: f32,
		loop_count: i32,
		start: f32,
		flags: u32,
	) -> AnimationStep {
		AnimationStep {
			from,
			to,
			time,
			loop_count,
			start,
			slice_delay: 0.0,
			flags,
			sequence_id: 1,
			easing: 0,
		}
	}

	fn message(world_time: f32, steps: Vec<AnimationStep>) -> Value {
		animation_message(
			&Animated {
				steps,
				unix_ns: 5_000_000_000,
				world_time,
			},
			|_| None,
		)
	}

	// The chains are the two measured in reference/structs/animation_node.md
	// ("Measured"), sent a tick after their calls.
	#[test]
	fn three_steps_of_one_sequence_carry_one_delay_in_the_header() {
		let sent = message(31.0, vec![
			step(4, 6, 10.0, 3, 30.0, 0),
			step(6, 7, 5.0, 1, 30.0, 0),
			step(7, 9, 7.0, 1, 30.0, 0x2_0000),
		]);
		assert_eq!(sent["t"], 5000.0);
		assert_eq!(sent["t0"], -1.0);
		let steps = sent["steps"].as_array().unwrap();
		assert!(
			steps.iter().all(|step| step.get("delay").is_none()),
			"{steps:?}"
		);
		// the color space is in the high half, so the low byte says one follows
		assert_eq!(steps[2]["flags"], 0x2_0080);
		assert_eq!(steps[0]["loop"], 3);
	}

	#[test]
	fn a_parallel_sequence_carries_its_own_delay() {
		let sent = message(33.0, vec![
			step(1, 2, 20.0, -1, 37.0, 0x1800_0000),
			step(2, 3, 6.0, 1, 33.0, 0x4),
		]);
		assert_eq!(sent["t0"], 4.0);
		let steps = sent["steps"].as_array().unwrap();
		assert!(steps[0].get("delay").is_none());
		assert_eq!(steps[1]["delay"], 0.0);
		assert_eq!(steps[0]["flags"], 0x1800_0080);
	}

	#[test]
	fn the_step_after_a_slice_carries_a_delay_and_bookkeeping_bits_stay_home() {
		let slice = AnimationStep {
			from: NONE,
			to: NONE,
			slice_delay: 3.0,
			..step(NONE, NONE, 2.0, 1, 40.0, 0x8)
		};
		let sent = message(40.0, vec![
			slice,
			step(2, 5, 10.0, 1, 34.0, 0x8000 | 0x100),
			step(5, 6, 4.0, 1, 45.0, 0x8000_0000 | 0x4000_0000),
		]);
		let steps = sent["steps"].as_array().unwrap();
		assert_eq!(steps[0]["u28"], 3.0f32.to_bits());
		assert_eq!(steps[1]["delay"], -6.0);
		// a finished sequence's 0x8000 and ANIMATION_RELATIVE are never sent
		assert_eq!(steps[1]["flags"], 0);
		assert_eq!(steps[2]["flags"], 0x4000_0080);
		assert_eq!(steps[2]["delay"], 5.0);
	}

	fn at_layer(layer: f32) -> Arc<Appearance> {
		Arc::new(Appearance {
			name: NONE,
			icon_state: NONE,
			maptext: NONE,
			screen_loc: NONE,
			render_source: NONE,
			render_target: NONE,
			icon: NONE,
			flags: 0,
			dir: 2,
			invisibility: 0,
			pixel: [0; 4],
			icon_w: 0,
			icon_z: 0,
			glide_size: 0.0,
			layer,
			maptext_x: 0,
			maptext_y: 0,
			maptext_width: 32,
			maptext_height: 32,
			color: u32::MAX,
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

	// the undershirt (-40) was added after the jumpsuit (-35) and has to end up
	// under it; the two -40s keep the order they were added in
	#[test]
	fn overlays_and_underlays_go_out_in_the_order_byond_sends_them() {
		let mut state = State::default();
		for (id, layer) in [
			(1, -35.0),
			(2, -40.0),
			(3, 5.0),
			(4, -42.0),
			(5, -40.0),
			(6, -1.0),
			(7, -1.0),
			(8, 3.0),
		] {
			state.appearances.insert(id, at_layer(layer));
		}
		let mut owner = (*at_layer(4.0)).clone();
		owner.overlays = vec![1, 2, 3, 4, 5];
		owner.underlays = vec![6, 7, 8];
		let sent = appearance(&state, &owner);
		assert_eq!(sent["overlays"], json!([4, 2, 5, 1, 3]));
		// underlays are reversed first, so the one added last is lowest
		assert_eq!(sent["underlays"], json!([7, 6, 8]));
	}
}
