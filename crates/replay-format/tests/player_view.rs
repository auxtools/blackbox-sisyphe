//! Checks a recording of `crates/replay-recorder/test/player`: one client's
//! view, `client.screen` and `client.images`, changed a stage at a time, each
//! stage marked in its own tick. `crates/replay-recorder/run_player.ps1`
//! records the world and runs this with `REPLAY_PLAYER_DIR` pointing at it.

use replay_format::{AtomKind, Record, Ref, chunk::ChunkReader, state::State};
use serde_json::Value;
use std::{
	collections::BTreeSet,
	env,
	fs::{self, File},
	io::BufReader,
	path::PathBuf,
};

mod common;

const SEE_MOBS: u16 = 0x4;
const EYE_PERSPECTIVE: u8 = 1;

fn obj(slot: u64) -> Ref {
	Ref::atom(AtomKind::Obj, slot as u32)
}

fn ids(list: &Value) -> Vec<u64> {
	list.as_array()
		.unwrap()
		.iter()
		.map(|v| v.as_u64().unwrap())
		.collect()
}

fn expect(ok: bool, what: impl FnOnce() -> String) -> Result<(), String> {
	if ok { Ok(()) } else { Err(what()) }
}

struct Case<'a> {
	facts: &'a Value,
	ckey: &'a str,
	tick: &'a [Record],
	before: &'a State,
	state: &'a State,
}

impl Case<'_> {
	fn number(&self, key: &str) -> u64 {
		self.facts[key]
			.as_u64()
			.unwrap_or_else(|| panic!("player.json has no number {key}"))
	}

	fn mob(&self) -> u32 {
		self.number("mob") as u32
	}

	fn screen(&self) -> Vec<Ref> {
		self.state
			.screens
			.get(&self.mob())
			.cloned()
			.unwrap_or_default()
	}

	fn images(&self) -> Vec<u32> {
		self.state
			.client_images
			.get(&self.mob())
			.cloned()
			.unwrap_or_default()
	}

	/// How many steps the image's chain has in the file after this tick.
	fn image_chain(&self, id: u64) -> usize {
		self.state
			.animations
			.get(&Ref {
				tag: 0x0D,
				id: id as u32,
			})
			.map_or(0, |animated| animated.steps.len())
	}

	fn has(&self, wanted: impl Fn(&Record) -> bool) -> bool {
		self.tick.iter().any(wanted)
	}

	fn position(&self, wanted: impl Fn(&Record) -> bool) -> Option<usize> {
		self.tick.iter().position(wanted)
	}
}

fn check(name: &str, case: &Case) -> Result<(), String> {
	match name {
		"setup" => {
			let view = case
				.state
				.views
				.get(&case.mob())
				.ok_or_else(|| format!("mob {} has no View", case.mob()))?;
			expect(view.ckey == case.ckey.as_bytes(), || {
				format!("ckey {:?}", String::from_utf8_lossy(&view.ckey))
			})?;
			let eye = obj(case.number("eye"));
			expect(view.eye == eye, || {
				format!("eye {:?}, wanted {eye:?}", view.eye)
			})?;
			expect(view.view == [9, 7], || format!("view {:?}", view.view))?;
			expect(
				i64::from(view.pixel[0]) == case.number("pixel_x") as i64,
				|| format!("pixel {:?}", view.pixel),
			)?;
			expect(
				u64::from(view.sight) == case.number("sight") && view.sight & SEE_MOBS != 0,
				|| format!("sight {:#x}", view.sight),
			)?;
			expect(
				u64::from(view.see_invisible) == case.number("see_invisible"),
				|| format!("see_invisible {}", view.see_invisible),
			)?;
			expect(view.perspective == 0, || {
				format!("perspective {}", view.perspective)
			})?;
			let screen: Vec<Ref> = ids(&case.facts["screen"]).into_iter().map(obj).collect();
			expect(case.screen() == screen, || {
				format!("screen {:?}, wanted {screen:?}", case.screen())
			})?;
			let images: Vec<u32> = ids(&case.facts["images"])
				.into_iter()
				.map(|id| id as u32)
				.collect();
			expect(case.images() == images, || {
				format!("images {:?}, wanted {images:?}", case.images())
			})?;
			let locs = [
				Ref {
					tag: Ref::TURF,
					id: case.number("turf") as u32,
				},
				obj(case.number("obj")),
			];
			for (id, loc) in images.iter().zip(locs) {
				let image = case
					.state
					.images
					.get(id)
					.ok_or_else(|| format!("image {id} was never written"))?;
				expect(image.loc == loc, || {
					format!("image {id} on {:?}, wanted {loc:?}", image.loc)
				})?;
			}
			// animated before the recording started, so only the read of every
			// image the file holds can find it
			let animated = u64::from(images[0]);
			expect(case.image_chain(animated) == 1, || {
				format!(
					"image {animated} has {} animation steps, wanted 1",
					case.image_chain(animated)
				)
			})
		}
		"reimage" => {
			let id = case.number("image");
			expect(!case.before.images.contains_key(&(id as u32)), || {
				"the image was still in the file, so this case tested nothing".to_owned()
			})?;
			expect(case.image_chain(id) == 1, || {
				format!(
					"image {id} came back with {} animation steps, wanted 1",
					case.image_chain(id)
				)
			})
		}
		"screenorder" => {
			let screen: Vec<Ref> = ids(&case.facts["screen"]).into_iter().map(obj).collect();
			expect(case.screen() == screen, || {
				format!("screen {:?}, DM has {screen:?}", case.screen())
			})
		}
		"flicks" => {
			let flicks: Vec<Ref> = case
				.tick
				.iter()
				.filter_map(|r| match r {
					Record::Flick(flick) => Some(flick.target),
					_ => None,
				})
				.collect();
			let turf = Ref {
				tag: Ref::TURF,
				id: case.number("turf") as u32,
			};
			let image = Ref {
				tag: 0x0D,
				id: case.number("image") as u32,
			};
			expect(flicks.contains(&turf) && flicks.contains(&image), || {
				format!("flicks on {flicks:?}, wanted {turf:?} and {image:?}")
			})
		}
		"animimage" => {
			let id = case.number("image");
			let key = Ref {
				tag: 0x0D,
				id: id as u32,
			};
			expect(
				case.before.images.contains_key(&(id as u32))
					&& !case.before.animations.contains_key(&key),
				|| {
					"the image was not in the file without a chain, so this case tested nothing"
						.to_owned()
				},
			)?;
			expect(
				!case.has(|r| matches!(r, Record::Image(image) if u64::from(image.id) == id)),
				|| {
					"the image was written again, so its chain was found without the hook"
						.to_owned()
				},
			)?;
			expect(case.image_chain(id) == 1, || {
				format!(
					"image {id} has {} animation steps, wanted 1",
					case.image_chain(id)
				)
			})
		}
		"imagebulk" | "imageadd" | "imagedrop" => {
			let images: Vec<u32> = ids(&case.facts["images"])
				.into_iter()
				.map(|id| id as u32)
				.collect();
			expect(case.images() == images, || {
				format!("images {:?}, wanted {images:?}", case.images())
			})?;
			// the bulk add is too big a change to be shorter as an edit
			let edited =
				case.has(|r| matches!(r, Record::ImagesEdit { mob, .. } if *mob == case.mob()));
			expect(edited == (name != "imagebulk"), || {
				format!(
					"{name}: an ImagesEdit was {}",
					if edited { "written" } else { "not written" }
				)
			})
		}
		"visimage" => {
			let (holder, image) = (obj(case.number("holder")), case.number("image") as u32);
			let written = case.position(|r| matches!(r, Record::Image(i) if i.id == image));
			let named = case.position(|r| {
				matches!(r, Record::VisContents { holder: h, members }
					if *h == holder && members.contains(&Ref { tag: 0x0D, id: image }))
			});
			expect(
				matches!((written, named), (Some(w), Some(n)) if w < n),
				|| format!("Image at {written:?}, the VisContents naming it at {named:?}"),
			)?;
			expect(!case.images().contains(&image), || {
				"the client lists the image, so this case tested nothing".to_owned()
			})
		}
		"visdrop" => {
			let image = case.number("image") as u32;
			expect(case.before.images.contains_key(&image), || {
				format!("the file did not hold image {image} before this tick")
			})?;
			expect(case.has(|r| *r == Record::ImageGone { id: image }), || {
				format!("no ImageGone for image {image}, which no list names any more")
			})?;
			expect(!case.state.images.contains_key(&image), || {
				format!("the file still holds image {image}")
			})
		}
		"perspective" => {
			let view = &case.state.views[&case.mob()];
			expect(view.perspective == EYE_PERSPECTIVE, || {
				format!("perspective {}", view.perspective)
			})
		}
		"unrelay" => {
			let hud = obj(case.number("hud"));
			let before = case
				.before
				.screens
				.get(&case.mob())
				.cloned()
				.unwrap_or_default();
			expect(before.contains(&hud), || {
				"the HUD obj was not on the screen, so this case tested nothing".to_owned()
			})?;
			expect(
				case.has(|r| {
					*r == Record::AtomGone {
						kind: AtomKind::Obj,
						slot: hud.id,
					}
				}),
				|| "no AtomGone for the deleted HUD obj".to_owned(),
			)?;
			let screen: Vec<Ref> = ids(&case.facts["screen"]).into_iter().map(obj).collect();
			expect(case.screen() == screen, || {
				format!("screen {:?}, wanted {screen:?}", case.screen())
			})
		}
		"unimage" => {
			let gone = case.number("gone") as u32;
			expect(case.has(|r| *r == Record::ImageGone { id: gone }), || {
				format!("no ImageGone for image {gone}, which no client lists any more")
			})?;
			let images: Vec<u32> = ids(&case.facts["images"])
				.into_iter()
				.map(|id| id as u32)
				.collect();
			expect(case.images() == images, || {
				format!("images {:?}, wanted {images:?}", case.images())
			})?;
			// BYOND keeps an image's old appearance alive past the tick (no
			// Release of it on 516.1687 W), so a changed image cannot take its
			// old id back here; clients.rs's own tests cover that. This checks
			// the change went out at all.
			let image = &case.state.images[&images[0]];
			let old = case.before.images[&images[0]].appearance;
			expect(image.appearance != old, || {
				format!("image {} still shows appearance {old}", image.id)
			})?;
			let state = case
				.state
				.string(case.state.appearances[&image.appearance].icon_state)
				.unwrap_or_default();
			expect(state == b"arrow", || {
				format!("icon_state {:?}", String::from_utf8_lossy(state))
			})?;
			expect(case.image_chain(u64::from(gone)) == 0, || {
				format!("image {gone} is unlisted, and the file still has its animation")
			})
		}
		"swap" => {
			let (old, new) = (case.number("old") as u32, case.number("new") as u32);
			let gone = case.position(|r| *r == Record::ViewGone { mob: old });
			let view = case.position(|r| matches!(r, Record::View(view) if view.mob == new));
			expect(matches!((gone, view), (Some(g), Some(v)) if g < v), || {
				format!("ViewGone at {gone:?}, the new mob's View at {view:?}")
			})?;
			expect(!case.state.views.contains_key(&old), || {
				"the old mob still has a View".to_owned()
			})?;
			let view = &case.state.views[&new];
			expect(view.ckey == case.ckey.as_bytes(), || {
				format!("ckey {:?}", String::from_utf8_lossy(&view.ckey))
			})?;
			// the screen belongs to the client, so it comes along
			expect(
				case.state.screens.get(&new) == case.before.screens.get(&old),
				|| "the screen did not follow the client to its new mob".to_owned(),
			)
		}
		other => Err(format!("no check for stage {other:?}")),
	}
}

#[test]
#[ignore = "needs a recording from crates/replay-recorder/run_player"]
fn every_player_stage_shows_up_in_its_tick() {
	let dir = PathBuf::from(env::var("REPLAY_PLAYER_DIR").expect("REPLAY_PLAYER_DIR is not set"));
	let facts: Value =
		serde_json::from_str(&fs::read_to_string(dir.join("player.json")).unwrap()).unwrap();
	let ckey = facts["ckey"].as_str().unwrap();
	let file = File::open(dir.join("player.replay")).unwrap();
	let (_, mut reader) = ChunkReader::new(BufReader::new(file)).unwrap();

	let mut state = State::default();
	let mut tick = Vec::new();
	let mut checked = BTreeSet::new();
	let mut failures = Vec::new();
	let mut client_records = 0;
	let mut aliases = common::Aliases::new(vec![ckey.to_owned()]);
	while let Some(chunk) = reader.next_chunk().unwrap() {
		for mut record in chunk {
			if let Err(err) = aliases.reveal(&mut record) {
				failures.push(format!("ckey: {err}"));
			}
			client_records += usize::from(matches!(record, Record::Client { .. }));
			if matches!(record, Record::End { .. }) {
				state.apply(&record);
				continue;
			}
			let ends = matches!(record, Record::TickEnd { .. });
			tick.push(record);
			if !ends {
				continue;
			}
			let before = state.clone();
			tick.iter().for_each(|record| state.apply(record));
			for record in &tick {
				let Record::Marker(text) = record else {
					continue;
				};
				let name = String::from_utf8_lossy(text).into_owned();
				let case = Case {
					facts: &facts[&name],
					ckey,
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

	assert!(!reader.truncated, "the recording ends in a cut-off chunk");
	assert_eq!(
		client_records, 0,
		"the world called replay_recorder_client, so the View's ckey was not the only way to find \
		 the player"
	);
	assert!(
		aliases.revealed > 0,
		"no View named its player by alias, so the key was probably not passed to the recorder"
	);
	failures.extend(state.errors.iter().map(|err| format!("file rule: {err}")));
	let wanted: BTreeSet<String> = facts
		.as_object()
		.unwrap()
		.keys()
		.filter(|key| *key != "ckey")
		.cloned()
		.collect();
	assert_eq!(
		checked, wanted,
		"stages with no marked tick, or marks with no stage"
	);
	assert_eq!(failures, Vec::<String>::new());
}
