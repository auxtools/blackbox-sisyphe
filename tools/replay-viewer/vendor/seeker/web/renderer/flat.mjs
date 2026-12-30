// The flat renderer's view of a draw list (docs/web/PLAN.md, MVP: "The renderer, flat"). The
// shared draw list (its `top`: plane masters holding their planes' entries, relays, groups) in
// its own order, turned into one sequence of plain draws: no plane surfaces, no render targets,
// no filters. Pure: runs in the browser and in Node (the tests draw the same sequence on the CPU).
//
// What is drawn:
// - A plane master drawn in place (no render_target, or one not starting with "*"), with blend
//   default or overlay: its plane's entries, in order. A relay (an entry whose render_source names
//   a plane master's render_target) with blend default or overlay draws that plane's entries where
//   it stands. A MULTIPLY relay of a plane holding things of its own (not relays) draws that plane
//   as it is: multiplied onto white, that is what shows (tgstation's parallax over its white space
//   plane; multiply: 'skip' leaves it out). Relays with any other blend (ADD included: a whole
//   plane added is lighting's business), their planes and everything only they show are left
//   out: tgstation's lighting, light masks and emissives, so the station shows fully lit.
// - A plane master's colour (and a relay's) tints what its plane draws; its filters are left out,
//   except an alpha mask, which leaves the plane out (it can't be right without it). Plane and
//   relay transforms are left out (lower levels drawn flat).
// - An entry: its icon state, dir, frame, position, colour or colour matrix, alpha, transform,
//   blend default/overlay or ADD (other blends: left out); its own filters left out; a render
//   target with a "*" name, a render_source copy and maptext alone draw nothing here.
// - A KEEP_TOGETHER group: its members one by one, the owner's colour, alpha, transform and blend
//   folded into each (the owner's transform turns about the owner's icon centre).
//
// flatten(list, { sizeOf(icon) -> [w, h] | null, tile: [w, h], background: [r, g, b, a], multiply,
//   screen: [x, y, w, h] (the view's map pixels: where a multiplied plane's black surface goes) })
// -> { records, picks, skipped: { planes: Set, entries: number } }
//   record: { icon, state, dir, prev, x, y, m (null or the colour step: 20 numbers, rows r, g, b,
//   a, constant, applied to straight colour), tf (null or [a, b, c, d, e, f] about the icon's
//   centre, y up), blend (0 or 2), point, fill ([r, g, b, a] 0..255) and fw, fh for a solid
//   rectangle, t0, clock0, flick (the animation's start: sheets.entryFrame), pick (index in picks,
//   or -1), e (the source entry) }
//   pick: { kind, id, name, screen, mo (mouse_opacity 0, 1, 2), anchors: [[x, y]] (where the
//   atom is drawn: its icon's bottom-left, map pixels; several for a screen object over a range) }

const ID = [1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 0, 0, 0, 0];
const PIXEL_SCALE = 512, PLANE_MASTER_BIT = 128;

import { cmOfColor as matOfColor, cmCompose as matCompose } from '../../core/view/drawlist.mjs';
export { matOfColor, matCompose };
// an entry's colour step as {color} (multipliers) or {matrix}; combining two: matrices compose,
// multipliers multiply
const shadeOf = (e) => (e.matrix ? { matrix: e.matrix } : e.color ? { color: e.color } : null);
function shadeThen(a, b) {
  if (!a) return b;
  if (!b) return a;
  if (a.matrix || b.matrix) return { matrix: matCompose(a.matrix || matOfColor(a.color), b.matrix || matOfColor(b.color)) };
  return { color: a.color.map((v, i) => v * b.color[i]) };
}
const shadeMatrix = (s) => (!s ? null : s.matrix ? s.matrix : s.color.every((v) => v === 1) ? null : matOfColor(s.color));

// mouse_opacity from an appearance's flags (bits 12-13: 0 -> 1, 1 -> 2, 3 -> 0)
export const mouseOpacity = (app) => { const v = ((app?.flags ?? 0) >>> 12) & 3; return v === 3 ? 0 : v === 1 ? 2 : 1; };

const isPart = (path) => /> (overlay|underlay) \d+$/.test(path || '') || /> image /.test(path || '');

export function flatten(list, { sizeOf = () => null, tile = [32, 32], background = [0, 0, 0, 255], multiply = 'draw', screen = null } = {}) {
  const top = Array.isArray(list) ? list : list.top;
  const targets = new Map(), masters = [];
  for (const e of top) if (e.pm) { masters.push(e); if (e.rt && !targets.has(e.rt)) targets.set(e.rt, e); }
  const records = [], skipped = { planes: new Set(), entries: 0 };
  const clicks = clickRules(list), picks = clicks.picks;
  const size = (icon) => sizeOf(icon) || tile;
  const masked = (pm) => (pm.filters || []).some((f) => f.type === 7);
  // (planes being drawn: a relay cycle draws nothing more)
  const open = new Set();

  const plane = (pm, outer) => {
    if (masked(pm) || ((pm.color?.[3] ?? 1) === 0 && !pm.matrix) || open.has(pm)) { skipped.planes.add(pm.plane); return; }
    open.add(pm);
    const sh = shadeThen(shadeOf(pm), outer);
    for (const k of pm.kids) entry(k, sh, null);
    open.delete(pm);
  };

  // g: the KEEP_TOGETHER owner whose group this entry is drawn in ({ owner, shade, tf, blend })
  const entry = (e, outer, g) => {
    if (e.pm) return;
    if (e.rs) {
      const t = targets.get(e.rs);
      if (t?.pm && (e.blend || 0) <= 1) plane(t, shadeThen(shadeOf(e), outer));
      // (a plane of its own things multiplied onto what is under it: drawn as it is, which is
      // what multiplying onto white gives; tgstation's parallax over its white space plane. A
      // plane made only of relays (light masks, lighting) stays out)
      else if (t?.pm && e.blend === 4 && multiply === 'draw' && t.kids.length && t.kids.every((k) => !k.rs)) {
        // (its surface starts black under the screen, as a plane surface multiplied onto white
        // shows: what it adds (tgstation's star layers, ADD) lands on black)
        if (screen) push({ kind: 'cover', path: `plane ${t.plane} (black)`, x: screen[0], y: screen[1], plane: t.plane }, { fill: [0, 0, 0, 255], fw: screen[2], fh: screen[3] }, null, null, 0);
        plane(t, shadeThen(shadeOf(e), outer));
      }
      else { skipped.entries++; if (t?.pm) skipped.planes.add(t.plane); }
      return;
    }
    if (e.rt && e.rt[0] === '*') return;
    if (e.group && !g?.inside?.has(e)) {
      const own = { owner: e, shade: shadeThen(shadeOf(e), outer), tf: e.transform || null, blend: e.blend || 0, inside: new Set([e]) };
      for (const m of e.group) {
        if (m === e) record(e, own.shade, own, true);
        else if (!m.pm) entry(m, own.shade, own);
      }
      return;
    }
    record(e, shadeThen(shadeOf(e), outer), g, false);
  };

  const record = (e, sh, g, plain) => {
    if (e.cover) { push(e, { fill: e.fill || [background[2], background[1], background[0], 255], fw: tile[0], fh: tile[1] }, null, null, 0); return; }
    if (e.fill) { push(e, { fill: e.fill, fw: e.fillSize?.[0] || 1, fh: e.fillSize?.[1] || 1 }, sh, e.transform, e.blend || 0); return; }
    if (e.icon == null) return;
    const blend = (plain ? 0 : e.blend || 0) || g?.blend || 0;
    if (blend > 2) { skipped.entries++; return; }
    let tf = plain ? null : e.transform || null;
    if (g?.tf) tf = foldGroup(e, tf, g);
    push(e, null, sh, tf, blend <= 1 ? 0 : 2);
  };

  // the owner's transform (about its icon's centre) after the member's own (about its centre):
  // one transform about the member's centre
  const foldGroup = (m, tm, g) => {
    const [gw, gh] = size(g.owner.icon), [mw, mh] = size(m.icon);
    const [a, b, c, d, e, f] = g.tf, [A, B, C, D, E, F] = tm || [1, 0, 0, 0, 1, 0];
    const dx = m.x + mw / 2 - (g.owner.x + gw / 2), dy = m.y + mh / 2 - (g.owner.y + gh / 2);
    return [a * A + b * D, a * B + b * E, a * C + b * F + c + (a - 1) * dx + b * dy,
      d * A + e * D, d * B + e * E, d * C + e * F + f + d * dx + (e - 1) * dy];
  };

  const push = (e, fill, sh, tf, blend) => {
    const app = e.app || {};
    records.push({ icon: fill ? null : e.icon, state: e.state || '', dir: e.dir || 2, prev: e.prevDir, x: e.x, y: e.y,
      m: shadeMatrix(sh), tf: tf && !isIdentity(tf) ? tf : null, blend, point: !!(e.aflags & PIXEL_SCALE),
      ...(fill || {}), t0: app._t0 ?? null, clock0: app._clock0 ?? null, flick: !!app._flick, pick: pickIndex(e), e });
  };

  const pickIndex = clicks.index;

  for (const e of top) {
    if (e.pm) {
      if (e.rt && e.rt[0] === '*') continue;
      if ((e.blend || 0) > 1) { skipped.planes.add(e.plane); continue; }
      plane(e, null);
    } else entry(e, null, null);
  }
  for (const r of records) if (r.pick >= 0 && !clicks.keeps(r.pick, r.e, r.x, r.y)) r.pick = -1;
  clicks.finish();
  const out = { records, picks, skipped, grab: clicks.grab };
  // (the list it came from, for picking by the full rules: not in the JSON)
  Object.defineProperty(out, 'list', { value: list, enumerable: false });
  return out;
}

// ---- clicks: which atom a drawn entry stands for, by the click code's rules (the reference
// client's clicks, checked: core/render/debug.mjs hitMap)
// - covers, particles, areas, entries with no id, and entries on a plane whose master has
//   mouse_opacity 0 take none; a nameless thing on the map takes none (a screen object or a
//   vis_contents member does);
// - a relay (a screen object whose render_source names a plane master's render_target) without
//   PASS_MOUSE, and not mouse_opacity 0, takes the clicks of the things on that plane: a pick's
//   `as` names the relay's pick;
// - the highest plane master with mouse_opacity 2 takes every click nothing on its plane or above
//   takes (`grab`: {pick, plane}).
const PASS_MOUSE = 1024;
// every entry of a list (plane masters' kids and groups' members included), once
function eachEntry(top, fn) {
  const seen = new Set();
  const go = (e) => {
    if (seen.has(e)) return;
    seen.add(e); fn(e);
    if (e.kids) for (const k of e.kids) go(k);
    if (e.group) for (const m of e.group) go(m);
  };
  for (const e of top) go(e);
}

export function clickRules(list) {
  const top = Array.isArray(list) ? list : list.top;
  const masters = top.filter((e) => e.pm);
  const transparent = new Set(masters.filter((m) => mouseOpacity(m.app) === 0).map((m) => m.plane));
  const planeOfTarget = new Map();
  for (const m of masters) if (m.rt && !planeOfTarget.has(m.rt)) planeOfTarget.set(m.rt, m.plane);
  const relayOf = new Map();
  let grabPm = null;
  for (const m of masters) if (mouseOpacity(m.app) === 2 && (!grabPm || m.plane > grabPm.plane)) grabPm = m;
  eachEntry(top, (e) => {
    if (e.rs && !e.pm && e.screen && planeOfTarget.has(e.rs) && !(e.aflags & PASS_MOUSE) && mouseOpacity(e.app) !== 0) relayOf.set(planeOfTarget.get(e.rs), e);
  });
  const picks = [], pickOf = new Map();
  const make = (e) => {
    const key = `${e.screen ? 's' : 'm'}:${e.kind}:${e.id}`;
    let i = pickOf.get(key);
    if (i == null) { i = picks.length; picks.push({ kind: e.kind, id: e.id, name: e.name || '', screen: !!e.screen, mo: 1, anchors: [], key, rooted: false, plane: e.plane ?? 0, tile: e.tile || null }); pickOf.set(key, i); }
    return i;
  };
  // the atom an entry belongs to (an index in picks), or -1
  const index = (e) => {
    if (e.cover || e.particle || e.kind === 'area' || e.id == null || transparent.has(e.plane)) return -1;
    const i = make(e), p = picks[i];
    // (where the atom itself is drawn: the entry's anchor when the draw list gives one, else its
    // own entry's place; its mouse_opacity and its plane, from its own entry)
    if (e.anchor && !p.anchors.some((a) => a[0] === e.anchor[0] && a[1] === e.anchor[1])) p.anchors.push(e.anchor);
    if (!isPart(e.path) && e.app) {
      const wz = e.app.icon_wz || [0, 0];
      if (!e.anchor) p.anchors.push([e.x + wz[0], e.y + wz[1]]);
      if (!p.rooted) { p.mo = mouseOpacity(e.app); p.plane = e.plane ?? 0; p.rooted = true; }
    }
    return i;
  };
  // after the walk, per drawn entry: may its pick take clicks (a thing with no own entry anchored
  // at its tile's corner, else its first part; a nameless thing on the map takes none)
  const keeps = (i, e, x, y) => {
    const p = picks[i];
    if (!p.anchors.length) p.anchors.push(e.base ? [...e.base] : [x, y]);
    return !!(p.name || p.screen || /> vis/.test(e.path || ''));
  };
  const out = { picks, index, keeps, make, relayOf, grab: null };
  if (grabPm) { const j = make(grabPm); picks[j].anchors.push([grabPm.x || 0, grabPm.y || 0]); out.grab = { pick: j, plane: grabPm.plane }; }
  out.finish = () => {
    // (a relay without PASS_MOUSE takes its plane's things' clicks; screen objects keep theirs)
    if (relayOf.size) for (let i = 0, n = picks.length; i < n; i++) {
      const p = picks[i], r = !p.screen && relayOf.get(p.plane);
      if (r) { const j = make(r); if (!picks[j].anchors.length) picks[j].anchors.push([r.x, r.y]); p.as = j; }
    }
  };
  return out;
}

// The list as the click code sees it, for picking (pick.mjs): what may take a click at a point,
// in draw order, whether or how it reaches the picture. Unlike flatten():
// - every plane master's entries in place, in the list's order, once: those drawn only through
//   relays or render targets, with any blend, filters or masks, or a colour with no alpha, too
//   (the click code hit-tests things, not the picture's pixels);
// - a render_source copy of a thing (not a plane) is its source's picture at the copy's place,
//   hit on the source's opaque pixels; the copy takes the click, or its source with PASS_MOUSE;
// - a KEEP_TOGETHER group's members one by one, the owner's transform folded in at pick time;
// - with a plane master of mouse_opacity 2 (grab), what is under its plane is left out;
// - the map's own turfs come first (under everything): a turf takes a click only where nothing
//   else does (the click code never lets a turf cover a thing), screen objects on a plane under
//   the turfs' first (they take none where a turf is).
// Only the structure is kept: positions, transforms, states are read off the entries at pick time
// (animation changes them in place). -> { items: [{e, plain, g (the group: {owner, tf}), dx, dy,
// pick, src (a copy's source entry)}], picks, grab }
export function pickList(list) {
  const top = Array.isArray(list) ? list : list.top;
  const targets = new Map();
  if (list.targets instanceof Map) for (const [k, e] of list.targets) targets.set(k, e);
  else eachEntry(top, (e) => { if (e.rt && !targets.has(e.rt)) targets.set(e.rt, e); });
  const clicks = clickRules(list), items = [];
  const grab = clicks.grab;
  const under = (e) => grab && (e.plane ?? 0) < grab.plane;
  const item = (e, plain, g, dx, dy, pick) => {
    if (e.cover || e.particle || (e.icon == null && !e.fill)) return;
    const i = pick ?? clicks.index(e);
    if (i < 0) return;
    items.push({ e, plain, g, dx, dy, pick: i });
  };
  const entry = (e, g, depth = 0) => {
    if (e.pm || under(e)) return;
    if (e.rs) {
      const t = targets.get(e.rs);
      if (!t || t.pm || depth > 2 || mouseOpacity(e.app) === 0) return;
      // (a copy of a thing: its source's picture where the copy stands, the copy's pick; with
      // PASS_MOUSE the source's)
      const i = clicks.index(e);
      if (i < 0) return;
      if (e.aflags & PASS_MOUSE) { const j = clicks.make(t); clicks.picks[j].anchors.push([t.x, t.y]); clicks.picks[i].as = j; }
      const dx = e.x - t.x, dy = e.y - t.y;
      const parts = t.group || [t];
      const own = t.group ? { owner: t, tf: t.transform || null } : null;
      for (const m of parts) {
        if (m.pm || m.rs || m.cover || m.particle || (m.icon == null && !m.fill)) continue;
        items.push({ e: m, plain: m === t && !!own, g: own, dx, dy, pick: i, src: t });
      }
      return;
    }
    if (e.rt && e.rt[0] === '*') return;
    if (e.group && !g?.inside?.has(e)) {
      const own = { owner: e, tf: e.transform || null, inside: new Set([e]) };
      for (const m of e.group) {
        if (m === e) item(e, true, own, 0, 0);
        else entry(m, own, depth);
      }
      return;
    }
    item(e, false, g, 0, 0);
  };
  for (const e of top) {
    if (e.pm) { if (!under(e)) for (const k of e.kids) entry(k, null); }
    else entry(e, null);
  }
  // (the map's own turfs take a click only where nothing else does: they are under everything,
  // except screen objects on a plane under theirs, which take none there)
  const ownTurf = (e) => e.kind === 'turf' && !e.screen && !/> vis/.test(e.path || '');
  let turfPlane = Infinity;
  for (const it of items) if (ownTurf(it.e) && !isPart(it.e.path)) turfPlane = Math.min(turfPlane, it.e.plane ?? 0);
  const low = [], turfs = [], rest = [];
  for (const it of items) {
    if (!clicks.keeps(it.pick, it.e, it.e.x + it.dx, it.e.y + it.dy)) continue;
    (ownTurf(it.e) ? turfs : it.e.screen && (it.e.plane ?? 0) < turfPlane ? low : rest).push(it);
  }
  clicks.finish();
  return { items: [...low, ...turfs, ...rest], picks: clicks.picks, grab };
}

// the owner's transform (about its icon's centre) after the member's own (about its centre): one
// transform about the member's centre. sizeOf(icon) -> [w, h]
export function foldGroupTf(m, tm, owner, otf, sizeOf) {
  const [gw, gh] = sizeOf(owner.icon), [mw, mh] = sizeOf(m.icon);
  const [a, b, c, d, e, f] = otf, [A, B, C, D, E, F] = tm || [1, 0, 0, 0, 1, 0];
  const dx = m.x + mw / 2 - (owner.x + gw / 2), dy = m.y + mh / 2 - (owner.y + gh / 2);
  return [a * A + b * D, a * B + b * E, a * C + b * F + c + (a - 1) * dx + b * dy,
    d * A + e * D, d * B + e * E, d * C + e * F + f + d * dx + (e - 1) * dy];
}

const isIdentity = (t) => t[0] === 1 && t[1] === 0 && t[2] === 0 && t[3] === 0 && t[4] === 1 && t[5] === 0;
export { ID as IDENTITY_MATRIX };

// icon-x / icon-y of map point (px, py) (map pixels, y up) in a pick: from its anchor (the one
// whose icon box holds the point, else the nearest below-left of it), 1-based
export function iconPoint(p, px, py, [w, h] = [32, 32]) {
  let best = p.anchors[0];
  for (const a of p.anchors) if (px >= a[0] && py >= a[1] && px < a[0] + w && py < a[1] + h) { best = a; break; }
  return [Math.floor(px - best[0]) + 1, Math.floor(py - best[1]) + 1];
}
