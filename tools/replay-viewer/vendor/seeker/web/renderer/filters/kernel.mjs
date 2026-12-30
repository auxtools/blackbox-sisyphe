// The blur family's plans (pure: no GL), from our CPU renderer's semantics (core/render/fx.mjs:
// blurKernel, blur, outline, spread): the Gaussian kernels as one discrete kernel per axis, the
// outline and spread filters' pass sizes, and how far each grows the image.
const f32 = Math.fround;

// The reference client's Gaussian for one pass of `size` (<= 6): w(i) = exp(-i²/2s²)/sqrt(2πs²),
// taps until the first odd i under 0.001 or 19, normalised over the whole kernel, then paired so
// one linear sample reads two taps: {weight, offset} (offset 0 first; at most 10)
export function pairedKernel(size) {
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

// The passes one blur of `size` runs (sizes above 6 split first: up to sqrt(72) a pass of
// sqrt(s²-36), then 6; above, a pass of min(s, 100), then half of it; a pass wider than 6 takes
// the size-6 kernel with its offsets stretched by s/7): [{weight, offset, r}] (r: how far the
// pass grows the image on every side)
export function blurPasses(size) {
  const out = [];
  if (!(Math.abs(size) >= 0.001)) return out;
  const one = (sz, nested) => {
    sz = f32(sz);
    if (!nested) while (sz > 6) {
      let p;
      if (sz <= 8.485281374220001) { p = f32(Math.sqrt(f32(sz * sz) - 36)); sz = 6; } else { p = Math.min(sz, 100); sz = f32(p * 0.5); }
      one(p, true);
    }
    const k = sz <= 6 ? pairedKernel(sz) : pairedKernel(6);
    if (sz > 6) { const st = f32(sz / 7); k.offset = k.offset.map((o) => f32(o * st)); }
    k.r = Math.min(100, Math.ceil(k.offset[k.offset.length - 1]));
    out.push(k);
  };
  one(size, false);
  return out;
}

// A paired kernel as discrete taps (a linear sample at i + f gives (1 - f) to tap i, f to i + 1):
// Float64Array over offsets -R..R (index i + R)
function discrete({ weight, offset }) {
  const R = Math.ceil(offset[offset.length - 1]) + 1, k = new Float64Array(2 * R + 1);
  k[R] += weight[0];
  for (let j = 1; j < weight.length; j++) {
    const o = offset[j], i = Math.floor(o), f = o - i;
    for (const s of [1, -1]) {
      // (at +o: taps i, i + 1; at -o: -i, -(i + 1))
      k[R + s * i] += weight[j] * (1 - f);
      if (f) k[R + s * (i + 1)] += weight[j] * f;
    }
  }
  return k;
}
function convolve(a, b) {
  const out = new Float64Array(a.length + b.length - 1);
  for (let i = 0; i < a.length; i++) if (a[i]) for (let j = 0; j < b.length; j++) out[i + j] += a[i] * b[j];
  return out;
}

export const MAX_TAPS = 128;

// One blur as a single discrete kernel per axis (the passes convolved: blurs commute):
// {k: weights over -R..R, R, g (how far the reference client grows the image: the passes' r
// summed), cut (the kernel was cut to MAX_TAPS)} or null (no blur)
export function blurKernel(size) {
  const ps = blurPasses(Math.abs(size));
  if (!ps.length) return null;
  let k = null, g = 0;
  for (const p of ps) { const d = discrete(p); k = k ? convolve(k, d) : d; g += p.r; }
  // (trim the zero tails, keep it centred)
  let R = (k.length - 1) / 2;
  while (R > 0 && Math.abs(k[0]) < 1e-7 && Math.abs(k[k.length - 1]) < 1e-7) { k = k.subarray(1, k.length - 1); R--; }
  let cut = false;
  if (2 * R + 1 > MAX_TAPS - 2) {
    const nr = (MAX_TAPS - 2) / 2 - 1;
    k = k.slice(R - nr, R + nr + 1); R = nr; cut = true;
    const s = k.reduce((a, b) => a + b, 0);
    for (let i = 0; i < k.length; i++) k[i] /= s;
  }
  return { k: Float64Array.from(k), R, g, cut };
}

// The same blur at half resolution (each half texel a 2x2 block of the frame's):
// - along x, from full-resolution texels into the half grid: taps at texels 2h + j (j = lo..),
//   the kernel at the half-texel offsets from the block's centre (two rows averaged);
// - along y, in the half grid: every other tap.
// -> {h: {w, lo}, v: {w, lo}}
export function halfKernels({ k, R }) {
  const hw = new Float64Array(2 * R + 2);
  for (let j = -R; j <= R + 1; j++) hw[j + R] = ((j - 1 >= -R ? k[j - 1 + R] : 0) + (j <= R ? k[j + R] : 0)) / 2;
  const M = Math.floor(R / 2), vw = new Float64Array(2 * M + 1);
  let s = 0;
  for (let m = -M; m <= M; m++) { vw[m + M] = k[2 * m + R]; s += vw[m + M]; }
  for (let i = 0; i < vw.length; i++) vw[i] /= s || 1;
  return { h: { w: hw, lo: -R }, v: { w: vw, lo: -M } };
}

// The outline filter's passes for `size` and flags (1 OUTLINE_SHARP, 2 OUTLINE_SQUARE):
// [{size, sharp, diag (diagonal taps at size·0.7071), inv (the inverse shader), r (growth)}].
// Above 1 it runs as several passes, each grown by ceil(its size): steps 1, 1.75, 3.06... (a step
// is halved when the rest is at most twice it and it is over 2), then what is left; square: steps
// 1, 2, 4...; sharp above 1.5 starts with a square pass of max(1, floor(size/2)). A negative size:
// the inverse shader first, no growth (the result is laid over the image).
export function outlinePasses(size, flags = 0) {
  const out = [];
  size = f32(size);
  let mode = 0;
  if (size < 0) { size = f32(-size); mode = 6; }
  const rec = (sz, fl, md) => {
    if (!(md & 1) && sz > 1) {
      if (!(fl & 2)) {
        if ((fl & 1) && sz > 1.5) {
          const f = Math.max(1, Math.floor(f32(sz * 0.5)));
          rec(f, fl | 2, md);
          md &= ~4; sz = f32(sz - f);
        }
        let st = 1;
        if (sz > 1) do {
          if (sz <= f32(st + st) && st > 2) st = f32(sz * 0.5);
          rec(st, fl, md | 1);
          sz = f32(sz - st); st = f32(st * 1.75); md &= ~4;
        } while (st < sz);
      } else {
        let st = 1;
        if (sz > 1) do {
          rec(st, fl, md | 1);
          sz = f32(sz - st); st = f32(st + st); md &= ~4;
        } while (st < sz);
      }
    }
    out.push({ size: sz, sharp: !!(fl & 1), diag: !(fl & 2), inv: !!(md & 4), r: md & 2 ? 0 : Math.ceil(sz) });
  };
  rec(size, flags, mode);
  return out;
}

// bloom's spread (its offset): outline's steps, every pass with the diagonals: [{size, r}]
export function spreadPasses(size) {
  const out = [];
  const rec = (sz, nested) => {
    sz = f32(sz);
    if (!nested && sz > 1) {
      let st = 1;
      do {
        if (sz <= f32(st + st) && st > 2) st = f32(sz * 0.5);
        rec(st, true);
        sz = f32(sz - st); st = f32(st * 1.75);
      } while (st < sz);
    }
    out.push({ size: sz, r: Math.ceil(sz) });
  };
  rec(size, false);
  return out;
}
