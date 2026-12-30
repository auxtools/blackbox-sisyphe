//! The color filter (type 9). From seeker's `filters/color.mjs`: a color matrix
//! (16 multipliers, then 4 added) in a color space on premultiplied color.

use super::{Applied, Aux, Ctx, Walk, params, whole};
use crate::{filterargs::Color, gpu::passes::Shader};

impl Walk<'_, '_> {
	pub(super) fn color(&mut self, s: usize, p: &Color, ctx: &mut Ctx) -> Option<Applied> {
		let m = p.matrix?;
		// an added alpha gives clear pixels alpha: then the surface's whole
		// extent
		let area = if m[19] > 0.0 {
			Some(self.surfs[s].bounds.unwrap_or(whole(self.env.frame)))
		} else {
			self.surfs[s].area
		};
		let Some(area) = area else {
			return Some(Applied { s, bx: ctx.bx });
		};
		let t = self.surface([0.0; 4]);
		let mut pass = params(area);
		// DM's order: m[i * 4 + j] is input channel i into output j, which
		// is the matrix's columns in turn
		for (column, chunk) in m.as_chunks::<4>().0.iter().enumerate() {
			pass.v[column] = *chunk;
		}
		pass.ints[0] = i32::from(p.space & 3);
		self.queue_pass(t, Shader::Color, s, Aux::None, pass);
		self.surfs[t].area = Some(area);
		self.surfs[t].bounds = self.surfs[s].bounds;
		self.surfs[t].whole = self.surfs[s].whole;
		Some(Applied { s: t, bx: ctx.bx })
	}
}
