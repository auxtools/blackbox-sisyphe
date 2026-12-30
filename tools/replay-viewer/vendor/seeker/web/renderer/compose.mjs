// The compositor's walk: a draw list (its `top`: plane masters holding their planes' entries,
// relays, KEEP_TOGETHER groups, render targets) turned into the frame's GPU work, in order, as our
// CPU compositor (core/render/compose.mjs) composes the same list, which is checked against the
// reference client:
// - a plane master gets a surface: its entries drawn into it, its filters, then the surface
//   composited into its parent with the plane's colour, matrix, transform and blend; one with a
//   render_target is drawn where relays (entries with that render_source) put it, and in place
//   too unless the name starts with "*";
// - a KEEP_TOGETHER group: its members into a surface, the owner's colour, transform, blend and
//   filters on the whole;
// - an entry with filters: its icon alone into a surface, the filters, then its colour and the
//   rest on the result;
// - a render target is drawn the first time something asks for it, and kept for the frame.
// Everything else is a sprite drawn straight into its target. Surfaces cover the frame (the view
// and a margin), one texel a map pixel; the frame's picture is scaled to the canvas at the end.
//
// The walk reads the entries' fields as they are now (animation patches them in place between
// frames): nothing is kept from one frame to the next but textures.
//
// walk(list, env) -> {ops, n (instances), data, root, waiting, notes, surfaces}
//   env: {frame: {x0, y0, w, h} (map pixels the surfaces cover), view: [x0, y0, x1, y1] (what shows),
//   sheets, textures, white (a 1x1 white texture), timeMs, clock0, offset(e) -> [dx, dy] | null,
//   background: [r, g, b, a], tile: [w, h], maptext (null or {get(e) -> {image, x, y, w, h}}),
//   pool (surfaces), filters (type -> apply), units, data (Float32Array, grown as needed)}
//   ops: {t: 'clear', s, rgba} | {t: 'run', s, blend, ts, from, n} | {t: 'pass', s, exec(gl)}
//        | {t: 'keep', s, box} (clear outside box)
import { filterArgs } from '../../core/view/filterargs.mjs';
import { stateOf, cellOf, entryFrame, stateCells } from './sheets.mjs';
import { STRIDE, PM, UP, STRAIGHT, LINEAR, UNPM, packQuad } from './sprites.mjs';
import { expandSet } from './particles.mjs';
import { hazePass } from './haze.mjs';

const PIXEL_SCALE = 512;
const isIdentity = (t) => !t || (t[0] === 1 && t[1] === 0 && t[2] === 0 && t[3] === 0 && t[4] === 1 && t[5] === 0);

// the colour step of a straight source (an icon): its multipliers or its colour matrix, as the
// shader's 4x5 matrix (rows r, g, b, a, constant); under BLEND_MULTIPLY the colour's rgb is first
// multiplied by its own alpha (lower alpha fades toward no change), and the draw writes straight
// colour
export function stepStraight(color, matrix, blend) {
  if (matrix) return matrix.length === 20 ? matrix : null;
  if (!color) return null;
  const [r, g, b, a] = color, k = blend === 4 && a < 1 ? a : 1;
  if (r === 1 && g === 1 && b === 1 && a === 1) return null;
  return [r * k, 0, 0, 0, 0, g * k, 0, 0, 0, 0, b * k, 0, 0, 0, 0, a, 0, 0, 0, 0];
}
// the same for a premultiplied source (a surface): multipliers scale the premultiplied colour (rgb
// by their alpha too); a matrix works on unpremultiplied colour (the UNPM flag)
export function stepPremultiplied(color, matrix) {
  if (matrix) return matrix.length === 20 ? matrix : null;
  if (!color) return null;
  const [r, g, b, a] = color;
  if (r === 1 && g === 1 && b === 1 && a === 1) return null;
  return [r * a, 0, 0, 0, 0, g * a, 0, 0, 0, 0, b * a, 0, 0, 0, 0, a, 0, 0, 0, 0];
}

export function walk(list, env) {
  const top = Array.isArray(list) ? list : list.top;
  const targets = list.targets instanceof Map ? list.targets : new Map();
  if (!(list.targets instanceof Map)) {
    for (const e of top) if (e.rt && !targets.has(e.rt)) targets.set(e.rt, e);
  }
  let root = null;
  const uses = new Map();
  const count = (name) => uses.set(name, (uses.get(name) || 0) + 1);
  const seen = new Set();
  const scan = (list) => {
    for (const e of list) {
      if (seen.has(e)) continue;
      seen.add(e);
      if (e.rs) count(e.rs);
      if (e.pm && e.rt && e.rt[0] !== '*') count(e.rt);
      for (const f of e.filters || []) if (f.render_source) count(f.render_source);
      if (e.kids) scan(e.kids);
      if (e.group) scan(e.group);
    }
  };
  scan(top);
  for (const e of targets.values()) if (!seen.has(e)) scan([e]);
  // (a target drawn straight at its one relay: an icon with no filters, group or text, a relay with
  // at most multipliers, no transform, a plain blend)
  const inlinable = (t, o, fl) => !fl && !t.filters?.length && !t.group && !t.maptext && !t.rs && t.icon != null && !t.fill && !t.cover
    && !o.matrix && isIdentity(o.transform) && (o.blend || 0) <= 1 && !(t.matrix && o.color);
  // (a KEEP_TOGETHER group drawn without a surface: the owner opaque, no filters, matrix,
  // transform or special blend; members plain blends, no planes, no matrices under a tint, no
  // nested groups)
  const flatGroup = (e, o, fl) => !fl && !o.matrix && isIdentity(o.transform) && (o.blend || 0) <= 1 && (!o.color || o.color[3] >= 1)
    && e.group.every((m) => m === e || (!m.pm && (m.blend || 0) <= 1 && !(m.matrix && o.color) && !m.rs && !(m.group && m.group !== e.group)));
  const { frame, sheets, textures, white, timeMs, clock0, offset, background, tile, maptext, pool, filters, units, lastCell = null } = env;
  const F = frame;
  let data = env.data;
  let n = 0;
  const ops = [], notes = new Map(), made = [];
  let waiting = 0, run = null;
  const note = (k) => notes.set(k, (notes.get(k) || 0) + 1);

  // ---- surfaces (logical: a pool surface, its box in map pixels [x0, y0, x1, y1) y up, or null)
  const surface = (rgba = null, why = 'other') => {
    const gs = pool.get();
    const s = { gs, box: null, bounds: null, whole: false, wide: !!rgba, why };
    made.push(s);
    ops.push({ t: 'clear', gs, s, rgba: rgba || [0, 0, 0, 0] });
    if (rgba && rgba[3]) s.box = [F.x0, F.y0, F.x0 + F.w, F.y0 + F.h];
    run = null;
    return s;
  };
  // (a surface done with: its pool surface goes back for a later one; the GPU runs the ops in order)
  const release = (s) => { if (s && !s.kept) { pool.put(s.gs); s.gs = null; } };
  const grow = (s, b) => { s.box = s.box ? [Math.min(s.box[0], b[0]), Math.min(s.box[1], b[1]), Math.max(s.box[2], b[2]), Math.max(s.box[3], b[3])] : [...b]; };
  env.surface = surface; env.release = release;

  // ---- instances, batched into runs of one target, one blend, at most `units` textures
  const emit = (s, t, blend, q) => {
    if (data.length < (n + 1) * STRIDE) { const d = new Float32Array(data.length * 2); d.set(data); data = d; }
    let slot = run && run.s === s && run.blend === blend ? run.ts.indexOf(t) : -1;
    if (slot < 0) {
      if (!run || run.s !== s || run.blend !== blend || run.ts.length >= units) { run = { t: 'run', s, gs: s.gs, blend, ts: [], from: n, n: 0 }; ops.push(run); }
      slot = run.ts.length; run.ts.push(t);
    }
    q.flags = (q.flags || 0) + 4 * slot;
    const b = packQuad(data, n, q);
    run.n++; n++;
    grow(s, b);
    return b;
  };
  // a pass (filters): breaks the current run
  // (a pass's target is cleared whole: what a pass reads and writes isn't tracked as a box)
  const pass = (s, exec) => { s.wide = true; ops.push({ t: 'pass', gs: s.gs, exec }); run = null; };
  env.pass = pass;

  // (moved: what a KEEP_TOGETHER group being drawn moves its members by: its owner's translation,
  // whole pixels; drawEntry's group)
  let moved = [0, 0];
  const pos = (e) => {
    const off = offset ? offset(e) : null;
    // (whole map pixels: a glide moves things a pixel at a time, as the reference client draws at
    // one texel a map pixel; a fraction would shift a plane's texels against its neighbours')
    return off ? [e.x + Math.round(off[0]) + moved[0], e.y + Math.round(off[1]) + moved[1]] : [e.x + moved[0], e.y + moved[1]];
  };

  // an entry's icon cell now: {t (texture), rect, w, h} or null (not loaded: counted) or {error}
  const cell = (e) => {
    const sh = sheets.get(e.icon);
    if (!sh) { waiting++; return null; }
    const st = stateOf(sh.table, e.state);
    const app = e.app || {};
    const t0 = e._t0 ?? app._t0 ?? null, c0 = e._clock0 ?? app._clock0 ?? null, flick = !!(e._flick ?? app._flick);
    const fr = st && st.frames > 1 ? entryFrame(st, c0 == null && clock0 != null ? { t0, clock0, flick } : { t0, clock0: c0, flick }, timeMs) : null;
    const c = cellOf(sh.table, st, e.dir || 2, e.prevDir, fr);
    if (!c) return { error: 'no state' };
    const img = sh.pages[c.page];
    if (!img) return { error: 'no page' };
    const a = textures.cell(img, c.sx, c.sy, c.w, c.h, () => stateCells(sh.table, st, c.page));
    if (a.wait) {
      // (its page being decoded again (its pixels were freed): the cell this entry drew last, while
      // it is still in the atlas, for the frame or two that takes: not a blink)
      const was = lastCell?.get(e);
      if (was && was.a && was.gen === was.a.gen && was.w === c.w && was.h === c.h) { textures.touch?.(was); return was; }
      waiting++; return null;
    }
    if (a.error) return { error: a.error };
    const r = { t: a.t, rect: a.rect, w: c.w, h: c.h, a: a.a, gen: a.gen };
    lastCell?.set(e, r);
    return r;
  };
  const sizeOf = (e) => { const sh = sheets.get(e.icon); return sh ? [sh.table.w, sh.table.h] : tile; };

  // ---- drawing an icon (drawImage): at (x, y), its colour step, transform about its centre, blend
  // o: {color, matrix, transform, blend, aflags, clip}
  const sprite = (dst, e, at, c, o, id = 0) => {
    const blend = o.blend || 0;
    const tf = isIdentity(o.transform) ? null : o.transform;
    let flags = 0;
    if (tf && !(o.aflags & PIXEL_SCALE)) flags |= LINEAR;
    if (blend === 4) flags |= STRAIGHT;
    return emit(dst, c.t, blend, { x: at[0], y: at[1], w: c.w, h: c.h, tf, rect: c.rect, m: stepStraight(o.color, o.matrix, blend), flags, id, clip: o.clip || null });
  };
  const fill = (dst, at, size, rgba, o) => {
    const blend = o.blend || 0;
    const [R, G, B, A] = rgba.map((v) => v / 255);
    // (the fill colour as the constant row of a white texel's step; the entry's colour after it)
    let m = [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, R, G, B, A];
    const step = stepStraight(o.color, o.matrix, blend);
    if (step) m = constThrough(m, step);
    return emit(dst, white, blend, { x: at[0], y: at[1], w: size[0], h: size[1], tf: isIdentity(o.transform) ? null : o.transform, rect: [0, 0, 1, 1], m, flags: blend === 4 ? STRAIGHT : 0, clip: o.clip || null });
  };

  // ---- a premultiplied surface into dst (compose.mjs put): its box, shifted by [dx, dy]; o: {color,
  // matrix, transform, centre, blend, aflags}
  const put = (dst, s, o, [dx, dy] = [0, 0]) => {
    const lift = !!(o.matrix && o.matrix[19] > 0);
    const b = lift || (s.whole && o.transform && s.box) ? s.bounds || [F.x0, F.y0, F.x0 + F.w, F.y0 + F.h] : s.box;
    if (!b || !s.gs) return null;
    // (read past what was drawn: the surface is cleared whole, not only over its box)
    if (b !== s.box) s.wide = true;
    const tf = isIdentity(o.transform) ? null : o.transform;
    const centre = o.centre ? [o.centre[0] + dx, o.centre[1] + dy] : [F.x0 + F.w / 2 + dx, F.y0 + F.h / 2 + dy];
    let flags = PM | UP;
    if (tf && !(o.aflags & PIXEL_SCALE)) flags |= LINEAR;
    if (o.matrix) flags |= UNPM;
    // (texels: the surface's rows from its bottom; it is sampled within the whole surface, whose
    // margin is clear)
    // (whole texels: the quad sits exactly on the surface's texel grid, or the plane would be drawn
    // a fraction of a pixel off its neighbours)
    const tx = Math.floor(b[0] - F.x0 + 1e-6), ty = Math.floor(b[1] - F.y0 + 1e-6), tw = Math.ceil(b[2] - F.x0 - 1e-6) - tx, th = Math.ceil(b[3] - F.y0 - 1e-6) - ty;
    if (tw <= 0 || th <= 0) return null;
    return emit(dst, surfTex(s.gs), o.blend || 0, { x: F.x0 + tx + Math.round(dx), y: F.y0 + ty + Math.round(dy), w: tw, h: th, tf, centre, rect: [tx, ty, tw, th], m: stepPremultiplied(o.color, o.matrix), flags });
  };
  // (a pool surface's texture as a run texture: one object each, so runs find it again)
  const surfTexs = new Map();
  const surfTex = (gs) => { let t = surfTexs.get(gs.tex); if (!t) { t = { tex: gs.tex, w: gs.w, h: gs.h }; surfTexs.set(gs.tex, t); } return t; };
  env.surfTex = surfTex;

  // where an entry may draw: its own clip (a particle set's box) and the map control's viewport for
  // map things drawn straight onto the picture (env.clip: the HUD and plane surfaces aren't clipped)
  const clipOf = (dst, e) => {
    const v = env.clip && dst === root && !((e.flags || 0) & 1) ? env.clip : null, c = e.clip || null;
    return v && c ? [Math.max(v[0], c[0]), Math.max(v[1], c[1]), Math.min(v[2], c[2]), Math.min(v[3], c[3])] : v || c;
  };
  const drawList = (dst, list) => { for (const e of list) if (e.pm) drawPlane(dst, e); else drawEntry(dst, e); };

  // ---- plane masters
  const viewBox = env.view;
  function planeSurface(pm) {
    const s = surface(null, 'plane');
    drawList(s, pm.kids);
    // (a plane keeps only the view, a tile around it when turned or scaled: what reached in from
    // outside is cleared before its filters, so it casts no shadow or glow in)
    const [mx, my] = pm.transform ? tile : [0, 0];
    const vb = [viewBox[0] - mx, viewBox[1] - my, viewBox[2] + mx, viewBox[3] + my];
    if (s.box && (s.box[0] < vb[0] || s.box[1] < vb[1] || s.box[2] > vb[2] || s.box[3] > vb[3])) {
      ops.push({ t: 'keep', gs: s.gs, box: vb }); run = null;
      s.box = [Math.max(s.box[0], vb[0]), Math.max(s.box[1], vb[1]), Math.min(s.box[2], vb[2]), Math.min(s.box[3], vb[3])];
      if (s.box[0] >= s.box[2] || s.box[1] >= s.box[3]) s.box = null;
    }
    s.whole = true; s.bounds = vb;
    const r = pm.filters?.length ? runFilters(s, pm.filters, { box: viewBox, what: `plane ${pm.plane}`, plane: true }) : s;
    // (heat haze, the client's own: haze.mjs, on the plane the app names)
    return env.haze?.sources?.length && env.haze.plane === pm.plane ? hazePass(fx, r, env.haze) : r;
  }
  function drawPlane(dst, pm) {
    if (pm.rt) {
      if (pm.rt[0] === '*') return;
      const sl = slate(pm.rt);
      if (sl) { put(dst, sl.s, { blend: pm.blend, aflags: pm.aflags }); done(pm.rt); }
      return;
    }
    if (!pm.kids.length || ((pm.color?.[3] ?? 1) === 0 && !pm.matrix)) return;
    const s = planeSurface(pm);
    put(dst, s, pm);
    release(s);
  }

  // ---- an entry (compose.mjs drawEntry)
  function drawEntry(dst, e, { plain = false, slating = false, blend0 = false, tint = null } = {}) {
    if (e.rt && e.rt[0] === '*' && !slating) return null;
    // (a particle set: its particles at the frame's moment, each drawn as an entry: particles.mjs)
    if (e.pset) { let b = null; for (const q of expandSet(e, timeMs, sizeOf)) b = drawEntry(dst, q) || b; return b; }
    const fl = plain ? null : (e.filters?.length ? e.filters : null);
    let o = plain ? { blend: 0 } : blend0 ? { ...e, blend: 0 } : e;
    // (a KEEP_TOGETHER owner's multipliers, folded in by a flat group)
    if (tint) o = { ...o, color: o.color ? o.color.map((v, i) => v * tint[i]) : tint };
    if (e.group && !plain && flatGroup(e, o, fl)) {
      // (nothing a surface would change: the members straight into dst, the owner's multipliers
      // folded into each)
      let b = null;
      const g = (m) => { const r = m === e ? drawEntry(dst, m, { plain: true, slating: true, tint: o.color }) : m.pm ? drawPlane(dst, m) : drawEntry(dst, m, { tint: o.color }); if (r) b = b ? [Math.min(b[0], r[0]), Math.min(b[1], r[1]), Math.max(b[2], r[2]), Math.max(b[3], r[3])] : r; };
      for (const m of e.group) g(m);
      return b;
    }
    if (e.group && !plain) {
      const s = surface(null, 'group');
      // (the owner's translation moves the members as they are drawn into the surface, the rest of
      // its transform turns the surface about its centre moved as much: the same picture, but the
      // surface only covers the frame, and the reference client's covers the group's bounds, so a
      // group its transform moves further than the frame's margin brings in what lies outside the
      // view.
      // tgstation's parallax layers on a moving shuttle: a grid of 480 px tiles around the view,
      // looped from 480 px off by animate(); moved after drawing, a band of space went blank)
      const tf = isIdentity(o.transform) ? null : o.transform;
      const sx = tf ? Math.round(tf[2]) : 0, sy = tf ? Math.round(tf[5]) : 0, was = moved;
      if (sx || sy) moved = [was[0] + sx, was[1] + sy];
      for (const m of e.group) {
        if (m === e) drawEntry(s, m, { plain: true, slating: true });
        else if (m.pm) drawPlane(s, m);
        else drawEntry(s, m);
      }
      s.bounds = s.box;
      const c = e.icon != null ? cell(e) : null, [x, y] = pos(e);
      moved = was;
      const [cw, ch] = c && !c.error ? [c.w, c.h] : sizeOf(e); // local: an owner whose state draws nothing still turns its group about its icon's centre (Direct3D DreamSeeker; a lying tgstation body is one)
      const centre = (c && !c.error) || e.icon != null ? [x + cw / 2, y + ch / 2] : s.box ? [(s.box[0] + s.box[2]) / 2, (s.box[1] + s.box[3]) / 2] : null; // local: (was the drawn box's centre for that owner too)
      const r = fl ? runFilters(s, fl, { box: s.box, what: e.path }) : s;
      const rest = sx || sy ? [tf[0], tf[1], tf[2] - sx, tf[3], tf[4], tf[5] - sy] : o.transform;
      const b = put(dst, r, { ...o, transform: rest, centre });
      release(r);
      return b;
    }
    if (e.rs) {
      const t = targets.get(e.rs);
      if (t && !t.pm && !slates.has(e.rs) && uses.get(e.rs) === 1 && inlinable(t, o, fl)) {
        const [x, y] = pos(e);
        const c = cell(t);
        if (!c || c.error) return null;
        // (the target's own colour, then the relay's: multipliers multiply)
        const color = t.color && o.color ? t.color.map((v, i) => v * o.color[i]) : t.color || o.color || null;
        return sprite(dst, t, [x, y], c, { color, matrix: t.matrix, transform: t.transform, blend: o.blend || 0, aflags: t.aflags });
      }
      const sl = slate(e.rs);
      if (!sl) { note(`render_source "${e.rs}": no such render target in view`); return null; }
      // (a plane's relay is placed by where it is, not by its glide: the plane's things carry their
      // own. Relays are screen objects, which move with the camera, so the camera moved every
      // relayed plane twice: the whole picture, the HUD too, swayed while walking)
      const [x, y] = sl.pm ? [e.x + moved[0], e.y + moved[1]] : pos(e);
      const shift = [x - sl.at[0], y - sl.at[1]];
      const centre = sl.box ? [(sl.box[0] + sl.box[2]) / 2, (sl.box[1] + sl.box[3]) / 2] : null;
      if (fl) {
        const s = copyOf(sl.s);
        done(e.rs);
        const r = runFilters(s, fl, { box: sl.box || s.box, what: e.path });
        const b = put(dst, r, { ...o, centre }, shift);
        release(r);
        return b;
      }
      const b = put(dst, sl.s, { ...o, centre }, shift);
      done(e.rs);
      return b;
    }
    const [x, y] = pos(e);
    // maptext over the icon (the maptext module's image, with the entry's tint)
    const text = (d, bare = false) => {
      if (!e.maptext || !maptext) return null;
      const im = maptext.get(e);
      if (!im) return null;
      const t = textures.of(im.image);
      if (t.error || t.wait) return null;
      const oo = plain || bare ? { blend: 0 } : o;
      // (the text moves with its atom's glide)
      return emit(d, t, oo.blend || 0, { x: im.x + x - e.x, y: im.y + y - e.y, w: im.w, h: im.h, rect: [0, 0, im.w, im.h], m: stepStraight(oo.color, oo.matrix, oo.blend || 0), flags: (oo.blend || 0) === 4 ? STRAIGHT : 0 });
    };
    // maptext with a transform, a colour matrix, a translucent colour or a blend past overlay: the
    // icon and its text into a surface, then that with the colour, transform and blend
    if (!plain && !fl && e.maptext && maptext && (!isIdentity(o.transform) || o.matrix || (o.color && o.color[3] < 1) || (o.blend || 0) >= 2)) {
      const s = surface(null, 'text');
      const c = e.icon != null ? cell(e) : null;
      if (c && !c.error) sprite(s, e, [x, y], c, { blend: 0 });
      text(s, true);
      s.bounds = s.box;
      const b = put(dst, s, { ...o, centre: c && !c.error ? [x + c.w / 2, y + c.h / 2] : [x + tile[0] / 2, y + tile[1] / 2] });
      release(s);
      return b;
    }
    if (e.cover) return fill(dst, [x, y], tile, e.fill || [background[2], background[1], background[0], 255], {});
    if (e.fill) return fill(dst, [x, y], e.fillSize || [1, 1], e.fill, { ...o, clip: clipOf(dst, e) });
    if (e.icon == null) return text(dst);
    const c = cell(e);
    if (!c) return text(dst);
    if (c.error) { note(`icon ${e.icon}: ${c.error}`); return text(dst); }
    if (!fl) {
      const b = sprite(dst, e, [x, y], c, { color: o.color, matrix: o.matrix, transform: o.transform, blend: o.blend, aflags: e.aflags, clip: clipOf(dst, e) });
      text(dst);
      return b;
    }
    // filtered: the icon alone into a surface, the filters, then the colour and the rest
    const s = surface(null, 'filtered');
    const box = sprite(s, e, [x, y], c, { blend: 0 });
    s.bounds = box;
    text(s, true);
    const r = runFilters(s, fl, { box, what: e.path });
    const b = put(dst, r, { ...o, centre: [x + c.w / 2, y + c.h / 2] });
    release(r);
    return b;
  }

  // a copy of a surface (a render target filtered by one of its users)
  function copyOf(src) {
    const s = surface();
    if (src.box) put(s, src, { blend: 0 });
    s.bounds = src.bounds; s.whole = src.whole;
    return s;
  }

  // ---- render targets: drawn when first asked for, kept for the frame
  const slates = new Map();
  // (a render target's surface goes back to the pool after its last use in the frame (the uses
  // counted by the scan), so the frame holds only the targets still to be drawn: tgstation's planes
  // are each a render target, all kept for the frame they held ~40 surfaces. One asked for again
  // after that (a use the scan didn't count) is drawn again.)
  const left = new Map();
  function done(name) {
    // (quality.keepTargets: kept for the frame, as before)
    if (env.quality?.keepTargets) return;
    const sl = slates.get(name);
    if (!sl || sl.dead) return;
    const k = (left.has(name) ? left.get(name) : uses.get(name) || 0) - 1;
    left.set(name, k);
    if (k <= 0) { sl.dead = true; sl.s.kept = false; release(sl.s); }
  }
  function slate(name) {
    if (slates.has(name)) { const was = slates.get(name); if (!was?.dead) return was; slates.delete(name); left.set(name, 1); }
    const e = targets.get(name);
    slates.set(name, null);
    if (!e) return null;
    let s, box;
    if (e.pm) {
      const p = planeSurface(e);
      const plainPlane = !e.matrix && isIdentity(e.transform) && !(e.color && e.color.some((v) => v !== 1));
      if (plainPlane) s = p;
      else { s = surface(); put(s, p, { ...e, blend: 0 }); release(p); s.whole = true; s.bounds = p.bounds; }
      // (a plane's picture is the view, as the reference client's plane is the screen: what a mask,
      // a layer or a displacement map from it is centred on, and its relays' transforms turn about.
      // Not the frame: a phone's pinch zoom draws a frame around the part of the view shown, off the
      // view's centre, and the emissive plane's mask on the lighting plane slid by the difference:
      // door lights off their doors, moving while the pan eased back during a walk. The surface
      // still covers the frame.)
      box = [...viewBox];
      s.bounds = [F.x0, F.y0, F.x0 + F.w, F.y0 + F.h];
    } else {
      s = surface(null, 'target');
      drawEntry(s, e, { slating: true, blend0: true });
      box = s.box;
      if (box) s.bounds = box;
    }
    s.kept = true;
    const [x, y] = e.pm ? [e.x || 0, e.y || 0] : pos(e);
    const sl = { s, at: [x, y], box, pm: !!e.pm };
    slates.set(name, sl);
    return sl;
  }

  // ---- filters, in list order, each a pass or a few on a surface: -> the surface with the result
  function runFilters(s, list, ctx) {
    let cur = s;
    let box = ctx.box || s.box;
    const grown = [0, 0, 0, 0];
    for (let i = 0; i < list.length; i++) {
      const f = list[i];
      if (!f.type) continue;
      const p = filterArgs(f);
      // (waves in a row, and ripples in a row, run as one pass: up to 10)
      if (p.type === 'wave' || p.type === 'ripple') {
        p.batch = [p];
        while (i + 1 < list.length && p.batch.length < 10 && list[i + 1].type === f.type) p.batch.push(filterArgs(list[++i]));
      }
      cur.wide = true;
      const apply = filters[p.type];
      if (!apply) { note(`filter ${p.type} not drawn`); continue; }
      const r = apply(fx, cur, p, { box, grown, what: ctx.what, plane: !!ctx.plane });
      // (render targets the filter read: one use each)
      while (fxUsed.length) done(fxUsed.pop());
      if (!r) { note(`filter ${p.type} not drawn`); continue; }
      if (r.s && r.s !== cur) { r.s.kept = cur.kept; if (!cur.kept) release(cur); cur = r.s; }
      if (r.box) box = r.box;
    }
    return cur;
  }

  const fxUsed = [];
  // what the filters get: the frame's helpers (filters/index.mjs says what each is)
  const fx = {
    frame: F, view: viewBox, tile, env,
    surface: () => surface(),
    release,
    pass,
    grow,
    slate: (name) => { const sl = slate(name); if (sl) fxUsed.push(name); return sl; },
    // an icon's first frame (a filter's icon): {t, rect, w, h} straight, rows top-down; or null
    icon(id) {
      const sh = sheets.get(id);
      if (!sh) { waiting++; return null; }
      const st = stateOf(sh.table, '') || sh.table.states?.[0];
      const c = cellOf(sh.table, st, 2, null, 0);
      if (!c) return null;
      const a = textures.cell(sh.pages[c.page], c.sx, c.sy, c.w, c.h);
      if (a.wait) { waiting++; return null; }
      return a.error ? null : { t: a.t, rect: a.rect, w: c.w, h: c.h };
    },
    note,
  };

  // the frame: the background, then the list
  root = surface(background);
  drawList(root, top);
  env.data = data;
  return { ops, n, data, root, rootTex: root.gs.tex, waiting, notes: [...notes].map(([k, c]) => (c > 1 ? `${k} (x${c})` : k)), surfaces: made };
}

// a colour step m after a constant colour (base: only its constant row): the constant row through m
function constThrough(base, m) {
  const c = base.slice(16, 20), out = new Array(20).fill(0);
  for (let j = 0; j < 4; j++) out[16 + j] = c[0] * m[j] + c[1] * m[4 + j] + c[2] * m[8 + j] + c[3] * m[12 + j] + m[16 + j];
  return out;
}
