// The color filter (type 9, core/render/filters.mjs colorFilter): a colour matrix (16
// multipliers, then 4 added) in a colour space (0 RGB, 1 HSV, 2 HSL, 3 HCY) on premultiplied
// colour: unpremultiplied, converted, the matrix, clamped, converted back, premultiplied. The HCY
// conversion divides by zero for luma exactly 1: the reference client's result is then NaN and
// the pixel is cleared, so here too. // local: HSL keeps black and white (README)
import { PASS_HEAD } from '../passes.mjs';

const FS = `${PASS_HEAD}
uniform sampler2D u_src;
uniform mat4 u_m;
uniform vec4 u_add;
uniform int u_space;
const vec3 GRAY = vec3(0.299, 0.587, 0.114);
vec3 hcv(vec3 c) {
  vec4 p = c.g - c.b >= 0.0 ? vec4(c.g, c.b, -1.0 / 3.0, 0.0) : vec4(c.b, c.g, 2.0 / 3.0, -1.0);
  vec4 q = c.r - p.x >= 0.0 ? vec4(c.r, p.y, p.w, p.x) : vec4(p.x, p.y, p.z, c.r);
  float d = q.x - min(q.y, q.w);
  return vec3(abs((q.w - q.y) / (d * 6.0 + 1e-10) + q.z), d, q.x);
}
vec3 hue(float h) { return clamp(abs(fract(h + vec3(1.0, 2.0 / 3.0, 1.0 / 3.0)) * 6.0 - 3.0) - 1.0, 0.0, 1.0); }
void main() {
  vec4 c = texelFetch(u_src, texelOf(v_map), 0);
  if (c.a > 0.0) c.rgb /= c.a;
  bool nan = false;
  if (u_space == 1) { vec3 h = hcv(c.rgb); c.rgb = vec3(h.x, h.y / (h.z + 1e-10), h.z); }
  else if (u_space == 2) {
    vec3 h = hcv(c.rgb); float l = h.z - h.y * 0.5, den = max(1.0 - abs(l * 2.0 - 1.0), 1e-10); // local: black and white kept, as DreamSeeker on a graphics card does
    c.rgb = vec3(h.x, h.y / den, l); // local: (was cleared, as under Wine)
  } else if (u_space == 3) {
    float Y = dot(c.rgb, GRAY); vec3 h = hcv(c.rgb); float Z = dot(hue(h.x), GRAY);
    if (Y - Z >= 0.0) { if (1.0 - Y == 0.0) nan = true; else c.rgb = vec3(h.x, (1.0 - Z) / (1.0 - Y) * h.y, Y); }
    else c.rgb = vec3(h.x, Z / (Y + 1e-10) * h.y, Y);
  }
  if (nan) { o = vec4(0.0); return; }
  vec4 n = clamp(u_m * c + u_add, 0.0, 1.0);
  if (u_space == 1) n.rgb = n.z * (1.0 + n.y * (hue(n.x) - 1.0));
  else if (u_space == 2) n.rgb = (hue(n.x) - 0.5) * (n.y * (1.0 - abs(n.z * 2.0 - 1.0))) + n.z;
  else if (u_space == 3) {
    vec3 k = hue(n.x); float Z = dot(k, GRAY), y = n.z, ch = n.y;
    float m = y - Z >= 0.0 ? (Z - 1.0 >= 0.0 ? ch : ch * (1.0 - y) / (1.0 - Z)) : ch * y / Z;
    n.rgb = (k - Z) * m + y;
  }
  if (n.a <= 0.0) { o = vec4(0.0); return; }
  o = vec4(clamp(n.rgb, 0.0, 1.0) * n.a, n.a);
}`;

export function colorFilter(fx, s, p, ctx) {
  const m = p.color;
  if (!m) return null;
  // (an added alpha gives clear pixels alpha: then the surface's whole extent)
  const area = m[19] > 0 ? s.bounds || [fx.frame.x0, fx.frame.y0, fx.frame.x0 + fx.frame.w, fx.frame.y0 + fx.frame.h] : s.box;
  if (!area) return { s, box: ctx.box };
  const t = fx.surface(), src = s.gs.tex, gs = t.gs, a = [...area];
  // (DM's order: m[i * 4 + j] is input channel i into output j: column-major, as GLSL's mat4 is)
  const mat = new Float32Array(m.slice(0, 16)), add = m.slice(16, 20), space = (p.space || 0) & 3;
  fx.pass(t, (gl, run) => {
    const prog = run.program('color', FS, ['u_src', 'u_m', 'u_add', 'u_space']);
    run.run(gs, a, prog, (gl2, pr, unit) => {
      unit(0, src); gl.uniform1i(pr.u.u_src, 0);
      gl.uniformMatrix4fv(pr.u.u_m, false, mat);
      gl.uniform4f(pr.u.u_add, add[0], add[1], add[2], add[3]);
      gl.uniform1i(pr.u.u_space, space);
    });
  });
  t.box = a; t.bounds = s.bounds; t.whole = s.whole;
  return { s: t, box: ctx.box };
}

// (for the shader checks: test/web/shaders.mjs)
export const COLOR_FS = FS;
