// Heat haze: a client-side shimmer over hot things (fires, burning mobs, lava, an engine's crystal),
// not something the game draws. One pass over a plane's surface (the game's world, before the HUD
// and chat): each pixel near a source samples the plane a little off its place, along a pattern
// of waves that drifts north (heat rises), weighted by the sources' strength and falling off
// smoothly to their radius. Pixels near no source are copied as they are.
//
// draw(list, {..., haze: {plane, sources, t}}) (index.mjs): plane, the plane master it runs on (its
// `plane`); sources, [{x, y, r, k}] (map pixels as the list's entries count them: the centre, the
// radius, the strength 0..1), at most MAX; t, seconds (the pattern's clock).
import { PASS_HEAD } from './passes.mjs';

export const MAX = 48;
// (the largest push, map pixels, where the sources' weights add up to 1)
const AMP = 1.4;

export const HAZE_FS = `${PASS_HEAD}
uniform sampler2D u_src;
uniform int u_n;
uniform vec4 u_s[${MAX}];   // x, y, radius, strength
uniform float u_t;
vec4 tex(ivec2 c) { return texelFetch(u_src, clamp(c, ivec2(0), ivec2(u_frame.zw) - 1), 0); }
vec4 lin(vec2 p) {
  vec2 f = p - u_frame.xy - 0.5, i0 = floor(f), a = f - i0;
  ivec2 c = ivec2(i0);
  return mix(mix(tex(c), tex(c + ivec2(1, 0)), a.x), mix(tex(c + ivec2(0, 1)), tex(c + ivec2(1, 1)), a.x), a.y);
}
void main() {
  vec2 p = v_map;
  float w = 0.0;
  for (int i = 0; i < ${MAX}; i++) {
    if (i >= u_n) break;
    vec4 s = u_s[i];
    vec2 d = (p - s.xy) / s.z;
    float q = dot(d, d);
    if (q < 1.0) { float f = 1.0 - q; w += s.w * f * f; }
  }
  if (w < 0.01) { o = tex(texelOf(p)); return; }
  w = min(w, 1.0);
  // (rows sway sideways more than up and down; the pattern rises)
  float y = p.y - u_t * 9.0;
  vec2 d = vec2(sin(y * 0.45 + sin(p.x * 0.11 + u_t * 1.3) * 2.0) + 0.5 * sin(y * 1.1 - p.x * 0.07),
                0.6 * sin(p.x * 0.37 + y * 0.21 + u_t * 2.1));
  o = lin(p + d *(w * ${AMP.toFixed(2)} / 1.5));
}`;

// the pass on a plane's surface s -> a new surface with the result (or s when there's nothing to do)
export function hazePass(fx, s, haze) {
  const F = fx.frame, src = s.gs?.tex;
  const b = s.bounds || [F.x0, F.y0, F.x0 + F.w, F.y0 + F.h];
  const area = [Math.max(b[0], F.x0), Math.max(b[1], F.y0), Math.min(b[2], F.x0 + F.w), Math.min(b[3], F.y0 + F.h)];
  const n = Math.min(MAX, haze.sources.length);
  if (!src || !n || area[0] >= area[2] || area[1] >= area[3]) return s;
  const u = new Float32Array(MAX * 4);
  for (let i = 0; i < n; i++) { const q = haze.sources[i]; u.set([q.x, q.y, Math.max(1, q.r), q.k], i * 4); }
  const t = fx.surface();
  t.whole = s.whole; t.bounds = s.bounds; t.kept = s.kept;
  s.wide = true;
  const time = (haze.t || 0) % 3600, gs = t.gs;
  // (gs taken now: the walk lets go of the surface before the pass runs)
  fx.pass(t, (gl, run) => {
    const prog = run.program('haze', HAZE_FS, ['u_src', 'u_n', 'u_s', 'u_t']);
    run.run(gs, area, prog, (gl2, pr, unit) => {
      unit(0, src); gl.uniform1i(pr.u.u_src, 0);
      gl.uniform1i(pr.u.u_n, n);
      gl.uniform4fv(pr.u.u_s, u);
      gl.uniform1f(pr.u.u_t, time);
    });
  });
  t.box = area;
  if (!s.kept) fx.release(s);
  return t;
}
