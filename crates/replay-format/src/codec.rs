//! v8 records. Each piece holds a tag stream, then every record type's bodies
//! one after another, so zstd sees like next to like. Atoms, Turfs and
//! Appearances are written against what came earlier in their zstd frame, so
//! a `Decoder` starts empty at each frame start (`chunk::ChunkReader` does
//! that). `demowriter/replay_format.md` § v8 is the layout;
//! `history/replay_v8_layout_2026_12_06.md` measured each form.

use crate::{
	AnimationStep, Appearance, Atom, AtomKind, FastMap, Filter, Input, NONE, Record, Ref,
	ReleaseKind, TAG_ANIMATION, TAG_APPEARANCE, TAG_AREA_APPEARANCE, TAG_ATOM, TAG_ATOM_GONE,
	TAG_IMAGE, TAG_IMAGE_GONE, TAG_IMAGES, TAG_IMAGES_EDIT, TAG_RELEASE, TAG_SCREEN, TAG_STRING,
	TAG_TICK, TAG_TICK_END, TAG_TURF, TAG_TURF_AREA, TAG_VIS_CONTENTS, VERSION, atom_kind, invalid,
	put_opt, put_var, put_zig, shrink_big,
};
use std::{io, mem};

/// The first version whose records need a `Decoder`.
pub const FIRST_VERSION: u32 = 8;

/// An Appearance written against the last one in the frame with the same icon
/// and icon_state.
const TAG_APPEARANCE_DELTA: u8 = 31;
/// Every tag fits a bit of the piece's u32 table.
const TAGS: usize = 32;

/// What an Appearance is written against when its frame holds nothing to
/// write it against: each field's most common value on Monkestation round
/// 19792. A field equal to it costs nothing.
fn default_appearance() -> Appearance {
	Appearance {
		name: NONE,
		icon_state: NONE,
		maptext: NONE,
		screen_loc: NONE,
		render_source: NONE,
		render_target: NONE,
		icon: NONE,
		flags: 0x29d0_fc04,
		dir: 2,
		invisibility: 0,
		pixel: [0; 4],
		icon_w: 0,
		icon_z: 0,
		glide_size: 8.0,
		layer: 3.75,
		maptext_x: 0,
		maptext_y: 0,
		maptext_width: 32,
		maptext_height: 32,
		color: 0xFFFF_FFFF,
		blend_mode: 0,
		plane: -4,
		vis_flags: 0,
		transform: None,
		color_matrix: None,
		overlays: Vec::new(),
		underlays: Vec::new(),
		filters: Vec::new(),
	}
}

/// What an obj or mob is written against the first time its frame names it.
fn default_atom(kind: AtomKind, slot: u32) -> Atom {
	Atom {
		kind,
		slot,
		loc_tag: 0,
		loc_data: 0,
		appearance: NONE,
		dir: 2,
		pixel: [0; 4],
		step: [0.0; 2],
		bounds: Some([0, 0, 32, 32]),
		appearance_time: 0.0,
		next: Some(NONE),
	}
}

const IDENTITY: [f32; 20] = [
	1.0, 0.0, 0.0, 0.0, //
	0.0, 1.0, 0.0, 0.0, //
	0.0, 0.0, 1.0, 0.0, //
	0.0, 0.0, 0.0, 1.0, //
	0.0, 0.0, 0.0, 0.0,
];

/// A color matrix goes out as 16-bit floats when every value fits one. It
/// loses precision there, and nothing else in the format does (Lucy's call,
/// 2026-12-06: these are lighting colors).
fn fits_f16(matrix: &[f32; 20]) -> bool {
	matrix
		.iter()
		.all(|value| value.is_finite() && value.abs() <= half::f16::MAX.to_f32())
}

/// What a v8 file gives back for `records`. Only these differ from what went
/// in: a run of Release records comes back sorted, Appearance color matrices
/// as 16-bit floats, and an animation step's `sequence_id` as 0 or 1 and its
/// `slice_delay` as 0 unless it is a slice step (flag 0x8): nothing reads them
/// otherwise.
pub fn normalize(records: &mut [Record]) {
	let mut at = 0;
	while at < records.len() {
		let run = records[at..]
			.iter()
			.take_while(|record| matches!(record, Record::Release { .. }))
			.count();
		records[at..at + run].sort_by_key(|record| match record {
			Record::Release { kind, id } => (*kind as u8, *id),
			_ => unreachable!(),
		});
		at += run.max(1);
	}
	for record in records {
		match record {
			Record::Appearance { body, .. } => {
				if let Some(matrix) = &mut body.color_matrix
					&& fits_f16(matrix)
				{
					matrix
						.iter_mut()
						.for_each(|value| *value = half::f16::from_f32(*value).to_f32());
				}
			}
			Record::Animation { steps, .. } => {
				for step in steps {
					step.sequence_id = step.sequence_id.min(1);
					if step.flags & 0x8 == 0 {
						step.slice_delay = 0.0;
					}
				}
			}
			_ => {}
		}
	}
}

/// What a frame has written so far, as far as later records lean on it. The
/// writer and the reader keep it the same way, record by record.
#[derive(Default)]
struct Context {
	atoms: FastMap<(AtomKind, u32), Atom>,
	last_cell: u32,
	appearances: FastMap<(u32, u32), Appearance>,
	world_time: f32,
}

impl Context {
	fn note(&mut self, record: &Record) {
		match record {
			Record::Tick { world_time, .. } => self.world_time = *world_time,
			Record::Atom(atom) => {
				self.atoms.insert((atom.kind, atom.slot), atom.clone());
			}
			Record::AtomGone { kind, slot } => {
				self.atoms.remove(&(*kind, *slot));
			}
			Record::Turf { cell, .. } => self.last_cell = *cell,
			Record::Appearance { body, .. } => {
				self.appearances
					.insert((body.icon, body.icon_state), (**body).clone());
			}
			_ => {}
		}
	}

	fn note_owned(&mut self, record: Record) {
		match record {
			Record::Tick { world_time, .. } => self.world_time = world_time,
			Record::Atom(atom) => {
				self.atoms.insert((atom.kind, atom.slot), atom);
			}
			Record::AtomGone { kind, slot } => {
				self.atoms.remove(&(kind, slot));
			}
			Record::Turf { cell, .. } => self.last_cell = cell,
			Record::Appearance { body, .. } => {
				self.appearances.insert((body.icon, body.icon_state), *body);
			}
			_ => {}
		}
	}
}

/// Turns records into v8 pieces. One per file being written: it holds the
/// frame's context.
pub struct Encoder {
	context: Context,
	tags: Vec<u8>,
	bodies: [Vec<u8>; TAGS],
	/// Release records not yet written: a run of them goes out as one batch.
	releases: Vec<(ReleaseKind, u32)>,
	release_ids: Vec<u32>,
	scratch: Vec<u8>,
}

impl Default for Encoder {
	fn default() -> Self {
		Self {
			context: Context::default(),
			tags: Vec::new(),
			bodies: std::array::from_fn(|_| Vec::new()),
			releases: Vec::new(),
			release_ids: Vec::new(),
			scratch: Vec::new(),
		}
	}
}

impl Encoder {
	/// The next piece starts a frame. Call it only with nothing held.
	pub fn reset(&mut self) {
		debug_assert!(self.tags.is_empty() && self.releases.is_empty());
		self.context = Context::default();
	}

	/// About how many bytes the piece being built holds.
	pub fn held(&self) -> usize {
		self.tags.len() + self.bodies.iter().map(Vec::len).sum::<usize>() + self.releases.len() * 3
	}

	pub fn push(&mut self, record: &Record) {
		if let Record::Release { kind, id } = record {
			self.releases.push((*kind, *id));
			return;
		}
		self.encode_into_body(record);
		self.context.note(record);
	}

	pub fn push_owned(&mut self, record: Record) {
		if let Record::Release { kind, id } = record {
			self.releases.push((kind, id));
			return;
		}
		self.encode_into_body(&record);
		self.context.note_owned(record);
	}

	fn encode_into_body(&mut self, record: &Record) {
		self.write_releases();
		let mut body = mem::take(&mut self.scratch);
		body.clear();
		let tag = self.encode(record, &mut body);
		self.bodies[tag as usize].extend_from_slice(&body);
		self.scratch = body;
		self.tags.push(tag);
	}

	/// Writes the piece being built into `out` and starts the next one, in the
	/// same frame.
	pub fn take_piece(&mut self, out: &mut Vec<u8>) {
		self.write_releases();
		put_var(out, self.tags.len() as u64);
		out.extend(&self.tags);
		let present = self.tags.iter().fold(0u32, |set, &tag| set | 1 << tag);
		put_var(out, present.into());
		for body in self.present_bodies(present) {
			put_var(out, body.len() as u64);
		}
		for (tag, body) in self.bodies.iter_mut().enumerate() {
			if present & 1 << tag != 0 {
				out.extend(body.iter().copied());
			}
			body.clear();
			shrink_big(body);
		}
		self.tags.clear();
		shrink_big(&mut self.tags);
		shrink_big(&mut self.release_ids);
		shrink_big(&mut self.scratch);
	}

	fn present_bodies(&self, present: u32) -> impl Iterator<Item = &Vec<u8>> {
		(0..TAGS)
			.filter(move |tag| present & 1 << tag != 0)
			.map(|tag| &self.bodies[tag])
	}

	/// A run of releases as one record: per kind, appearances first, a count
	/// and the sorted ids as gaps.
	fn write_releases(&mut self) {
		if self.releases.is_empty() {
			return;
		}
		let out = &mut self.bodies[TAG_RELEASE as usize];
		for kind in [ReleaseKind::Appearance, ReleaseKind::String] {
			self.release_ids.clear();
			self.release_ids.extend(
				self.releases
					.iter()
					.filter(|&&(of, _)| of == kind)
					.map(|&(_, id)| id),
			);
			self.release_ids.sort_unstable();
			put_var(out, self.release_ids.len() as u64);
			let mut last = 0;
			for &id in &self.release_ids {
				put_var(out, u64::from(id - last));
				last = id;
			}
		}
		self.releases.clear();
		self.tags.push(TAG_RELEASE);
	}

	/// Writes `record`'s body and returns its tag.
	fn encode(&self, record: &Record, out: &mut Vec<u8>) -> u8 {
		match record {
			Record::Tick {
				seq,
				unix_ns,
				world_time,
			} => {
				put_var(out, (*seq).into());
				out.extend(unix_ns.to_le_bytes());
				out.extend(world_time.to_le_bytes());
				TAG_TICK
			}
			Record::String { id, bytes } => {
				put_var(out, (*id).into());
				put_var(out, bytes.len() as u64);
				out.extend(bytes);
				TAG_STRING
			}
			Record::Appearance { id, body } => {
				put_var(out, (*id).into());
				let key = (body.icon, body.icon_state);
				match self.context.appearances.get(&key) {
					Some(base) => {
						put_opt(out, body.icon);
						put_opt(out, body.icon_state);
						put_appearance(base, body, out);
						TAG_APPEARANCE_DELTA
					}
					None => {
						put_appearance(&default_appearance(), body, out);
						TAG_APPEARANCE
					}
				}
			}
			Record::Atom(atom) => {
				self.put_atom(atom, out);
				TAG_ATOM
			}
			Record::AtomGone { kind, slot } => {
				out.push(*kind as u8);
				put_var(out, (*slot).into());
				TAG_ATOM_GONE
			}
			Record::Turf { cell, appearance } => {
				put_zig(
					out,
					i64::from(*cell) - i64::from(self.context.last_cell) - 1,
				);
				put_opt(out, *appearance);
				TAG_TURF
			}
			Record::TurfArea { cell, area } => {
				put_var(out, (*cell).into());
				put_opt(out, *area);
				TAG_TURF_AREA
			}
			Record::AreaAppearance { area, appearance } => {
				put_var(out, (*area).into());
				put_opt(out, *appearance);
				TAG_AREA_APPEARANCE
			}
			Record::Animation { target, steps } => {
				put_ref(out, *target);
				put_var(out, steps.len() as u64);
				let mut previous = NONE;
				for step in steps {
					put_step(step, previous, self.context.world_time, out);
					previous = step.to;
				}
				TAG_ANIMATION
			}
			Record::VisContents { holder, members } => {
				put_ref(out, *holder);
				put_refs(out, members);
				TAG_VIS_CONTENTS
			}
			Record::Screen { mob, members } => {
				put_var(out, (*mob).into());
				put_refs(out, members);
				TAG_SCREEN
			}
			Record::Images { mob, images } => {
				put_var(out, (*mob).into());
				put_var(out, images.len() as u64);
				images.iter().for_each(|&id| put_var(out, id.into()));
				TAG_IMAGES
			}
			Record::ImagesEdit {
				mob,
				removed,
				inserted,
			} => {
				put_var(out, (*mob).into());
				put_var(out, removed.len() as u64);
				removed.iter().for_each(|&id| put_var(out, id.into()));
				put_var(out, inserted.len() as u64);
				for &(position, id) in inserted {
					put_var(out, position.into());
					put_var(out, id.into());
				}
				TAG_IMAGES_EDIT
			}
			Record::Image(image) => {
				put_var(out, image.id.into());
				put_opt(out, image.appearance);
				put_ref(out, image.loc);
				put_refs(out, &image.vis);
				TAG_IMAGE
			}
			Record::ImageGone { id } => {
				put_var(out, (*id).into());
				TAG_IMAGE_GONE
			}
			Record::TickEnd { cost_ns } => {
				put_var(out, (*cost_ns).into());
				TAG_TICK_END
			}
			Record::Release { .. } => unreachable!("releases go out in batches"),
			// rare enough that their v7 bodies do
			other => {
				let start = out.len();
				other.encode(out);
				out.remove(start)
			}
		}
	}

	fn put_atom(&self, atom: &Atom, out: &mut Vec<u8>) {
		let fallback;
		let base = match self.context.atoms.get(&(atom.kind, atom.slot)) {
			Some(base) => base,
			None => {
				fallback = default_atom(atom.kind, atom.slot);
				&fallback
			}
		};
		let time_changed = atom.appearance_time.to_bits() != base.appearance_time.to_bits();
		let time_is_now =
			time_changed && atom.appearance_time.to_bits() == self.context.world_time.to_bits();
		let mut mask = 0u16;
		for (bit, differs) in [
			(
				ATOM_LOC,
				(atom.loc_tag, atom.loc_data) != (base.loc_tag, base.loc_data),
			),
			(ATOM_APPEARANCE, atom.appearance != base.appearance),
			(ATOM_DIR, atom.dir != base.dir),
			(ATOM_PIXEL, atom.pixel != base.pixel),
			(ATOM_STEP, !same_floats(&atom.step, &base.step)),
			(
				ATOM_BOUNDS,
				atom.bounds.is_some() && atom.bounds != base.bounds,
			),
			(
				ATOM_NO_BOUNDS,
				atom.bounds.is_none() && base.bounds.is_some(),
			),
			(ATOM_TIME, time_changed && !time_is_now),
			(ATOM_TIME_NOW, time_is_now),
			(ATOM_NEXT, atom.next.is_some() && atom.next != base.next),
			(ATOM_NO_NEXT, atom.next.is_none() && base.next.is_some()),
		] {
			if differs {
				mask |= bit;
			}
		}
		out.push(atom.kind as u8);
		put_var(out, atom.slot.into());
		put_var(out, mask.into());
		if mask & ATOM_LOC != 0 {
			out.push(atom.loc_tag);
			put_var(out, atom.loc_data.into());
		}
		if mask & ATOM_APPEARANCE != 0 {
			put_opt(out, atom.appearance);
		}
		if mask & ATOM_DIR != 0 {
			out.push(atom.dir);
		}
		if mask & ATOM_PIXEL != 0 {
			atom.pixel.iter().for_each(|&v| put_zig(out, v.into()));
		}
		if mask & ATOM_STEP != 0 {
			atom.step.iter().for_each(|v| out.extend(v.to_le_bytes()));
		}
		if let Some(bounds) = atom.bounds
			&& mask & ATOM_BOUNDS != 0
		{
			bounds.iter().for_each(|&v| put_zig(out, v.into()));
		}
		if mask & ATOM_TIME != 0 {
			out.extend(atom.appearance_time.to_le_bytes());
		}
		if let Some(next) = atom.next
			&& mask & ATOM_NEXT != 0
		{
			put_opt(out, next);
		}
	}
}

const ATOM_LOC: u16 = 1 << 0;
const ATOM_APPEARANCE: u16 = 1 << 1;
const ATOM_DIR: u16 = 1 << 2;
const ATOM_PIXEL: u16 = 1 << 3;
const ATOM_STEP: u16 = 1 << 4;
const ATOM_BOUNDS: u16 = 1 << 5;
/// `bounds` is None: only in a file from before v4, repacked.
const ATOM_NO_BOUNDS: u16 = 1 << 6;
const ATOM_TIME: u16 = 1 << 7;
/// `appearance_time` is the tick's own `world_time`, the usual case.
const ATOM_TIME_NOW: u16 = 1 << 8;
const ATOM_NEXT: u16 = 1 << 9;
/// `next` is None: only in a file from before v6, repacked.
const ATOM_NO_NEXT: u16 = 1 << 10;

/// Bit for bit, so a -0.0 or a NaN is never mistaken for its look-alike.
fn same_floats(a: &[f32], b: &[f32]) -> bool {
	a.iter().zip(b).all(|(a, b)| a.to_bits() == b.to_bits())
}

fn same_option_floats<const N: usize>(a: &Option<[f32; N]>, b: &Option<[f32; N]>) -> bool {
	match (a, b) {
		(Some(a), Some(b)) => same_floats(a, b),
		(None, None) => true,
		_ => false,
	}
}

fn same_filters(a: &[Filter], b: &[Filter]) -> bool {
	a.len() == b.len()
		&& a.iter().zip(b).all(|(a, b)| {
			(
				a.kind,
				a.flags,
				a.fields,
				a.color,
				a.icon,
				&a.render_source,
				a.name,
				a.blend_mode,
			) == (
				b.kind,
				b.flags,
				b.fields,
				b.color,
				b.icon,
				&b.render_source,
				b.name,
				b.blend_mode,
			) && same_floats(&a.values, &b.values)
				&& same_option_floats(&a.color_matrix, &b.color_matrix)
				&& same_option_floats(&a.transform, &b.transform)
		})
}

fn put_ref(out: &mut Vec<u8>, thing: Ref) {
	out.push(thing.tag);
	put_var(out, thing.id.into());
}

fn put_refs(out: &mut Vec<u8>, things: &[Ref]) {
	put_var(out, things.len() as u64);
	things.iter().for_each(|&thing| put_ref(out, thing));
}

/// A head byte, then only what the head says is there.
fn put_step(step: &AnimationStep, previous_to: u32, world_time: f32, out: &mut Vec<u8>) {
	let since = step.start - world_time;
	let relative = (world_time + since).to_bits() == step.start.to_bits();
	let head = [
		(step.from == previous_to, STEP_FROM_IS_PREVIOUS),
		(relative, STEP_RELATIVE),
		(step.sequence_id != 0, STEP_SEQUENCE),
		(step.loop_count != 1, STEP_LOOP),
	]
	.into_iter()
	.filter(|&(on, _)| on)
	.fold(0, |head, (_, bit)| head | bit);
	out.push(head);
	if step.from != previous_to {
		put_opt(out, step.from);
	}
	put_opt(out, step.to);
	out.extend(step.time.to_le_bytes());
	if step.loop_count != 1 {
		put_zig(out, step.loop_count.into());
	}
	out.extend(if relative { since } else { step.start }.to_le_bytes());
	put_var(out, step.flags.into());
	if step.flags & 0x8 != 0 {
		out.extend(step.slice_delay.to_le_bytes());
	}
	out.push(step.easing);
}

/// `from` is the step before's `to`, or `NONE` on the first step.
const STEP_FROM_IS_PREVIOUS: u8 = 1 << 0;
/// `start` is written as the time since the tick's `world_time`.
const STEP_RELATIVE: u8 = 1 << 1;
/// `sequence_id` is not 0; v8 keeps only that.
const STEP_SEQUENCE: u8 = 1 << 2;
const STEP_LOOP: u8 = 1 << 3;

/// A mask of the fields that differ from `base`, then those fields.
fn put_appearance(base: &Appearance, body: &Appearance, out: &mut Vec<u8>) {
	let a = body;
	let b = base;
	let differs = [
		a.name != b.name,
		a.icon_state != b.icon_state,
		a.maptext != b.maptext,
		a.screen_loc != b.screen_loc,
		a.render_source != b.render_source,
		a.render_target != b.render_target,
		a.icon != b.icon,
		a.flags != b.flags,
		a.dir != b.dir,
		a.invisibility != b.invisibility,
		a.pixel != b.pixel,
		(a.icon_w, a.icon_z) != (b.icon_w, b.icon_z),
		a.glide_size.to_bits() != b.glide_size.to_bits(),
		a.layer.to_bits() != b.layer.to_bits(),
		(a.maptext_x, a.maptext_y) != (b.maptext_x, b.maptext_y),
		(a.maptext_width, a.maptext_height) != (b.maptext_width, b.maptext_height),
		a.color != b.color,
		a.blend_mode != b.blend_mode,
		a.plane != b.plane,
		a.vis_flags != b.vis_flags,
		!same_option_floats(&a.transform, &b.transform),
		!same_option_floats(&a.color_matrix, &b.color_matrix),
		a.overlays != b.overlays,
		a.underlays != b.underlays,
		!same_filters(&a.filters, &b.filters),
	];
	let mask = differs
		.iter()
		.enumerate()
		.fold(0u32, |mask, (bit, &differs)| {
			mask | u32::from(differs) << bit
		});
	put_var(out, mask.into());
	let on = |bit: u32| mask & 1 << bit != 0;
	for (bit, id) in [
		a.name,
		a.icon_state,
		a.maptext,
		a.screen_loc,
		a.render_source,
		a.render_target,
		a.icon,
	]
	.into_iter()
	.enumerate()
	{
		if on(bit as u32) {
			put_opt(out, id);
		}
	}
	if on(7) {
		put_var(out, a.flags);
	}
	if on(8) {
		out.push(a.dir);
	}
	if on(9) {
		out.push(a.invisibility as u8);
	}
	if on(10) {
		a.pixel.iter().for_each(|&v| put_zig(out, v.into()));
	}
	if on(11) {
		put_zig(out, a.icon_w.into());
		put_zig(out, a.icon_z.into());
	}
	if on(12) {
		out.extend(a.glide_size.to_le_bytes());
	}
	if on(13) {
		out.extend(a.layer.to_le_bytes());
	}
	if on(14) {
		put_zig(out, a.maptext_x.into());
		put_zig(out, a.maptext_y.into());
	}
	if on(15) {
		put_var(out, a.maptext_width.into());
		put_var(out, a.maptext_height.into());
	}
	if on(16) {
		out.extend(a.color.to_le_bytes());
	}
	if on(17) {
		out.push(a.blend_mode);
	}
	if on(18) {
		put_zig(out, a.plane.into());
	}
	if on(19) {
		put_var(out, a.vis_flags.into());
	}
	if on(20) {
		match &a.transform {
			Some(transform) => {
				out.push(1);
				transform.iter().for_each(|v| out.extend(v.to_le_bytes()));
			}
			None => out.push(0),
		}
	}
	if on(21) {
		put_matrix(a.color_matrix.as_ref(), out);
	}
	for (bit, list) in [(22, &a.overlays), (23, &a.underlays)] {
		if on(bit) {
			put_var(out, list.len() as u64);
			list.iter().for_each(|&id| put_opt(out, id));
		}
	}
	if on(24) {
		Filter::encode_list(&a.filters, out);
	}
}

const MATRIX_NONE: u8 = 0;
const MATRIX_F32: u8 = 1;
const MATRIX_F16: u8 = 2;

/// A kind byte, a 3-byte mask of the values that are not the identity's, then
/// those values.
fn put_matrix(matrix: Option<&[f32; 20]>, out: &mut Vec<u8>) {
	let Some(matrix) = matrix else {
		out.push(MATRIX_NONE);
		return;
	};
	let half = fits_f16(matrix);
	out.push(if half { MATRIX_F16 } else { MATRIX_F32 });
	let mask =
		matrix
			.iter()
			.zip(IDENTITY)
			.enumerate()
			.fold(0u32, |mask, (at, (value, identity))| {
				mask | u32::from(value.to_bits() != identity.to_bits()) << at
			});
	out.extend(&mask.to_le_bytes()[..3]);
	for (at, value) in matrix.iter().enumerate() {
		if mask & 1 << at == 0 {
			continue;
		}
		if half {
			out.extend(half::f16::from_f32(*value).to_bits().to_le_bytes());
		} else {
			out.extend(value.to_le_bytes());
		}
	}
}

/// Reads v8 pieces back into records. A new one for each frame.
#[derive(Default)]
pub struct Decoder {
	context: Context,
}

impl Decoder {
	/// Every record in one piece's decompressed bytes.
	pub fn decode_all(&mut self, piece: &[u8]) -> io::Result<Vec<Record>> {
		let mut input = Input(piece);
		let count = input.var()?;
		let tags = input.take(usize::try_from(count).map_err(|_| invalid("record count"))?)?;
		let present = input.var32()?;
		let mut lengths = [0; TAGS];
		for (tag, length) in lengths.iter_mut().enumerate() {
			if present & 1 << tag != 0 {
				*length = usize::try_from(input.var()?).map_err(|_| invalid("body length"))?;
			}
		}
		let mut streams: [Input; TAGS] = std::array::from_fn(|_| Input(&[]));
		for (stream, &length) in streams.iter_mut().zip(&lengths) {
			*stream = Input(input.take(length)?);
		}
		if !input.0.is_empty() {
			return Err(invalid("bytes after a piece's last record"));
		}
		let mut records = Vec::with_capacity(tags.len());
		for &tag in tags {
			if usize::from(tag) >= TAGS || present & 1 << tag == 0 {
				return Err(invalid(format!("record tag {tag} with no bytes")));
			}
			let stream = &mut streams[usize::from(tag)];
			if tag == TAG_RELEASE {
				read_releases(stream, &mut records)?;
				continue;
			}
			let record = self.decode(tag, stream)?;
			self.context.note(&record);
			records.push(record);
		}
		if streams.iter().any(|stream| !stream.0.is_empty()) {
			return Err(invalid("a record type's bytes run past its records"));
		}
		Ok(records)
	}

	fn decode(&self, tag: u8, input: &mut Input) -> io::Result<Record> {
		Ok(match tag {
			TAG_TICK => Record::Tick {
				seq: input.var32()?,
				unix_ns: input.u64()?,
				world_time: input.f32()?,
			},
			TAG_STRING => {
				let id = input.var32()?;
				let len = usize::try_from(input.var()?).map_err(|_| invalid("string length"))?;
				Record::String {
					id,
					bytes: input.take(len)?.to_vec(),
				}
			}
			TAG_APPEARANCE => Record::Appearance {
				id: input.var32()?,
				body: Box::new(read_appearance(default_appearance(), input)?),
			},
			TAG_APPEARANCE_DELTA => {
				let id = input.var32()?;
				let key = (input.opt()?, input.opt()?);
				let base = self
					.context
					.appearances
					.get(&key)
					.ok_or_else(|| invalid("an appearance written against one its frame lacks"))?
					.clone();
				Record::Appearance {
					id,
					body: Box::new(read_appearance(base, input)?),
				}
			}
			TAG_ATOM => Record::Atom(self.read_atom(input)?),
			TAG_ATOM_GONE => Record::AtomGone {
				kind: atom_kind(input.u8()?)?,
				slot: input.var32()?,
			},
			TAG_TURF => Record::Turf {
				cell: next_cell(self.context.last_cell, input.zig()?)?,
				appearance: input.opt()?,
			},
			TAG_TURF_AREA => Record::TurfArea {
				cell: input.var32()?,
				area: input.opt()?,
			},
			TAG_AREA_APPEARANCE => Record::AreaAppearance {
				area: input.var32()?,
				appearance: input.opt()?,
			},
			TAG_ANIMATION => {
				let target = read_ref(input)?;
				let count = input.var()?;
				let mut steps = Vec::with_capacity(count.min(256) as usize);
				let mut previous = NONE;
				for _ in 0..count {
					let step = read_step(previous, self.context.world_time, input)?;
					previous = step.to;
					steps.push(step);
				}
				Record::Animation { target, steps }
			}
			TAG_VIS_CONTENTS => Record::VisContents {
				holder: read_ref(input)?,
				members: read_refs(input)?,
			},
			TAG_SCREEN => Record::Screen {
				mob: input.var32()?,
				members: read_refs(input)?,
			},
			TAG_IMAGES => {
				let mob = input.var32()?;
				let count = input.var()?;
				let mut images = Vec::with_capacity(count.min(4096) as usize);
				for _ in 0..count {
					images.push(input.var32()?);
				}
				Record::Images { mob, images }
			}
			TAG_IMAGES_EDIT => {
				let mob = input.var32()?;
				let count = input.var()?;
				let mut removed = Vec::with_capacity(count.min(4096) as usize);
				for _ in 0..count {
					removed.push(input.var32()?);
				}
				let count = input.var()?;
				let mut inserted = Vec::with_capacity(count.min(4096) as usize);
				for _ in 0..count {
					inserted.push((input.var32()?, input.var32()?));
				}
				Record::ImagesEdit {
					mob,
					removed,
					inserted,
				}
			}
			TAG_IMAGE => Record::Image(crate::Image {
				id: input.var32()?,
				appearance: input.opt()?,
				loc: read_ref(input)?,
				vis: read_refs(input)?,
			}),
			TAG_IMAGE_GONE => Record::ImageGone { id: input.var32()? },
			TAG_TICK_END => Record::TickEnd {
				cost_ns: input.var32()?,
			},
			// the v7 bodies; no v8 Atom goes this way, so VERSION's lack of a
			// change counter never matters
			other => Record::decode_body(other, input, VERSION)?,
		})
	}

	fn read_atom(&self, input: &mut Input) -> io::Result<Atom> {
		let kind = atom_kind(input.u8()?)?;
		let slot = input.var32()?;
		let mask = u16::try_from(input.var()?).map_err(|_| invalid("atom field mask"))?;
		let mut atom = match self.context.atoms.get(&(kind, slot)) {
			Some(base) => base.clone(),
			None => default_atom(kind, slot),
		};
		if mask & ATOM_LOC != 0 {
			atom.loc_tag = input.u8()?;
			atom.loc_data = input.var32()?;
		}
		if mask & ATOM_APPEARANCE != 0 {
			atom.appearance = input.opt()?;
		}
		if mask & ATOM_DIR != 0 {
			atom.dir = input.u8()?;
		}
		if mask & ATOM_PIXEL != 0 {
			atom.pixel = [
				read_i16(input)?,
				read_i16(input)?,
				read_i16(input)?,
				read_i16(input)?,
			];
		}
		if mask & ATOM_STEP != 0 {
			atom.step = [input.f32()?, input.f32()?];
		}
		if mask & ATOM_BOUNDS != 0 {
			atom.bounds = Some([
				read_i16(input)?,
				read_i16(input)?,
				read_i16(input)?,
				read_i16(input)?,
			]);
		}
		if mask & ATOM_NO_BOUNDS != 0 {
			atom.bounds = None;
		}
		if mask & ATOM_TIME != 0 {
			atom.appearance_time = input.f32()?;
		}
		if mask & ATOM_TIME_NOW != 0 {
			atom.appearance_time = self.context.world_time;
		}
		if mask & ATOM_NEXT != 0 {
			atom.next = Some(input.opt()?);
		}
		if mask & ATOM_NO_NEXT != 0 {
			atom.next = None;
		}
		Ok(atom)
	}
}

/// `base` with the fields `put_appearance` wrote over it.
fn read_appearance(mut a: Appearance, input: &mut Input) -> io::Result<Appearance> {
	let mask = input.var32()?;
	if mask >> 25 != 0 {
		return Err(invalid("appearance field mask"));
	}
	let on = |bit: u32| mask & 1 << bit != 0;
	for (bit, id) in [
		&mut a.name,
		&mut a.icon_state,
		&mut a.maptext,
		&mut a.screen_loc,
		&mut a.render_source,
		&mut a.render_target,
		&mut a.icon,
	]
	.into_iter()
	.enumerate()
	{
		if on(bit as u32) {
			*id = input.opt()?;
		}
	}
	if on(7) {
		a.flags = input.var()?;
	}
	if on(8) {
		a.dir = input.u8()?;
	}
	if on(9) {
		a.invisibility = input.u8()? as i8;
	}
	if on(10) {
		a.pixel = [
			read_i16(input)?,
			read_i16(input)?,
			read_i16(input)?,
			read_i16(input)?,
		];
	}
	if on(11) {
		a.icon_w = read_i16(input)?;
		a.icon_z = read_i16(input)?;
	}
	if on(12) {
		a.glide_size = input.f32()?;
	}
	if on(13) {
		a.layer = input.f32()?;
	}
	if on(14) {
		a.maptext_x = read_i16(input)?;
		a.maptext_y = read_i16(input)?;
	}
	if on(15) {
		a.maptext_width = read_u16(input)?;
		a.maptext_height = read_u16(input)?;
	}
	if on(16) {
		a.color = input.u32()?;
	}
	if on(17) {
		a.blend_mode = input.u8()?;
	}
	if on(18) {
		a.plane = read_i16(input)?;
	}
	if on(19) {
		a.vis_flags = read_u16(input)?;
	}
	if on(20) {
		a.transform = input.floats()?;
	}
	if on(21) {
		a.color_matrix = read_matrix(input)?;
	}
	for (bit, list) in [(22, &mut a.overlays), (23, &mut a.underlays)] {
		if on(bit) {
			let count = input.var()?;
			list.clear();
			for _ in 0..count {
				list.push(input.opt()?);
			}
		}
	}
	if on(24) {
		a.filters = Filter::decode_list(input)?;
	}
	Ok(a)
}

fn read_matrix(input: &mut Input) -> io::Result<Option<[f32; 20]>> {
	let kind = input.u8()?;
	match kind {
		MATRIX_NONE => return Ok(None),
		MATRIX_F32 | MATRIX_F16 => {}
		other => return Err(invalid(format!("color matrix kind {other}"))),
	}
	let [low, middle, high] = input.array()?;
	let mask = u32::from_le_bytes([low, middle, high, 0]);
	let mut matrix = IDENTITY;
	for (at, value) in matrix.iter_mut().enumerate() {
		if mask & 1 << at == 0 {
			continue;
		}
		*value = match kind {
			MATRIX_F16 => half::f16::from_bits(input.u16()?).to_f32(),
			_ => input.f32()?,
		};
	}
	Ok(Some(matrix))
}

fn read_u16(input: &mut Input) -> io::Result<u16> {
	u16::try_from(input.var()?).map_err(|_| invalid("past the u16 range"))
}

/// The cell after `last` moved by `step`: turfs mostly come in cell order.
fn next_cell(last: u32, step: i64) -> io::Result<u32> {
	i64::from(last)
		.checked_add(1)
		.and_then(|cell| cell.checked_add(step))
		.and_then(|cell| u32::try_from(cell).ok())
		.ok_or_else(|| invalid("a turf cell past the u32 range"))
}

fn read_i16(input: &mut Input) -> io::Result<i16> {
	i16::try_from(input.zig()?).map_err(|_| invalid("past the i16 range"))
}

fn read_ref(input: &mut Input) -> io::Result<Ref> {
	Ok(Ref {
		tag: input.u8()?,
		id: input.var32()?,
	})
}

fn read_refs(input: &mut Input) -> io::Result<Vec<Ref>> {
	let count = input.var()?;
	let mut refs = Vec::with_capacity(count.min(4096) as usize);
	for _ in 0..count {
		refs.push(read_ref(input)?);
	}
	Ok(refs)
}

fn read_releases(input: &mut Input, records: &mut Vec<Record>) -> io::Result<()> {
	for kind in [ReleaseKind::Appearance, ReleaseKind::String] {
		let count = input.var()?;
		let mut id = 0u32;
		for _ in 0..count {
			id = id
				.checked_add(input.var32()?)
				.ok_or_else(|| invalid("a release id past u32"))?;
			records.push(Record::Release { kind, id });
		}
	}
	Ok(())
}

fn read_step(previous_to: u32, world_time: f32, input: &mut Input) -> io::Result<AnimationStep> {
	let head = input.u8()?;
	let from = if head & STEP_FROM_IS_PREVIOUS != 0 {
		previous_to
	} else {
		input.opt()?
	};
	let to = input.opt()?;
	let time = input.f32()?;
	let loop_count = if head & STEP_LOOP != 0 {
		i32::try_from(input.zig()?).map_err(|_| invalid("loop count past i32"))?
	} else {
		1
	};
	let start = match input.f32()? {
		since if head & STEP_RELATIVE != 0 => world_time + since,
		start => start,
	};
	let flags = input.var32()?;
	let slice_delay = if flags & 0x8 != 0 { input.f32()? } else { 0.0 };
	Ok(AnimationStep {
		from,
		to,
		time,
		loop_count,
		start,
		slice_delay,
		flags,
		sequence_id: u16::from(head & STEP_SEQUENCE != 0),
		easing: input.u8()?,
	})
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::tests::{every_record, sample_appearance};

	/// Each slice as one piece of one frame, read back by one Decoder.
	fn round_trip(pieces: &[&[Record]]) -> Vec<Record> {
		let mut encoder = Encoder::default();
		let mut decoder = Decoder::default();
		let mut back = Vec::new();
		for piece in pieces {
			piece.iter().for_each(|record| encoder.push(record));
			let mut bytes = Vec::new();
			encoder.take_piece(&mut bytes);
			back.extend(decoder.decode_all(&bytes).unwrap());
		}
		back
	}

	/// Bit for bit, which PartialEq on floats is not.
	fn bytes(records: &[Record]) -> Vec<u8> {
		let mut out = Vec::new();
		records.iter().for_each(|record| record.encode(&mut out));
		out
	}

	fn assert_comes_back(records: Vec<Record>) {
		let back = round_trip(&[&records]);
		let mut wanted = records;
		normalize(&mut wanted);
		assert_eq!(bytes(&back), bytes(&wanted), "{back:#?}");
	}

	fn atom(slot: u32) -> Atom {
		Atom {
			kind: AtomKind::Obj,
			slot,
			loc_tag: 1,
			loc_data: 70_000,
			appearance: 7,
			dir: 4,
			pixel: [-3, 0, 0, 12],
			step: [0.5, 0.0],
			bounds: Some([0, 0, 32, 32]),
			appearance_time: 10.0,
			next: Some(9),
		}
	}

	fn tick(world_time: f32) -> Record {
		Record::Tick {
			seq: 3,
			unix_ns: 1_800_000_000_000_000_000,
			world_time,
		}
	}

	#[test]
	fn every_record_comes_back() {
		assert_comes_back(every_record());
	}

	#[test]
	fn a_frame_after_a_reset_reads_without_the_one_before() {
		let first = [
			Record::Appearance {
				id: 1,
				body: Box::new(sample_appearance()),
			},
			Record::Atom(atom(4)),
		];
		let second = [
			Record::Appearance {
				id: 2,
				body: Box::new(Appearance {
					layer: 4.0,
					..sample_appearance()
				}),
			},
			Record::Atom(Atom { dir: 8, ..atom(4) }),
		];
		let piece = |reset: bool| {
			let mut encoder = Encoder::default();
			first.iter().for_each(|record| encoder.push(record));
			encoder.take_piece(&mut Vec::new());
			if reset {
				encoder.reset();
			}
			second.iter().for_each(|record| encoder.push(record));
			let mut bytes = Vec::new();
			encoder.take_piece(&mut bytes);
			bytes
		};
		assert_eq!(Decoder::default().decode_all(&piece(true)).unwrap(), second);
		// without the reset the second piece leans on the first
		assert!(Decoder::default().decode_all(&piece(false)).is_err());
	}

	#[test]
	fn a_reused_slot_starts_from_nothing() {
		assert_comes_back(vec![
			Record::Atom(atom(4)),
			Record::AtomGone {
				kind: AtomKind::Obj,
				slot: 4,
			},
			Record::Atom(Atom {
				bounds: None,
				next: None,
				..atom(4)
			}),
			Record::Atom(atom(4)),
		]);
	}

	#[test]
	fn floats_come_back_bit_for_bit() {
		let nan = f32::from_bits(0x7FC0_1234);
		let negative_zero = Appearance {
			layer: -0.0,
			glide_size: nan,
			transform: Some([1.0, -0.0, 0.0, 0.0, 1.0, nan]),
			..sample_appearance()
		};
		let mut filtered = sample_appearance();
		filtered.filters[0].values[1] = -0.0;
		assert_comes_back(vec![
			tick(25.5),
			Record::Atom(Atom {
				appearance_time: 0.0,
				..atom(4)
			}),
			// only the zero's sign differs from the one before
			Record::Atom(Atom {
				appearance_time: 0.0,
				step: [0.5, -0.0],
				..atom(4)
			}),
			Record::Atom(Atom {
				appearance_time: -0.0,
				step: [-0.0, nan],
				..atom(4)
			}),
			// the tick's own time, written as a bit
			Record::Atom(Atom {
				appearance_time: 25.5,
				..atom(4)
			}),
			Record::Appearance {
				id: 1,
				body: Box::new(sample_appearance()),
			},
			Record::Appearance {
				id: 2,
				body: Box::new(negative_zero),
			},
			Record::Appearance {
				id: 3,
				body: Box::new(filtered),
			},
		]);
	}

	#[test]
	fn color_matrices_lose_only_what_a_16_bit_float_drops() {
		let matrix = |values: &[(usize, f32)]| {
			let mut matrix = IDENTITY;
			values.iter().for_each(|&(at, value)| matrix[at] = value);
			Record::Appearance {
				id: 1,
				body: Box::new(Appearance {
					color_matrix: Some(matrix),
					..sample_appearance()
				}),
			}
		};
		let fits = matrix(&[(0, 0.3), (5, -0.0), (19, 0.1)]);
		let back = round_trip(&[std::slice::from_ref(&fits)]);
		assert_ne!(back[0], fits, "a 16-bit float cannot hold 0.3");
		let mut wanted = vec![fits];
		normalize(&mut wanted);
		assert_eq!(bytes(&back), bytes(&wanted));
		// too big or not finite: the whole matrix stays 32-bit
		for exact in [
			matrix(&[(0, 0.3), (1, 1e6)]),
			matrix(&[(0, 0.3), (2, f32::NAN)]),
		] {
			let back = round_trip(&[std::slice::from_ref(&exact)]);
			assert_eq!(bytes(&back), bytes(&[exact]));
		}
	}

	#[test]
	fn turf_cells_come_back_in_any_order() {
		assert_comes_back(
			[5, 6, 7, 2, u32::MAX, 0, 1]
				.into_iter()
				.map(|cell| Record::Turf {
					cell,
					appearance: if cell == 6 { NONE } else { cell },
				})
				.collect(),
		);
	}

	#[test]
	fn animation_steps_come_back() {
		let step = AnimationStep {
			from: 4,
			to: 5,
			time: 2.0,
			loop_count: 1,
			start: 30.25,
			slice_delay: 0.0,
			flags: 0,
			sequence_id: 7,
			easing: 1,
		};
		assert_comes_back(vec![
			tick(30.0),
			Record::Animation {
				target: Ref::atom(AtomKind::Mob, 3),
				steps: vec![
					step.clone(),
					AnimationStep {
						from: 5,
						loop_count: -1,
						sequence_id: 0,
						..step.clone()
					},
					AnimationStep {
						from: 9,
						to: NONE,
						start: f32::NAN,
						flags: 0x8,
						slice_delay: 1.5,
						..step.clone()
					},
					AnimationStep {
						start: 16_777_217.0,
						flags: 0x4000_0004,
						slice_delay: 3.0,
						..step
					},
				],
			},
			Record::Animation {
				target: Ref { tag: 0x0D, id: 9 },
				steps: Vec::new(),
			},
		]);
	}

	#[test]
	fn a_run_of_releases_comes_back_sorted() {
		let release = |kind, id| Record::Release { kind, id };
		let back = round_trip(&[&[
			release(ReleaseKind::String, 9),
			release(ReleaseKind::Appearance, 70_000),
			release(ReleaseKind::String, 3),
			release(ReleaseKind::Appearance, 2),
			Record::TickEnd { cost_ns: 1 },
			release(ReleaseKind::String, 1),
		]]);
		assert_eq!(back, [
			release(ReleaseKind::Appearance, 2),
			release(ReleaseKind::Appearance, 70_000),
			release(ReleaseKind::String, 3),
			release(ReleaseKind::String, 9),
			Record::TickEnd { cost_ns: 1 },
			release(ReleaseKind::String, 1),
		]);
	}

	/// A piece of one Turf record with this body.
	fn turf_piece(body: &[u8]) -> Vec<u8> {
		let mut piece = Vec::new();
		put_var(&mut piece, 1);
		piece.push(TAG_TURF);
		put_var(&mut piece, 1 << TAG_TURF);
		put_var(&mut piece, body.len() as u64);
		piece.extend(body);
		piece
	}

	#[test]
	fn a_damaged_piece_is_an_error_not_a_panic() {
		let mut huge = Vec::new();
		put_zig(&mut huge, i64::MAX);
		put_opt(&mut huge, 1);
		let mut negative = Vec::new();
		put_zig(&mut negative, -2);
		put_opt(&mut negative, 1);
		let mut delta = Vec::new();
		put_var(&mut delta, 1);
		delta.push(TAG_APPEARANCE_DELTA);
		put_var(&mut delta, 1 << TAG_APPEARANCE_DELTA);
		put_var(&mut delta, 4);
		delta.extend([1, 4, 4, 0]);
		for piece in [turf_piece(&huge), turf_piece(&negative), delta] {
			assert!(Decoder::default().decode_all(&piece).is_err());
		}
		let mut whole = turf_piece(&negative);
		whole.pop();
		assert!(Decoder::default().decode_all(&whole).is_err());
	}
}
