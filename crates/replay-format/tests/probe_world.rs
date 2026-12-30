//! Checks a recording of `crates/replay-recorder/test/probe.dm`: every case
//! the world marked has to show up, decoded, in the tick that carries its
//! marker. `crates/replay-recorder/run_probe.ps1` (or `.sh`) records the world
//! and runs this with `REPLAY_PROBE_DIR` pointing at it.

use replay_format::{
	AnimationStep, Appearance, Atom, AtomKind, Chat, ChatPicture, ClientEvent, FastMap, Filter,
	Flick, NO_MOB, NONE, RESOURCE_FONT, Record, Ref, ReleaseKind, chunk::ChunkReader,
	maptext_icons, state::State,
};
use serde_json::Value;
use std::{
	collections::{BTreeSet, HashMap},
	env,
	fs::{self, File},
	io::BufReader,
	path::PathBuf,
	sync::Arc,
};

mod common;

const EAST: u8 = 4;
const COLOR: u8 = 9;
const RAYS: u8 = 12;

/// The map as the tick before the case left it.
struct Before {
	atoms: FastMap<(AtomKind, u32), Atom>,
	appearances: FastMap<u32, Arc<Appearance>>,
	vis: FastMap<Ref, Vec<Ref>>,
}

fn turf(cell: u32) -> Ref {
	Ref {
		tag: Ref::TURF,
		id: cell,
	}
}

struct Case<'a> {
	facts: &'a Value,
	tick: &'a [Record],
	before: &'a Before,
	state: &'a State,
}

impl Case<'_> {
	fn number(&self, key: &str) -> u32 {
		self.facts[key]
			.as_u64()
			.unwrap_or_else(|| panic!("probe.json has no number {key}")) as u32
	}

	fn atom(&self, kind: AtomKind) -> Result<&Atom, String> {
		let slot = self.number("slot");
		self.state
			.atoms
			.get(&(kind, slot))
			.ok_or_else(|| format!("no {kind:?} in slot {slot}"))
	}

	fn appearance(&self, id: u32) -> Result<&Appearance, String> {
		self.state
			.appearances
			.get(&id)
			.map(Arc::as_ref)
			.ok_or_else(|| format!("appearance {id} is not defined"))
	}

	fn shown(&self, kind: AtomKind) -> Result<&Appearance, String> {
		self.appearance(self.atom(kind)?.appearance)
	}

	fn string(&self, id: u32) -> String {
		self.state
			.string(id)
			.map(|bytes| String::from_utf8_lossy(bytes).into_owned())
			.unwrap_or_else(|| format!("<string {id} undefined>"))
	}

	fn has(&self, wanted: impl Fn(&Record) -> bool) -> bool {
		self.tick.iter().any(wanted)
	}

	/// The target's `animate()` chain as the file has it after this tick.
	fn chain(&self, target: Ref) -> &[AnimationStep] {
		self.state
			.animations
			.get(&target)
			.map_or(&[], |animated| animated.steps.as_slice())
	}

	/// world.time at the case's `animate()` call, plus `delay`.
	fn start(&self, delay: f32) -> f32 {
		self.facts["time"].as_f64().unwrap() as f32 + delay
	}

	/// The holder's `vis_contents` as the file has it after this tick.
	fn vis(&self, holder: Ref) -> Vec<Ref> {
		self.state
			.vis_contents
			.get(&holder)
			.cloned()
			.unwrap_or_default()
	}
}

fn expect(ok: bool, what: impl FnOnce() -> String) -> Result<(), String> {
	if ok { Ok(()) } else { Err(what()) }
}

/// One filter against what probe.dm set: a `null` value is a slot that type
/// does not use, and a key left out is a field the filter did not set.
fn check_filter(filter: &Filter, fact: &Value) -> Result<(), String> {
	let floats = |key: &str| -> Option<Vec<f32>> {
		fact[key]
			.as_array()
			.map(|list| list.iter().map(|v| v.as_f64().unwrap() as f32).collect())
	};
	for (slot, value) in fact["values"].as_array().into_iter().flatten().enumerate() {
		let Some(value) = value.as_f64() else {
			continue;
		};
		expect(filter.values[slot] == value as f32, || {
			format!("values[{slot}] is {}, wanted {value}", filter.values[slot])
		})?;
	}
	if let Some(flags) = fact["flags"].as_u64() {
		expect(u64::from(filter.flags) == flags, || {
			format!("flags {}, wanted {flags}", filter.flags)
		})?;
	}
	if let Some(color) = fact["color"].as_array() {
		let color: Vec<u8> = color.iter().map(|v| v.as_u64().unwrap() as u8).collect();
		expect(filter.color.to_le_bytes()[..] == color[..], || {
			format!("color {:08x}, wanted {color:?}", filter.color)
		})?;
	}
	if let Some(icon) = fact["icon"].as_u64() {
		expect(u64::from(filter.icon) == icon, || {
			format!("icon {}, wanted {icon}", filter.icon)
		})?;
	}
	if let Some(source) = fact["render_source"].as_str() {
		expect(filter.render_source == source.as_bytes(), || {
			format!(
				"render_source {:?}",
				String::from_utf8_lossy(&filter.render_source)
			)
		})?;
	}
	if let Some(matrix) = floats("matrix") {
		expect(
			filter.color_matrix.is_some_and(|m| m[..] == matrix[..]),
			|| format!("color_matrix, wanted {matrix:?}"),
		)?;
	}
	if let Some(transform) = floats("transform") {
		expect(
			filter.transform.is_some_and(|t| t[..] == transform[..]),
			|| format!("transform, wanted {transform:?}"),
		)?;
	}
	if let Some(blend_mode) = fact["blend_mode"].as_u64() {
		expect(u64::from(filter.blend_mode) == blend_mode, || {
			format!("blend_mode {}, wanted {blend_mode}", filter.blend_mode)
		})?;
	}
	Ok(())
}

/// Each owner the case names has a Particles record in its tick, naming the
/// case's set (or none). The set case also checks what the bytes hold.
fn check_particles(name: &str, case: &Case) -> Result<(), String> {
	let set = case.facts["set"].as_u64().map_or(NONE, |id| id as u32);
	for owner in case.facts["owners"].as_array().unwrap() {
		let id = owner[1].as_u64().unwrap() as u32;
		let owner = match owner[0].as_str().unwrap() {
			"mob" => Ref::atom(AtomKind::Mob, id),
			_ => Ref::atom(AtomKind::Obj, id),
		};
		let bytes = case
			.tick
			.iter()
			.find_map(|r| match r {
				Record::Particles {
					owner: of,
					set: was,
					bytes,
				} if *of == owner => Some((*was, bytes)),
				_ => None,
			})
			.ok_or_else(|| format!("no Particles record for {owner:?}"))?;
		expect(bytes.0 == set, || {
			format!("{owner:?}'s set is {}, wanted {set}", bytes.0)
		})?;
		if name == "particles_big" {
			const ICON_STATE: u16 = 0x2C;
			let (_, vars) = replay_format::particle_parts(bytes.1)
				.ok_or_else(|| format!("{} bytes do not read as a set", bytes.1.len()))?;
			// the rand byte, a count, then that many (name, weight)
			let states = vars
				.iter()
				.find(|(var, ..)| *var == ICON_STATE)
				.and_then(|(_, _, value)| value.get(1..3))
				.map(|count| u16::from_le_bytes([count[0], count[1]]));
			expect(
				bytes.1.len() > 1024 && states == Some(case.number("states") as u16),
				|| format!("{} bytes, {states:?} icon states", bytes.1.len()),
			)?;
		}
		if name != "particles_set" {
			continue;
		}
		let (_, vars) = replay_format::particle_parts(bytes.1)
			.ok_or_else(|| format!("{:02x?} does not read as a set", bytes.1))?;
		// color var 0xF2, constant color (0x82): `82 0500 00 888888ff`
		expect(
			vars.contains(&(0xF2, 0x82, &[0x00, 0x88, 0x88, 0x88, 0xFF][..])),
			|| format!("no color #888888 among {vars:02x?}"),
		)?;
		let icon = case.number("icon");
		expect(replay_format::particle_icons(bytes.1) == [icon], || {
			format!(
				"icons {:?}, wanted [{icon}]",
				replay_format::particle_icons(bytes.1)
			)
		})?;
		expect(case.state.resources.contains(&icon), || {
			format!("icon {icon} has no Resource record")
		})?;
		expect(case.state.particles.contains_key(&owner), || {
			"the reader does not hold the set".to_owned()
		})?;
	}
	Ok(())
}

fn check(name: &str, case: &Case) -> Result<(), String> {
	match name {
		"icon_state" => {
			let shown = case.shown(AtomKind::Obj)?;
			let state = case.string(shown.icon_state);
			expect(state == "s2", || format!("icon_state is {state:?}"))
		}
		"dir" => {
			let atom = case.atom(AtomKind::Obj)?;
			expect(
				atom.dir == EAST && case.shown(AtomKind::Obj)?.dir == EAST,
				|| format!("atom dir {}", atom.dir),
			)
		}
		"world_time" => {
			let wanted = case.facts["time"].as_f64().unwrap() as f32;
			expect(case.state.world_time == wanted, || {
				format!("world time {}, DM saw {wanted}", case.state.world_time)
			})
		}
		"loc_null" => {
			let atom = case.atom(AtomKind::Obj)?;
			expect(atom.loc_tag == 0, || format!("loc tag {}", atom.loc_tag))
		}
		"into_container" => {
			let atom = case.atom(AtomKind::Obj)?;
			let box_slot = case.number("box");
			expect(atom.loc_tag == 2 && atom.loc_data == box_slot, || {
				format!(
					"loc is {}:{}, wanted 2:{box_slot}",
					atom.loc_tag, atom.loc_data
				)
			})
		}
		"del" => {
			let slot = case.number("slot");
			expect(
				case.has(|r| {
					*r == Record::AtomGone {
						kind: AtomKind::Obj,
						slot,
					}
				}) && case.atom(AtomKind::Obj).is_err(),
				|| "no AtomGone, or the atom is still there".to_owned(),
			)
		}
		"turf_icon_state" | "map_grow" => {
			if name == "map_grow" {
				let size = (
					case.number("maxx") as u16,
					case.number("maxy") as u16,
					case.number("maxz") as u16,
				);
				expect(case.state.map_size == size, || {
					format!("map size {:?}, wanted {size:?}", case.state.map_size)
				})?;
			}
			let cell = case.number("cell");
			let id = case.state.cells[cell as usize];
			let state = case.string(case.appearance(id)?.icon_state);
			expect(state == "t2", || {
				format!("cell {cell} icon_state {state:?}")
			})?;
			if name == "map_grow" {
				let holder = turf(case.number("vis_cell"));
				expect(case.number("vis_length") == 1, || {
					"the turf's list is empty, so this case tested nothing".to_owned()
				})?;
				let shown = case.vis(holder);
				expect(shown == [turf(case.number("shown_cell"))], || {
					format!("{holder:?} shows {shown:?} after the map grew")
				})?;
				let animated = turf(case.number("anim_cell"));
				expect(!case.chain(animated).is_empty(), || {
					format!("{animated:?} lost its looping animation when the map grew")
				})?;
			}
			Ok(())
		}
		"turf_replace"
		| "turf_overlays"
		| "turf_color"
		| "turf_dir"
		| "turf_appearance_assign"
		| "turf_del" => {
			let (cell, app, before) = (
				case.number("cell"),
				case.number("app"),
				case.number("before"),
			);
			expect(app != before, || {
				format!("the turf kept appearance {app}, so this case tested nothing")
			})?;
			expect(
				case.has(|r| {
					*r == Record::Turf {
						cell,
						appearance: app,
					}
				}),
				|| format!("no Turf record giving cell {cell} appearance {app} in this tick"),
			)?;
			case.appearance(app).map(|_| ())
		}
		"area_contents" | "area_new" | "area_overlays" => {
			let (cell, area, app) = (case.number("cell"), case.number("area"), case.number("app"));
			if name == "area_overlays" {
				expect(app != case.number("before"), || {
					format!("the area kept appearance {app}, so this case tested nothing")
				})?;
			} else {
				expect(case.has(|r| *r == Record::TurfArea { cell, area }), || {
					format!("no TurfArea putting cell {cell} in area {area} in this tick")
				})?;
			}
			if name != "area_contents" {
				expect(
					case.has(|r| {
						*r == Record::AreaAppearance {
							area,
							appearance: app,
						}
					}),
					|| {
						format!(
							"no AreaAppearance giving area {area} appearance {app} in this tick"
						)
					},
				)?;
			}
			expect(case.state.cell_areas[cell as usize] == area, || {
				format!(
					"cell {cell} is in area {}",
					case.state.cell_areas[cell as usize]
				)
			})?;
			expect(case.state.areas.get(&area) == Some(&app), || {
				format!(
					"area {area} shows {:?}, wanted {app}",
					case.state.areas.get(&area)
				)
			})?;
			case.appearance(app).map(|_| ())
		}
		"area_del" => {
			let (cell, area, gone) = (
				case.number("cell"),
				case.number("area"),
				case.number("gone"),
			);
			expect(area != gone, || {
				"the cell stayed in the deleted area".to_owned()
			})?;
			expect(case.has(|r| *r == Record::TurfArea { cell, area }), || {
				format!("no TurfArea moving cell {cell} to area {area} in this tick")
			})?;
			expect(
				case.has(|r| {
					*r == Record::AreaAppearance {
						area: gone,
						appearance: NONE,
					}
				}),
				|| format!("no AreaAppearance taking area {gone} away in this tick"),
			)?;
			expect(!case.state.areas.contains_key(&gone), || {
				format!("area {gone} is still there")
			})
		}
		name if name.starts_with("anim_") => check_animation(name, case),
		"flick_state" | "flick_icon" | "flick_icon_datum" | "flick_mob" | "flick_turf" => {
			let target = match name {
				"flick_mob" => Ref::atom(AtomKind::Mob, case.number("slot")),
				"flick_turf" => turf(case.number("cell")),
				_ => Ref::atom(AtomKind::Obj, case.number("slot")),
			};
			let flicks: Vec<&Flick> = case
				.tick
				.iter()
				.filter_map(|r| match r {
					Record::Flick(flick) => Some(flick),
					_ => None,
				})
				.collect();
			let [flick] = flicks[..] else {
				return Err(format!("{} Flick records", flicks.len()));
			};
			expect(flick.target == target, || {
				format!("flick on {:?}, wanted {target:?}", flick.target)
			})?;
			let state = String::from_utf8_lossy(&flick.icon_state);
			match name {
				"flick_icon" => expect(
					flick.icon == case.number("icon") && state.is_empty(),
					|| format!("{flick:?}, wanted icon {}", case.number("icon")),
				),
				// the icon was made for this flick, so its bytes come in this
				// tick
				"flick_icon_datum" => expect(
					case.has(|r| matches!(r, Record::Resource { id, .. } if *id == flick.icon)),
					|| format!("{flick:?}, and no Resource record for its icon"),
				),
				_ => {
					let wanted = match name {
						"flick_state" => "f1",
						"flick_mob" => "m3",
						_ => "t3",
					};
					expect(state == wanted, || format!("{flick:?}, wanted {wanted:?}"))
				}
			}
		}
		name if name.starts_with("particles_") => check_particles(name, case),
		name if name.starts_with("order_") => {
			let cell = case.number("cell");
			let wanted: Vec<u32> = case.facts["order"]
				.as_array()
				.unwrap()
				.iter()
				.map(|id| id.as_u64().unwrap() as u32)
				.collect();
			let objs: Vec<u32> = case
				.state
				.on_cell
				.get(&cell)
				.into_iter()
				.flatten()
				.filter(|thing| thing.atom_kind() == Some(AtomKind::Obj))
				.map(|thing| thing.id)
				.collect();
			expect(objs == wanted, || {
				format!("objs on cell {cell} in order {objs:?}, DM has {wanted:?}")
			})
		}
		"flick_then_del" => {
			let slot = case.number("slot");
			expect(
				!case.has(|r| matches!(r, Record::Flick(_)))
					&& case.has(|r| {
						*r == Record::AtomGone {
							kind: AtomKind::Obj,
							slot,
						}
					}),
				|| "a Flick on a deleted obj, or no AtomGone".to_owned(),
			)
		}
		"vis_obj" | "vis_mob" | "vis_remove" | "vis_cut" => {
			let kind = match name {
				"vis_mob" | "vis_cut" => AtomKind::Mob,
				_ => AtomKind::Obj,
			};
			let holder = Ref::atom(kind, case.number("slot"));
			let wanted: Vec<Ref> = case.facts["members"]
				.as_array()
				.map(|members| {
					members
						.iter()
						.map(|slot| Ref::atom(AtomKind::Obj, slot.as_u64().unwrap() as u32))
						.collect()
				})
				.unwrap_or_default();
			let record = Record::VisContents {
				holder,
				members: wanted.clone(),
			};
			expect(case.has(|r| *r == record), || {
				format!("no {record:?}; the file has {:?}", case.vis(holder))
			})
		}
		"vis_boxed" => {
			let slot = case.number("slot");
			let holder = Ref::atom(AtomKind::Obj, slot);
			let member = Ref::atom(
				AtomKind::Obj,
				case.facts["members"][0].as_u64().unwrap() as u32,
			);
			let record = Record::VisContents {
				holder,
				members: vec![member],
			};
			expect(case.has(|r| *r == record), || {
				format!("no {record:?}; the file has {:?}", case.vis(holder))
			})?;
			// BYOND moves the holder's counter for this, but the Atom record
			// has nothing new to say, so the recorder writes none
			expect(
				!case.has(
					|r| matches!(r, Record::Atom(atom) if atom.kind == AtomKind::Obj && atom.slot == slot),
				),
				|| "an Atom record for a holder whose record did not change".to_owned(),
			)
		}
		"vis_turf" => {
			let holder = turf(case.number("cell"));
			let wanted = [
				Ref::atom(AtomKind::Obj, case.number("obj")),
				turf(case.number("turf")),
			];
			let shown = case.vis(holder);
			expect(shown == wanted, || format!("{holder:?} shows {shown:?}"))
		}
		"vis_member_del" => {
			// State already fails the file when a holder that lost it is not
			// sent again; this says the case did make both holders lose it
			let member = Ref::atom(AtomKind::Obj, case.number("slot"));
			let holders = [
				Ref::atom(AtomKind::Obj, case.number("holder")),
				turf(case.number("cell")),
			];
			for holder in holders {
				let before = case.before.vis.get(&holder).cloned().unwrap_or_default();
				expect(before.contains(&member), || {
					format!("{holder:?} did not hold {member:?}, so this case tested nothing")
				})?;
				expect(!case.vis(holder).contains(&member), || {
					format!("{holder:?} still shows {member:?}")
				})?;
			}
			Ok(())
		}
		"vis_turf_changed" => {
			let holder = turf(case.number("cell"));
			let length = case.number("length") as usize;
			expect(case.vis(holder).len() == length, || {
				format!(
					"{holder:?} shows {:?}, BYOND says {length} members",
					case.vis(holder)
				)
			})
		}
		"empty_underlay" => {
			let underlays = &case.shown(AtomKind::Obj)?.underlays;
			expect(
				case.number("length") == 1 && underlays[..] == [NONE],
				|| {
					format!(
						"underlays {underlays:?}, DM's length {}",
						case.number("length")
					)
				},
			)
		}
		"bounds_initial" | "bound_x" | "bound_y" | "bound_width" | "bound_height" => {
			let mut wrong = Vec::new();
			for (kind, who) in [(AtomKind::Obj, "obj"), (AtomKind::Mob, "mob")] {
				let slot = case.number(who);
				let atom = case
					.state
					.atoms
					.get(&(kind, slot))
					.ok_or_else(|| format!("no {who} in slot {slot}"))?;
				let key = format!("{who}_bounds");
				let wanted: Vec<i64> = case.facts[&key]
					.as_array()
					.ok_or_else(|| format!("probe.json has no list {key}"))?
					.iter()
					.map(|v| v.as_i64().unwrap())
					.collect();
				let recorded = atom.bounds.map(|bounds| bounds.map(i64::from).to_vec());
				if recorded.as_deref() != Some(wanted.as_slice()) {
					wrong.push(format!(
						"{who} bounds {recorded:?}, DM reads back {wanted:?}"
					));
				}
			}
			expect(wrong.is_empty(), || wrong.join("; "))
		}
		"appearance_assign" | "pixel_x" => {
			let (pixel_x, icon_state) = match name {
				"appearance_assign" => (7, "ma"),
				_ => (5, ""),
			};
			let atom = case.atom(AtomKind::Obj)?;
			let shown = case.shown(AtomKind::Obj)?;
			let drawn = atom.pixel[0] + shown.pixel[0];
			expect(drawn == pixel_x, || format!("drawn pixel_x {drawn}"))?;
			if icon_state.is_empty() {
				return Ok(());
			}
			let state = case.string(shown.icon_state);
			expect(state == icon_state, || format!("icon_state {state:?}"))
		}
		"maptext" => {
			let shown = case.shown(AtomKind::Obj)?;
			let text = case.string(shown.maptext);
			let wanted = case.facts["text"].as_str().unwrap();
			expect(text == wanted, || {
				format!("maptext {text:?}, DM set {wanted:?}")
			})?;
			let boxed = (
				shown.maptext_x,
				shown.maptext_y,
				shown.maptext_width,
				shown.maptext_height,
			);
			expect(boxed == (-7, 5, 96, 40), || {
				format!("maptext box {boxed:?}")
			})?;
			let icon = case.number("icon");
			expect(maptext_icons(text.as_bytes()).eq([icon]), || {
				format!(
					"the text names {:?}, wanted just {icon}",
					maptext_icons(text.as_bytes()).collect::<Vec<_>>()
				)
			})?;
			expect(
				case.has(|r| matches!(r, Record::Resource { id, .. } if *id == icon)),
				|| format!("no Resource record for icon {icon}, which only the text names"),
			)
		}
		"overlays" => {
			let shown = case.shown(AtomKind::Obj)?;
			let [overlay] = shown.overlays[..] else {
				return Err(format!("{} overlays", shown.overlays.len()));
			};
			let state = case.string(case.appearance(overlay)?.icon_state);
			expect(state == "ov", || format!("overlay icon_state {state:?}"))
		}
		"filters" => {
			let shown = case.shown(AtomKind::Obj)?;
			let wanted = case.facts["filters"].as_array().unwrap();
			expect(shown.filters.len() == wanted.len(), || {
				format!(
					"{} filters, the world added {}",
					shown.filters.len(),
					wanted.len()
				)
			})?;
			for (i, (filter, fact)) in shown.filters.iter().zip(wanted).enumerate() {
				check_filter(filter, fact)
					.map_err(|err| format!("filter {i}: {err}: {filter:?}"))?;
			}
			Ok(())
		}
		"filter_defaults" => {
			let shown = case.shown(AtomKind::Obj)?;
			let kinds: Vec<u8> = shown.filters.iter().map(|f| f.kind).collect();
			expect(kinds == [RAYS, COLOR], || format!("filter kinds {kinds:?}"))?;
			// the viewer draws a missing matrix as no change, so only an
			// identity or nothing is right here
			let identity: [f32; 20] =
				std::array::from_fn(|i| if i < 16 && i % 5 == 0 { 1.0 } else { 0.0 });
			for filter in &shown.filters {
				expect(filter.color_matrix.is_none_or(|m| m == identity), || {
					format!("a default filter with a matrix that is not identity: {filter:?}")
				})?;
			}
			Ok(())
		}
		"mob" => {
			let atom = case.atom(AtomKind::Mob)?;
			let shown = case.shown(AtomKind::Mob)?;
			let state = case.string(shown.icon_state);
			expect(state == "m2" && atom.pixel[0] + shown.pixel[0] == 4, || {
				format!("icon_state {state:?}, pixel_x {}", atom.pixel[0])
			})
		}
		"appearance_reuse" | "appearance_reuse_boxed" => {
			let slot = case.number("slot");
			let old = case.before.atoms[&(AtomKind::Obj, slot)].appearance;
			let atom = case.atom(AtomKind::Obj)?;
			expect(atom.appearance == old, || {
				format!(
					"the id did not come back ({old} then {}), so this case tested nothing",
					atom.appearance
				)
			})?;
			expect(
				case.has(|r| {
					*r == Record::Release {
						kind: ReleaseKind::Appearance,
						id: old,
					}
				}) && case.has(|r| matches!(r, Record::Appearance { id, .. } if *id == old)),
				|| format!("appearance {old} was reused without a Release and a new definition"),
			)?;
			let name = case.string(case.shown(AtomKind::Obj)?.name);
			expect(name == "reuse third" || name == "stow third", || {
				format!("name {name:?}")
			})
		}
		"string_reuse" => {
			let slot = case.number("slot");
			let old_app = case.before.atoms[&(AtomKind::Obj, slot)].appearance;
			let old_name = case.before.appearances[&old_app].name;
			let shown = case.shown(AtomKind::Obj)?;
			expect(shown.name == old_name, || {
				format!(
					"string {old_name} did not come back ({} instead), so this case tested nothing",
					shown.name
				)
			})?;
			expect(
				case.has(|r| {
					*r == Record::Release {
						kind: ReleaseKind::String,
						id: old_name,
					}
				}) && case.has(|r| matches!(r, Record::String { id, .. } if *id == old_name)),
				|| format!("string {old_name} was reused without a Release and a new definition"),
			)?;
			let name = case.string(shown.name);
			let wanted = case.facts["name"].as_str().unwrap();
			expect(name == wanted, || {
				format!("name {name:?}, wanted {wanted:?}")
			})
		}
		"churn" => {
			let name = case.string(case.shown(AtomKind::Obj)?.name);
			let wanted = case.facts["name"].as_str().unwrap();
			expect(name == wanted, || {
				format!("name {name:?}, wanted {wanted:?}")
			})
		}
		"slot_reuse" | "mob_slot_reuse" => {
			let kind = match name {
				"slot_reuse" => AtomKind::Obj,
				_ => AtomKind::Mob,
			};
			let slot = case.number("slot");
			expect(case.facts["same_ref"] == 1, || {
				"the new atom did not land in the old slot, so this case tested nothing".to_owned()
			})?;
			// BYOND's change counter comes out the same for the new atom here,
			// so the scan has to notice the new pointer; checked on 516.1687
			// while records still carried the counter
			case.atom(kind)?;
			let gone = case
				.tick
				.iter()
				.position(|r| *r == Record::AtomGone { kind, slot });
			let written = case.tick.iter().position(
				|r| matches!(r, Record::Atom(atom) if atom.slot == slot && atom.kind == kind),
			);
			expect(
				matches!((gone, written), (Some(g), Some(w)) if g < w),
				|| format!("AtomGone at {gone:?}, Atom at {written:?}"),
			)
		}
		"chat" => {
			let wanted = Chat {
				global: false,
				recipients: vec![b"alice".to_vec(), b"bob".to_vec()],
				message_type: b"say".to_vec(),
				text: b"plain".to_vec(),
				html: b"<b>hi</b>".to_vec(),
				images: vec![],
			};
			expect(case.has(|r| *r == Record::Chat(wanted.clone())), || {
				format!("no {wanted:?}")
			})?;
			let length = case.number("html_length") as usize;
			expect(
				case.has(|r| {
					matches!(r, Record::Chat(chat) if chat.global
						&& chat.recipients.is_empty()
						&& chat.message_type == b"ooc"
						&& chat.html.len() == length
						&& chat.html.starts_with(b"<i>0123456789</i>"))
				}),
				|| format!("no global ooc message with {length} bytes of html"),
			)
		}
		"chat_images" => {
			let slot = case.number("slot");
			let (app, icon, asset) = (
				case.number("app"),
				case.number("icon"),
				case.number("asset"),
			);
			let at = |wanted: &dyn Fn(&Record) -> bool| case.tick.iter().position(wanted);
			let chat_at = at(&|r| matches!(r, Record::Chat(chat) if !chat.images.is_empty()))
				.ok_or("no Chat record with images")?;
			let Record::Chat(chat) = &case.tick[chat_at] else {
				unreachable!()
			};
			let pictures: Vec<_> = chat.images.iter().map(|image| &image.picture).collect();
			let wanted = [
				ChatPicture::Appearance(app),
				ChatPicture::Icon {
					resource: icon,
					state: b"floor".to_vec(),
					dir: 4,
					frame: 2,
				},
				ChatPicture::Icon {
					resource: asset,
					state: Vec::new(),
					dir: 0,
					frame: 0,
				},
			];
			// the unknown asset gets nothing
			expect(pictures.iter().copied().eq(&wanted), || {
				format!("pictures {pictures:?}, wanted {wanted:?}")
			})?;
			expect(
				!case.has(
					|r| matches!(r, Record::Atom(atom) if atom.kind == AtomKind::Obj && atom.slot == slot),
				),
				|| {
					"the obj reached a tick, so the scan could have written its appearance and \
					 this case tested nothing"
						.to_owned()
				},
			)?;
			let app_at = at(&|r| matches!(r, Record::Appearance { id, .. } if *id == app));
			expect(app_at.is_some_and(|app_at| app_at < chat_at), || {
				format!("appearance {app} at {app_at:?}, the chat at {chat_at}")
			})?;
			for resource in [icon, asset] {
				let resource_at =
					at(&|r| matches!(r, Record::Resource { id, .. } if *id == resource));
				expect(
					resource_at.is_some_and(|resource_at| resource_at < chat_at),
					|| format!("resource {resource} at {resource_at:?}, the chat at {chat_at}"),
				)?;
			}
			let Some(Record::Appearance { body, .. }) = app_at.map(|app_at| &case.tick[app_at])
			else {
				unreachable!()
			};
			let name = case
				.tick
				.iter()
				.find_map(|r| match r {
					Record::String { id, bytes } if *id == body.name => {
						Some(String::from_utf8_lossy(bytes).into_owned())
					}
					_ => None,
				})
				.unwrap_or_default();
			let wanted_name = case.facts["name"].as_str().unwrap();
			expect(name == wanted_name, || {
				format!("the pictured appearance is named {name:?}, the obj was {wanted_name:?}")
			})
		}
		"chat_reused_appearance" => {
			let old_slot = case.number("old_slot");
			let old_app = case
				.before
				.atoms
				.get(&(AtomKind::Obj, old_slot))
				.ok_or("the old look was not recorded")?
				.appearance;
			let chat_at = case
				.tick
				.iter()
				.position(|r| matches!(r, Record::Chat(chat) if !chat.images.is_empty()))
				.ok_or("no Chat record with images")?;
			let Record::Chat(chat) = &case.tick[chat_at] else {
				unreachable!()
			};
			let pictures: Vec<_> = chat.images.iter().map(|image| &image.picture).collect();
			let [&ChatPicture::Appearance(app)] = pictures[..] else {
				return Err(format!("pictures {pictures:?}"));
			};
			expect(app == old_app, || {
				format!(
					"the obj got appearance {app}, not the freed {old_app}, so this case tested \
					 nothing"
				)
			})?;
			let release_at = case.tick.iter().position(
				|r| matches!(r, Record::Release { kind: ReleaseKind::Appearance, id } if *id == app),
			);
			let define_at = case
				.tick
				.iter()
				.position(|r| matches!(r, Record::Appearance { id, .. } if *id == app));
			expect(
				matches!((release_at, define_at), (Some(r), Some(d)) if r < d && d < chat_at),
				|| {
					format!(
						"Release of {app} at {release_at:?}, its definition at {define_at:?}, the \
						 chat at {chat_at}"
					)
				},
			)?;
			let Some(Record::Appearance { body, .. }) = define_at.map(|d| &case.tick[d]) else {
				unreachable!()
			};
			let name = case
				.tick
				.iter()
				.find_map(|r| match r {
					Record::String { id, bytes } if *id == body.name => {
						Some(String::from_utf8_lossy(bytes).into_owned())
					}
					_ => None,
				})
				.unwrap_or_default();
			let wanted_name = case.facts["name"].as_str().unwrap();
			expect(name == wanted_name, || {
				format!("the pictured appearance is named {name:?}, the obj was {wanted_name:?}")
			})
		}
		"chat_reused_string" => {
			let state = case.shown(AtomKind::Obj)?.icon_state;
			expect(
				case.has(
					|r| matches!(r, Record::Release { kind: ReleaseKind::String, id } if *id == state),
				),
				|| {
					format!(
						"string {state} was not released in this tick, so the id was not reused \
						 and this case tested nothing"
					)
				},
			)?;
			let wanted = case.facts["state"].as_str().unwrap();
			let got = case.string(state);
			expect(got == wanted, || {
				format!("the obj's icon state is string {state}, {got:?}, wanted {wanted:?}")
			})
		}
		"two_chats" => {
			let chats: Vec<usize> = case
				.tick
				.iter()
				.enumerate()
				.filter_map(|(at, r)| matches!(r, Record::Chat(_)).then_some(at))
				.collect();
			expect(chats.len() == 2, || {
				format!("{} Chat records, wanted 2", chats.len())
			})?;
			let Record::Chat(first) = &case.tick[chats[0]] else {
				unreachable!()
			};
			let pictures: Vec<_> = first.images.iter().map(|image| &image.picture).collect();
			let [&ChatPicture::Appearance(app)] = pictures[..] else {
				return Err(format!("first chat's pictures {pictures:?}"));
			};
			let define_at = case
				.tick
				.iter()
				.position(|r| matches!(r, Record::Appearance { id, .. } if *id == app))
				.ok_or_else(|| format!("appearance {app} is not defined in the tick"))?;
			expect(define_at < chats[0], || {
				format!(
					"appearance {app} defined at {define_at}, after its chat at {}",
					chats[0]
				)
			})?;
			expect(
				!case.tick[define_at..chats[0]].iter().any(
					|r| matches!(r, Record::Release { kind: ReleaseKind::Appearance, id } if *id == app),
				),
				|| format!("appearance {app} is released between its definition and its chat"),
			)
		}
		"chat_at_stop" => {
			expect(
				case.has(|r| matches!(r, Record::Chat(chat) if chat.text == b"last words")),
				|| "the chat sent right before stop is missing".to_owned(),
			)?;
			let Some(Record::Tick { seq, .. }) = case.tick.first() else {
				unreachable!()
			};
			let last = case.number("ticks");
			expect(*seq == last, || {
				format!("the tick is {seq}, the recording's last is {last}")
			})?;
			let wanted_name = case.facts["name"].as_str().unwrap();
			let name = case.string(case.shown(AtomKind::Obj)?.name);
			expect(name == wanted_name, || {
				format!("the obj shows a look named {name:?}, wanted {wanted_name:?}")
			})
		}
		"client" => {
			let slot = case.number("slot");
			let error = case.facts["obj_error"].as_str().unwrap_or_default();
			expect(!error.is_empty(), || {
				"an obj passed as the mob was accepted".to_owned()
			})?;
			let client = |event, mob_slot| Record::Client {
				event,
				ckey: b"alice".to_vec(),
				mob_slot,
			};
			let login = case
				.tick
				.iter()
				.position(|r| *r == client(ClientEvent::Login, NO_MOB));
			let mob = case
				.tick
				.iter()
				.position(|r| *r == client(ClientEvent::Mob, slot));
			let clients = case
				.tick
				.iter()
				.filter(|r| matches!(r, Record::Client { .. }))
				.count();
			expect(
				matches!((login, mob), (Some(l), Some(m)) if l < m) && clients == 2,
				|| format!("login at {login:?}, mob {slot} at {mob:?}, {clients} client records"),
			)
		}
		"mob_name" => {
			let [doomed, heir, renamed, kept] =
				["doomed_slot", "heir_slot", "renamed_slot", "kept_slot"]
					.map(|key| case.number(key));
			let error = case.facts["obj_error"].as_str().unwrap_or_default();
			expect(!error.is_empty(), || {
				"an obj passed as the mob was accepted".to_owned()
			})?;
			expect(case.facts["same_ref"] == 1 && heir == doomed, || {
				"the new mob did not land in the deleted mob's slot, so this case tested nothing"
					.to_owned()
			})?;
			let name_at = |mob_slot, name: &[u8]| {
				case.tick.iter().position(|r| {
					*r == Record::MobName {
						mob_slot,
						name: name.to_vec(),
					}
				})
			};
			let gone = case.tick.iter().position(|r| {
				*r == Record::AtomGone {
					kind: AtomKind::Mob,
					slot: heir,
				}
			});
			let written = case.tick.iter().position(
				|r| matches!(r, Record::Atom(atom) if atom.slot == heir && atom.kind == AtomKind::Mob),
			);
			let heir_named = name_at(heir, b"heir");
			expect(
				matches!((gone, written, heir_named), (Some(g), Some(w), Some(n)) if g < w && w < n),
				|| format!("AtomGone at {gone:?}, Atom at {written:?}, MobName at {heir_named:?}"),
			)?;
			expect(name_at(doomed, b"doomed").is_none(), || {
				"the name given to the deleted mob was written".to_owned()
			})?;
			let (given, taken_back) = (name_at(renamed, b"temporary"), name_at(renamed, b""));
			expect(
				matches!((given, taken_back), (Some(g), Some(t)) if g < t),
				|| format!("name at {given:?}, taken back at {taken_back:?}"),
			)?;
			let names = &case.state.mob_names;
			expect(
				names.get(&heir) == Some(&b"heir".to_vec())
					&& names.get(&kept) == Some(&b"kept".to_vec())
					&& !names.contains_key(&renamed),
				|| format!("the file's mob names are {names:?}"),
			)
		}
		other => Err(format!("no check for case {other:?}")),
	}
}

/// Flag bits as BYOND stores them on a node
/// (`reference/structs/animation_node.md`).
const PARALLEL: u32 = 0x4;
const SLICE: u32 = 0x8;
const RELATIVE: u32 = 0x100;
const SUPERSEDED: u32 = 0x2000;
const LOOP_ENDING: u32 = 0x2000_0000;
const REPLACES: u32 = 0x4000_0000;

/// The step joined the sequence before it rather than starting one. Its
/// `sequence_id` cannot say: BYOND leaves whatever the memory held there, and
/// the recorder writes 0.
fn joins(step: &AnimationStep) -> bool {
	step.flags & (PARALLEL | REPLACES) == 0
}

fn check_animation(name: &str, case: &Case) -> Result<(), String> {
	let target = match name {
		"anim_mob" => Ref::atom(AtomKind::Mob, case.number("slot")),
		"anim_turf" => turf(case.number("cell")),
		_ => Ref::atom(AtomKind::Obj, case.number("slot")),
	};
	let steps = case.chain(target);
	let length = |wanted: usize| {
		expect(steps.len() == wanted, || {
			format!("{} steps, wanted {wanted}: {steps:?}", steps.len())
		})
	};
	let detail = || format!("{steps:?}");
	match name {
		"anim_before_start" => {
			length(1)?;
			expect(steps[0].loop_count == -1, detail)
		}
		"anim_basic" => {
			length(2)?;
			let (first, added) = (&steps[0], &steps[1]);
			expect(
				first.time == 10.0
					&& first.loop_count == 3
					&& first.easing == 0x81
					&& first.start == case.start(2.0)
					&& first.sequence_id != 0,
				detail,
			)?;
			expect(
				added.time == 5.0
					&& added.loop_count == 1
					&& joins(added)
					&& added.sequence_id == 0,
				detail,
			)
		}
		"anim_parallel" => {
			length(2)?;
			expect(
				steps[0].start == case.start(4.0) && steps[0].loop_count == -1,
				detail,
			)?;
			expect(
				steps[1].flags & PARALLEL != 0
					&& steps[1].start == case.start(3.0)
					&& steps[1].sequence_id != 0,
				detail,
			)
		}
		"anim_continue" => {
			length(2)?;
			expect(joins(&steps[1]) && steps[1].sequence_id == 0, detail)
		}
		"anim_replace" => {
			length(2)?;
			expect(steps[0].flags & SUPERSEDED != 0, detail)?;
			expect(
				steps[1].flags & REPLACES != 0 && steps[1].start == case.start(5.0),
				detail,
			)
		}
		"anim_end_now" => {
			length(1)?;
			expect(steps[0].time == 4.0, detail)
		}
		"anim_stop" | "anim_swept" => {
			length(0)?;
			if name == "anim_stop" {
				let cleared = Record::Animation {
					target,
					steps: vec![],
				};
				expect(case.has(|r| *r == cleared), || {
					"no empty Animation in the tick, so the chain was never there".to_owned()
				})?;
			}
			Ok(())
		}
		"anim_swept_start" => expect(!steps.is_empty(), || "no chain to sweep".to_owned()),
		"anim_end_loop" => {
			let wanted = case.facts["start"].as_f64().unwrap() as f32;
			let last = steps.last().ok_or("no chain")?;
			expect(steps[0].flags & LOOP_ENDING != 0, detail)?;
			expect(last.start == wanted, || {
				format!(
					"the new sequence starts at {}, DM worked out {wanted}: {steps:?}",
					last.start
				)
			})
		}
		"anim_slice" => {
			length(2)?;
			let slice = &steps[0];
			expect(
				slice.from == NONE
					&& slice.to == NONE
					&& slice.flags & SLICE != 0
					&& slice.slice_delay == 3.0
					&& slice.time == 2.0,
				detail,
			)?;
			// the first real step after a slice starts the sequence, so it
			// keeps its id
			expect(
				steps[1].start == case.start(0.0) && steps[1].sequence_id != 0,
				detail,
			)
		}
		"anim_relative" => {
			length(1)?;
			let alpha = case.appearance(steps[0].to)?.color >> 24;
			let wanted = case.number("alpha");
			expect(wanted == 150, || {
				format!("DM ended on alpha {wanted}, so the change was not relative")
			})?;
			expect(alpha == wanted && steps[0].flags & RELATIVE != 0, || {
				format!("ends on alpha {alpha}: {steps:?}")
			})
		}
		"anim_mob" | "anim_turf" => {
			length(1)?;
			expect(steps[0].start == case.start(0.0), detail)?;
			if name == "anim_turf" {
				return expect(steps[0].loop_count == -1, detail);
			}
			Ok(())
		}
		"anim_then_del" => expect(
			case.has(|r| {
				*r == Record::AtomGone {
					kind: AtomKind::Obj,
					slot: target.id,
				}
			}) && !case.has(|r| matches!(r, Record::Animation { target: t, .. } if *t == target)),
			|| "an Animation on a deleted obj, or no AtomGone".to_owned(),
		),
		other => Err(format!("no check for case {other:?}")),
	}
}

#[test]
#[ignore = "needs a recording from crates/replay-recorder/run_probe"]
fn every_probe_case_shows_up_in_its_tick() {
	let dir = PathBuf::from(env::var("REPLAY_PROBE_DIR").expect("REPLAY_PROBE_DIR is not set"));
	let facts: Value =
		serde_json::from_str(&fs::read_to_string(dir.join("probe.json")).unwrap()).unwrap();
	let file = File::open(dir.join("probe.replay")).unwrap();
	let (header, mut reader) = ChunkReader::new(BufReader::new(file)).unwrap();

	let mut state = State::default();
	let mut tick = Vec::new();
	let mut checked = BTreeSet::new();
	let mut failures = Vec::new();
	let mut resources = HashMap::new();
	let mut aliases = common::Aliases::new(vec!["alice".to_owned(), "bob".to_owned()]);
	if header.codebase != "probe world" {
		failures.push(format!(
			"the header names codebase {:?}, DM passed \"probe world\"",
			header.codebase
		));
	}
	let world = |key: &str| facts["map"][key].as_u64().unwrap() as u16;
	if header.map_format != Some(world("map_format")) {
		failures.push(format!(
			"the header has map_format {:?}, DM's world has {}",
			header.map_format,
			world("map_format")
		));
	}
	if header.icon_size != Some([world("icon_size"); 2]) {
		failures.push(format!(
			"the header has icon_size {:?}, DM's world has {}",
			header.icon_size,
			world("icon_size")
		));
	}
	while let Some(chunk) = reader.next_chunk().unwrap() {
		for mut record in chunk {
			if let Err(err) = aliases.reveal(&mut record) {
				failures.push(format!("ckey: {err}"));
			}
			if matches!(record, Record::End { .. }) {
				state.apply(&record);
				continue;
			}
			if let Record::Resource { id, kind, bytes } = &record {
				resources.insert(*id, (*kind, bytes.clone()));
			}
			let ends = matches!(record, Record::TickEnd { .. });
			tick.push(record);
			if !ends {
				continue;
			}
			let before = Before {
				atoms: state.atoms.clone(),
				appearances: state.appearances.clone(),
				vis: state.vis_contents.clone(),
			};
			let last_time = state.world_time;
			match tick[0] {
				Record::Tick { world_time, .. } if world_time >= last_time => {}
				ref other => failures.push(format!(
					"{other:?}: wanted a Tick with a world time at or after {last_time}"
				)),
			}
			tick.iter().for_each(|record| state.apply(record));
			let markers: Vec<String> = tick
				.iter()
				.filter_map(|r| match r {
					Record::Marker(text) => Some(String::from_utf8_lossy(text).into_owned()),
					_ => None,
				})
				.collect();
			for name in markers {
				let case = Case {
					facts: &facts[&name],
					tick: &tick,
					before: &before,
					state: &state,
				};
				if let Err(err) = check(&name, &case) {
					failures.push(format!("{name}: {err}"));
				}
				checked.insert(name);
			}
			tick.clear();
		}
	}

	// nothing in the world names the font, so the recorder wrote it on its own
	let font = facts["maptext"]["font"].as_u64().unwrap() as u32;
	let ttf = fs::read(dir.join("Grand9K_Pixel.ttf")).unwrap();
	match resources.get(&font) {
		Some((RESOURCE_FONT, bytes)) if *bytes == ttf => {}
		Some((kind, bytes)) => failures.push(format!(
			"font {font}: Resource of type {kind}, {} bytes, wanted type {RESOURCE_FONT} and the \
			 file's {}",
			bytes.len(),
			ttf.len()
		)),
		None => failures.push(format!("no Resource record for font {font}")),
	}

	assert!(!reader.truncated, "the recording ends in a cut-off chunk");
	// the Client, Chat and alice's login all name a player
	assert!(
		aliases.revealed >= 4,
		"only {} ckey fields were aliases, so the key was probably not passed to the recorder",
		aliases.revealed
	);
	failures.extend(state.errors.iter().map(|err| format!("file rule: {err}")));
	let (_, off_thread) = state.end.expect("no End record");
	assert_eq!(off_thread, 0, "releases on another thread");
	assert_eq!(
		facts["status"]["off_thread_ticks"], 0,
		"send_maps on another thread"
	);
	assert_eq!(
		facts["status"]["bad_flicks"], 0,
		"flick messages flick.rs could not read"
	);
	let wanted: BTreeSet<String> = facts
		.as_object()
		.unwrap()
		.keys()
		.filter(|key| {
			!["map", "status", "status_before_stop", "stop_error"].contains(&key.as_str())
		})
		.cloned()
		.collect();
	assert_eq!(
		checked, wanted,
		"cases with no marked tick, or marks with no case"
	);
	assert_eq!(failures, Vec::<String>::new());
	// after the cases, since a dropped call usually shows up as one of them
	assert_eq!(
		facts["status"]["bad_animate_targets"], 0,
		"animate() on a target kind animation.rs does not know"
	);
}
