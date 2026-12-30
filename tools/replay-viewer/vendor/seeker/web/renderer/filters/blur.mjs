// The blur family as shader passes: gaussian blur (type 1), outline (2), drop_shadow (3), bloom
// (14). The semantics are our CPU renderer's (core/render/fx.mjs: blur, outline, dropShadow,
// bloom, spread), drawn within a tolerance (docs/web/PLAN.md D7): what is drawn, where, with
// which colour, and how far the image's box grows; not the reference rasteriser's rounding.
//
// - Blurs are separable: one kernel per axis (kernel.mjs: the reference client's passes, a blur
//   above 6 split into several, convolved into one), a horizontal pass into a surface, then the
//   vertical one fused with what comes after (the image over its shadow, the glow added).
// - fx.env.quality.blurScale below 1 (phones): blurs of size 2 and up run at half resolution (each
//   half texel a 2x2 block of the frame's, in the lower-left quarter of a frame surface), then the
//   last pass reads them back with linear filtering.
// - Every pass draws only over the content box it can reach, cut to the frame.
// - grown (ctx.grown): [left, bottom, right, top], map pixels the chain grew the image by (>= 0).
import { PASS_HEAD } from '../passes.mjs';
import { blurKernel, halfKernels, outlinePasses, spreadPasses, MAX_TAPS } from './kernel.mjs';

// ---- shaders (generated per variant: the mode and the kernel's weights are constants in them,
// the loops unrolled: software GL runs a dynamic loop over a uniform array many times slower)
// The source read: texels outside u_clip read 0. mode: 0 as they are; 1 the shadow's flat colour
// from the (sampled) alpha (u_col premultiplied: a = A·ca, rgb = A·colour·a); 2 the bloom
// threshold per texel (a texel whose straight colour passes u_thr in some channel, else 0).
// frac: u_shift isn't whole pixels (read with linear filtering).
const src = (mode, frac) => `
uniform sampler2D u_src;
uniform ivec4 u_clip;
uniform vec4 u_col;
uniform vec3 u_thr;
uniform vec2 u_shift;
vec4 raw(ivec2 t) {
  if (t.x < u_clip.x || t.y < u_clip.y || t.x >= u_clip.z || t.y >= u_clip.w) return vec4(0.0);
  return texelFetch(u_src, t, 0);
}
vec4 bright(vec4 c) {
  if (c.a <= 0.0) return vec4(0.0);
  vec3 d = c.rgb / c.a - u_thr;
  return max(max(d.r, d.g), d.b) > 0.0 ? c : vec4(0.0);
}
vec4 pre(ivec2 t) { return ${mode === 2 ? 'bright(raw(t))' : 'raw(t)'}; }
vec4 post(vec4 c) {
  ${mode === 1 ? 'float a = clamp(c.a * u_col.a, 0.0, 1.0); return vec4(clamp(c.a * u_col.rgb, 0.0, 1.0) * a, a);' : 'return c;'}
}
// bilinear (texel space: centres at i + 0.5)
vec4 lin(vec2 p) {
  vec2 f = p - 0.5, i = floor(f), a = f - i;
  ivec2 q = ivec2(i);
  return mix(mix(pre(q), pre(q + ivec2(1, 0)), a.x), mix(pre(q + ivec2(0, 1)), pre(q + ivec2(1, 1)), a.x), a.y);
}
// the source at texel t's centre, moved by u_shift
vec4 at(ivec2 t) { return ${frac ? 'post(lin(vec2(t) + 0.5 - u_shift))' : 'post(pre(t - ivec2(round(u_shift))))'}; }
`;
const num = (v) => { const t = (+v).toPrecision(9); return t.includes('.') || t.includes('e') ? t : `${t}.0`; };
const kkey = (w, lo) => `${lo}:${Array.from(w, (v) => (+v).toPrecision(7)).join(',')}`;

// A kernel's taps in pairs, each one linear sample (as the reference client's kernels are run):
// taps (i, i + 1) -> weight w_i + w_i+1 at i + w_i+1 / (w_i + w_i+1); a centred kernel keeps its
// centre tap alone. -> [[offset, weight]] (offsets in texels from the base texel's centre)
function paired(w, lo) {
  const out = [], n = w.length, centred = lo === -(n - 1) / 2;
  if (centred) out.push([0, w[-lo]]);
  for (let i = centred ? -lo + 1 : 0; i < n; i += 2) {
    const a = w[i], c = i + 1 < n ? w[i + 1] : 0, t = a + c;
    if (!t) continue;
    const o = i + lo + c / t;
    out.push([o, t]);
    if (centred) out.push([-o, t]);
  }
  return out;
}
// Prepare a source for the blur's linear reads: the source read (clip, shift, mode) into a surface
const PREP = (mode, frac) => `${PASS_HEAD}${src(mode, frac)}
void main() { o = at(texelOf(v_map)); }`;
// One axis of a blur with linear reads of u_src (a surface clear outside what was drawn): the
// output texel's centre (mul 2: the half grid's texel h reads the full-resolution block at 2h, its
// two rows across dir averaged by the linear read) moved along dir by each pair's offset.
function convFS(mul, dir, w, lo) {
  const [dx, dy] = dir, half = mul === 2 ? `+ vec2(${dy ? '0.5' : '0.0'}, ${dx ? '0.5' : '0.0'})` : '';
  const lines = paired(w, lo).map(([o, v]) => `  acc += ${num(v)} * texture(u_src, (b + vec2(${num(o * dx)}, ${num(o * dy)})) * is);`).join('\n');
  return `${PASS_HEAD}
uniform sampler2D u_src;
void main() {
  vec2 is = 1.0 / vec2(textureSize(u_src, 0));
  vec2 b = vec2(texelOf(v_map) * ${mul}) + 0.5 ${half};
  vec4 acc = vec4(0.0);
${lines}
  o = acc;
}`;
}

// The last pass: B (u_b: read at the pixel (bmode 0), the vertical axis of the blur over it (1),
// or the half grid read back (2); both with linear reads), then op: 0 B; 1 the image over B (a
// shadow); 2 the inner shadow (u_tint's colour by 1 - B's alpha laid over the image, its alpha
// kept); 3 bloom (B less the image's bright part, times u_tint.a, added to the image); 4 B laid
// over the image, its alpha kept (a negative outline). The image: u_src through u_clip.
function finalFS(bmode, op, w, lo) {
  const B = bmode === 1 ? `vec2 is = 1.0 / vec2(textureSize(u_b, 0)), b = vec2(p) + 0.5;\n  vec4 B = vec4(0.0);\n${paired(w, lo).map(([o, v]) => `  B += ${num(v)} * texture(u_b, (b + vec2(0.0, ${num(o)})) * is);`).join('\n')}`
    : bmode === 2 ? 'vec4 B = texture(u_b, (vec2(p) + 0.5) * 0.5 / vec2(textureSize(u_b, 0)));'
      : 'vec4 B = texelFetch(u_b, p, 0);';
  const OPS = [
    'o = B;',
    'o = img + B * (1.0 - img.a);',
    'float k = clamp(1.0 - B.a, 0.0, 1.0) * u_tint.a;\n  o = k > 0.0 ? vec4(u_tint.rgb * k + img.rgb * (1.0 - k), img.a) : img;',
    'vec4 A = bright(img);\n  B = vec4(max(B.rgb - A.rgb, 0.0), B.a) * u_tint.a;\n  o = vec4(min(img.rgb + B.rgb, 1.0), B.a * (1.0 - img.a) + img.a);',
    'o = B.a > 0.0 ? vec4(B.rgb + img.rgb * (1.0 - B.a), img.a) : img;',
  ];
  return `${PASS_HEAD}${src(0, false)}
uniform sampler2D u_b;
uniform vec4 u_tint;
void main() {
  ivec2 p = texelOf(v_map);
  ${B}
  vec4 img = ${op ? 'raw(p)' : 'vec4(0.0)'};
  ${OPS[op]}
}`;
}

// One outline pass (9 taps: the pixel and 8 at u_d, the diagonals at u_dd): kind 0 outline
// (c + (1 - c.a)·colour·saturate(Σa)), 1 sharp (step(0.75, Σa)), 2 inverse (colour ·
// saturate(9 - Σa)), 3 inverse sharp, 4 spread (the taps' colour summed, scaled to alpha 1).
function lineFS(kind) {
  const OUT = [
    'o = c + (1.0 - c.a) * u_lc * clamp(a, 0.0, 1.0);',
    'o = c + (a - 0.75 >= 0.0 ? (1.0 - c.a) * u_lc : vec4(0.0));',
    'o = clamp(9.0 - a, 0.0, 1.0) * u_lc;',
    'o = 9.0 - a >= 0.75 ? u_lc : vec4(0.0);',
  ];
  const body = kind === 4 ? `vec4 s = c + around(p);
  float a = s.a + 1e-5;
  s *= clamp(a, 0.0, 1.0) / a;
  o = s.a > 0.0 ? clamp(s, 0.0, 1.0) : vec4(0.0);` : `float a = c.a + around(p).a;
  ${OUT[kind]}`;
  return `${PASS_HEAD}
uniform sampler2D u_src;
uniform float u_d;
uniform float u_dd;
uniform vec4 u_lc;
vec2 is;
vec4 tap(vec2 p) { return texture(u_src, p * is); }
// (the 8 taps around p summed, written out: Mali's driver (G51) rejects a local vec2[8] array
// built with its constructor, "no default precision defined for variable 'vec2[8]'", 2026-10-16)
vec4 around(vec2 p) {
  return tap(p + vec2(-u_dd, -u_dd)) + tap(p + vec2(0.0, -u_d)) + tap(p + vec2(u_dd, -u_dd)) + tap(p + vec2(-u_d, 0.0))
    + tap(p + vec2(u_d, 0.0)) + tap(p + vec2(-u_dd, u_dd)) + tap(p + vec2(0.0, u_d)) + tap(p + vec2(u_dd, u_dd));
}
void main() {
  is = 1.0 / vec2(textureSize(u_src, 0));
  vec2 p = vec2(texelOf(v_map)) + 0.5;
  vec4 c = tap(p);
  ${body}
}`;
}

const SRC_U = ['u_src', 'u_clip', 'u_col', 'u_thr', 'u_shift'];
const prepProg = (run, mode, frac) => run.program(`blur-prep|${mode}|${frac ? 1 : 0}`, PREP(mode, frac), SRC_U);
const convProg = (run, mul, dir, w, lo) => run.program(`blur-conv|${mul}|${dir}|${kkey(w, lo)}`, convFS(mul, dir, w, lo), ['u_src']);
const finalProg = (run, bmode, op, w, lo) => run.program(`blur-final|${bmode}|${op}|${bmode === 1 ? kkey(w, lo) : ''}`, finalFS(bmode, op, w, lo), [...SRC_U, 'u_b', 'u_tint']);
const lineProg = (run, kind) => run.program(`blur-line|${kind}`, lineFS(kind), ['u_src', 'u_d', 'u_dd', 'u_lc']);
const isFrac = (s) => !!(s.shift && (s.shift[0] % 1 || s.shift[1] % 1));

// ---- boxes ([x0, y0, x1, y1) map pixels, y up)
const grow = (b, l, d, r, u) => [b[0] - l, b[1] - d, b[2] + r, b[3] + u];
const meet = (a, b) => { const r = [Math.max(a[0], b[0]), Math.max(a[1], b[1]), Math.min(a[2], b[2]), Math.min(a[3], b[3])]; return r[0] < r[2] && r[1] < r[3] ? r : null; };
const join = (a, b) => (!a ? b : !b ? a : [Math.min(a[0], b[0]), Math.min(a[1], b[1]), Math.max(a[2], b[2]), Math.max(a[3], b[3])]);
const whole = (F) => [F.x0, F.y0, F.x0 + F.w, F.y0 + F.h];
const rnd = (b) => [Math.floor(b[0]), Math.floor(b[1]), Math.ceil(b[2]), Math.ceil(b[3])];
// a box as the texels it covers ([x0, y0, x1, y1) of the frame surface)
const texels = (F, b) => [Math.round(b[0] - F.x0), Math.round(b[1] - F.y0), Math.round(b[2] - F.x0), Math.round(b[3] - F.y0)];
// a full-resolution box as the half grid's rectangle (in the map-pixel terms the passes take)
const halfRect = (F, b) => [F.x0 + Math.floor((b[0] - F.x0) / 2), F.y0 + Math.floor((b[1] - F.y0) / 2), F.x0 + Math.ceil((b[2] - F.x0) / 2), F.y0 + Math.ceil((b[3] - F.y0) / 2)];
const ONE = { k: Float64Array.of(1), R: 0, g: 0 };

// the uniforms of a source read: src {tex, clip (texels), mode, col, thr, shift}
function setSrc(gl, pr, unit, s) {
  unit(0, s.tex); gl.uniform1i(pr.u.u_src, 0);
  const c = s.clip;
  gl.uniform4i(pr.u.u_clip, c[0], c[1], c[2], c[3]);
  const k = s.col || [0, 0, 0, 0];
  gl.uniform4f(pr.u.u_col, k[0], k[1], k[2], k[3]);
  const t = s.thr || [0, 0, 0];
  gl.uniform3f(pr.u.u_thr, t[0], t[1], t[2]);
  const sh = s.shift || [0, 0];
  gl.uniform2f(pr.u.u_shift, sh[0], sh[1]);
}

// the quality setting: this blur at half resolution?
const halfRes = (fx, size) => (fx.env?.quality?.blurScale ?? 1) < 1 && Math.abs(size) >= 2;
const kernelOf = (fx, size, what) => {
  const K = size ? blurKernel(size) : null;
  if (!K) return ONE;
  K.half = halfRes(fx, size);
  if (K.cut) fx.note(`filter ${what}: size ${size} cut to ${MAX_TAPS} taps`);
  return K;
};

// ---- the passes
// a linear sampler (the blur's reads: one read takes two taps), per context
const samplers = new WeakMap();
const linear = (gl) => {
  let sm = samplers.get(gl);
  if (!sm) {
    sm = gl.createSampler();
    gl.samplerParameteri(sm, gl.TEXTURE_MIN_FILTER, gl.LINEAR); gl.samplerParameteri(sm, gl.TEXTURE_MAG_FILTER, gl.LINEAR);
    gl.samplerParameteri(sm, gl.TEXTURE_WRAP_S, gl.CLAMP_TO_EDGE); gl.samplerParameteri(sm, gl.TEXTURE_WRAP_T, gl.CLAMP_TO_EDGE);
    samplers.set(gl, sm);
  }
  return sm;
};
// a pass whose texture on `k` is read with the linear sampler (unbound after it)
const withLinear = (gl, k, f) => { gl.bindSampler(k, linear(gl)); f(); gl.bindSampler(k, null); };

// A source read as a surface the linear reads can take: the read itself when it is a plain
// surface whose content lies within the clip, else drawn (moved, recoloured, clipped) into a new
// one over `from` (src.plain: nothing outside its clip). -> {tex, made (a surface to release, or null)}
function prepared(fx, src, from) {
  if (src.plain && !src.mode && !(src.shift && (src.shift[0] || src.shift[1]))) return { tex: src.tex, made: null };
  const t = fx.surface(), gs = t.gs, r = meet(from, whole(fx.frame));
  if (r) fx.pass(t, (gl, run) => {
    const pr = prepProg(run, src.mode || 0, isFrac(src));
    run.run(gs, r, pr, (gl2, p, unit) => setSrc(gl, p, unit, src));
  });
  return { tex: gs.tex, made: t };
}

// A blur of src (a source read, see setSrc; its content within `from`), then the last pass: into a new surface over `out`, with op (and u_tint), the image read
// through `img` (a source read). -> the new surface
function blurAndFinish(fx, src, from, K, out, op, img, tint = [0, 0, 0, 0]) {
  const F = fx.frame, W = whole(F);
  const pre = prepared(fx, src, from);
  const r1 = meet(grow(from, K.R, K.R, K.R, K.R), W);
  const t1 = fx.surface(), g1 = t1.gs, stex = pre.tex;
  let t2 = null;
  if (!K.half) {
    // horizontal: over the content grown by R both ways (the vertical axis reads that far)
    const w = K.k;
    if (r1) fx.pass(t1, (gl, run) => {
      const pr = convProg(run, 1, [1, 0], w, -K.R);
      withLinear(gl, 0, () => run.run(g1, r1, pr, (gl2, p, unit) => { unit(0, stex); gl.uniform1i(p.u.u_src, 0); }));
    });
  } else {
    // horizontal into the half grid (two rows averaged), then vertical within it
    const hk = halfKernels(K);
    t2 = fx.surface();
    const g2 = t2.gs, tex1 = g1.tex;
    if (r1) {
      const hr = halfRect(F, r1);
      fx.pass(t1, (gl, run) => {
        const pr = convProg(run, 2, [1, 0], hk.h.w, hk.h.lo);
        withLinear(gl, 0, () => run.run(g1, hr, pr, (gl2, p, unit) => { unit(0, stex); gl.uniform1i(p.u.u_src, 0); }));
      });
      fx.pass(t2, (gl, run) => {
        const pr = convProg(run, 1, [0, 1], hk.v.w, hk.v.lo);
        withLinear(gl, 0, () => run.run(g2, hr, pr, (gl2, p, unit) => { unit(0, tex1); gl.uniform1i(p.u.u_src, 0); }));
      });
    }
  }
  if (pre.made) fx.release(pre.made);
  const t = fx.surface(), gs = t.gs, btex = (t2 || t1).gs.tex;
  const ro = meet(out, W);
  if (ro) fx.pass(t, (gl, run) => {
    const pr = finalProg(run, K.half ? 2 : 1, op, K.k, -K.R);
    withLinear(gl, 1, () => run.run(gs, ro, pr, (gl2, p, unit) => {
      setSrc(gl, p, unit, img);
      unit(1, btex); gl.uniform1i(p.u.u_b, 1);
      gl.uniform4f(p.u.u_tint, tint[0], tint[1], tint[2], tint[3]);
    }));
  });
  fx.release(t1); if (t2) fx.release(t2);
  t.box = ro;
  return t;
}

// a last pass with B read as it is (no blur): op over the image
function finishOnly(fx, b, out, op, img, tint = [0, 0, 0, 0]) {
  const t = fx.surface(), gs = t.gs, ro = meet(out, whole(fx.frame));
  if (ro) fx.pass(t, (gl, run) => {
    const pr = finalProg(run, 0, op, null, 0);
    run.run(gs, ro, pr, (gl2, q, unit) => {
      setSrc(gl, q, unit, img);
      unit(1, b); gl.uniform1i(q.u.u_b, 1);
      gl.uniform4f(q.u.u_tint, tint[0], tint[1], tint[2], tint[3]);
    });
  });
  t.box = ro;
  return t;
}

// outline-shader passes over src (a source read, content within `from`), each into a new surface:
// -> {s (the last surface), box (its content), g (growth)}
function linePasses(fx, src, from, passes, colour) {
  const W = whole(fx.frame);
  const pre = prepared(fx, src, from);
  let cur = null, box = from, g = 0;
  for (const ps of passes) {
    const t = fx.surface(), gs = t.gs;
    // (an inverse pass writes its whole box; the others only where a tap reaches something)
    box = grow(box, ps.r, ps.r, ps.r, ps.r);
    const rr = meet(ps.inv ? box : grow(box, 1, 1, 1, 1), W);
    const stex = cur ? cur.gs.tex : pre.tex;
    const kind = ps.kind ?? (ps.inv ? (ps.sharp ? 3 : 2) : ps.sharp ? 1 : 0);
    const dd = ps.diag ? Math.fround(ps.size * 0.7071067690849304) : ps.size;
    if (rr) fx.pass(t, (gl, run) => {
      const pr = lineProg(run, kind);
      withLinear(gl, 0, () => run.run(gs, rr, pr, (gl2, p, unit) => {
        unit(0, stex); gl.uniform1i(p.u.u_src, 0);
        gl.uniform1f(p.u.u_d, ps.size); gl.uniform1f(p.u.u_dd, dd);
        gl.uniform4f(p.u.u_lc, colour[0], colour[1], colour[2], colour[3]);
      }));
    });
    if (cur) fx.release(cur); else if (pre.made) fx.release(pre.made);
    cur = t; t.box = rr; g += ps.r;
  }
  return { s: cur, box, g };
}

// a premultiplied colour (0..1) from bytes
const pmColour = (c) => { const a = c[3] / 255; return [c[0] / 255 * a, c[1] / 255 * a, c[2] / 255 * a, a]; };
// the result surface's boxes, as the walk keeps them
function finish(t, s, box) {
  t.bounds = s.whole ? s.bounds : box;
  t.whole = s.whole;
  return t;
}
const addGrown = (ctx, l, d, r, u) => { const g = ctx.grown; if (g) { g[0] += l; g[1] += d; g[2] += r; g[3] += u; } };
// the image's own content: what the surface holds within the image's box
// whether all the surface holds lies within the image's box
const within = (s, box) => { const b = s.box && rnd(s.box), c = rnd(box || s.box); return !b || (b[0] >= c[0] && b[1] >= c[1] && b[2] <= c[2] && b[3] <= c[3]); };
const contentOf = (s, box) => (s.box ? meet(rnd(s.box), rnd(box || s.box)) : null);

// ---- blur (1): grows the box by the blur's reach
function blur(fx, s, p, ctx) {
  const size = p.size ?? 1;
  const K = kernelOf(fx, size, 'blur');
  if (K === ONE) return { s, box: ctx.box };
  const ib = ctx.box || s.box;
  const box = grow(ib, K.g, K.g, K.g, K.g);
  addGrown(ctx, K.g, K.g, K.g, K.g);
  const c = contentOf(s, ib);
  if (!c) return { s, box };
  const src = { tex: s.gs.tex, clip: texels(fx.frame, rnd(ib)), plain: within(s, ib) };
  const t = blurAndFinish(fx, src, c, K, grow(c, K.R, K.R, K.R, K.R), 0, { tex: s.gs.tex, clip: [0, 0, 0, 0] });
  return { s: finish(t, s, box), box };
}

// ---- outline (2): colour under the image by `size` (several passes above 1); grows the box by
// the passes' ceil(size). A negative size: the inverse outline laid over the image, its alpha kept.
function outline(fx, s, p, ctx) {
  const size = p.size ?? 1, flags = p.flags || 0, col = pmColour(p.color || [0, 0, 0, 255]);
  if (!size) return { s, box: ctx.box };
  const passes = outlinePasses(size, flags);
  // (nothing drawn yet and no box given (a maptext whose glyphs aren't in): nothing to outline)
  if (!(ctx.box || s.box)) return { s, box: null };
  const F = fx.frame, ib = ctx.box || s.box, c = contentOf(s, ib), clip = texels(F, rnd(ib));
  if (size > 0) {
    const g = passes.reduce((a, q) => a + q.r, 0), box = grow(ib, g, g, g, g);
    addGrown(ctx, g, g, g, g);
    if (!c) return { s, box };
    const r = linePasses(fx, { tex: s.gs.tex, clip, plain: within(s, ib) }, c, passes, col);
    return { s: finish(r.s, s, box), box };
  }
  if (!s.box) return { s, box: ctx.box };
  const r = linePasses(fx, { tex: s.gs.tex, clip, plain: within(s, ib) }, rnd(ib), passes, col);
  const t = finishOnly(fx, r.s.gs.tex, rnd(ib), 4, { tex: s.gs.tex, clip });
  fx.release(r.s);
  return { s: finish(t, s, ctx.box), box: ctx.box };
}

// ---- drop_shadow (3): the image moved by (x, y) as a flat colour (alpha · colour, premultiplied
// twice over; with an offset, first grown by it: outlined in white, then recoloured), blurred by
// size, the image drawn over it. The box grows by the move (rounded away from zero, on its side)
// and the passes' reach. A negative size: an inner shadow (the colour by 1 - the blurred, moved
// alpha, laid over the image, its alpha kept), no growth.
function dropShadow(fx, s, p, ctx) {
  const size = p.size ?? 0, x = p.x ?? 0, y = p.y ?? 0, off = p.offset ?? 0, colB = p.color || [0, 0, 0, 128];
  const F = fx.frame, ib = ctx.box || s.box, clip = texels(F, rnd(ib)), c = contentOf(s, ib);
  const K = kernelOf(fx, size, 'drop_shadow');
  const lines = off > 0 ? outlinePasses(off, 0) : [];
  const img = { tex: s.gs.tex, clip };
  // the shadow's content: the image's, moved (whole pixels around it)
  let from = c ? rnd([c[0] + x, c[1] + y, c[2] + x, c[3] + y]) : null, tmp = null;
  let src = { tex: s.gs.tex, clip, shift: [x, y], plain: within(s, ib) };
  if (from && lines.length) {
    const r = linePasses(fx, src, from, lines, [1, 1, 1, 1]);
    tmp = r.s; from = r.box; src = { tex: r.s.gs.tex, clip: [0, 0, F.w, F.h], plain: true };
  }
  if (size < 0) {
    if (!s.box) { if (tmp) fx.release(tmp); return { s, box: ctx.box }; }
    const tint = [colB[0] / 255, colB[1] / 255, colB[2] / 255, colB[3] / 255];
    let t;
    if (from) t = blurAndFinish(fx, src, from, K, rnd(ib), 2, img, tint);
    else { const z = fx.surface(); t = finishOnly(fx, z.gs.tex, rnd(ib), 2, img, tint); fx.release(z); }
    if (tmp) fx.release(tmp);
    return { s: finish(t, s, ctx.box), box: ctx.box };
  }
  const ex = x <= 0 ? Math.floor(x) : Math.ceil(x), ey = y <= 0 ? Math.floor(y) : Math.ceil(y);
  const g = lines.reduce((a, q) => a + q.r, 0) + K.g;
  const l = Math.max(0, -ex) + g, d = Math.max(0, -ey) + g, r = Math.max(0, ex) + g, u = Math.max(0, ey) + g;
  const box = grow(ib, l, d, r, u);
  addGrown(ctx, l, d, r, u);
  if (!c) { if (tmp) fx.release(tmp); return { s, box }; }
  src = { ...src, mode: 1, col: pmColour(colB) };
  const t = blurAndFinish(fx, src, from, K, join(c, grow(from, K.R, K.R, K.R, K.R)), 1, img);
  if (tmp) fx.release(tmp);
  return { s: finish(t, s, box), box };
}

// ---- bloom (14): A = the image's pixels whose straight colour passes the threshold in some
// channel; B = A spread by offset, blurred by size; B less A; the image plus B · alpha. The box
// doesn't grow (the glow is cut to it).
function bloom(fx, s, p, ctx) {
  const alpha = p.alpha ?? 0, size = p.size ?? 0, off = p.offset ?? 0, thr = (p.threshold || [0, 0, 0]).map((v) => v / 255);
  if (!alpha || !(size >= 0.001 || off >= 0.001)) return { s, box: ctx.box };
  const F = fx.frame, ib = ctx.box || s.box, clip = texels(F, rnd(ib)), c = contentOf(s, ib);
  if (!c) return { s, box: ctx.box };
  let src = { tex: s.gs.tex, clip, mode: 2, thr }, from = c, tmp = null;
  if (off > 0) {
    const r = linePasses(fx, src, c, spreadPasses(off).map((q) => ({ ...q, diag: true, kind: 4 })), [0, 0, 0, 0]);
    tmp = r.s; from = r.box; src = { tex: r.s.gs.tex, clip: [0, 0, F.w, F.h], plain: true };
  }
  const K = size > 0.001 ? kernelOf(fx, size, 'bloom') : ONE;
  const t = blurAndFinish(fx, src, from, K, rnd(ib), 3, { tex: s.gs.tex, clip, thr }, [0, 0, 0, alpha / 255]);
  if (tmp) fx.release(tmp);
  return { s: finish(t, s, ctx.box), box: ctx.box };
}

export const BLUR_FILTERS = { blur, outline, drop_shadow: dropShadow, bloom };

// (the shader generators, for the shader checks: test/web/shaders.mjs)
export const BLUR_SHADERS = { PREP, convFS, finalFS, lineFS };
