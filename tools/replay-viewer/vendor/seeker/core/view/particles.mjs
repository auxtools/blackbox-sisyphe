// Particle sets (DM /particles; docs/protocol.md "Particle sets"): the reference client simulates them
// itself, on the client, from the set's vars (the wire carries no particles, only the set). This
// is that simulation as the engine library's client half runs it (docs/re-notes.md "Particles": spawn
// 0x279020, update 0x279fe0, the set's step 0x27a890, generators 0x274870/0x274b70/0x275e30),
// and the particles as draw-list entries: a dot is one pixel of the particle's colour, an icon
// particle its icon scaled and turned about its centre, both after the atom's own icon.
//
// The reference client seeds each set's random generator (MTRand) with time(0) XOR the set's address
// (0x27c6b0), so its random values can't be reproduced: a set with any randomness is drawn as a
// simulation with the same rules and distributions but our own random values (seeded by the
// object, so a render is repeatable). A set without randomness (constants only) is exact up to
// the reference client's frame times.
//
// Time: in the engine's standard ticks (0.1 s) since the set arrived. The reference client steps every particle
// once per drawn frame; `step` is that frame time (default 1 tick: renderworld's frames came
// every tick). A changed set (the server sends it again) keeps the particles it has, as the
// reference client does: each frame spawns and moves them by the vars it has then; .add-particles batches
// spawn at the next frame. Cost: about the set's count times its longest lifespan in particle
// steps per render (the DM reference's snow, 2500 particles living 600 ticks: ~0.4 s).

const TICK_MS = 100;

// a small seeded generator (mulberry32): [0, 1)
function rng(seed) {
  let a = seed >>> 0;
  return () => {
    a = (a + 0x6d2b79f5) >>> 0;
    let t = a;
    t = Math.imul(t ^ (t >>> 15), t | 1);
    t ^= t + Math.imul(t ^ (t >>> 7), t | 61);
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  };
}

// ---- generators (0x274870 numbers, 0x274b70 vectors, 0x275e30 colours) ----

// the distribution's fraction of the way from A to B for a uniform u (rand: UNIFORM_RAND 0,
// NORMAL_RAND 1: the logistic of a normal deviate, by an inverse-erf approximation; LINEAR_RAND
// 2 and SQUARE_RAND 3: density in |x| or x^2 between lo and hi)
function shape(rand, u, lo, hi) {
  if (rand === 1) {
    if (u <= 0) return 0;
    if (u >= 1) return 1;
    const sign = u < 0.5 ? -1 : 1;
    const l = Math.log((1 - u) * 4 * u), h = 0.5 * l + 4.330746650695801;
    const z = Math.sqrt(2 * (Math.sqrt(h * h - l * 6.80272102355957) - h));
    const e = Math.exp(z * sign);
    return e / (1 + e);
  }
  if (rand === 2 || rand === 3) return powDist(rand === 2 ? 2 : 3, u, lo, hi);
  return u;
}
// 0x272270 (p 2) and 0x2723d0 (p 3), as written (a range across 0 maps onto [0, hi])
function powDist(p, u, a, b) {
  let lo = Math.min(a, b), hi = Math.max(a, b);
  if (hi - lo < 1e-4) return u;
  if (lo < 0) {
    if (hi <= 0) return 1 - powDist(p, 1 - u, -hi, -lo);
    const lp = Math.abs(lo) ** p, hp = hi ** p, w = lp / (lp + hp);
    if (u < w) return 1 - powDist(p, 1 - u / w, 0, -lo);
    u = (u - w) / (1 - w);
    lo = 0;
    if (hi < 1e-4) return u;
  }
  return ((hp_lo(p, lo, hi, u)) - lo) / (hi - lo);
}
const hp_lo = (p, lo, hi, u) => ((hi ** p - lo ** p) * u + lo ** p) ** (1 / p);

const vmax = (v) => Math.max(Math.abs(v[0]), Math.abs(v[1]), Math.abs(v[2]));
const lerpRgba = (a, b, f) => a.map((x, i) => Math.max(0, Math.min(255, Math.trunc(x + (b[i] - x) * f))));

// a number from a value (a vector gives its largest component)
export function sampleNum(v, R) {
  if (!v) return 0;
  if (v.kind === 'op') return applyOp(v, R, sampleNum);
  if (v.const) return v.kind === 'num' ? v.a : v.kind === 'vector' ? vmax(v.a) : 0;
  let a = 0, b = 1;
  if (v.kind === 'num' || v.kind === 'shape') [a, b] = [v.a, v.b];
  else if (v.kind === 'vector' || v.kind === 'box') [a, b] = [vmax(v.a), vmax(v.b)];
  return a + (b - a) * shape(v.rand, R(), a, b);
}

// a vector [x, y, z] from a value
export function sampleVec(v, R) {
  if (!v) return [0, 0, 0];
  if (v.kind === 'op') return applyOp(v, R, sampleVec);
  if (v.const) {
    if (v.kind === 'vector' || v.kind === 'box') return [...v.a];
    if (v.kind === 'num') return [v.a, v.a, v.a];
    if (v.kind === 'color') return [v.a[0] / 255, v.a[1] / 255, v.a[2] / 255];
    return [0, 0, 0];
  }
  switch (v.kind) {
    case 'num': { const z = sampleNum(v, R), y = sampleNum(v, R), x = sampleNum(v, R); return [x, y, z]; }
    case 'vector': { const f = shape(v.rand, R(), vmax(v.a), vmax(v.b)); return v.a.map((a, i) => a + (v.b[i] - a) * f); }
    case 'box': return v.a.map((a, i) => (v.b[i] === a ? a : a + (v.b[i] - a) * shape(v.rand, R(), a, v.b[i])));
    case 'color': { const c = sampleColor(v, R); return [c[0] / 255, c[1] / 255, c[2] / 255]; }
    case 'shape': {
      const r = v.a === v.b ? v.a : v.a + (v.b - v.a) * shape(v.rand, R(), v.a, v.b);
      if (v.shape === 'square') {
        const u = R() * 8;
        if (u < 4) return u < 2 ? [(u - 1) * r, -r, 0] : [(3 - u) * r, r, 0];
        return u < 6 ? [r, (u - 5) * r, 0] : [-r, (7 - u) * r, 0];
      }
      if (v.shape === 'cube') {
        const u = R() * 12, w = 2 * R() - 1;
        if (u <= 2) return [(u - 1) * r, w * r, r];
        if (u <= 4) return [(3 - u) * r, -w * r, -r];
        if (u <= 6) return [(u - 5) * r, r, w * r];
        if (u <= 8) return [(7 - u) * r, -r, -w * r];
        if (u <= 10) return [r, w * r, (u - 9) * r];
        return [-r, -w * r, (11 - u) * r];
      }
      // circle, sphere: a direction by rejection, the radius r
      const d3 = v.shape === 'sphere';
      for (;;) {
        const x = 2 * R() - 1, y = 2 * R() - 1, z = d3 ? 2 * R() - 1 : 0, l = Math.sqrt(x * x + y * y + z * z);
        if (l >= 1e-4 && l <= 1) return [x / l * r, y / l * r, z / l * r];
      }
    }
    default: return [0, 0, 0];
  }
}

// a colour [r, g, b, a] (bytes) from a value: a colour or between two (a colour matrix isn't a
// particle colour: white)
export function sampleColor(v, R) {
  if (!v || v.kind !== 'color') return [255, 255, 255, 255];
  if (v.const) return [...v.a];
  return lerpRgba(v.a, v.b, shape(v.rand, R(), 0, 1));
}

// generator arithmetic (type 4, u16 op: 0x3e +, 0x3f -, 0x40 *, 0x41 /), per component
function applyOp(v, R, f) {
  const a = f(v.a, R), b = v.b ? f(v.b, R) : (Array.isArray(a) ? a.map(() => 0) : 0);
  const op = (x, y) => (v.op === 0x3e ? x + y : v.op === 0x3f ? x - y : v.op === 0x40 ? x * y : v.op === 0x41 ? (y ? x / y : 0) : x);
  if (Array.isArray(a)) return a.map((x, i) => op(x, Array.isArray(b) ? b[i] : b));
  return Array.isArray(b) ? b.map((y) => op(a, y)) : op(a, b);
}

// does a value draw on random numbers?
const same = (a, b) => (Array.isArray(a) ? a.every((x, i) => x === b[i]) : a === b);
const random = (v) => !!v && (v.kind === 'op' ? random(v.a) || random(v.b) : (v.kind === 'icons' || v.kind === 'states') ? v.list.length > 1
  : !v.const && (v.kind === 'shape' || !same(v.a, v.b)));

// a gradient's colour at x (ColorGradient::Interpolate: stops sorted by position, "loop" wraps
// x into the stops' range, otherwise clamped; channels interpolated in RGB, truncated)
export function gradientColor(g, x) {
  const st = g.stops;
  if (!st.length) return [255, 255, 255, 255];
  const x0 = st[0][0], x1 = st[st.length - 1][0];
  if (g.loop && x1 > x0) x = x0 + ((((x - x0) % (x1 - x0)) + (x1 - x0)) % (x1 - x0));
  if (x <= x0) return [...st[0][1]];
  if (x >= x1) return [...st[st.length - 1][1]];
  let i = 1;
  while (st[i][0] < x) i++;
  const [pa, ca] = st[i - 1], [pb, cb] = st[i], f = pb > pa ? (x - pa) / (pb - pa) : 1;
  return g.space >= 1 && g.space <= 3 ? interpolateIn(g.space, ca, cb, f) : lerpRgba(ca, cb, f);
}

// ---- the engine's colour spaces (the engine library's ColorInterpolateEx 0x555d40: hue in degrees, the shorter
// way round; a grey (or, in HSV, a black) takes the other colour's hue (and, black, its
// saturation); the conversions ColHSVA/ColHSLA/ColHCYA and their casts back, 0x552040..0x5533a0,
// in float32; renderworld part_space)
const f32 = Math.fround;
const clamp01 = (v) => (v < 0 ? 0 : v > 1 ? 1 : v);
const byte = (v) => { const n = Math.trunc(v); return n < 0 ? 0 : n > 255 ? 255 : n; };
// hue (degrees), chroma and the largest channel (0..255) of a colour
function hcv([R, G, B]) {
  let h, c, mx;
  if (G < B) {
    if (R < B) { mx = B; if (G < R) { c = B - G; h = 240 + ((R - G) * 60) / c; } else { c = B - R; h = 240 - (60 * (G - R)) / c; } } else { mx = R; c = R - G; h = 360 - (60 * (B - G)) / c; }
  } else if (R < G) { mx = G; if (B < R) { c = G - B; h = 120 - (60 * (R - B)) / c; } else { c = G - R; h = (60 * (B - R)) / c + 120; } } else { mx = R; c = R - B; h = (60 * (G - B)) / (1e-20 + c); }
  return [f32(h), c, mx];
}
// the hue's pure colour (0..1 per channel) and h in sixths
const sixths = (h) => f32(f32(h / 60) - Math.floor(h / 360) * 6);
const pure = (x) => [clamp01(Math.abs(x - 3) - 1), clamp01(2 - Math.abs(x - 2)), clamp01(2 - Math.abs(x - 4))];
function toSpace(space, c) {
  const [h, ch, mx] = hcv(c);
  if (space === 1) return [h, mx ? f32(ch / mx) : 0, f32(mx / 255), mx];   // (HSV: the 4th, 0 for black)
  if (space === 2) {
    const C = f32(0.5 * f32(ch / 255)), L = f32(f32(mx / 255) - C), ok = L >= 0 && L <= 1;
    return [h, clamp01(f32(C / (ok ? f32(f32(0.5 - Math.abs(L - 0.5)) + 1e-20) : 1e-20))), ok ? L : L < 0 ? 0 : 1];
  }
  const [r, g, b] = pure(sixths(h)), Z = f32(f32(0.299 * r) + f32(0.587 * g) + f32(0.114 * b)), Y = f32(f32(c[2] * 0.114 + c[1] * 0.587 + c[0] * 0.299) / 255);
  const k = Z <= Y ? f32((1 - Z) / f32((1 - Y) + 1e-20)) : f32(Z / f32(1e-20 + Y));
  return [h, clamp01(f32(k * clamp01(f32(ch / 255)))), clamp01(Y)];
}
function fromSpace(space, [h, s, v], a) {
  const [r, g, b] = pure(sixths(h));
  if (space === 1) {
    const V = f32(clamp01(v) * 255), C = s < 0 ? 0 : f32(Math.min(s, 1) * V), base = f32(f32(V - C) + 0.5);
    return [byte(r * C + base), byte(g * C + base), byte(base + b * C), a];
  }
  if (space === 2) {
    let C = 0, base;
    if (v < 0) base = 0.5; else if (v <= 1) { C = f32(127.5 - Math.abs(f32(v * 255) - 127.5)); base = f32(f32(v * 255) + 0.5); } else base = 255.5;
    C = s < 0 ? 0 : s <= 1 ? f32(s * C) : C;
    C = f32(C + C);
    return [byte((r - 0.5) * C + base), byte((g - 0.5) * C + base), byte((b - 0.5) * C + base), a];
  }
  // (HCY back: green weighs 0.557 here, against 0.587 the other way: as the code has it)
  const Z = f32(f32(0.299 * r) + f32(0.557 * g) + f32(0.114 * b));
  let C = s;
  if (Z <= v) { if (Z < 1) C = f32(f32((1 - v) / f32((1 - Z) + 1e-20)) * C); } else C = f32(f32(v / f32(1e-20 + Z)) * C);
  C = f32(C * 255);
  const base = f32(0.5 + f32(f32(v * 255) - f32(Z * C)));
  return [byte(r * C + base), byte(g * C + base), byte(base + C * b), a];
}
function interpolateIn(space, ca, cb, f) {
  const A = toSpace(space, ca), B = toSpace(space, cb);
  let h0 = B[0], h1 = B[0], s0 = A[1], s1 = B[1];
  if (space === 1 && !A[3]) { h0 = h1 = B[0]; s0 = B[1]; }           // (black: the other's hue and saturation)
  else if (space === 1 && !B[3]) { h0 = h1 = A[0]; s1 = A[1]; }
  else if (A[1] !== 0) { h0 = h1 = A[0]; if (B[1] !== 0) h1 = B[0]; }   // (a grey: the other's hue)
  let d = f32(f32(h1 - h0) + 180);
  d = f32(f32(d - Math.floor(d / 360) * 360) - 180);
  const h = f32(f32(d * f) + h0), s = f32(f32((s1 - s0) * f) + s0), v = f32(f32((B[2] - A[2]) * f) + A[2]);
  const a = byte(ca[3] + Math.trunc(cb[3] - ca[3]) * f + 1e-6);
  return fromSpace(space, [h, s, v], a);
}

// ---- the simulation ----

// a weighted pick from an icon or icon_state list
const pick = (v, R) => {
  if (!v?.list?.length) return null;
  const total = v.list.reduce((s, [, w]) => s + w, 0);
  let x = R() * total;
  for (const [it, w] of v.list) { x -= w; if (x < 0) return it; }
  return v.list[v.list.length - 1][0];
};

function spawn(set, R, now, birth) {
  const V = set.vars;
  const p = {
    birth, last: birth,
    life: V.lifespan ? sampleNum(V.lifespan, R) : set.count / (set.spawning || 1),
    fade: V.fade ? sampleNum(V.fade, R) : 0,
    fadein: V.fadein ? sampleNum(V.fadein, R) : 0,
    pos: sampleVec(V.position, R), vel: sampleVec(V.velocity, R), acc: [0, 0, 0],
  };
  if (set.gradient) { p.cx = sampleNum(V.color, R); p.cchange = sampleNum(V.color_change, R); } else p.rgba = sampleColor(V.color, R);
  const f = sampleNum(V.friction, R);
  p.friction = Math.max(0, Math.min(1, f));
  const sc = V.scale ? sampleVec(V.scale, R) : [1, 1];
  p.scale = [sc[0], sc[1]];
  const gr = sampleVec(V.grow, R);
  p.grow = [gr[0], gr[1]];
  p.rot = sampleNum(V.rotation, R);
  p.spin = sampleNum(V.spin, R);
  if (V.icon) { p.icon = pick(V.icon, R); p.state = V.icon_state ? pick(V.icon_state, R) ?? '' : ''; }
  return p;
}

// one particle brought to `now` (0x279fe0): false when it died (lifespan over, or outside the
// bounds)
function update(set, p, R, now) {
  const age = now - p.birth;
  // (a lifespan of 15 shows ages 0..14: renderworld probe part_physics)
  if (age >= p.life - 1e-4) return false;
  let alpha = 1;
  if (p.fade > 0) alpha = Math.min(1, (p.life - age) / p.fade);
  if (p.fadein > 0) alpha *= Math.min(1, age / p.fadein);
  p.alpha = Math.max(0, alpha);
  const dt = now - p.last;
  // (in float32, as the reference client adds it: five steps of 0.1 make 0.5, the middle stop exactly)
  if (set.gradient) { p.cx = Math.fround(p.cx + Math.fround(dt * p.cchange)); p.rgba = gradientColor(set.gradient, p.cx); }
  const g = set.gravity, drift = set.vars.drift;
  // steps of at most 1 tick (a long gap halved until it's 4 or less): friction sheds velocity
  // and drift's acceleration ((1 - friction)^h), drift adds to the acceleration, then exact
  // constant-acceleration motion over the step
  for (let rem = dt; rem > 0;) {
    const h = rem > 4 ? rem * 0.5 : Math.min(rem, 1);
    if (p.friction) { const k = h === 1 ? 1 - p.friction : (1 - p.friction) ** h; for (let i = 0; i < 3; i++) { p.vel[i] *= k; p.acc[i] *= k; } }
    if (drift) { const d = sampleVec(drift, R); for (let i = 0; i < 3; i++) p.acc[i] += d[i] * h; }
    for (let i = 0; i < 3; i++) {
      const a = g[i] + p.acc[i];
      p.pos[i] += (p.vel[i] + a * h * 0.5) * h;
      p.vel[i] += a * h;
    }
    rem -= h;
  }
  if (p.icon != null) { p.rot += p.spin * dt; p.scale[0] += p.grow[0] * dt; p.scale[1] += p.grow[1] * dt; }
  for (let i = 0; i < 3; i++) if (p.pos[i] < set.bound1[i] || p.pos[i] > set.bound2[i]) return false;
  p.last = now;
  return true;
}

// The set's particles `t` ticks after it arrived: [{pos, rgba, alpha, icon, state, scale, rot}],
// oldest first. A set that never runs out of room (spawning × lifespan <= count) is simulated
// over its last lifespan only, from empty (what lives at t was born after t minus the longest
// lifespan). A full set comes in waves (it spawns only when particles die: the testworld smoke,
// 20 at most, 2 a tick, living 15 ticks), whose phase goes back to the set's arrival: it is
// simulated from the arrival, or from a whole number of lifespans after it (3000 to 6000 ticks
// back; never more than 6000 ticks).
// segs: the set as the server changed it, [{set, from}] (from: ticks since the first one arrived,
// ascending; t counts from there too): the reference client keeps the particles it has, and each frame
// spawns and moves them by the vars it has then (renderworld probe n3_change). adds: [{tick, n}],
// .add-particles batches (n more pending spawns at the first frame from then on: probe n3_add).
export function simulate(set, t, { seed = 1, step = 1, segs = null, adds = null } = {}) {
  return simAdvance(simStart(set, t, { seed, step, segs }), t, adds);
}

// The simulation as a state that can be carried forward (simulate() is simStart then one
// simAdvance; a renderer drawing every frame advances the same state from moment to moment,
// which is what the reference client does: its particles go on, they aren't drawn anew).
// simStart(set, t, {seed, step, segs}) -> the state at the frame simulate() starts from for t
export function simStart(set, t, { seed = 1, step = 1, segs = null } = {}) {
  const S = segs || [{ set, from: 0 }];
  const lifeOf = (st) => { const V = st.vars; return !V.lifespan ? st.count / (st.spawning || 1) : V.lifespan.const ? V.lifespan.a : Math.max(V.lifespan.a ?? 0, V.lifespan.b ?? 0, 1); };
  const maxLife = Math.max(...S.map((g) => lifeOf(g.set)));
  const full = S.some((g) => g.set.spawning * lifeOf(g.set) > g.set.count);
  const start = Math.max(t - 6000, full ? Math.floor(Math.max(0, t - 3000) / Math.max(maxLife, step)) * Math.max(maxLife, step) : t - Math.min(t, Math.max(step, maxLife + 2 * step)));
  // (from a frame boundary; the random numbers by the object and that frame, so a later render
  // shows other particles, the same render the same ones)
  const f0 = Math.max(0, Math.floor(start / step + 1e-9));
  const R = rng((seed ^ Math.imul(f0 + 1, 0x9e3779b1)) >>> 0);
  const now = f0 * step;
  return { R, step, S, now, acc: 0, k0: 0, live: [], addLo: now - 1e-9, maxLife, full };
}

// the state brought to t (ticks, as simulate's; never back): its live particles, oldest first.
// segs: the set's chain again when the server changed it since (the same segments first);
// adds: [{tick, n}] (each counted once: those after the moment the state is at); stop(): asked
// after each step, true to stop there (a time budget: the state is then short of t)
export function simAdvance(st, t, adds = null, segs = null, stop = null) {
  if (segs) st.S = segs;
  const { R, step, S, live } = st;
  let { now, acc, k0 } = st;
  // (the first frame: one step's worth of spawning)
  while (now < t - 1e-9) {
    const dt = Math.min(step, t - now);
    now += dt;
    while (k0 + 1 < S.length && S[k0 + 1].from <= now + 1e-9) k0++;
    const cur = S[k0].set;
    let k = 0;
    for (let i = 0; i < live.length; i++) if (update(cur, live[i], R, now)) live[k++] = live[i];
    live.length = k;
    acc += dt * cur.spawning;
    // (.add-particles batches from the last step's moment to this one)
    if (adds) for (const a of adds) if (a.tick > st.addLo && a.tick <= now + 1e-9) acc += a.n;
    st.addLo = now + 1e-9;
    const n = Math.floor(acc + 1e-5), gap = n > 1 ? dt / acc : dt;
    if (live.length >= cur.count) acc -= Math.floor(acc);   // (no room: the pending count drops under 1)
    while (acc >= 1 - 1e-5 && live.length < cur.count) {
      acc -= 1;
      const p = spawn(cur, R, now, now - gap * Math.max(0, acc));
      if (update(cur, p, R, now)) live.push(p);
    }
    if (stop && stop()) break;
  }
  st.now = now; st.acc = acc; st.k0 = k0;
  return live;
}

// does drawing this set depend on random numbers?
export const isRandom = (set) => Object.values(set.vars).some(random);

// a set's transform applied to a position: rows of 2 (2D: a, d, b, e, c, f), 3 or 4 (with the
// perspective divide), as the wire gives them
// (a 3x3 list has no translation row; a 3x4 one's 4th row is it: renderworld part_proj). -> [x,
// y, w] (w: the divisor, 1 but for a 4x4 projection)
function project(m, [x, y, z]) {
  if (!m) return [x, y, 1];
  const cols = m.length <= 6 ? 2 : m.length <= 12 ? 3 : 4;
  const row = (i) => m.slice(i * cols, i * cols + cols);
  const v = cols === 2 ? [x, y, 1] : [x, y, z, 1];
  const o = new Array(cols).fill(0);
  v.forEach((s, i) => { const r = row(i); for (let c = 0; c < cols; c++) o[c] += s * (r[c] ?? 0); });
  if (cols === 4 && o[3] && o[3] !== 1) return [o[0] / o[3], o[1] / o[3], o[3]];
  return [o[0], o[1], 1];
}

// The draw-list entries of an atom's particle set at `ms` (epoch ms): dots (1x1 fills) and icon
// particles (their icon, scaled and turned about its centre), inside the set's width x height
// box centred on the atom's icon. base: {x, y, w, h} (the atom's icon box, map pixels, y up),
// make(props) -> an entry. -> {entries, random}
export function particleEntries(set, base, make, { ms = Date.now(), seed = 1, step = 1 } = {}) {
  const m = particleMoment(set, ms, step);
  const live = simulate(set, m.t, { seed, step, segs: m.segs, adds: m.adds });
  return { entries: particleEntriesOf(set, base, make, live), random: isRandom(set), n: live.length };
}

// The moment a set is drawn at, at `ms` (epoch ms): {t (ticks: the reference client draws the state of
// its last frame, whole steps since the set arrived, or since the first of the sets it replaced),
// segs (the chain of sets it replaced, or null), adds (its .add-particles batches, or null)}
export function particleMoment(set, ms, step = 1) {
  const chain = [];
  for (let q = set; q; q = q.prev) chain.unshift(q);
  const t00 = chain[0].t ?? ms, tick = (x) => Math.max(0, ((x ?? ms) - t00) / TICK_MS);
  const t = Math.floor(tick(ms) / step + 1e-9) * step;
  const adds = chain.flatMap((q) => (q.adds || []).map((a) => ({ tick: tick(a.t), n: a.n })));
  return { t, segs: chain.length > 1 ? chain.map((q) => ({ set: q, from: tick(q.t) })) : null, adds: adds.length ? adds : null, t00 };
}

// The draw-list entries of a set's live particles (simulate's, or simAdvance's)
export function particleEntriesOf(set, base, make, live) {
  // the box: as wide and high as the set's width and height, but at least the icon's size,
  // centred on the icon; positions from width / 2 and height / 2 off its top-left (a 16 high
  // set on a 32x32 icon: y 0 is 8 below the icon's top: renderworld probe part_physics)
  const W = set.width, H = set.height, BW = Math.max(W, base.w), BH = Math.max(H, base.h);
  const left = base.x + base.w / 2 - BW / 2, top = base.y + base.h / 2 + BH / 2;
  const cx = left + W / 2, cy = top - H / 2;
  const entries = [], box = [left, top - H, left + W, top];
  live.forEach((p, i) => {
    if (p.alpha <= 0) return;
    const [x, y] = project(set.transform, p.pos), [x0, y0] = p.pos;
    const c = p.rgba;
    if (p.icon == null) {
      // a dot: the box's pixel at (W/2 + x, H/2 - y) from its top-left, clipped to the box
      // (renderworld part_fixed)
      // (rounded: renderworld probe part_physics, half-pixel positions round up)
      const col = Math.floor(W / 2 + x + 0.5), row = Math.floor(H / 2 - y + 0.5);
      if (col < 0 || row < 0 || col >= W || row >= H) return;
      entries.push(make({ i, fill: [c[0], c[1], c[2], 255], fillSize: [1, 1], x: left + col, y: top - row - 1, color: [1, 1, 1, (c[3] / 255) * p.alpha] }));
      return;
    }
    // (turned clockwise, then scaled along the map's axes: renderworld part_fixed's glyph)
    const r = (p.rot * Math.PI) / 180, cs = Math.cos(r), sn = Math.sin(r), [sx, sy] = p.scale;
    const plain = sx === 1 && sy === 1 && !(p.rot % 360);
    const transform = plain ? null : [sx * cs, sx * sn, 0, -sy * sn, sy * cs, 0], color = [c[0] / 255, c[1] / 255, c[2] / 255, (c[3] / 255) * p.alpha];
    // The reference client's draw (the client's drawing library 0x1011d6c0, fx.mjs particleAniso): at the position rounded
    // half to even (renderworld probe part_icons: (0.5, 0.5) is drawn at (0, 0)), into the atom's
    // temporary surface (the set's box), sampled by llvmpipe's anisotropic filter. Through the
    // set's transform: its batch matrix turns, scales and projects the quad (each corner divided
    // by its own w) about the set's centre, the half-pixel shift inside it (renderworld part_proj)
    const rx = roundEven(x0), ry = roundEven(y0), hx = Math.trunc(W / 2), hy = Math.trunc(H / 2);
    const T = set.transform, z = p.pos[2];
    // (D3DX's TransformCoord: the sums, then times its approximate 1/w: 1 - 2^-24 for w 1)
    const f32 = Math.fround, RW = f32(1 - 2 ** -24);
    const batch = T ? (X, Y) => { const [qx, qy, w] = project(T, [X, -Y, z]), k = f32(RW / w); return [f32(f32(f32(qx * w) + f32((hx + 0.5) * w)) * k), f32(f32(f32(-qy * w) + f32((hy + 0.5) * w)) * k)]; } : null;
    entries.push(make({ i, icon: p.icon, state: p.state, centreAt: [left + hx + rx, top - hy + ry], clip: box, transform, color, aniso: { W: BW, H: BH, cx: hx, cy: hy, rx, ry, ...(batch ? { batch } : {}) } }));
  });
  return entries;
}

// to the nearest integer, ties to even (the client's drawing library 0x1011f680)
const roundEven = (v) => { const r = Math.round(v); return Math.abs(v % 1) === 0.5 && r & 1 ? r - 1 : r; };

// how far (pixels) a set can draw from its atom's centre: half its box
export const particleReach = (set) => Math.max(set.width, set.height) / 2;
