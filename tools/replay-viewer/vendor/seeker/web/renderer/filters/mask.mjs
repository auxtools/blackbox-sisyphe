// The alpha mask filter (type 7, core/render/filters.mjs alphaMask): the image multiplied by a
// mask's alpha (a render target's, or an icon's first frame), the mask centred on the image's box
// and moved by x, y; outside the mask's own box its alpha is 0. MASK_INVERSE uses 1 - alpha.
// MASK_SWAP (the mask drawn, the image masking it) isn't drawn here yet.
import { PASS_HEAD } from '../passes.mjs';

const FS = `${PASS_HEAD}
uniform sampler2D u_src;
uniform sampler2D u_mask;
uniform vec4 u_m;       // the mask's bottom-left (map pixels) and its size
uniform vec4 u_mrect;   // its texels: x, y of its first row, w, h
uniform int u_mflags;   // 1: inverse; 2: the mask's rows run top-down (an icon)
void main() {
  vec4 c = texelFetch(u_src, texelOf(v_map), 0);
  vec2 q = floor(v_map - u_m.xy);
  float k = 0.0;
  if (q.x >= 0.0 && q.y >= 0.0 && q.x < u_m.z && q.y < u_m.w) {
    ivec2 t = (u_mflags & 2) != 0 ? ivec2(u_mrect.x + q.x, u_mrect.y + u_mrect.w - 1.0 - q.y) : ivec2(u_mrect.x + q.x, u_mrect.y + q.y);
    k = texelFetch(u_mask, t, 0).a;
  }
  if ((u_mflags & 1) != 0) k = 1.0 - k;
  o = c * k;
}`;

export function alphaMask(fx, s, p, ctx) {
  const flags = p.flags || 0;
  if (flags & 2) { fx.note('filter alpha: MASK_SWAP not drawn yet'); return null; }
  // the mask: {tex, rect (texels), down (rows top-down), w, h}
  let m = null;
  if (p.render_source) {
    const sl = fx.slate(p.render_source);
    if (sl) {
      const F = fx.frame, b = sl.box;
      // (the mask is read over the target's whole box, past what was drawn into it: its surface is
      // cleared whole, or a reused one shows what an earlier frame left there)
      if (b && sl.s.gs) sl.s.wide = true;
      m = b && sl.s.gs ? { tex: sl.s.gs.tex, rect: [Math.round(b[0] - F.x0), Math.round(b[1] - F.y0), Math.round(b[2] - b[0]), Math.round(b[3] - b[1])], down: false }
        : { tex: null, rect: [0, 0, 0, 0], down: false };
    }
  }
  if (!m && p.icon != null) {
    const ic = fx.icon(p.icon);
    if (ic) m = { tex: ic.t.tex, rect: ic.rect, down: true };
  }
  if (!m) { fx.note(`filter alpha: its mask (${p.render_source ? `render_source "${p.render_source}"` : p.icon != null ? `icon #${p.icon}` : 'none'}) isn't available, not drawn`); return null; }
  if (!s.box) return { s, box: ctx.box };
  const box = ctx.box || s.box;
  const mw = m.rect[2], mh = m.rect[3];
  // the mask's bottom-left: its centre on the image's centre, moved by x and y
  const ox = Math.round((box[0] + box[2]) / 2 + (p.x || 0) - mw / 2), oy = Math.round((box[1] + box[3]) / 2 + (p.y || 0) - mh / 2);
  const inv = flags & 1;
  const t = fx.surface(), src = s.gs.tex, gs = t.gs, area = [...s.box];
  fx.pass(t, (gl, run) => {
    const prog = run.program('mask', FS, ['u_src', 'u_mask', 'u_m', 'u_mrect', 'u_mflags']);
    run.run(gs, area, prog, (gl2, pr, unit) => {
      unit(0, src); gl.uniform1i(pr.u.u_src, 0);
      unit(1, m.tex); gl.uniform1i(pr.u.u_mask, 1);
      gl.uniform4f(pr.u.u_m, ox, oy, m.tex ? mw : 0, m.tex ? mh : 0);
      gl.uniform4f(pr.u.u_mrect, m.rect[0], m.rect[1], m.rect[2], m.rect[3]);
      gl.uniform1i(pr.u.u_mflags, (inv ? 1 : 0) | (m.down ? 2 : 0));
    });
  });
  t.box = area; t.bounds = s.bounds; t.whole = s.whole;
  return { s: t, box };
}

// (for the shader checks: test/web/shaders.mjs)
export const MASK_FS = FS;
