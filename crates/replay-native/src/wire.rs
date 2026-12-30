//! How messages cross to and from a Web Worker: byte buffers as single
//! blocks, icons as their own fields (`dmi::Icon` has no serde), and Worlds
//! with only the appearances the UI has not been sent yet.

#[cfg(target_arch = "wasm32")]
pub use looks::{decode, encode};

/// `Vec<(u32, Arc<[u8]>)>`: resource bytes by id.
pub mod resources {
	use serde::{Deserialize, Deserializer, Serializer};
	use serde_bytes::{ByteBuf, Bytes};
	use std::sync::Arc;

	pub fn serialize<S: Serializer>(list: &[(u32, Arc<[u8]>)], to: S) -> Result<S::Ok, S::Error> {
		to.collect_seq(list.iter().map(|(id, bytes)| (id, Bytes::new(bytes))))
	}

	type List = Vec<(u32, Arc<[u8]>)>;

	pub fn deserialize<'de, D: Deserializer<'de>>(from: D) -> Result<List, D::Error> {
		let list: Vec<(u32, ByteBuf)> = Deserialize::deserialize(from)?;
		Ok(list
			.into_iter()
			.map(|(id, bytes)| (id, bytes.into_vec().into()))
			.collect())
	}
}

/// `Result<Arc<Icon>, String>`: a decoded icon, or why it could not be.
pub mod icon {
	use dmi::icon::{Icon, IconState, Looping};
	use image::RgbaImage;
	use serde::{Deserialize, Deserializer, Serialize, Serializer, de::Error};
	use serde_bytes::{ByteBuf, Bytes};
	use std::sync::Arc;

	#[derive(Serialize)]
	struct IconOut<'a> {
		width: u32,
		height: u32,
		states: Vec<StateOut<'a>>,
	}

	#[derive(Serialize)]
	struct StateOut<'a> {
		name: &'a str,
		dirs: u8,
		frames: u32,
		delay: Option<&'a [f32]>,
		loop_flag: u32,
		rewind: bool,
		movement: bool,
		cells: Vec<(u32, u32, &'a Bytes)>,
	}

	#[derive(Deserialize)]
	struct IconIn {
		width: u32,
		height: u32,
		states: Vec<StateIn>,
	}

	#[derive(Deserialize)]
	struct StateIn {
		name: String,
		dirs: u8,
		frames: u32,
		delay: Option<Vec<f32>>,
		loop_flag: u32,
		rewind: bool,
		movement: bool,
		cells: Vec<(u32, u32, ByteBuf)>,
	}

	pub fn serialize<S: Serializer>(
		made: &Result<Arc<Icon>, String>,
		to: S,
	) -> Result<S::Ok, S::Error> {
		made.as_ref()
			.map(|icon| IconOut {
				width: icon.width,
				height: icon.height,
				states: icon
					.states
					.iter()
					.map(|state| StateOut {
						name: &state.name,
						dirs: state.dirs,
						frames: state.frames,
						delay: state.delay.as_deref(),
						loop_flag: state.loop_flag.unwrap_or_default(),
						rewind: state.rewind,
						movement: state.movement,
						cells: state
							.images
							.iter()
							.map(|cell| (cell.width(), cell.height(), Bytes::new(cell.as_raw())))
							.collect(),
					})
					.collect(),
			})
			.serialize(to)
	}

	pub fn deserialize<'de, D: Deserializer<'de>>(
		from: D,
	) -> Result<Result<Arc<Icon>, String>, D::Error> {
		let made: Result<IconIn, String> = Deserialize::deserialize(from)?;
		let icon = match made {
			Ok(icon) => icon,
			Err(err) => return Ok(Err(err)),
		};
		let mut states = Vec::with_capacity(icon.states.len());
		for state in icon.states {
			let images = state
				.cells
				.into_iter()
				.map(|(width, height, bytes)| {
					RgbaImage::from_raw(width, height, bytes.into_vec())
						.ok_or_else(|| D::Error::custom("a cell's bytes do not fit its size"))
				})
				.collect::<Result<_, _>>()?;
			states.push(IconState {
				name: state.name,
				dirs: state.dirs,
				frames: state.frames,
				images,
				delay: state.delay,
				loop_flag: Looping::new(state.loop_flag),
				rewind: state.rewind,
				movement: state.movement,
				..IconState::default()
			});
		}
		Ok(Ok(Arc::new(Icon {
			width: icon.width,
			height: icon.height,
			states,
			..Icon::default()
		})))
	}
}

/// A World's appearances cross as its ids plus the looks this channel has not
/// carried yet. An id can be bound to a new look later, which is why `sent`
/// compares the looks themselves, as `world::Looks` does.
#[cfg(any(test, target_arch = "wasm32"))]
mod looks {
	#[cfg(target_arch = "wasm32")]
	use crate::source::FromSource;
	use crate::world::Look;
	use replay_format::FastMap;
	use serde::{Deserialize, Serialize};
	use std::sync::Arc;

	#[derive(Serialize, Deserialize)]
	pub(super) struct Shared {
		ids: Vec<u32>,
		pub(super) new: Vec<(u32, Arc<Look>)>,
	}

	pub(super) fn share(
		appearances: &FastMap<u32, Arc<Look>>,
		sent: &mut FastMap<u32, Arc<Look>>,
	) -> Shared {
		let mut new = Vec::new();
		for (&id, look) in appearances {
			if sent.get(&id).is_some_and(|was| Arc::ptr_eq(was, look)) {
				continue;
			}
			sent.insert(id, look.clone());
			new.push((id, look.clone()));
		}
		Shared {
			ids: appearances.keys().copied().collect(),
			new,
		}
	}

	pub(super) fn unshare(
		shared: Shared,
		table: &mut FastMap<u32, Arc<Look>>,
	) -> FastMap<u32, Arc<Look>> {
		table.extend(shared.new);
		shared
			.ids
			.into_iter()
			.map(|id| (id, table[&id].clone()))
			.collect()
	}

	/// In the replay worker; `sent` is every look this worker has posted.
	#[cfg(target_arch = "wasm32")]
	pub fn encode(message: &FromSource, sent: &mut FastMap<u32, Arc<Look>>) -> Vec<u8> {
		let shared: Vec<Shared> = match message {
			FromSource::Worlds { worlds, .. } => worlds
				.iter()
				.map(|world| share(&world.appearances, sent))
				.collect(),
			_ => Vec::new(),
		};
		postcard::to_allocvec(&(message, shared)).expect("a message encodes")
	}

	/// In the UI; `table` is every look the worker has posted.
	#[cfg(target_arch = "wasm32")]
	pub fn decode(bytes: &[u8], table: &mut FastMap<u32, Arc<Look>>) -> FromSource {
		let (mut message, shared): (FromSource, Vec<Shared>) =
			postcard::from_bytes(bytes).expect("the replay worker posts what the UI reads");
		if let FromSource::Worlds { worlds, .. } = &mut message {
			for (world, shared) in worlds.iter_mut().zip(shared) {
				world.appearances = unshare(shared, table);
			}
		}
		message
	}
}

#[cfg(test)]
mod tests {
	use super::looks::{Shared, share, unshare};
	use crate::world::Look;
	use replay_format::FastMap;
	use std::sync::Arc;

	fn look(icon: u32) -> Arc<Look> {
		Arc::new(Look {
			icon: Some(icon),
			name: "".into(),
			icon_state: "".into(),
			maptext: "".into(),
			maptext_box: [0; 4],
			dir: 2,
			flags: 0,
			layer: 2.0,
			plane: 0,
			overlays: Arc::new([]),
			underlays: Arc::new([]),
			screen_loc: "".into(),
			invisibility: 0,
			rgba: crate::world::WHITE,
			cm: None,
			offset: [0; 4],
			icon_wz: [0; 2],
			transform: None,
			blend_mode: 0,
			glide_size: 0.0,
			render_source: None,
			render_target: None,
			filters: Arc::new([]),
			vis_flags: 0,
		})
	}

	fn over_the_wire(shared: Shared) -> Shared {
		postcard::from_bytes(&postcard::to_allocvec(&shared).unwrap()).unwrap()
	}

	#[test]
	fn a_reused_appearance_id_bound_to_a_new_look_is_sent_again() {
		let (kept, old, rebound) = (look(1), look(2), look(3));
		let first: FastMap<u32, Arc<Look>> = [(1, kept.clone()), (2, old)].into_iter().collect();
		let second: FastMap<u32, Arc<Look>> = [(1, kept), (2, rebound)].into_iter().collect();
		let (mut sent, mut table) = (FastMap::default(), FastMap::default());
		let first_wire = over_the_wire(share(&first, &mut sent));
		let second_wire = over_the_wire(share(&second, &mut sent));
		assert_eq!(second_wire.new.len(), 1, "only the rebound look goes again");
		assert_eq!(unshare(first_wire, &mut table), first);
		assert_eq!(unshare(second_wire, &mut table), second);
	}
}
