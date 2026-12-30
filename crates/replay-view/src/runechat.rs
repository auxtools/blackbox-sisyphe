//! Runechat: the text bubbles a game puts over a speaker. Each player who heard
//! the speech gets their own `/image` in `client.images`, so the file holds one
//! copy per hearer. A followed player draws their own; the free camera has to
//! pick one copy per speaker.

use crate::frame::{self, Rect};
use replay_format::{FastMap, Image, NONE, Ref, state::State};
use std::cmp::Reverse;

/// Where a game keeps its runechat, from its `cubes/<game>.mjs`.
#[derive(Clone, Copy, Debug)]
pub struct Plane {
	pub plane: i32,
	/// `PLANE_RANGE`: a lower deck's planes sit this far down per level.
	pub range: i32,
}

/// Maptext on the runechat plane, or on that plane moved down whole levels.
pub fn is_runechat(state: &State, rule: Plane, image: &Image) -> bool {
	let Some(app) = state.appearances.get(&image.appearance) else {
		return false;
	};
	let below = rule.plane - i32::from(app.plane);
	app.maptext != NONE && below >= 0 && below % rule.range == 0
}

/// The runechat to draw on `rect` with no player followed: for each speaker,
/// the copies the hearer with the most of them there got. Copies from different
/// hearers stack by each hearer's own history, so mixing them overlaps bubbles.
/// A tie goes to the lower mob slot, so the pick holds still between ticks.
pub fn images(state: &State, rule: Plane, rect: Rect) -> Vec<u32> {
	let mut by_speaker: FastMap<Ref, FastMap<u32, Vec<u32>>> = FastMap::default();
	for (&mob, ids) in &state.client_images {
		for &id in ids {
			let Some(image) = state.images.get(&id) else {
				continue;
			};
			let on_rect = frame::thing_tile(state, image.loc).is_some_and(|(x, y, z)| {
				z == rect.z && (rect.x0..=rect.x1).contains(&x) && (rect.y0..=rect.y1).contains(&y)
			});
			if on_rect && is_runechat(state, rule, image) {
				by_speaker
					.entry(image.loc)
					.or_default()
					.entry(mob)
					.or_default()
					.push(id);
			}
		}
	}
	let mut picked: Vec<u32> = by_speaker
		.into_values()
		.filter_map(|hearers| {
			hearers
				.into_iter()
				.max_by_key(|(mob, ids)| (ids.len(), Reverse(*mob)))
		})
		.flat_map(|(_, ids)| ids)
		.collect();
	picked.sort_unstable();
	picked
}

#[cfg(test)]
mod tests {
	use super::*;
	use replay_format::{Appearance, Atom, AtomKind, Record};

	const RULE: Plane = Plane {
		plane: 30,
		range: 210,
	};
	const SPEAKER_A: u32 = 1;
	const SPEAKER_B: u32 = 2;
	const FAR_SPEAKER: u32 = 3;
	/// Appearance 1 is runechat, 2 is runechat one level down, 3 is a HUD icon
	/// with maptext, 4 is plane 30 with no maptext.
	const RUNECHAT: u32 = 1;
	const RUNECHAT_BELOW: u32 = 2;
	const HUD_TEXT: u32 = 3;
	const BARE: u32 = 4;
	const WHOLE_LEVEL: Rect = Rect {
		x0: 0,
		y0: 0,
		x1: 9,
		y1: 9,
		z: 0,
	};

	fn appearance(plane: i16, maptext: u32) -> Appearance {
		Appearance {
			name: NONE,
			icon_state: NONE,
			maptext,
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
			layer: 1.0,
			maptext_x: 0,
			maptext_y: 0,
			maptext_width: 112,
			maptext_height: 15,
			color: 0xFFFF_FFFF,
			blend_mode: 0,
			plane,
			vis_flags: 0,
			transform: None,
			color_matrix: None,
			overlays: vec![],
			underlays: vec![],
			filters: vec![],
		}
	}

	fn mob(slot: u32, x: u32, y: u32) -> Record {
		Record::Atom(Atom {
			kind: AtomKind::Mob,
			slot,
			loc_tag: Ref::TURF,
			loc_data: x + 100 * y,
			appearance: BARE,
			dir: 2,
			pixel: [0; 4],
			step: [0.0; 2],
			bounds: None,
			appearance_time: 0.0,
			next: None,
		})
	}

	fn image(id: u32, appearance: u32, speaker: u32) -> Record {
		Record::Image(Image {
			id,
			appearance,
			loc: Ref::atom(AtomKind::Mob, speaker),
			vis: vec![],
		})
	}

	/// Three speakers on a 100x100 map, two inside `WHOLE_LEVEL` and one at
	/// (50, 50), and `hearers` as (mob slot, image ids it lists). The listed
	/// images must be defined by `images`.
	fn state(images: Vec<Record>, hearers: &[(u32, &[u32])]) -> State {
		let mut state = State::default();
		let setup = [
			Record::Tick {
				seq: 1,
				unix_ns: 0,
				world_time: 0.0,
			},
			Record::MapSize {
				maxx: 100,
				maxy: 100,
				maxz: 2,
			},
			Record::Appearance {
				id: RUNECHAT,
				body: Box::new(appearance(30, 5)),
			},
			Record::Appearance {
				id: RUNECHAT_BELOW,
				body: Box::new(appearance(30 - 210, 5)),
			},
			Record::Appearance {
				id: HUD_TEXT,
				body: Box::new(appearance(40, 5)),
			},
			Record::Appearance {
				id: BARE,
				body: Box::new(appearance(30, NONE)),
			},
		];
		let speakers = [
			mob(SPEAKER_A, 2, 2),
			mob(SPEAKER_B, 3, 3),
			mob(FAR_SPEAKER, 50, 50),
		];
		let lists = hearers.iter().map(|&(mob, ids)| Record::Images {
			mob,
			images: ids.to_vec(),
		});
		for record in setup.into_iter().chain(speakers).chain(images).chain(lists) {
			state.apply(&record);
		}
		state
	}

	#[test]
	fn two_hearers_of_one_speaker_give_one_stack_from_the_hearer_with_more() {
		let state = state(
			vec![
				image(10, RUNECHAT, SPEAKER_A),
				image(11, RUNECHAT, SPEAKER_A),
				image(20, RUNECHAT, SPEAKER_A),
			],
			&[(100, &[10, 11]), (101, &[20])],
		);
		assert_eq!(images(&state, RULE, WHOLE_LEVEL), [10, 11]);
	}

	#[test]
	fn a_tie_goes_to_the_lower_mob_slot() {
		let state = state(
			vec![
				image(10, RUNECHAT, SPEAKER_A),
				image(20, RUNECHAT, SPEAKER_A),
			],
			&[(101, &[20]), (100, &[10])],
		);
		assert_eq!(images(&state, RULE, WHOLE_LEVEL), [10]);
	}

	#[test]
	fn each_speaker_keeps_a_copy_of_their_own() {
		let state = state(
			vec![
				image(10, RUNECHAT, SPEAKER_A),
				image(20, RUNECHAT, SPEAKER_B),
			],
			&[(100, &[10]), (101, &[20])],
		);
		assert_eq!(images(&state, RULE, WHOLE_LEVEL), [10, 20]);
	}

	#[test]
	fn only_maptext_on_the_runechat_plane_counts() {
		let state = state(
			vec![
				image(10, HUD_TEXT, SPEAKER_A),
				image(11, BARE, SPEAKER_A),
				image(12, RUNECHAT, SPEAKER_A),
			],
			&[(100, &[10, 11, 12])],
		);
		assert_eq!(images(&state, RULE, WHOLE_LEVEL), [12]);
	}

	#[test]
	fn a_lower_decks_shifted_plane_is_still_runechat() {
		let state = state(vec![image(10, RUNECHAT_BELOW, SPEAKER_A)], &[(100, &[10])]);
		assert_eq!(images(&state, RULE, WHOLE_LEVEL), [10]);
	}

	#[test]
	fn a_speaker_off_the_rect_is_left_out() {
		let state = state(
			vec![
				image(10, RUNECHAT, SPEAKER_A),
				image(20, RUNECHAT, FAR_SPEAKER),
			],
			&[(100, &[10, 20])],
		);
		assert_eq!(images(&state, RULE, WHOLE_LEVEL), [10]);
	}
}
