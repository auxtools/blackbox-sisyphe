//! Filters as shader passes. From `vendor/seeker/web/renderer/compose.mjs`
//! (`runFilters` and the `fx` helpers it hands each filter) and
//! `filters/index.mjs`; each family of filters is a file here, a port of the
//! seeker file of the same name.
//!
//! A filter takes the surface holding the image so far and returns the surface
//! with the result (a new one, or the same when it drew in place) and the
//! image's new box. It never reads and writes one surface in the same pass: a
//! pass's target is always a surface made after, and released after, the ones
//! it reads. Keep that order when changing a filter.

mod blur;
mod color;
mod effects;
mod kernel;
mod mask;

use super::{Box4, Frame, Op, Walk};
use crate::{
	filterargs::{Args, Image},
	gpu::passes::{AUX_ATLAS, AUX_SURFACE, NO_AUX, PassParams, Shader},
	sheets::{IconSlot, cell_of},
	types::Filter,
};
use std::sync::Arc;

/// What a filter is given with the image.
struct Ctx {
	/// The image's box, map pixels: where the filters so far left it.
	bx: Option<Box4>,
	anchor: Option<Box4>,
	/// How far they grew it: left, bottom, right, top.
	grown: [f32; 4],
	/// A plane master's filters, whose image is the view.
	plane: bool,
}

impl Ctx {
	fn grew(&mut self, by: [f32; 4]) {
		for (grown, by) in self.grown.iter_mut().zip(by) {
			*grown += by;
		}
	}
}

/// A filter's result.
struct Applied {
	s: usize,
	bx: Option<Box4>,
}

/// A pass's second image.
#[derive(Clone, Copy)]
enum Aux {
	None,
	Surface(usize),
	Atlas(u32),
}

/// A mask, a displacement map or a layer, found.
struct Found {
	aux: Aux,
	/// Its texels: x, y, w, h. Zero sized when a render target drew nothing.
	rect: [f32; 4],
	premultiplied: bool,
}

/// A render target a filter reads: its surface and box.
struct FxSlate {
	surf: usize,
	bx: Option<Box4>,
}

pub(super) fn hoistable(list: &[Filter]) -> bool {
	list.iter().all(|f| {
		f.kind == 0
			|| match Args::of(f) {
				Some(Args::Displace(p)) => p.map.render_source.is_none(),
				Some(Args::Alpha(p)) => {
					p.flags & mask::MASK_SWAP == 0 && p.mask.render_source.is_none()
				}
				Some(Args::Color(p)) => p.matrix.is_none_or(|m| m[19] <= 0.0),
				// layer() only grows the box below multiply, and a lane slot
				// has 3px of slack, so only the blends that do not grow fit in
				// place
				Some(Args::Layer(p)) => p.image.render_source.is_none() && p.blend_mode >= 4,
				_ => false,
			}
	})
}

fn params(rect: Box4) -> PassParams {
	PassParams {
		rect,
		..PassParams::default()
	}
}

/// JavaScript's `Math.round`: halves go up.
fn js_round(x: f32) -> f32 {
	(x + 0.5).floor()
}

fn grow(b: Box4, l: f32, d: f32, r: f32, u: f32) -> Box4 {
	[b[0] - l, b[1] - d, b[2] + r, b[3] + u]
}

fn meet(a: Box4, b: Box4) -> Option<Box4> {
	let r = [
		a[0].max(b[0]),
		a[1].max(b[1]),
		a[2].min(b[2]),
		a[3].min(b[3]),
	];
	(r[0] < r[2] && r[1] < r[3]).then_some(r)
}

fn whole(f: Frame) -> Box4 {
	[f.x0, f.y0, f.x0 + f.w as f32, f.y0 + f.h as f32]
}

fn rnd(b: Box4) -> Box4 {
	[b[0].floor(), b[1].floor(), b[2].ceil(), b[3].ceil()]
}

/// A box as the texels it covers: [x0, y0, x1, y1) of a frame surface.
fn texels(f: Frame, b: Box4) -> [i32; 4] {
	[
		js_round(b[0] - f.x0) as i32,
		js_round(b[1] - f.y0) as i32,
		js_round(b[2] - f.x0) as i32,
		js_round(b[3] - f.y0) as i32,
	]
}

impl Walk<'_, '_> {
	/// The filters of `list`, in order, on surface `s`, whose image is in
	/// `bx` (else wherever `s` was drawn). Returns the surface with the result.
	pub(super) fn run_filters(
		&mut self,
		s: usize,
		list: &[Filter],
		bx: Option<Box4>,
		plane: bool,
		anchor: Option<Box4>,
	) -> usize {
		let mut cur = s;
		if !plane {
			self.required = super::union(self.required, bx.or(self.surfs[s].area));
		}
		let mut ctx = Ctx {
			anchor,
			bx: bx.or(self.surfs[s].area),
			grown: [0.0; 4],
			plane,
		};
		let mut at = 0;
		while at < list.len() {
			let f = &list[at];
			at += 1;
			// kind 0 is a record that holds no filter
			if f.kind == 0 {
				continue;
			}
			let Some(first) = Args::of(f) else {
				self.note(format!("filter type {} not drawn", f.kind));
				continue;
			};
			let name = first.name();
			// waves in a row, and ripples in a row, run as one pass: up to 10
			let applied = if matches!(first, Args::Wave(_) | Args::Ripple(_)) {
				let mut batch = Vec::with_capacity(10);
				batch.push(first);
				while at < list.len() && batch.len() < 10 && list[at].kind == f.kind {
					batch.extend(Args::of(&list[at]));
					at += 1;
				}
				self.apply(cur, &batch, &mut ctx)
			} else {
				self.apply(cur, std::slice::from_ref(&first), &mut ctx)
			};
			// render targets the filter read: one use each
			while let Some(used) = self.fx_used.pop() {
				self.done(&used);
			}
			let Some(applied) = applied else {
				self.note(format!("filter {name} not drawn"));
				continue;
			};
			if applied.s != cur {
				self.surfs[applied.s].kept = self.surfs[cur].kept;
				if !self.surfs[cur].kept {
					self.release(cur);
				}
				cur = applied.s;
			}
			if applied.bx.is_some() {
				ctx.bx = applied.bx;
			}
		}
		if !plane {
			self.required = super::union(self.required, ctx.bx);
		}
		cur
	}

	fn apply(&mut self, s: usize, batch: &[Args], ctx: &mut Ctx) -> Option<Applied> {
		match &batch[0] {
			Args::Blur(p) => self.blur(s, p, ctx),
			Args::Outline(p) => self.outline(s, p, ctx),
			Args::DropShadow(p) => self.drop_shadow(s, p, ctx),
			Args::MotionBlur(p) => self.motion_blur(s, p, ctx),
			Args::Wave(_) => self.waves(s, batch, ctx),
			Args::Ripple(_) => self.ripples(s, batch, ctx),
			Args::Alpha(p) => self.alpha(s, p, ctx),
			Args::Displace(p) => self.displace(s, p, ctx),
			Args::Color(p) => self.color(s, p, ctx),
			Args::RadialBlur(p) => self.radial_blur(s, p, ctx),
			Args::AngularBlur(p) => self.angular_blur(s, p, ctx),
			Args::Rays(p) => self.rays(s, p, ctx),
			Args::Layer(p) => self.layer(s, p, ctx),
			Args::Bloom(p) => self.bloom(s, p, ctx),
		}
	}

	/// A copy of a surface (a render target filtered by one of its users).
	pub(super) fn copy_of(&mut self, src: usize) -> usize {
		let s = self.surface([0.0; 4]);
		if self.surfs[src].area.is_some() {
			self.put(s, src, &super::Props::plain(), [0.0, 0.0]);
		}
		self.surfs[s].bounds = self.surfs[src].bounds;
		self.surfs[s].whole = self.surfs[src].whole;
		s
	}

	/// Queues a pass of `shader` into `target`, filtering `src`, over
	/// `p.rect`.
	fn queue_pass(
		&mut self,
		target: usize,
		shader: Shader,
		src: usize,
		aux: Aux,
		mut p: PassParams,
	) {
		let (aux_pool, kind, layer) = match aux {
			Aux::None => (None, NO_AUX, 0),
			Aux::Surface(s) => (self.surfs[s].pool, AUX_SURFACE, 0),
			Aux::Atlas(layer) => (None, AUX_ATLAS, layer as i32),
		};
		p.info[0] = kind;
		p.info[1] = layer;
		let target = self.surfs[target].pool.expect("a pass target is live");
		let src = self.surfs[src].pool.expect("a filtered surface is live");
		debug_assert!(
			target != src && aux_pool != Some(target),
			"a pass would read and write one surface"
		);
		let index = self.passes.len() as u32;
		self.passes.push(p);
		self.ops.push(Op::Pass {
			target,
			shader,
			src,
			aux: aux_pool,
			index,
		});
		self.run = None;
	}

	/// A render target for a filter to read; each is one use, done once the
	/// filter is.
	fn fx_slate(&mut self, name: &Arc<str>) -> Option<FxSlate> {
		let surf = self.slate(name)?;
		self.fx_used.push(name.clone());
		let bx = self.slates[name].as_ref().and_then(|slate| slate.area);
		Some(FxSlate { surf, bx })
	}

	/// An icon's first frame for a filter: its atlas layer and texels.
	fn fx_icon(&mut self, id: u32) -> Option<(u32, [f32; 4])> {
		let sheet = match self.env.icons.get(&id) {
			None => {
				self.waiting += 1;
				return None;
			}
			Some(IconSlot::Failed(_)) => return None,
			Some(IconSlot::Ready(sheet)) => sheet.clone(),
		};
		let state = sheet
			.state_of("")
			.or_else(|| (!sheet.states.is_empty()).then_some(0))?;
		let index = cell_of(&sheet.states[state], 2, None, Some(0));
		if index >= sheet.cells(state).len() {
			return None;
		}
		self.env.atlas.cell(id, &sheet, state, index).ok()
	}

	/// The picture a mask, a displacement map or a layer draws from: a render
	/// target, else an icon. None, with a note, when neither is there.
	fn image_of(&mut self, image: &Image, what: &str) -> Option<Found> {
		if let Some(name) = &image.render_source
			&& let Some(slate) = self.fx_slate(name)
		{
			let f = self.env.frame;
			// read over the target's whole box, past what was drawn into it
			return Some(match slate.bx {
				Some(b) if self.surfs[slate.surf].pool.is_some() => Found {
					aux: Aux::Surface(slate.surf),
					rect: [
						js_round(b[0] - f.x0),
						js_round(b[1] - f.y0),
						js_round(b[2] - b[0]),
						js_round(b[3] - b[1]),
					],
					premultiplied: true,
				},
				_ => Found {
					aux: Aux::None,
					rect: [0.0; 4],
					premultiplied: true,
				},
			});
		}
		if let Some(icon) = image.icon
			&& let Some((layer, rect)) = self.fx_icon(icon)
		{
			return Some(Found {
				aux: Aux::Atlas(layer),
				rect,
				premultiplied: false,
			});
		}
		let noun = match what {
			"displace" => "map",
			"alpha" => "mask",
			_ => "image",
		};
		let source = match (&image.render_source, image.icon) {
			(Some(name), _) => format!("render_source \"{name}\""),
			(None, Some(icon)) => format!("icon #{icon}"),
			(None, None) => "none".to_owned(),
		};
		self.note(format!(
			"filter {what}: its {noun} ({source}) isn't available, not drawn"
		));
		None
	}
}
