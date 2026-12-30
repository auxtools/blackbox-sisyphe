// Time in pictures: what an atom looks like at a moment `at` (ms, Date.now()'s clock), from what
// the world model keeps (../world.mjs): icon-state animation frames from the DMI delays (a state
// that loops forever on the client's clock, one played a set number of times from when the atom's
// icon or icon_state last changed, o.appT); a flick (s2c 0x6c, o.flick) until its
// state has played once; animate() (s2c 0xf0, world.anims) blended between each step's before
// and after appearance as the reference client does (the reverse-engineering notes, client_renderer_516.md
// "How animate() plays", untrusted until docs/render/references.md "Animation" confirms it).
// Nothing here runs unless a render asks for a time.
import { iconState } from './icons.mjs';
import { FILTER_TYPES, FILTER_SPEC } from './filterargs.mjs';

// ---- icon-state frames

// one pass of a state's frames: [frame index, delay (ds)]; rewind plays them back down again
// (without repeating the ends). A delay that isn't there or isn't positive counts as 1 ds.
function pass(st) {
  const n = st.frames || 1, d = (k) => (st.delay?.[k] > 0 ? st.delay[k] : 1);
  const out = [];
  for (let k = 0; k < n; k++) out.push([k, d(k)]);
  if (st.rewind) for (let k = n - 2; k > 0; k--) out.push([k, d(k)]);
  return out;
}

// the frame a state shows `ms` after its animation started: it loops forever (loop 0), or plays
// `loop` times and stays on its last frame (frame 0 with rewind: the engine library 0x23fb60, the client's core library
// 0x1006ab40). -> {frame, next (ms until the frame changes, or null: it won't)}
export function frameAt(st, ms) {
  if (!st || (st.frames || 1) < 2) return { frame: 0, next: null };
  const p = pass(st), total = p.reduce((s, [, d]) => s + d, 0);
  // (one that loops forever is on a clock, which may be before its origin: wrapped either way)
  let e = st.loop >= 1 ? Math.max(0, ms) / 100 : ms / 100;
  // (a hair short of a frame's end counts as its end: fractional delays (0.7, 0.5 ticks) leave
  // float error at the boundaries, which would give a next of ~0 ms and stall natural sequences)
  if (st.loop >= 1 && e >= st.loop * total - 1e-9) return { frame: st.rewind ? 0 : p[p.length - 1][0], next: null };
  e = ((e % total) + total) % total;
  for (const [k, d] of p) { if (e < d - 1e-9) return { frame: k, next: (d - e) * 100 }; e -= d; }
  // (the end of a pass: the next one starts)
  return { frame: p[0][0], next: p[0][1] * 100 };
}
// how long a state takes to play once (ms): a flick lasts this long
export function passMs(st) { return st ? pass(st).reduce((s, [, d]) => s + d, 0) * 100 : 0; }

// ---- easing (the DM reference's own `easing(t, ease)`, ref "animate proc": Easing)
export function ease(t, e, doubled = false) {
  let _in = e & 64, _out = e & 128;
  e &= 63;
  t = Math.max(0, Math.min(1, t));
  if (!e) return t;
  if (!_in && !_out) { if (e === 4 || e === 5 || e === 8) _out = 128; else _in = _out = 1; }
  if (_in && _out) {
    if (e === 8) return t <= 0.5 ? 0 : 1;
    // (the second half not "doubled", where the reference's is: BACK_EASING's overshoot at the end
    // is 1.70158's, its start 2.59491's; anim_r2xf, anim_r2ease, the fitted blend within 0.0005)
    return (t <= 0.5 ? ease(t * 2, e | 64, true) : ease(t * 2 - 1, e | 128) + 1) / 2;
  }
  if (_in) return 1 - ease(1 - t, e | 128, doubled);
  let b;
  switch (e) {
    case 1: return Math.sin(t * Math.PI / 2);
    case 2: t = 1 - t; return Math.sqrt(1 - t * t);
    case 3: t = 1 - t; return 1 - t * t * t;
    case 4: b = t * 2.75;
      if (b < 1) return b * b;
      if (b < 2) { b -= 1.5; return b * b + 0.75; }
      if (b < 2.5) { b -= 2.25; return b * b + 0.9375; }
      b -= 2.625; return b * b + 0.984375;
    case 5: return 1 - Math.pow(2, -10 * t) * Math.cos(t * Math.PI / 0.15);
    case 6: b = doubled ? 2.59491 : 1.70158; t = 1 - t; return 1 - t * t * ((b + 1) * t - b);
    case 7: t = 1 - t; return 1 - t * t;
    // (JUMP_EASING: the reference client jumps at once by default (anim_r2ease: the end state from the first
    // frame), where the reference says "at the end"; EASE_IN and both flags not seen yet)
    case 8: return t > 0 ? 1 : 0;
    default: return t;
  }
}

// ---- blending two appearances (the stored form: rgba 0xAABBGGRR, cm, offset, transform, layer)

const lerp = (a, b, t) => a + (b - a) * t;
const WHITE = 0xffffffff;
const bytes = (c) => [c & 255, (c >>> 8) & 255, (c >>> 16) & 255, c >>> 24];
const pack = ([r, g, b, a]) => ((r & 255) | ((g & 255) << 8) | ((b & 255) << 16) | ((a & 255) << 24)) >>> 0;
const clampByte = (v) => Math.max(0, Math.min(255, Math.round(v)));
// (an integer field (pixel offsets) between two values: the change truncated, as the reference client
// does (renderworld anim_fade))
const step = (a, b, t) => a + Math.trunc((b - a) * t);
// a colour byte between two: the value truncated (renderworld anim_fade: every fade and colour
// exact at one moment, 24 of 24 frames; rounded, 21); in a parallel sequence the change
// truncated, as an offset's (anim_xform's fade beside a turn: 255 - 255t truncated would be a
// level low in 4 of 9 frames that the turns pin to 1 µs; the change truncated fits all)
const byteAt = (a, b, t, change) => Math.max(0, Math.min(255, change ? step(a, b, t) : Math.trunc(lerp(a, b, t))));

// colour spaces (the step's `space`, flags >> 16: 0 RGB, 1 HSV, 2 HSL, 3 HCY): r, g, b 0..1
const sat = (v) => Math.max(0, Math.min(1, v));

// HCY as the engine has it (the engine library's ColHCYA, 0x552d00 from RGB, 0x5533a0 back; ColorInterpolateEx
// 0x555d40 blends them; DM's rgb2num() and rgb() with COLORSPACE_HCY are the same code and give
// the reference client's colours in anim_r2col exactly): hue in degrees, the chroma relative to the most
// the hue has at that luma (Z, the pure hue's luma), Y the luma; back, green weighs 0.557 in Z
// instead of 0.587 (so rgb(120, 100, 58.7, space = COLORSPACE_HCY) is #11ff11, not green), each
// channel (int)(x + 0.5)
const hueK = (h) => { const x = h / 60 - Math.floor(h / 360) * 6; return [sat(Math.abs(x - 3) - 1), sat(2 - Math.abs(x - 2)), sat(2 - Math.abs(x - 4))]; };
function rgbToHcy([R, G, B]) {
  let h, d;
  if (G < B) {
    if (R < B) { if (G < R) { d = B - G; h = 240 + (R - G) * 60 / d; } else { d = B - R; h = 240 - (G - R) * 60 / d; } }
    else { d = R - G; h = 360 - (B - G) * 60 / d; }
  } else if (R < G) {
    if (B < R) { d = G - B; h = 120 - (R - B) * 60 / d; } else { d = G - R; h = (B - R) * 60 / d + 120; }
  } else { d = R - B; h = (G - B) * 60 / (1e-20 + d); }
  const k = hueK(h), z = 0.299 * k[0] + 0.587 * k[1] + 0.114 * k[2], y = (B * 0.114 + G * 0.587 + R * 0.299) / 255;
  const f = z <= y ? (1 - z) / (1 - y + 1e-20) : z / (1e-20 + y);
  return [h, sat(f * sat(d / 255)), sat(y)];
}
function hcyToRgb([h, c, y]) {
  const k = hueK(h), z = 0.299 * k[0] + 0.557 * k[1] + 0.114 * k[2];
  if (z <= y) { if (z < 1) c *= (1 - y) / (1 - z + 1e-20); } else c *= y / (1e-20 + z);
  c *= 255;
  const base = 0.5 + (y * 255 - z * c);
  return k.map((v) => Math.max(0, Math.min(255, Math.trunc(v * c + base))));
}
// (ColorInterpolateEx: the hue the shorter way round, half a turn the negative way; a colour
// without chroma takes the other's hue)
function hcyBlend(a, b, t) {
  const p = rgbToHcy(a), q = rgbToHcy(b);
  let h0 = q[0];
  if (p[1]) h0 = p[0];
  const h1 = p[1] && !q[1] ? h0 : q[0];
  const d = h1 - h0 + 180;
  return hcyToRgb([(d - Math.floor(d / 360) * 360 - 180) * t + h0, (q[1] - p[1]) * t + p[1], (q[2] - p[2]) * t + p[2]]);
}
function toSpace(space, [r, g, b]) {
  const mx = Math.max(r, g, b), mn = Math.min(r, g, b), c = mx - mn;
  let h = 0;
  if (c) h = mx === r ? ((g - b) / c + 6) % 6 : mx === g ? (b - r) / c + 2 : (r - g) / c + 4;
  h /= 6;
  if (space === 1) return [h, mx ? c / mx : 0, mx];
  const l = (mx + mn) / 2;
  return [h, c ? c / (1 - Math.abs(2 * l - 1)) : 0, l];
}
function fromSpace(space, [h, s, v]) {
  const hue = (c, x0) => { const hp = ((h % 1) + 1) % 1 * 6, x = c * (1 - Math.abs((hp % 2) - 1)); const k = Math.floor(hp); return [[c, x, 0], [x, c, 0], [0, c, x], [0, x, c], [x, 0, c], [c, 0, x]][k % 6].map((u) => u + x0); };
  if (space === 1) { const c = v * s; return hue(c, v - c); }
  const c = (1 - Math.abs(2 * v - 1)) * s;
  return hue(c, v - c / 2);
}
function blendRgba(c0, c1, t, space, change = false) {
  const a = bytes(c0 ?? WHITE), b = bytes(c1 ?? WHITE);
  const alpha = byteAt(a[3], b[3], t, change);
  if (!space) return pack([0, 1, 2].map((k) => byteAt(a[k], b[k], t, change)).concat(alpha));
  if (space === 3) return pack([...hcyBlend(a, b, t), alpha]);
  const p = toSpace(space, a.slice(0, 3).map((v) => v / 255)), q = toSpace(space, b.slice(0, 3).map((v) => v / 255));
  // (the hue the shorter way round; an undefined hue (grey) takes the other's)
  let h0 = p[0], h1 = q[0];
  if (!p[1]) h0 = h1; else if (!q[1]) h1 = h0;
  if (h1 - h0 > 0.5) h0 += 1; else if (h0 - h1 > 0.5) h1 += 1;
  const rgb = fromSpace(space, [lerp(h0, h1, t), lerp(p[1], q[1], t), lerp(p[2], q[2], t)]);
  // (back from the colour space: rounded, anim_fade's HSL blend; truncated, 7 of its frames off)
  return pack([...rgb.map((v) => clampByte(v * 255)), alpha]);
}
// (a colour as a matrix, for blending with one: its alpha stays apart, in rgba's top byte)
const cmOf = (a) => a.cm || (() => { const [r, g, b] = bytes(a.rgba ?? WHITE).map((v) => v / 255); return [r, 0, 0, 0, 0, g, 0, 0, 0, 0, b, 0, 0, 0, 0, 1, 0, 0, 0, 0]; })();

// transforms: [a, b, c, d, e, f] (x' = a x + b y + c, y' = d x + e y + f). Split into a rotation
// and the rest (L = R(angle) S), the angle the shorter way round; plain lerp of the six numbers
// with ANIMATION_LINEAR_TRANSFORM, when either can't be split, or the angles are equal or half
// a turn apart (the RE notes "How a transform is blended")
const I6 = [1, 0, 0, 0, 1, 0];
function split(m) {
  const [a, b, , d, e] = m;
  if (Math.abs(a * e - b * d) < 1e-9 || (!a && !d)) return null;
  const th = Math.atan2(d, a), c = Math.cos(-th), s = Math.sin(-th);
  // S = R(-th) L
  return { th, S: [c * a - s * d, c * b - s * e, s * a + c * d, s * b + c * e] };
}
export function blendTransform(m0, m1, t, linear = false) {
  m0 = m0 || I6; m1 = m1 || I6;
  const flat = () => m0.map((v, i) => lerp(v, m1[i], t));
  if (linear) return flat();
  const p = split(m0), q = split(m1);
  if (!p || !q) return flat();
  let dth = q.th - p.th;
  while (dth > Math.PI) dth -= 2 * Math.PI;
  while (dth <= -Math.PI) dth += 2 * Math.PI;
  if (Math.abs(dth) < 1e-4 || Math.abs(Math.abs(dth) - Math.PI) < 1e-4) return flat();
  const th = p.th + dth * t, c = Math.cos(th), s = Math.sin(th);
  const S = p.S.map((v, i) => lerp(v, q.S[i], t));
  return [c * S[0] - s * S[2], c * S[1] - s * S[3], lerp(m0[2], m1[2], t), s * S[0] + c * S[2], s * S[1] + c * S[3], lerp(m0[5], m1[5], t)];
}

// filters (RE notes: FilterBase::Interpolate, per filter): two lists of the same types in the
// same order blend field by field (filterargs.mjs's kinds: floats, colours and colour matrices
// lerped, a transform as above); anything else (icons, flags, a list that changed) is the after
// state's
const f32buf = new DataView(new ArrayBuffer(4));
const f32 = (u) => { f32buf.setUint32(0, u >>> 0, true); return f32buf.getFloat32(0, true); };
const u32 = (f) => { f32buf.setFloat32(0, f, true); return f32buf.getUint32(0, true); };
function blendFilters(fa, fb, t) {
  if (!fa?.length || !fb?.length || fa.length !== fb.length || fa.some((f, i) => f.type !== fb[i].type)) return fb;
  return fb.map((g, i) => {
    const f = fa[i], spec = FILTER_SPEC[FILTER_TYPES[g.type]];
    if (!spec) return g;
    const out = { ...g };
    for (const [, field, kind] of spec) {
      const v0 = f[field], v1 = g[field];
      if (v0 == null || v1 == null || v0 === v1) continue;
      if (kind === 'f') out[field] = u32(lerp(f32(v0), f32(v1), t));
      // (a colour truncated, as an appearance's: anim_filters' outline red to blue; rounded, a level
      // off on its edge in 8 of 12 frames)
      else if (kind === 'c') out[field] = pack(bytes(v0).map((v, k) => byteAt(v, bytes(v1)[k], t)));
      else if (kind === 'm') out[field] = v0.map((v, k) => lerp(v, v1[k], t));
      else if (kind === 't') out[field] = blendTransform(v0, v1, t);
    }
    return out;
  });
}

// the appearance between a (before) and b (after) at eased fraction t: numbers lerped, colour in
// the step's colour space, colour matrices lerped, the transform as above, filters as above;
// everything else (icon, icon_state, dir, overlays, maptext, ...) is the after state's.
// change: a parallel sequence's (its colour bytes by their change: byteAt)
export function blendApp(a, b, t, { space = 0, linear = false, change = false } = {}) {
  if (!a || !b) return b || a;
  // (an easing that overshoots (ELASTIC, BACK) goes past the after state: renderworld anim_r2ease)
  if (t === 1 && !space) return b;
  const out = { ...b };
  if (a.cm || b.cm) { const m1 = cmOf(b); out.cm = cmOf(a).map((v, i) => lerp(v, m1[i], t)); out.rgba = pack([255, 255, 255, byteAt(bytes(a.rgba ?? WHITE)[3], bytes(b.rgba ?? WHITE)[3], t, change)]); }
  else if ((a.rgba ?? WHITE) !== (b.rgba ?? WHITE)) out.rgba = blendRgba(a.rgba, b.rgba, t, space, change);
  if (a.offset || b.offset) { const o0 = a.offset || [0, 0, 0, 0], o1 = b.offset || [0, 0, 0, 0]; out.offset = o0.map((v, i) => step(v, o1[i], t)); }
  if (a.transform || b.transform) out.transform = blendTransform(a.transform, b.transform, t, linear);
  if ((a.layer ?? 0) !== (b.layer ?? 0)) out.layer = lerp(a.layer ?? 0, b.layer ?? 0, t);
  if (a.maptext_box && b.maptext_box) out.maptext_box = a.maptext_box.map((v, i) => Math.round(lerp(v, b.maptext_box[i], t)));
  if (a.filters !== b.filters && (a.filters || b.filters)) out.filters = blendFilters(a.filters, b.filters, t);
  return out;
}

// what a parallel sequence adds: its change since it started (now - from), on top of base
function addChange(base, from, now) {
  const out = { ...base };
  const c = (x) => bytes(x ?? WHITE);
  if ((from.rgba ?? WHITE) !== (now.rgba ?? WHITE)) { const b0 = c(base.rgba), f = c(from.rgba), n = c(now.rgba); out.rgba = pack(b0.map((v, i) => clampByte(v + n[i] - f[i]))); }
  if (from.offset || now.offset) { const b0 = base.offset || [0, 0, 0, 0], f = from.offset || [0, 0, 0, 0], n = now.offset || [0, 0, 0, 0]; out.offset = b0.map((v, i) => v + n[i] - f[i]); }
  if ((from.transform || I6).join() !== (now.transform || I6).join()) {
    // (the change as a matrix: now = change · from, so change = now · from⁻¹, then applied after base)
    const [a, b, cc, d, e, f] = from.transform || I6, det = a * e - b * d;
    if (Math.abs(det) > 1e-9) {
      const inv = [e / det, -b / det, (b * f - e * cc) / det, -d / det, a / det, (d * cc - a * f) / det];
      out.transform = mul(mul(now.transform || I6, inv), base.transform || I6);
    }
  }
  if ((from.layer ?? 0) !== (now.layer ?? 0)) out.layer = (base.layer ?? 0) + (now.layer ?? 0) - (from.layer ?? 0);
  return out;
}
// p · q: q applied first, then p
function mul(p, q) {
  return [p[0] * q[0] + p[1] * q[3], p[0] * q[1] + p[1] * q[4], p[0] * q[2] + p[1] * q[5] + p[2],
    p[3] * q[0] + p[4] * q[3], p[3] * q[1] + p[4] * q[4], p[3] * q[2] + p[4] * q[5] + p[5]];
}

// ---- animate(): a target's sequences at a moment

// the steps as sequences: a new one at each ANIMATION_PARALLEL step (flags 0x4). Each: {start
// (ms), loop (-1 forever), total (ds), steps}. The message's t0 is the first sequence's start
// relative to when it came (deciseconds, negative once it has begun: a thing seen mid-way); a
// parallel step's delay, its own
// ANIMATION_SLICE (renderworld anim_slice, the reference client's timed frames): the message's first step
// has no appearances (0xffff), flags 8, the slice's length (time), loop, and its start (f32 in
// u28, ds from the animation's beginning); the step after it carries the animation's beginning
// relative to the message (delay, negative once it began). out.slice = {at (ms, when it came),
// from (ds), time (ds), loop}. ANIMATION_END_LOOP (anim_endloop): the sequence it stops is marked
// (flags 0x20000000 on its first step) and the new one starts where the server worked out the
// loop's iteration ends (its delay): the marked one stops there (end), at its last appearance.
// A new animate() that interrupts the one playing (no ANIMATION_PARALLEL, the old one not marked
// END_LOOP) also comes as a sequence with 0x40000000 and its delay (when it starts): from then on
// it is drawn alone, from its own first appearance, the earlier ones cut there (`replaces`;
// tgstation's parallax stopping in mid-loop as the arrivals shuttle lands: its layers' loop to
// -480 px and the 2.5 s ease back, which added together left space white)
export function sequences(rec) {
  const out = [];
  let slice = null;
  for (const st of rec.steps) {
    if (st.flags & 8 && st.from === 0xffff && st.to === 0xffff) { slice = { at: rec.t, from: f32(st.u28 >>> 0), time: st.time, loop: st.loop }; continue; }
    if (!out.length || st.flags & 4 || st.flags & 0x40000000) {
      const d = out.length ? (st.delay || 0) : slice ? (st.delay ?? rec.t0 ?? 0) : rec.t0 || 0;
      const replaces = !!(out.length && st.flags & 0x40000000 && !(st.flags & 4) && !out[out.length - 1].endLoop);
      out.push({ start: rec.t + d * 100, loop: st.loop, total: 0, steps: [], endLoop: !!(st.flags & 0x20000000), ...(replaces ? { replaces } : {}) });
    }
    const s = out[out.length - 1];
    s.steps.push(st);
    s.total += Math.max(0, st.time || 0);
  }
  // (a sequence END_LOOP stopped: it ends where the next one starts)
  for (let i = 0; i + 1 < out.length; i++) if (out[i].endLoop && out[i + 1].start > out[i].start) out[i].end = out[i + 1].start;
  // (an interrupting one: what came before ends where it starts)
  for (let i = 1; i < out.length; i++) if (out[i].replaces) for (let j = 0; j < i; j++) if (!(out[j].end <= out[i].start)) out[j].end = Math.max(out[j].start, out[i].start);
  if (slice) out.slice = slice;
  return out;
}

// the moment of the animation a slice shows at `at`: its start plus the time since it came, cut
// at its length (or round again, `loop` times; -1 forever); the animation's beginning is its
// first sequence's
function sliced(seqs, at) {
  const sl = seqs.slice, e = Math.max(0, at - sl.at) / 100, len = Math.max(0, sl.time);
  const t = !len ? 0 : sl.loop < 0 || (sl.loop > 1 && e < sl.loop * len) ? e % len : Math.min(e, len);
  return seqs[0].start + (sl.from + t) * 100;
}

// one sequence at `at`: {app, done, next (ms to its next change, null when none)}; parallel: not
// the first sequence (blendApp's change)
// A loop goes round from where it ended: from its second time on, the first step blends from the
// last step's after state, not from the before state the message gives it (the reference client,
// renderworld anim_orbit_slow: a one-step fade to alpha 0, looping, stays at 0 after its first
// time; an orbit whose message gives the spin's first step the appearance the float started from,
// without the orbit's transform, starts its first turn from there and every later one from where
// the last ended: docs/render/references.md "Animation"). Drawn from the message's before state
// every time round, such an orbit flickered back onto its tile at each turn.
function seqAt(world, s, at, parallel = false) {
  const app = (id) => world.app(id);
  const e = (at - s.start) / 100;
  if (e < 0) return { app: app(s.steps[0].from), before: true, next: -e * 100 };
  const last = s.steps[s.steps.length - 1];
  if (s.end != null && at >= s.end) return { app: app(last.to), done: true };
  if (!s.total || (s.loop >= 0 && e >= Math.max(1, s.loop) * s.total)) return { app: app(last.to), done: true };
  let r = e % s.total;
  // (which time round: e - r is a whole number of loops, so rounding is exact where flooring
  // e / total could fall a loop short at the boundary)
  const round = Math.round((e - r) / s.total);
  for (const [i, st] of s.steps.entries()) {
    const time = Math.max(0, st.time || 0);
    if (r < time) {
      const a = app(i === 0 && round > 0 ? last.to : st.from), b = app(st.to);
      return { app: blendApp(a, b, ease(r / time, st.easing || 0), { space: (st.flags >>> 16) & 7, linear: !!(st.flags & 2), change: parallel }), step: st, frac: r / time, next: 0 };
    }
    r -= time;
  }
  // (a hair short of a loop's end, the steps' times summed one by one came out short of its
  // length: the last step's end, still playing; `done` here dropped the atom from those animated
  // each frame until something rebuilt it)
  return { app: app(last.to), step: last, frac: 1, next: 0 };
}

// the fields an animation changes: those that differ between a step's before and after, in any
// step (RE notes: the client's node keeps a mask of the field groups its steps change, the first
// node all of them). Cached on the record
function changedFields(world, rec) {
  if (rec._fields) return rec._fields;
  const out = new Set();
  for (const st of rec.steps) {
    const a = world.app(st.from), b = world.app(st.to);
    if (!a || !b) continue;
    for (const k of new Set([...Object.keys(a), ...Object.keys(b)])) if (k !== 'name' && JSON.stringify(a[k]) !== JSON.stringify(b[k])) out.add(k);
  }
  Object.defineProperty(rec, '_fields', { value: out, configurable: true });
  return out;
}
// what the reference client draws for an animated atom: its appearance as it is now, with only the fields
// the animation changes taken from the blend. tgstation's ghosts: the bob (pixel_z) was started
// when the ghost was made, its hair and name set after; the reference client draws the hair on the
// bobbing ghost (spots `maint`, `medbay`, ...), the steps' own appearances have none
export function withAnimated(cur, an) {
  if (!cur || !an.fields) return an.app;
  const out = { ...cur };
  for (const k of an.fields) { if (an.app[k] === undefined) delete out[k]; else out[k] = an.app[k]; }
  return out;
}

// the appearance animate() shows for target "kind:id" at `at`, or null (no animation known, or
// its appearances aren't known). -> {app, seqs, active, fields (what it changes: withAnimated)}
export function animatedApp(world, key, at) {
  const rec = world.anims?.get(key);
  if (!rec || (rec.stopped != null && at >= rec.stopped)) return null;
  const seqs = sequences(rec);
  if (!seqs.length) return null;
  // (a slice shows another moment of the animation: once it came, that moment stands for `at`)
  if (seqs.slice && at >= seqs.slice.at) at = sliced(seqs, at);
  let base = null, active = false;
  // (from the last interrupting sequence that has started: those before it are over)
  let first = 0;
  for (const [i, s] of seqs.entries()) if (i && s.replaces && at >= s.start) first = i;
  // (seqs.slice is ANIMATION_SLICE's record, not Array's)
  const live = seqs.filter((_, i) => i >= first);
  for (const [i, s] of live.entries()) {
    const r = seqAt(world, s, at, i > 0);
    if (!r.app) return null;
    if (!r.done && !r.before) active = true;
    if (!i) { base = r.app; continue; }
    base = addChange(base, world.app(s.steps[0].from) || r.app, r.app);
  }
  // (all over: the model's appearance, which is the end state, unless something changed it since)
  if (!active && live.every((s) => at >= s.start)) return null;
  return base ? { app: base, seqs, active, fields: changedFields(world, rec) } : null;
}

// ---- the atoms: what drawlist.mjs asks at a time

const KEYS = { obj: 'obj', mob: 'mob', turf: 'turf', image: 'image' };

// the flick an atom shows at `at`: {state, t} or null (none, or it has ended). Its state must
// be in the atom's icon (loaded) to know how long it lasts; until then it counts as over
function flickAt(world, o, a, at) {
  const end = flickEnd(world, o, a);
  return end != null && at >= o.flick.t && at < end ? o.flick : null;
}
// when the flick an atom has ends (ms, the object's clock), or null (none, or its state isn't known)
export function flickEnd(world, o, a) {
  const f = o?.flick;
  if (!f) return null;
  const icon = f.icon ?? a?.icon; // local: a flick that names an icon plays its state from that icon
  const ic = icon != null ? world.icons?.get(icon) : null; // local: (was a.icon)
  if (!ic || ic.error) return null;
  const st = ic.byName?.get(f.state);
  return st ? f.t + passMs(st) : null;
}

// The hook drawlist.mjs calls for each atom (obj, mob, turf, image) with its appearance:
// -> [o, a] as they look at `at`. On the appearance (the entries made from it carry it): _t0,
// when a flick or a state that plays a set number of times started: the flick, else the atom's
// appearance time (o.appT, an image's t), undefined when not known (a snapshot); _flick, a flick
// (played once whatever its state's loop); _clock0, the client's clock origin. A state that
// loops forever runs on that clock, not from the atom's start: the reference client shows every atom with
// it on the same frame, whenever each appeared or changed (renderworld anim_frames). The client's
// code says the same (the engine library, docs/re-notes.md "Icon-state frames"): every client tick it
// works out each loaded state's frame on its clock (0x252c20 -> 0x236a20: fmod(clock, the pass's
// length), then the delays as floats), and the map's draws take that frame for a state that loops
// forever (0x23fb60, `param_7` set by every map path); a set number of loops counts from the
// atom's start, reset when its icon or icon_state changes (0x2543fe), not on other changes
// animate: false leaves animate() out (the appearances as the model has them: its end state) and
// names in `anims` the atoms that have one known (the incremental draw list evaluates those each
// frame: incremental.mjs); flicks and icon-state start times as ever
export function looker(world, at, { clock0 = null, animate = true } = {}) {
  const used = new Set();             // (the animations it drew from: "kind:id")
  const anims = new Set();            // (animate: false: the atoms with an animation record)
  const look = (o, a, kind = o?.kind, id = o?.id) => {
    if (!a) return [o, a];
    const key = `${KEYS[kind] || kind}:${id}`;
    if (!animate && world.anims?.has(key)) anims.add(key);
    const an = animate && world.anims?.size ? animatedApp(world, key, at) : null;
    if (an) used.add(key);
    let b = an ? withAnimated(a, an) : a;
    // (an obj's or mob's pixel offsets come in its own section, not its appearance: an animated
    // one's are the blended appearance's, when the animation changes them)
    if (an && o && (kind === 'obj' || kind === 'mob') && (!an.fields || an.fields.has('offset'))) {
      o = Object.create(o, { pixel: { value: b.offset || [0, 0, 0, 0], enumerable: true } });
      b = { ...b, offset: undefined };
    }
    const fl = o ? flickAt(world, o, b, at) : null;
    const t0 = fl ? fl.t : o?.appT ?? o?.t;
    if (fl || t0 != null || clock0 != null) b = { ...b, ...(fl ? { icon_state: fl.state, _flick: true } : {}), ...(fl?.icon != null ? { icon: fl.icon } : {}), _t0: t0, _clock0: clock0 }; // local: the flick's own icon while it plays
    return [o, b];
  };
  look.used = used; look.anims = anims;
  return look;
}

// when the animation of entry e's state started: a flick's or a set number of loops' from the
// atom (_t0), one that loops forever from the clock's origin (_clock0); null: not known
function startOf(e, st) {
  if (e.app?._flick) return e.app._t0;
  return st.loop >= 1 ? e.app?._t0 ?? null : e.app?._clock0 ?? null;
}
// (a flick plays its state once)
const once = (e, st) => (e.app?._flick && st.loop !== 1 ? { ...st, loop: 1 } : st);

// the frame an entry (drawlist.mjs) shows at `at`, or null for the default (start unknown)
export function entryFrame(icons, e, at) {
  if (e.icon == null) return null;
  const ic = icons.get(e.icon);
  if (!ic || ic.error) return null;
  const st = iconState(ic, e.state);
  if (!st || (st.frames || 1) < 2) return null;
  const t0 = startOf(e, st);
  return t0 == null ? null : frameAt(once(e, st), at - t0).frame;
}

// ---- moments worth drawing (natural: true): when anything in a draw list changes between
// `from` and `to` (ms): its icon frames, its flicks, the steps of its animations (sampled every
// `step` ms while one blends). Sorted, at most `max`
export function changeTimes(world, icons, entries, from, to, { max = 60, step = 100, keys = null, why = null } = {}) {
  const ts = new Set([from]);
  // (why: a Map moment -> what changes then, filled when given; why.cut: moments past max)
  const add = (t, what) => {
    if (!(t > from && t < to)) return;
    t = Math.round(t); ts.add(t);
    if (why) { const l = why.get(t) || why.set(t, []).get(t); if (l.length < 3 && !l.includes(what)) l.push(what); }
  };
  for (const e of entries) {
    if (e.icon == null) continue;
    const ic = icons.get(e.icon), st = ic && !ic.error ? iconState(ic, e.state) : null;
    if (!st || (st.frames || 1) < 2) continue;
    const t0 = startOf(e, st);
    if (t0 == null) continue;
    const what = `${e.path} [${e.state}] next frame`;
    for (let t = from, n = 0; t < to && n < 400; n++) { const f = frameAt(once(e, st), t - t0); if (f.next == null) break; t += f.next; add(t, what); }
    // (a flick's end, when the atom's own state shows again)
    if (e.app?._flick) add(t0 + passMs(st), `${e.path} flick ends`);
  }
  for (const [k, rec] of world.anims || []) {
    if (keys && !keys.has(k)) continue;
    const who = k.replace(':', ' ');
    for (const s of sequences(rec)) {
      if (!s.total) continue;
      const end = Math.min(s.end ?? Infinity, s.loop >= 0 ? s.start + Math.max(1, s.loop) * s.total * 100 : Infinity);
      add(s.start, `${who} animate() starts`);
      for (let t = Math.max(from, s.start); t < Math.min(to, end); t += step) add(t, `${who} animate() blending (sampled every ${step} ms)`);
      add(end, `${who} animate() ends`);
    }
  }
  const all = [...ts].sort((a, b) => a - b);
  if (why) why.cut = Math.max(0, all.length - max);
  return all.slice(0, max);
}

// the icon-state animations among a draw list's entries (states of 2+ frames): one line each
// ("obj 5 > overlay 1 [camera_on]: 4 frames, 800 ms a pass, looping"), at most `max`
export function iconAnimations(icons, entries, { max = 12 } = {}) {
  // (grouped by icon and state: "[scrub_on]: icon state of 24 frames, 1920 ms a pass, looping (8:
  // obj 20767, obj 19866, ...)")
  const by = new Map();
  for (const e of entries) {
    if (e.icon == null) continue;
    const ic = icons.get(e.icon), st = ic && !ic.error ? iconState(ic, e.state) : null;
    if (!st || (st.frames || 1) < 2) continue;
    const k = `${e.icon}:${e.state}:${!!e.app?._flick}`;
    const g = by.get(k) || by.set(k, { e, st, who: [] }).get(k);
    if (!g.who.includes(e.path)) g.who.push(e.path);
  }
  const l = [...by.values()].map(({ e, st, who }) => `[${e.state}]${icons.get(e.icon)?.name ? ` of ${icons.get(e.icon).name}` : ''}: icon state of ${st.frames} frames, ${Math.round(passMs(once(e, st)))} ms a pass, ${e.app?._flick ? 'a flick (plays once)' : st.loop >= 1 ? `${st.loop} time${st.loop > 1 ? 's' : ''}, then its last frame` : 'looping'} (${who.length > 3 ? `${who.length}: ${who.slice(0, 3).join(', ')}, ...` : who.join(', ')})`);
  return l.length > max ? l.slice(0, max).concat([`${l.length - max} more icon states`]) : l;
}
