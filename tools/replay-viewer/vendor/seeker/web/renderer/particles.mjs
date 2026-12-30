// Particle sets, simulated per frame. A draw list built with `particleSets` (core/view/drawlist.mjs)
// has one entry per set instead of one per particle: {pset (the set), pbase (the atom's icon box the
// set is centred on, map pixels, y up, as the list was built), pseed, pstep}. expandSet gives the
// set's particles at the frame's moment as plain entries (dots: 1x1 fills; icon particles: their
// icon, colour, transform and the set's clip box), which the walk draws like any other
// (compose.mjs drawEntry), so the list needn't be rebuilt while the particles move.
//
// The simulation is the shared one (core/view/particles.mjs), carried forward from moment to
// moment (simAdvance) rather than run again from its start each time: the same particles go on, as
// in the reference client, and a frame costs one step of the set (or nothing between steps). The
// first moment drawn is exactly what the list gives per particle (particleEntries); a set without
// randomness stays so; a random one goes on with its own particles from there. Going back in time,
// a long gap (more than the set's lifespan) or another seed starts again as particleEntries does.
//
// expandSet(e, timeMs, sizeOf) -> [entry] (cached per entry and moment: the same array between
// steps). sizeOf(entry) -> [w, h] of an icon (its sheet's cell, or the tile while it loads).
import { simStart, simAdvance, particleMoment, particleEntriesOf } from '../../core/view/particles.mjs';
import { cmOfColor, cmCompose } from '../../core/view/drawlist.mjs';

// the simulation of a set (the newest of its chain): {st, seed, step, t00, len (the chain's length)}
const sims = new WeakMap();
// the last expansion of an entry: {t, x, y, color, matrix, list, set}
const cache = new WeakMap();
// counters, for a look (stats): expansions, cached answers, steps simulated, restarts, frames a
// set was drawn short of its moment (catching up)
export const particleStats = { expanded: 0, cached: 0, steps: 0, restarts: 0, ms: 0, behind: 0 };
// how long one set may simulate in a frame (ms; 0: no limit). A set first seen long after it
// arrived needs its past simulated (a 2500 particle snow living 600 ticks: ~0.4 s); with a budget
// it is drawn as it was at an earlier moment and catches up over the next frames instead
export const particleBudget = { ms: 4 };
const clock = () => (typeof performance !== 'undefined' ? performance.now() : Date.now());

// a set's live particles at moment m (particleMoment's), carried on from the last moment asked
function liveAt(set, seed, step, m) {
  let sim = sims.get(set);
  // (a set the server changed: the one it replaced goes on, with the new chain)
  if (!sim && set.prev) { const old = sims.get(set.prev); if (old && old.seed === seed && old.step === step && old.t00 === m.t00) { sim = old; sims.set(set, sim); } }
  const fresh = simStart(set, m.t, { seed, step, segs: m.segs });
  // (back in time, another seed, or a gap the fresh start doesn't need the past for: from the start)
  if (!sim || sim.seed !== seed || sim.step !== step || sim.t00 !== m.t00 || m.t < sim.st.now - 1e-9 || fresh.now > sim.st.now + 1e-9) {
    if (sim) particleStats.restarts++;
    sim = { st: fresh, seed, step, t00: m.t00 };
    sims.set(set, sim);
  }
  const before = sim.st.now, end = particleBudget.ms > 0 ? clock() + particleBudget.ms : 0;
  const live = simAdvance(sim.st, m.t, m.adds, m.segs, end ? () => clock() > end : null);
  particleStats.steps += Math.max(0, Math.round((sim.st.now - before) / step));
  return live;
}

// a parallelogram (origin: the icon's bottom-left corner; axes along its width and height, map
// pixels) as the transform drawEntry applies about the quad's centre, for a quad at (x, y) w x h
function frameTransform([ox, oy], [ax, ay], [bx, by], x, y, w, h) {
  const a = ax / w, d = ay / w, b = bx / h, e = by / h;
  const cx = x + w / 2, cy = y + h / 2;
  return [a, b, ox - cx + (a * w + b * h) / 2, d, e, oy - cy + (d * w + e * h) / 2];
}

export function expandSet(e, timeMs, sizeOf) {
  const set = e.pset, step = e.pstep || 1, seed = e.pseed ?? 1;
  const m = particleMoment(set, timeMs ?? Date.now(), step);
  const c = cache.get(e);
  if (c && c.set === set && c.t === m.t && c.x === e.x && c.y === e.y && c.cd === (e.pcdir || 1) && c.color === e.color && c.matrix === e.matrix) { particleStats.cached++; return c.list; }
  const t0 = clock();
  const live = liveAt(set, seed, step, m);
  // (where the list moved the set after building it: client.pixel offsets, an animation)
  const base = e.pbase;
  // (a particle's offset from the set's place, turned as client.dir turns the map: the list turned
  // the set's own place already)
  const cd = e.pcdir || 1;
  const turn = (x, y) => (cd === 4 ? [-y, x] : cd === 2 ? [-x, -y] : cd === 8 ? [y, -x] : [x, y]);
  const at = (x, y) => { const [ox, oy] = turn(x - base.x, y - base.y); return [e.x + ox, e.y + oy]; };
  const box = (c) => { const [x0, y0] = at(c[0], c[1]), [x1, y1] = at(c[2], c[3]); return [Math.min(x0, x1), Math.min(y0, y1), Math.max(x0, x1), Math.max(y0, y1)]; };
  const tint = e.color && (e.color[0] !== 1 || e.color[1] !== 1 || e.color[2] !== 1 || e.color[3] !== 1) ? e.color : null, mat = e.matrix || null;
  const make = (q) => {
    const s = Object.create(e);
    s.pset = null; s.icon = q.icon ?? null; s.state = q.state ?? ''; s.dir = 2; s.transform = q.transform ?? null; s.clip = q.clip ? box(q.clip) : null;
    s.fill = q.fill || null; s.fillSize = q.fillSize || null;
    // (the set entry's colour, client.color's, after the particle's own)
    if (mat) { s.matrix = cmCompose(cmOfColor(q.color), mat); s.color = null; } else { s.matrix = null; s.color = tint ? q.color.map((v, i) => v * tint[i]) : q.color; }
    if (q.centreAt) {
      const [fw, fh] = sizeOf({ icon: q.icon }) || [32, 32];
      const [ccx, ccy] = at(q.centreAt[0], q.centreAt[1]);
      s.x = ccx - fw / 2; s.y = ccy - fh / 2;
      // (through the set's transform: the quad's corners as it moves them, drawn as the
      // parallelogram of three of them; a projection's fourth corner is left where that puts it)
      const g = q.aniso;
      if (g?.batch) {
        const [a, b, , d, ee] = q.transform || [1, 0, 0, 0, 1, 0], hw = fw / 2, hh = fh / 2;
        const cx = ccx, cy = ccy;
        const P = (vx, vy) => {
          const [px, py] = g.batch(a * vx - b * vy + g.rx - 0.5, -d * vx + ee * vy - g.ry - 0.5);
          return [cx + px - (g.cx + g.rx), cy - (py - (g.cy - g.ry))];
        };
        const BL = P(-hw, hh), BR = P(hw, hh), TL = P(-hw, -hh);
        s.transform = frameTransform(BL, [BR[0] - BL[0], BR[1] - BL[1]], [TL[0] - BL[0], TL[1] - BL[1]], s.x, s.y, fw, fh);
      }
    } else if (s.fill) {
      // (a dot: its pixel's corner, turned with the rest)
      const [x0, y0] = at(q.x, q.y), [x1, y1] = at(q.x + (s.fillSize?.[0] || 1), q.y + (s.fillSize?.[1] || 1));
      s.x = Math.min(x0, x1); s.y = Math.min(y0, y1);
    } else {
      // (an icon: its centre turned, the icon itself not)
      const [fw, fh] = q.icon != null ? sizeOf({ icon: q.icon }) || [32, 32] : [0, 0];
      const [ccx, ccy] = at(q.x + fw / 2, q.y + fh / 2);
      s.x = ccx - fw / 2; s.y = ccy - fh / 2;
    }
    return s;
  };
  const list = particleEntriesOf(set, base, make, live);
  // (short of the moment: not kept, the next frame goes on from there)
  const reached = sims.get(set).st.now >= m.t - 1e-9;
  if (reached) cache.set(e, { set, t: m.t, x: e.x, y: e.y, cd: e.pcdir || 1, color: e.color, matrix: e.matrix, list });
  else { cache.delete(e); particleStats.behind++; }
  particleStats.expanded++;
  particleStats.ms += clock() - t0;
  return list;
}
