// The effect filters (core/render/fx.mjs and filters.mjs give the semantics, checked against the
// reference client): displace, layer, rays, wave, ripple, motion_blur, radial_blur, angular_blur,
// and the alpha mask's MASK_SWAP. Each is a shader pass from the image's surface into a new one.
//
// Coordinates: the CPU filters work on the image's box cut out as a surface of its own, rows from
// the top. The shaders here keep that frame ("cut" coordinates: u from the box's left, v from its
// top, texel centres at i + 0.5), so the arithmetic reads as the CPU's; a map pixel's centre p is
// (p.x - box x0, box y1 - p.y). The image is read with zero outside its box (the cut). A filter
// that grows the image returns the grown box and adds what it grew to ctx.grown ([left, bottom,
// right, top], map pixels).
import { PASS_HEAD } from '../passes.mjs';
import { alphaMask } from './mask.mjs';

const f32 = Math.fround;

// ---- the shaders' shared part: the source image (u_src, its box u_box) in cut coordinates
const SRC = `${PASS_HEAD}
uniform sampler2D u_src;
uniform vec4 u_box;     // the image's box: x0, y0, x1, y1 (map pixels, y up)
vec2 cutOf(vec2 p) { return vec2(p.x - u_box.x, u_box.w - p.y); }
// the image's texel (i, j) (cut: column from the left, row from the top); 0 outside the box
vec4 srcTexel(ivec2 c) {
  vec2 sz = u_box.zw - u_box.xy;
  if (c.x < 0 || c.y < 0 || float(c.x) >= sz.x || float(c.y) >= sz.y) return vec4(0.0);
  ivec2 t = ivec2(floor(vec2(u_box.x + float(c.x) + 0.5, u_box.w - float(c.y) - 0.5) - u_frame.xy));
  if (t.x < 0 || t.y < 0 || float(t.x) >= u_frame.z || float(t.y) >= u_frame.w) return vec4(0.0);
  return texelFetch(u_src, t, 0);
}
// bilinear, 0 outside the box (the effects' border sampler)
vec4 linB(vec2 uv) {
  vec2 f = uv - 0.5, i0 = floor(f), a = f - i0;
  ivec2 c = ivec2(i0);
  return mix(mix(srcTexel(c), srcTexel(c + ivec2(1, 0)), a.x), mix(srcTexel(c + ivec2(0, 1)), srcTexel(c + ivec2(1, 1)), a.x), a.y);
}
// bilinear, clamped to the box (the clamping sampler)
vec4 linC(vec2 uv) {
  vec2 sz = u_box.zw - u_box.xy;
  vec2 f = clamp(uv, vec2(0.5), max(sz - 0.5, vec2(0.5))) - 0.5, i0 = floor(f), a = f - i0;
  ivec2 c = ivec2(i0), m = max(ivec2(sz) - 1, ivec2(0));
  ivec2 c1 = min(c + 1, m);
  return mix(mix(srcTexel(c), srcTexel(ivec2(c1.x, c.y)), a.x), mix(srcTexel(ivec2(c.x, c1.y)), srcTexel(c1), a.x), a.y);
}
`;
// a second image (a displacement map, a layer, a mask): an icon's frame (rows top-down, straight)
// or a render target's box (rows bottom-up, premultiplied), in its own cut coordinates
const IMG = `
uniform sampler2D u_img;
uniform vec4 u_irect;   // its texels: x, y of its first row in the texture, w, h
uniform int u_idown;    // 1: rows top-down in the texture
vec4 imgTexel(ivec2 c) {
  if (c.x < 0 || c.y < 0 || float(c.x) >= u_irect.z || float(c.y) >= u_irect.w) return vec4(0.0);
  ivec2 t = u_idown == 1 ? ivec2(int(u_irect.x) + c.x, int(u_irect.y) + c.y) : ivec2(int(u_irect.x) + c.x, int(u_irect.y + u_irect.w) - 1 - c.y);
  return texelFetch(u_img, t, 0);
}
vec4 imgLin(vec2 uv) {
  vec2 f = uv - 0.5, i0 = floor(f), a = f - i0;
  ivec2 c = ivec2(i0);
  return mix(mix(imgTexel(c), imgTexel(c + ivec2(1, 0)), a.x), mix(imgTexel(c + ivec2(0, 1)), imgTexel(c + ivec2(1, 1)), a.x), a.y);
}
`;

// ---- helpers
function clip(b, F) {
  const r = [Math.max(b[0], F.x0), Math.max(b[1], F.y0), Math.min(b[2], F.x0 + F.w), Math.min(b[3], F.y0 + F.h)];
  return r[0] < r[2] && r[1] < r[3] ? r : null;
}
const union = (a, b) => (!a ? b : !b ? a : [Math.min(a[0], b[0]), Math.min(a[1], b[1]), Math.max(a[2], b[2]), Math.max(a[3], b[3])]);
// what a filter grew the image by ([left, bottom, right, top]) into ctx.grown
function addGrown(ctx, g) { if (ctx.grown) for (let i = 0; i < 4; i++) ctx.grown[i] += g[i]; }

// one pass of fragment shader fs (starting with SRC) over `out` (the new image box), reading s
// within `box`; setup(gl, pr, unit) sets the rest. -> {s: the new surface, box: out}
function srcPass(fx, s, box, out, key, fs, names, setup) {
  const area = clip(out, fx.frame);
  const t = fx.surface();
  t.whole = s.whole;
  t.bounds = s.whole ? s.bounds : union(s.bounds, area);
  if (!area) return { s: t, box: out };
  const src = s.gs.tex, gs = t.gs, b = [...box];
  fx.pass(t, (gl, run) => {
    const prog = run.program(`fx-${key}`, fs, ['u_src', 'u_box', ...names]);
    run.run(gs, area, prog, (gl2, pr, unit) => {
      unit(0, src); gl.uniform1i(pr.u.u_src, 0);
      gl.uniform4f(pr.u.u_box, b[0], b[1], b[2], b[3]);
      setup(gl, pr, unit);
    });
  });
  t.box = area;
  return { s: t, box: out };
}

// a second image: {tex, rect, down, pm, w, h} | null (noted); empty (w, h 0) when the render
// target drew nothing
function imageOf(fx, p, what) {
  if (p.render_source) {
    const sl = fx.slate(p.render_source);
    if (sl) {
      const F = fx.frame, b = sl.box;
      if (b && sl.s.gs) {
        // (read over the target's whole box, past what was drawn into it: cleared whole, or a
        // reused surface shows what an earlier frame left there)
        sl.s.wide = true;
        const r = [Math.round(b[0] - F.x0), Math.round(b[1] - F.y0), Math.round(b[2] - b[0]), Math.round(b[3] - b[1])];
        return { tex: sl.s.gs.tex, rect: r, down: false, pm: true, w: r[2], h: r[3] };
      }
      return { tex: null, rect: [0, 0, 0, 0], down: false, pm: true, w: 0, h: 0 };
    }
  }
  if (p.icon != null) {
    const ic = fx.icon(p.icon);
    if (ic) return { tex: ic.t.tex, rect: ic.rect, down: true, pm: false, w: ic.w, h: ic.h };
  }
  fx.note(`filter ${what}: its ${what === 'displace' ? 'map' : what === 'alpha' ? 'mask' : 'image'} (${p.render_source ? `render_source "${p.render_source}"` : p.icon != null ? `icon #${p.icon}` : 'none'}) isn't available, not drawn`);
  return null;
}
function bindImage(gl, pr, unit, m) {
  if (m.tex) unit(1, m.tex);
  gl.uniform1i(pr.u.u_img, 1);
  gl.uniform4f(pr.u.u_irect, m.rect[0], m.rect[1], m.tex ? m.rect[2] : 0, m.tex ? m.rect[3] : 0);
  gl.uniform1i(pr.u.u_idown, m.down ? 1 : 0);
}
const IMG_NAMES = ['u_img', 'u_irect', 'u_idown'];

// the blurs' Gaussian kernel: w(i) = exp(-i^2 / 2s^2), taps until the first odd i under 0.001
// or 19, normalised, then paired so one linear sample reads two taps (at most 10)
export function blurKernel(size) {
  const s2 = size * size, k = 0.5 / s2, w0 = 1 / Math.sqrt(s2 * 6.283185307179586);
  const w = [w0];
  let n = 1, sum = w0;
  for (; n < 19; n++) {
    const v = Math.exp(-(n * n) * k) * w0;
    if ((n & 1) && v < 0.001) break;
    w.push(v); sum += 2 * v;
  }
  const W = w.map((v) => v / sum);
  const weight = [f32(W[0])], offset = [0];
  for (let i = 1; i + 1 < n; i += 2) { const t = W[i] + W[i + 1]; weight.push(f32(t)); offset.push(f32(W[i + 1] / t + i)); }
  return { weight, offset };
}
const KERNEL = blurKernel(6);
const pad10 = (a) => { const o = new Float32Array(10); o.set(a.slice(0, 10)); return o; };

// ---- displace: the map centred on the image, moved by x, y; each pixel samples the image at its
// own place pushed by ((map.rg - 1) * 2.00787 + 1) * map.a * size (a premultiplied map: (rg - a)
// * 2.00787 + a); outside the map's box no push. FILTER_OVERLAY: the sample over the image.
const DISPLACE = `${SRC}${IMG}
uniform vec4 u_m;       // the map's top-left in cut coordinates, its size
uniform vec2 u_d;       // size, flags (1 overlay, 2 the map premultiplied)
void main() {
  vec2 uv = cutOf(v_map), q = uv - u_m.xy;
  vec2 d = vec2(0.0);
  int fl = int(u_d.y);
  if (q.x >= 0.0 && q.y >= 0.0 && q.x <= u_m.z && q.y <= u_m.w && u_m.z > 0.0) {
    vec4 m = imgLin(clamp(q, vec2(0.5), u_m.zw - 0.5));
    d = (fl & 2) != 0 ? (m.rg - m.a) * 2.00787 + m.a : ((m.rg - 1.0) * 2.00787 + 1.0) * m.a;
  }
  vec4 c = linB(uv + d * u_d.x);
  if ((fl & 1) != 0) c += srcTexel(ivec2(floor(uv))) * (1.0 - c.a);
  o = c;
}`;
function displace(fx, s, p, ctx) {
  const size = f32(p.size ?? 0);
  const box = ctx.box || s.box;
  if (!(Math.abs(size) >= 0.001) || !box) return { s, box: ctx.box };
  const m = imageOf(fx, p, 'displace');
  if (!m) return null;
  const W = box[2] - box[0], H = box[3] - box[1];
  const mx = (W - m.w) / 2 + (p.x ?? 0), my = (H - m.h) / 2 - (p.y ?? 0);
  const fl = ((p.flags || 0) & 1) | (m.pm ? 2 : 0);
  return srcPass(fx, s, box, box, 'displace', DISPLACE, [...IMG_NAMES, 'u_m', 'u_d'], (gl, pr, unit) => {
    bindImage(gl, pr, unit, m);
    gl.uniform4f(pr.u.u_m, mx, my, m.w, m.h);
    gl.uniform2f(pr.u.u_d, size, fl);
  });
}

// ---- layer: another image (an icon's frame or a render target) centred on the image (the halves
// truncated, the growth so far left out), moved by x, y, with its colour (a tint, or a colour
// matrix), transform (about its own centre) and blend_mode, over the image (FILTER_UNDERLAY: under
// it, the image drawn with the blend mode). It grows the image where it reaches past it (blend
// modes below multiply; multiply and inset overlay are cut at it, and under the image draw nothing).
const LAYER = `${SRC}${IMG}
uniform vec4 u_l;       // the layer's centre in cut coordinates, its size
uniform vec4 u_t;       // the inverse of the transform's 2x2
uniform vec2 u_tc;      // the transform's offset (y up)
uniform vec4 u_tint;
uniform mat4 u_cm;
uniform vec4 u_cadd;
uniform ivec4 u_lf;     // blend mode, under, has a matrix, the layer premultiplied
vec4 blendOver(vec4 s, vec3 raw, vec4 d, int mode) {
  if (s.a <= 0.0) return d;
  if (mode == 2) return vec4(s.rgb + d.rgb, s.a * (1.0 - d.a) + d.a);
  if (mode == 3) return vec4(max(d.rgb - s.rgb, 0.0), d.a);
  if (mode == 4) return vec4(raw * d.rgb + d.rgb * (1.0 - s.a), d.a);
  if (mode == 5) return vec4(s.rgb + d.rgb * (1.0 - s.a), d.a);
  return s + d * (1.0 - s.a);
}
void main() {
  vec2 uv = cutOf(v_map);
  // (y up about the layer's centre, back through the transform)
  vec2 q = vec2(uv.x - u_l.x, u_l.y - uv.y) - u_tc;
  vec2 l = vec2(u_t.x * q.x + u_t.y * q.y, u_t.z * q.x + u_t.w * q.y);
  vec2 lc = vec2(l.x + u_l.z * 0.5, u_l.w * 0.5 - l.y);
  vec4 raw = vec4(0.0);
  // (the quad drawn with a clamping sampler: its edge texels reach its edge)
  if (lc.x >= 0.0 && lc.y >= 0.0 && lc.x <= u_l.z && lc.y <= u_l.w) raw = imgLin(clamp(lc, vec2(0.5), u_l.zw - 0.5));
  raw *= u_tint;
  if (u_lf.z == 1) {
    vec4 st = raw;
    if (u_lf.w == 1 && st.a > 0.0) st.rgb /= st.a;
    st = clamp(u_cm * st + u_cadd, 0.0, 1.0);
    raw = u_lf.w == 1 ? vec4(st.rgb * st.a, st.a) : st;
  }
  vec4 L = u_lf.w == 1 ? raw : vec4(raw.rgb * raw.a, raw.a);
  vec4 I = srcTexel(ivec2(floor(uv)));
  o = u_lf.y == 1 ? blendOver(I, I.rgb, L, u_lf.x) : blendOver(L, raw.rgb, I, u_lf.x);
}`;
// a box through DM's matrix about (w/2, h/2) of its coordinates (y down), as the reference client
// works out a transformed layer's extent (core/render/fx.mjs transformBox)
function transformBox([x1, y1, x2, y2], [a, b, c, d, e, f], w, h) {
  const E = f32(1e-4), hw = f32(w * 0.5), hh = f32(h * 0.5);
  const p0x = f32(x1 - hw), p0y = f32(y1 - hh);
  const X = f32(f32(f32(f32(a * p0x) - f32(b * p0y)) + c) + hw), Y = f32(f32(f32(f32(p0y * e) - f32(p0x * d)) - f) + hh);
  const ax = f32(a * (x2 - x1)), ay = f32(-(x2 - x1) * d), bx = f32(b * (y1 - y2)), by = f32(-(y1 - y2) * e);
  const xs = [X, f32(X + ax)], ys = [Y, f32(Y + ay)];
  const xmin = f32(Math.min(...xs) + Math.min(0, bx)), xmax = f32(Math.max(...xs) + Math.max(0, bx));
  const ymin = f32(Math.min(...ys) + Math.min(0, by)), ymax = f32(Math.max(...ys) + Math.max(0, by));
  const nx1 = Math.floor(f32(xmin + E)), ny1 = Math.floor(f32(ymin + E));
  let nx2 = Math.ceil(f32(xmax - E)), ny2 = Math.ceil(f32(ymax - E));
  if (nx2 <= nx1) nx2 = nx1 + 1;
  if (ny2 <= ny1) ny2 = ny1 + 1;
  if (((x2 - x1) - (nx2 - nx1)) & 1) nx2++;
  if (((y2 - y1) - (ny2 - ny1)) & 1) ny2++;
  return [nx1, ny1, nx2, ny2];
}
function layer(fx, s, p, ctx) {
  const L = imageOf(fx, p, 'layer');
  if (!L) return null;
  const box = ctx.box || s.box;
  if (!box) return { s, box: ctx.box };
  const W = box[2] - box[0], H = box[3] - box[1];
  const [gl0, gb, gr, gt] = ctx.grown || [0, 0, 0, 0];
  const m = p.color;
  let tint = [1, 1, 1, 1], matrix = null;
  if (m && m.length >= 20) {
    const diag = [m[0], m[5], m[10], m[15]], off = [1, 2, 3, 4, 6, 7, 8, 9, 11, 12, 13, 14, 16, 17, 18, 19].some((i) => m[i]);
    if (!off && diag.every((v) => v >= 0 && v <= 1)) tint = diag; else matrix = m;
  }
  // its top-left in cut coordinates (y down)
  const lx = Math.trunc((W - gr + gl0 - L.w) / 2) + Math.trunc(p.x ?? 0), ly = Math.trunc((H - gb + gt - L.h) / 2) - Math.trunc(p.y ?? 0);
  // its box for the growth (the reference client's: x from the top growth, y from the left one)
  let bx1 = lx - gt, by1 = ly - gl0, bx2 = bx1 + L.w, by2 = by1 + L.h;
  if (p.transform) [bx1, by1, bx2, by2] = transformBox([bx1, by1, bx2, by2], p.transform, L.w, L.h);
  const blend = p.blend_mode || 0, under = ((p.flags || 0) & 3) === 2, grows = blend < 4;
  if (!grows && under) return { s, box: ctx.box };
  const left = grows ? Math.min(0, bx1) : 0, top = grows ? Math.min(0, by1) : 0, right = grows ? Math.max(0, bx2 - W) : 0, bottom = grows ? Math.max(0, by2 - H) : 0;
  const out = [box[0] + left, box[1] - bottom, box[2] + right, box[3] - top];
  addGrown(ctx, [-left, bottom, right, -top]);
  // the inverse of the transform's 2x2
  let inv = [1, 0, 0, 1], tc = [0, 0];
  if (p.transform) {
    const [a, b, c, d, e, f] = p.transform, det = a * e - b * d;
    inv = Math.abs(det) < 1e-9 ? [0, 0, 0, 0] : [e / det, -b / det, -d / det, a / det];
    tc = [c, f];
  }
  const cm = matrix ? new Float32Array(matrix.slice(0, 16)) : new Float32Array(16), add = matrix ? matrix.slice(16, 20) : [0, 0, 0, 0];
  return srcPass(fx, s, box, out, 'layer', LAYER, [...IMG_NAMES, 'u_l', 'u_t', 'u_tc', 'u_tint', 'u_cm', 'u_cadd', 'u_lf'], (gl, pr, unit) => {
    bindImage(gl, pr, unit, L);
    gl.uniform4f(pr.u.u_l, lx + L.w / 2, ly + L.h / 2, L.w, L.h);
    gl.uniform4f(pr.u.u_t, inv[0], inv[1], inv[2], inv[3]);
    gl.uniform2f(pr.u.u_tc, tc[0], tc[1]);
    gl.uniform4f(pr.u.u_tint, tint[0], tint[1], tint[2], tint[3]);
    gl.uniformMatrix4fv(pr.u.u_cm, false, cm);
    gl.uniform4f(pr.u.u_cadd, add[0], add[1], add[2], add[3]);
    gl.uniform4i(pr.u.u_lf, blend, under ? 1 : 0, matrix ? 1 : 0, L.pm ? 1 : 0);
  });
}

// ---- rays: from the centre (the image's centre moved by x, y), a gradient noise around it
// (repeating every `period` turns), thresholded and faded out along its length; the colour (the
// matrix's diagonal) times that, over the image (FILTER_OVERLAY) or under it (FILTER_UNDERLAY;
// both: over on a plane, under anything else; neither: the rays alone). Grows to hold rays `size`
// long from the centre.
const RAYS = `${SRC}
uniform vec4 u_c;       // the centre (cut coordinates), size, the threshold
uniform vec4 u_r;       // period, factor, offset (time), flags
uniform vec4 u_col;
const float K0 = 0.3183099, K1 = 0.3678794;
vec2 hash(vec2 p) {
  float X = p.x * K0 + K1, Y = p.y * K1 + K0;
  float q = fract(X * Y * (X + Y));
  return vec2(-1.0 + 2.0 * fract(16.0 * (K0 * q)), -1.0 + 2.0 * fract(16.0 * (K1 * q)));
}
float fmodT(float a, float b) { return a - b * trunc(a / b); }
float noise(vec2 p, vec2 r) {
  vec2 i = vec2(fmodT(floor(p.x), r.x), fmodT(floor(p.y), r.y));
  vec2 j = vec2(fmodT(i.x + 1.0, r.x), fmodT(i.y + 1.0, r.y));
  vec2 f = p - floor(p), u = f * f * (3.0 - 2.0 * f);
  float a = dot(hash(i), f), b = dot(hash(vec2(j.x, i.y)), f - vec2(1.0, 0.0));
  float c = dot(hash(vec2(i.x, j.y)), f - vec2(0.0, 1.0)), d = dot(hash(j), f - vec2(1.0, 1.0));
  return mix(mix(a, b, u.x), mix(c, d, u.x), u.y);
}
void main() {
  vec2 uv = cutOf(v_map), d = uv - u_c.xy;
  float thr = u_c.w;
  float v = noise(vec2(atan(d.y, d.x) * u_r.x * 0.159154937, u_r.z), vec2(u_r.x, 1000.0)) * 1.5 + 0.5;
  v = clamp((v - thr) / (1.0 - thr), 0.0, 1.0);
  float r = ((v - 1.0) * u_r.y + 1.0) * u_c.z;
  v *= clamp(1.0 - length(d) / r, 0.0, 1.0);
  vec4 ray = v * u_col.a > 0.0 ? vec4(u_col.rgb * v, u_col.a * v) : vec4(0.0);
  vec4 I = srcTexel(ivec2(floor(uv)));
  int fl = int(u_r.w);
  o = fl == 1 ? ray + I * (1.0 - ray.a) : fl == 2 ? I + ray * (1.0 - I.a) : ray;
}`;
function rays(fx, s, p, ctx) {
  const size = Math.abs(f32(p.size ?? 16)), thr0 = f32(p.threshold ?? 0.5);
  const box = ctx.box || s.box;
  if (size < 0.01 || thr0 > 1 || !box) return { s, box: ctx.box };
  const thr = Math.max(0, thr0), period = Math.max(1, Math.floor(Math.abs(f32(p.density ?? 20)))), factor = Math.min(1, Math.max(0, f32(p.factor ?? 0)));
  let flags = (p.flags ?? 3) & 3;
  if (flags === 3) flags = ctx.plane ? 1 : 2;
  const W = box[2] - box[0], H = box[3] - box[1], cx = f32(W * 0.5 + f32(p.x ?? 0)), cy = f32(H * 0.5 - f32(p.y ?? 0));
  let gx = 0, gy = 0;
  if (cx >= 0 && cx < W && cy >= 0 && cy <= H) {
    const grow = (a, b) => Math.min(100, Math.max(0, Math.ceil(f32(f32(size - a) - 0.0625)), Math.ceil(f32(f32(size - b) - 0.0625))));
    gx = grow(cx, f32(W - cx)); gy = grow(cy, f32(H - cy));
  }
  const m = p.color, col = m && m.length >= 16 ? [m[0], m[5], m[10], m[15]] : [1, 1, 1, 1];
  const out = [box[0] - gx, box[1] - gy, box[2] + gx, box[3] + gy];
  addGrown(ctx, [gx, gy, gx, gy]);
  return srcPass(fx, s, box, out, 'rays', RAYS, ['u_c', 'u_r', 'u_col'], (gl, pr) => {
    gl.uniform4f(pr.u.u_c, cx, cy, size, thr);
    gl.uniform4f(pr.u.u_r, period, factor, f32(p.offset ?? 0), flags);
    gl.uniform4f(pr.u.u_col, col[0], col[1], col[2], col[3]);
  });
}

// ---- wave: up to 10 in a row in one pass (split where the flags change, WAVE_SIDEWAYS aside).
// Per wave: phase = (q . (x, -y)) / d2 + fract(offset), q the pixel's offset from the image's
// centre scaled by the grown size over the size; push = size / d * (x, -y) (sideways: turned) *
// sin(2 pi phase). Grows by ceil(sum |push|) per axis (at most 32; WAVE_BOUNDED: none, and the
// image read clamped).
const WAVES = `${SRC}
uniform vec4 u_w[10];   // per wave: direction (x, y) / d2, push
uniform float u_off[10];
uniform int u_n;
uniform vec4 u_g;       // the image's size, the grown size's ratio to it
uniform int u_bounded;
void main() {
  vec2 uv = cutOf(v_map);
  vec2 q = (uv - u_g.xy * 0.5) * u_g.zw;
  for (int i = 0; i < 10; i++) {
    if (i >= u_n) break;
    float a = sin((dot(q, u_w[i].xy) + u_off[i]) * 6.28318531);
    uv += u_w[i].zw * a;
  }
  o = u_bounded == 1 ? linC(uv) : linB(uv);
}`;
function wavePass(fx, s, list, box, ctx) {
  const ws = [];
  for (const p of list) {
    const size = f32(p.size ?? 1), x = f32(p.x ?? 0), y = f32(-(p.y ?? 0));
    if (!(Math.abs(size) >= 0.001)) continue;
    const d2 = x * x + y * y;
    if (d2 < 1e-6) continue;
    const k = 1 / d2, q = Math.sqrt(k) * size;
    const push = (p.flags || 0) & 1 ? [-y * q, x * q] : [x * q, y * q];
    ws.push({ dir: [k * x, k * y], push, off: (p.offset ?? 0) % 1, bounded: !!((p.flags || 0) & 2) });
  }
  if (!ws.length) return { s, box };
  const bounded = ws[0].bounded;
  let gx = 0, gy = 0;
  if (!bounded) { gx = Math.min(32, Math.ceil(ws.reduce((a, w) => a + Math.abs(f32(w.push[0])), 0))); gy = Math.min(32, Math.ceil(ws.reduce((a, w) => a + Math.abs(f32(w.push[1])), 0))); }
  const W = box[2] - box[0], H = box[3] - box[1];
  const out = [box[0] - gx, box[1] - gy, box[2] + gx, box[3] + gy];
  addGrown(ctx, [gx, gy, gx, gy]);
  const w4 = new Float32Array(40), off = new Float32Array(10);
  ws.forEach((w, i) => { w4.set([w.dir[0], w.dir[1], w.push[0], w.push[1]], i * 4); off[i] = w.off; });
  return srcPass(fx, s, box, out, 'wave', WAVES, ['u_w', 'u_off', 'u_n', 'u_g', 'u_bounded'], (gl, pr) => {
    gl.uniform4fv(pr.u.u_w, w4); gl.uniform1fv(pr.u.u_off, off); gl.uniform1i(pr.u.u_n, ws.length);
    gl.uniform4f(pr.u.u_g, W, H, (W + 2 * gx) / W, (H + 2 * gy) / H);
    gl.uniform1i(pr.u.u_bounded, bounded ? 1 : 0);
  });
}

// ---- ripple: up to 10 in a row in one pass (split where the flags change); each needs |size|
// and |repeat| over 0.001 and falloff >= 0. Centre (w/2 + x, h/2 - y); r = max(radius / repeat -
// dist / |repeat|, 0); push = sin(2 pi r) * size / (2.5 falloff r^2 + 1) away from the centre.
// Grows by ceil(sum size) (at most 32; WAVE_BOUNDED: none, read clamped).
const RIPPLES = `${SRC}
uniform vec4 u_r[10];   // per ripple: centre, |repeat|, 2.5 falloff
uniform vec2 u_r2[10];  // size, radius / repeat
uniform int u_n;
uniform int u_bounded;
void main() {
  vec2 uv = cutOf(v_map), push = vec2(0.0);
  for (int i = 0; i < 10; i++) {
    if (i >= u_n) break;
    vec2 r = uv - u_r[i].xy;
    float len = length(r), q = max(u_r2[i].y - len / u_r[i].z, 0.0);
    if (len == 0.0) continue;
    push += r * (sin(6.28318531 * q) * u_r2[i].x / (u_r[i].w * q * q + 1.0) / len);
  }
  o = u_bounded == 1 ? linC(uv + push) : linB(uv + push);
}`;
function ripplePass(fx, s, list, box, ctx) {
  const W = box[2] - box[0], H = box[3] - box[1], rs = [];
  for (const p of list) {
    const size = f32(p.size ?? 1), rep = Math.abs(f32(p.repeat ?? 2)), fall = f32(p.falloff ?? 1);
    if (!(Math.abs(size) > 0.001 && rep > 0.001 && fall >= 0)) continue;
    rs.push({ c: [f32(W * 0.5 + f32(p.x ?? 0)), f32(H * 0.5 - f32(p.y ?? 0))], rep, fall: f32(fall * 2.5), size, off: f32(f32(p.radius ?? 0) / f32(p.repeat ?? 2)), bounded: !!((p.flags || 0) & 2) });
  }
  if (!rs.length) return { s, box };
  const bounded = rs[0].bounded;
  const g = bounded ? 0 : Math.min(32, Math.ceil(rs.reduce((a, r) => a + r.size, 0)));
  const out = [box[0] - g, box[1] - g, box[2] + g, box[3] + g];
  addGrown(ctx, [g, g, g, g]);
  const r4 = new Float32Array(40), r2 = new Float32Array(20);
  rs.forEach((r, i) => { r4.set([r.c[0], r.c[1], r.rep, r.fall], i * 4); r2.set([r.size, r.off], i * 2); });
  return srcPass(fx, s, box, out, 'ripple', RIPPLES, ['u_r', 'u_r2', 'u_n', 'u_bounded'], (gl, pr) => {
    gl.uniform4fv(pr.u.u_r, r4); gl.uniform2fv(pr.u.u_r2, r2); gl.uniform1i(pr.u.u_n, rs.length);
    gl.uniform1i(pr.u.u_bounded, bounded ? 1 : 0);
  });
}
// a run of waves or ripples (p.batch), split where the flags change
function batched(kind) {
  const same = kind === 'wave' ? (a, b) => ((a.flags || 0) & ~1) === ((b.flags || 0) & ~1) : (a, b) => (a.flags || 0) === (b.flags || 0);
  const one = kind === 'wave' ? wavePass : ripplePass;
  return (fx, s, p, ctx) => {
    let box = ctx.box || s.box;
    if (!box) return { s, box: ctx.box };
    const list = p.batch || [p];
    let cur = s;
    for (let i = 0; i < list.length;) {
      let j = i + 1;
      while (j < list.length && same(list[j], list[i])) j++;
      const r = one(fx, cur, list.slice(i, j), box, ctx);
      if (r.s !== cur && cur !== s) fx.release(cur);
      cur = r.s; box = r.box;
      i = j;
    }
    return { s: cur, box };
  };
}

// ---- the blurs along a line: motion_blur (one pass of the Gaussian along (x, -y), its sigma the
// vector's length L, grown by the kernel's reach; L over 6 splits as the blur does), radial_blur
// (along the line from the centre, scaled by the distance beyond `offset`; read clamped) and
// angular_blur (the taps as angles about the centre; read clamped)
const LINE = `${SRC}
uniform float u_k[20];  // the kernel: offsets, then weights
uniform int u_n;
uniform int u_kind;     // 0 motion, 1 radial, 2 angular
uniform vec4 u_v;       // motion: the direction (cut coordinates); radial, angular: the centre, offset
uniform float u_cs[10];
uniform float u_sn[10];
void main() {
  vec2 uv = cutOf(v_map);
  vec4 c;
  if (u_kind == 0) {
    c = linB(uv) * u_k[10];
    for (int i = 1; i < 10; i++) {
      if (i >= u_n) break;
      vec2 d = u_v.xy * u_k[i];
      c += (linB(uv - d) + linB(uv + d)) * u_k[10 + i];
    }
  } else {
    vec2 d = uv - u_v.xy;
    float len = max(length(d), 0.0001);
    d *= max(len - u_v.z, 0.0) / len;
    c = linC(uv) * u_k[10];
    vec2 o0 = uv - d, sd = vec2(d.y, -d.x);
    for (int i = 1; i < 10; i++) {
      if (i >= u_n) break;
      if (u_kind == 1) c += (linC(uv - d * u_k[i]) + linC(uv + d * u_k[i])) * u_k[10 + i];
      else { vec2 p = o0 + d * u_cs[i]; c += (linC(p - sd * u_sn[i]) + linC(p + sd * u_sn[i])) * u_k[10 + i]; }
    }
  }
  o = c;
}`;
const LINE_NAMES = ['u_k', 'u_n', 'u_kind', 'u_v', 'u_cs', 'u_sn'];
function linePass(fx, s, box, out, kind, k, v, cs = null, sn = null) {
  const kk = new Float32Array(20);
  kk.set(k.offset.slice(0, 10)); kk.set(k.weight.slice(0, 10), 10);
  return srcPass(fx, s, box, out, 'line', LINE, LINE_NAMES, (gl, pr) => {
    gl.uniform1fv(pr.u.u_k, kk); gl.uniform1i(pr.u.u_n, Math.min(10, k.weight.length)); gl.uniform1i(pr.u.u_kind, kind);
    gl.uniform4f(pr.u.u_v, v[0], v[1], v[2] || 0, 0);
    gl.uniform1fv(pr.u.u_cs, cs || new Float32Array(10)); gl.uniform1fv(pr.u.u_sn, sn || new Float32Array(10));
  });
}
function motionBlur(fx, s, p, ctx) {
  let box = ctx.box || s.box;
  if (!box) return { s, box: ctx.box };
  let x = f32(p.x ?? 0), y = f32(p.y ?? 0);
  let K2 = x * x + y * y;
  if (K2 < 1e-6) return { s, box: ctx.box };
  let cur = s;
  const one = (a, b, L2) => {
    const L = Math.sqrt(L2);
    const k = L <= 6 ? blurKernel(f32(L)) : blurKernel(6);
    if (L > 6) { const st = f32(f32(L) / 7); k.offset = k.offset.map((o) => f32(o * st)); }
    const r = Math.ceil(k.offset[k.offset.length - 1]);
    const out = [box[0] - r, box[1] - r, box[2] + r, box[3] + r];
    addGrown(ctx, [r, r, r, r]);
    const res = linePass(fx, cur, box, out, 0, k, [a / L, -b / L]);
    if (cur !== s) fx.release(cur);
    cur = res.s; box = out;
  };
  // (each round a pass of the whole vector, then either a pass of length 6 and the rest, or a
  // second whole pass and half the vector)
  while (K2 > 36) {
    one(x, y, x * x + y * y);
    if (K2 <= 72) {
      const k = f32(6 / f32(Math.sqrt(K2)));
      one(f32(k * x), f32(k * y), f32(k * x) ** 2 + f32(k * y) ** 2);
      const q = f32(Math.sqrt((K2 - 36) / K2));
      K2 -= 36; x = f32(q * x); y = f32(q * y);
      break;
    }
    one(x, y, x * x + y * y);
    K2 *= 0.25; x = f32(x * 0.5); y = f32(y * 0.5);
  }
  one(x, y, K2);
  return { s: cur, box };
}
function radialBlur(fx, s, p, ctx) {
  const box = ctx.box || s.box, size = Math.abs(f32(p.size ?? 1));
  if (!box || size < 1e-6) return { s, box: ctx.box };
  const st = f32(size / 6), k = { offset: KERNEL.offset.map((o) => f32(o * st)), weight: KERNEL.weight };
  const W = box[2] - box[0], H = box[3] - box[1];
  return linePass(fx, s, box, box, 1, k, [W / 2 + f32(p.x ?? 0), H / 2 - f32(p.y ?? 0), Math.max(0, f32(p.offset ?? 0))]);
}
function angularBlur(fx, s, p, ctx) {
  const box = ctx.box || s.box, size = Math.abs(f32(p.size ?? 0.01));
  if (!box || size < 1e-6) return { s, box: ctx.box };
  const a = f32(size * 0.002908881986513734);
  const cs = pad10(KERNEL.offset.map((o) => Math.cos(a * o))), sn = pad10(KERNEL.offset.map((o) => Math.sin(a * o)));
  const W = box[2] - box[0], H = box[3] - box[1];
  return linePass(fx, s, box, box, 2, KERNEL, [W / 2 + f32(p.x ?? 0), H / 2 - f32(p.y ?? 0), Math.max(0, f32(p.offset ?? 0))], cs, sn);
}

// ---- the alpha mask's MASK_SWAP: the mask is drawn and the image masks it. A new image the
// mask's size on the icon's own box (the image's, less what the filters grew), the mask's texels
// times the image's alpha (bilinear, 0 outside), the image moved by x, y from the centres' offset;
// an icon's straight texels end premultiplied by the result's alpha. The growth is then reset.
const SWAP = `${SRC}${IMG}
uniform vec4 u_s;       // the new image's left and top (map pixels), the image's offset in it
uniform ivec2 u_sf;     // inverse, the mask premultiplied
void main() {
  vec2 mc = vec2(v_map.x - u_s.x, u_s.y - v_map.y);   // in the mask (rows from its top)
  vec2 X = mc - u_s.zw;                                  // in the image (cut)
  vec2 sz = u_box.zw - u_box.xy;
  float k = X.x >= 0.0 && X.y >= 0.0 && X.x <= sz.x && X.y <= sz.y ? linB(X).a : 0.0;
  float w = u_sf.x == 1 ? 1.0 - k : k;
  vec4 m = imgTexel(ivec2(floor(mc))) * w;
  if (m.a <= 0.0) { o = vec4(0.0); return; }
  o = u_sf.y == 1 ? m : vec4(m.rgb * m.a, m.a);
}`;
function alphaFilter(fx, s, p, ctx) {
  if (!((p.flags || 0) & 2)) return alphaMask(fx, s, p, ctx);
  const m = imageOf(fx, p, 'alpha');
  if (!m) return null;
  const box = ctx.box || s.box;
  if (!box) return { s, box: ctx.box };
  const g = ctx.grown || [0, 0, 0, 0];
  const iw = box[2] - box[0], ih = box[3] - box[1], mw = m.w || 1, mh = m.h || 1;
  if (iw <= 0 || ih <= 0) return { s, box: ctx.box };
  // (the icon's own box: the image's less what the filters grew)
  const left = box[0] + g[0], top = box[3] - g[3];
  const offX = f32(f32(f32(mw - iw) * 0.5) - g[0]) + f32(p.x || 0), offY = f32(f32(f32(mh - ih) * 0.5) - g[3]) - f32(p.y || 0);
  const out = [left, top - mh, left + mw, top];
  if (ctx.grown) ctx.grown.fill(0);
  const r = srcPass(fx, s, box, out, 'swap', SWAP, [...IMG_NAMES, 'u_s', 'u_sf'], (gl, pr, unit) => {
    bindImage(gl, pr, unit, m);
    gl.uniform4f(pr.u.u_s, left, top, offX, offY);
    gl.uniform2i(pr.u.u_sf, (p.flags || 0) & 1, m.pm ? 1 : 0);
  });
  r.s.bounds = r.s.box;
  return r;
}

export const EFFECT_FILTERS = {
  displace,
  layer,
  rays,
  wave: batched('wave'),
  ripple: batched('ripple'),
  motion_blur: motionBlur,
  radial_blur: radialBlur,
  angular_blur: angularBlur,
  alpha: alphaFilter,
};

// (the shader sources, for the shader checks: test/web/shaders.mjs)
export const EFFECT_SHADERS = { DISPLACE, LAYER, RAYS, WAVES, RIPPLES, LINE, SWAP };
