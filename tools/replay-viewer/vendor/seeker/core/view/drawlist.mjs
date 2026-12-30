// The draw list: what the reference client's core library does before anything is drawn
// (the reverse-engineering notes' client_renderer_516.md, "What goes into the icon list" and "How the icon list
// is ordered"). From the world model as it is now: which tiles and atoms show, each atom
// expanded into entries (underlays, itself, overlays, its images, its vis_contents), what
// each entry inherits from its parent, layer buckets, the sort, and plane masters.
//
// An entry: {kind, id, name, path (where it comes from, for debugging), app, icon, state, dir,
// prevDir, x, y (map pixels of its icon's bottom-left, y up, from the render rect's
// bottom-left), plane, layer, bucket, flags (record flags: SCREEN 0x1, NO_POS 0x100), order
// (insertion), color ([r, g, b, a] multipliers, 0..1) or matrix (20 numbers, DM's order),
// transform ([a, b, c, d, e, f]) or null, blend, aflags (appearance_flags), tile [x, y]
// (0-based, map entries), pm (a plane master: holds its plane's settings and, in kids, its
// plane's entries), rs / rt (render_source / render_target), filters (raw records), group (a
// KEEP_TOGETHER owner: its members in draw order, itself among them), apart (KEEP_APART)}.
import { hasIcon, appearanceFlags, screenPos } from './atoms.mjs';
import { filterArgs } from './filterargs.mjs';
import { particleEntries, isRandom } from './particles.mjs';

export const AF = { LONG_GLIDE: 1, RESET_COLOR: 2, RESET_ALPHA: 4, RESET_TRANSFORM: 8, NO_CLIENT_COLOR: 16, KEEP_TOGETHER: 32, KEEP_APART: 64, PLANE_MASTER: 128, TILE_BOUND: 256, PIXEL_SCALE: 512, PASS_MOUSE: 1024, TILE_MOVER: 2048 };
export const VIS = { INHERIT_ICON: 1, INHERIT_ICON_STATE: 2, INHERIT_DIR: 4, INHERIT_LAYER: 8, INHERIT_PLANE: 16, INHERIT_ID: 32, UNDERLAY: 64, HIDE: 128 };
export const REC = { SCREEN: 0x1, NO_POS: 0x100 };
export const MAP_FORMAT = { TOPDOWN_MAP: 0, ISOMETRIC_MAP: 1, SIDE_MAP: 2, TILED_ICON_MAP: 32768 };
const key = (x, y, z) => `${x},${y},${z}`;
const SIGHT_PIXELS = 0x100, SIGHT_BLACKNESS = 0x400, SIGHT_SEE4 = 0x4 | 0x8 | 0x10 | 0x100;   // (world.mjs SIGHT)
const NONE = 0xffff;
export const PARTICLE_NOTE = 'particles: simulated, not the reference client\'s own random values';

// ---- colour, matrices ----

// an appearance's colour as multipliers (0xAABBGGRR on the wire: bytes R, G, B, A), or null for white
export function colorOf(a) {
  const c = a.rgba;
  if (c == null) return a.alpha != null && a.alpha < 255 ? [1, 1, 1, a.alpha / 255] : null;
  return [(c & 0xff) / 255, ((c >>> 8) & 0xff) / 255, ((c >>> 16) & 0xff) / 255, (c >>> 24) / 255];
}

// DM's colour matrix (rr rg rb ra, gr gg gb ga, br bg bb ba, ar ag ab aa, cr cg cb ca):
// r' = r*rr + g*gr + b*br + a*ar + cr. cmCompose(first, second): first applied, then second.
export const cmOfColor = ([r, g, b, a]) => [r, 0, 0, 0, 0, g, 0, 0, 0, 0, b, 0, 0, 0, 0, a, 0, 0, 0, 0];
export function cmCompose(A, B) {
  const C = new Array(20).fill(0);
  for (let i = 0; i < 5; i++) for (let j = 0; j < 4; j++) {
    let s = i === 4 ? B[16 + j] : 0;
    for (let k = 0; k < 4; k++) s += A[i * 4 + k] * B[k * 4 + j];
    C[i * 4 + j] = s;
  }
  return C;
}

// DM transforms (x' = a*x + b*y + c, y' = d*x + e*y + f): first applied, then second
export function txCompose([a1, b1, c1, d1, e1, f1], [a2, b2, c2, d2, e2, f2]) {
  return [a2 * a1 + b2 * d1, a2 * b1 + b2 * e1, a2 * c1 + b2 * f1 + c2, d2 * a1 + e2 * d1, d2 * b1 + e2 * e1, d2 * c1 + e2 * f1 + f2];
}

// ---- inheritance (RE notes: "What a child inherits") ----

// an overlay's or underlay's appearance at a moment: its icon animation runs on its atom's time
// (the engine library 0x23fd40 hands its parts the same time and flag: a state that loops forever on the
// client's clock, one played a set number of times from the atom's start; under a flick, both from
// the flick's start, 0x2407b0). render/anim.mjs's looker puts that time on the atom's appearance
const timed = (b, a) => (b && (a._clock0 !== undefined || a._t0 !== undefined) ? { ...b, _t0: a._t0, _clock0: a._flick ? a._t0 : a._clock0 } : b);

// What an atom passes to its parts: {icon, dir, prevDir, plane, layer, x, y, color, matrix,
// transform, blend, aflags, keepTogether}. The child's own values are combined with it.
function inherit(p, a, { vis = 0, isVis = false } = {}) {
  const af = appearanceFlags(a);
  const iconOwn = hasIcon(a);
  const icon = isVis && vis & VIS.INHERIT_ICON ? p.icon : iconOwn ? a.icon : (a.icon_state ? p.icon : null);
  const state = isVis && vis & VIS.INHERIT_ICON_STATE ? p.state : a.icon_state || '';
  // (an overlay or image keeps its own dir only with flags 0x200, "dir set": image(dir = d), or
  // an image's dir assigned; renderworld overlay_dir. Without it the parent's)
  // (a vis_contents member with VIS_INHERIT_DIR takes the holder's, whatever its own: renderworld
  // vis_inherit)
  const dir = isVis ? (vis & VIS.INHERIT_DIR ? p.dir : a.dir || p.dir) : a.dir_set && a.dir ? a.dir : p.dir;
  let plane = a.plane ?? 0;
  if (isVis && vis & VIS.INHERIT_PLANE) plane = p.plane;
  else if (plane < -16384) plane = p.plane + (plane + 32767);
  let layer = a.layer ?? 0;
  if (isVis && vis & VIS.INHERIT_LAYER) layer = p.layer;
  else if (layer < 0) layer = p.layer;
  const off = a.offset || [0, 0, 0, 0];
  const x = p.x + off[0] + off[2], y = p.y + off[1] + off[3];
  // (SIDE_MAP: a part's pixel_x/pixel_y move its footprint, pixel_w/pixel_z don't)
  const fx = (p.fx || 0) + off[0], fy = (p.fy || 0) + off[1];
  // (a child of a KEEP_TOGETHER parent on another plane is made KEEP_APART; an apart child is
  // drawn on its own and inherits as usual. Inside the group, the group's surface gets the
  // parent's colour, transform and blend once.)
  const apart = !!(af & AF.KEEP_APART) || (p.groupPlane != null && plane !== p.groupPlane);
  const inKT = p.keepTogether && !apart;
  // colour (rgb multipliers or a matrix) and alpha are inherited apart: RESET_COLOR drops the
  // parent's colour but keeps its alpha, RESET_ALPHA the other way round
  let color = af & AF.RESET_COLOR || inKT ? null : p.color, matrix = af & AF.RESET_COLOR || inKT ? null : p.matrix;
  const own = colorOf(a);
  const alpha = (af & AF.RESET_ALPHA || inKT ? 1 : p.alpha ?? 1) * (own ? own[3] : 1);
  const rgb = own && (own[0] < 1 || own[1] < 1 || own[2] < 1) ? [own[0], own[1], own[2], 1] : null;
  if (a.cm) {
    matrix = matrix ? cmCompose(a.cm, matrix) : color ? cmCompose(a.cm, cmOfColor(color)) : a.cm;
    color = null;
  } else if (rgb) {
    if (matrix) matrix = cmCompose(cmOfColor(rgb), matrix);
    else color = color ? color.map((v, i) => v * rgb[i]) : rgb;
  }
  let transform = af & AF.RESET_TRANSFORM || inKT ? null : p.transform;
  if (a.transform) transform = transform ? txCompose(a.transform, transform) : a.transform;
  const blend = a.blend_mode || (inKT ? 0 : p.blend) || 0;
  // (LONG_GLIDE, NO_CLIENT_COLOR and TILE_BOUND carry down, NO_CLIENT_COLOR even to a RESET_COLOR
  // part: renderworld client_color)
  const aflags = af | (p.aflags & (AF.LONG_GLIDE | AF.NO_CLIENT_COLOR | AF.TILE_BOUND));
  return { icon, state, dir, prevDir: p.prevDir, plane, layer, x, y, fx, fy, color, matrix, alpha, transform, blend, aflags, apart,
    keepTogether: !!(af & AF.KEEP_TOGETHER), groupPlane: af & AF.KEEP_TOGETHER ? plane : apart ? null : p.groupPlane ?? null };
}

// what an entry draws with: the colour as [r, g, b, alpha] multipliers, or a matrix with the
// alpha applied after it (the vertex alpha), or neither
function shading(p) {
  const al = p.alpha ?? 1;
  if (p.matrix) return { color: null, matrix: al < 1 ? cmCompose(p.matrix, cmOfColor([1, 1, 1, al])) : p.matrix };
  if (p.color) return { color: [p.color[0], p.color[1], p.color[2], al], matrix: null };
  return { color: al < 1 ? [1, 1, 1, al] : null, matrix: null };
}

// ---- building ----

// The draw list for a rectangle of the map (0-based tiles x0..x1, y0..y1 on z) as the world
// model has it now. opts: {sight: true (only what our mob sees, as the reference client draws; false:
// everything known there), screen: true (client.screen objects, positioned in the view: only
// when the rect is the view), remembered: false (turfs seen earlier but out of the grid now),
// keep(entry) (a filter), mapFormat, kinds: Set of 'turf', 'area', 'obj', 'mob', 'image',
// 'screen'}. -> {entries (sorted), planes: Map plane -> plane master entry, need: Set of icon
// ids not loaded, notes: [what couldn't be drawn and why]}
export function buildDrawList(world, rect, opts = {}) {
  const { sight = true, screen = true, hud = true, remembered = false, keep = null, mapFormat = MAP_FORMAT.TOPDOWN_MAP, kinds = null, screenOrigin = [0, 0], view = world.view, client = null } = opts;
  // (mapId: a secondary map control's id ("map2"): only client.screen objects and plane masters
  // whose screen_loc names it, no map tiles)
  const mapId = opts.mapId ? String(opts.mapId).toLowerCase() : null;
  // (client: {dir, shift: [x, y] (client.pixel_x/y/w/z), color, centre: [x, y] (the view's
  // centre tile, map pixels)} when drawing the view)
  const cdir = client?.dir || 1;
  const turn = (x, y) => (cdir === 4 ? [-y, x] : cdir === 2 ? [-x, -y] : cdir === 8 ? [y, -x] : [x, y]);
  // (a screen object that is part of the picture rather than a button: covering a quarter of
  // the view or more, by its cells times its icon's size: backdrops, covers, parallax layers)
  const fullView = (a, o) => {
    // (judged against the real view, whatever the rect: a 1x1 render doesn't make buttons big)
    const hv = world.view;
    const cells = screenCells(onMapLoc(a.screen_loc), hv, tw, th).length;
    // (the biggest thing it shows: its icon, its overlays and underlays, what its vis_contents
    // hold (tgstation's parallax: an icon-less holder of 480x480 layers); an icon not loaded
    // yet counts as big, so it gets fetched and judged by its size next time)
    let area = 0, unknown = false;
    const look = (b, depth) => {
      if (!b || depth > 2) return;
      if (hasIcon(b)) { const ic = world.icons?.get(b.icon); if (!ic) unknown = true; else if (!ic.error) area = Math.max(area, ic.w * ic.h); }
      for (const id of [...(b.overlays || []), ...(b.underlays || [])]) look(world.app(id), depth + 1);
    };
    look(a, 0);
    for (const v of o?.vis || []) { const m = (v.kind === 'obj' || v.kind === 'mob') && world.get(v.kind, v.id); if (m) look(world.app(m.app), 1); }
    if (unknown) return true;
    return cells * Math.max(area, tw * th) * 4 >= hv.w * tw * hv.h * th;
  };
  // (with a filter (keep, kinds) plane masters aren't applied: a plane that only reaches the
  // picture through relays would vanish with them; the planes are drawn flat instead)
  const flat = !!(keep || kinds);
  const tw = world.tileW, th = world.tileH;
  const { x0, y0, x1, y1, z } = rect;
  const out = [], need = new Set(), notes = [], planes = new Map(), masters = [];
  const screenAt = mapId || !screen ? null : screenAtOf(world, view); // local: a plane's picture starts at the screen's bottom-left, which HUD objects outside the view move
  // (particle sets met: drawn, their particles, with random values, left out by particles: false)
  const pstats = { sets: 0, drawn: 0, random: 0, off: 0, frame: 0 };
  let flatNote = false;
  let order = 0;
  const icons = world.icons;
  const want = (k) => !kinds || kinds.has(k);
  const visible = (o) => !sight || world.canSee(o);
  // (a picture at another moment than the model's now: render/anim.mjs's looker gives each atom,
  // and its appearance, as they look then: flicks, animate() blends, icon animation start times)
  const lookAt = opts.look || ((o, a) => [o, a]);
  // local: (each atom's client images, in world.images order, indexed once per world by replay_world.mjs: a real round holds thousands)
  const imagesOn = world.imagesOn; // local:

  // one appearance (and its parts) as entries, with what its parent passes down. more(): the
  // atom's images and vis_contents, which go inside its KEEP_TOGETHER bracket.
  // (invisibility 101 hides an atom or a vis_contents member, not an overlay, an underlay or a
  // client image: part, renderworld invis_sight)
  const expand = (a, p, src, path, depth, flags, more = null, part = false) => {
    if (!a || depth > 8) return;
    if (!part && (a.invisibility ?? 0) >= 101) return;
    const start = out.length;
    for (let i = 0; i < (a.underlays?.length || 0); i++) {
      const b = timed(world.app(a.underlays[i]), a);
      if (b) expand(b, inherit(p, b), src, `${path} > underlay ${i}`, depth + 1, flags, null, true);
    }
    // (an entry for its icon; also without one when it draws a render_source or owns a group.
    // icon_w/icon_z move its own icon only. SIDE_MAP's footprint moves with an atom's icon_w, not
    // with its icon_z or a part's icon_w: renderworld_side icon_wz, a blob with icon_w -10 in front
    // of its own overlay at pixel_x 6, an overlay with icon_w 10 in front of its box)
    let self = null;
    if (p.icon != null || a.render_source || p.keepTogether || a.maptext) {
      const [iw, iz] = a.icon_wz || [0, 0];
      const e = { ...src, path, app: a, icon: p.icon, state: p.state, dir: p.dir, prevDir: p.prevDir, x: p.x - iw, y: p.y - iz,
        plane: p.plane, layer: p.layer, ...shading(p), transform: p.transform, blend: p.blend, aflags: p.aflags, flags, order: order++,
        ...(src.foot ? { foot: [src.foot[0] + (p.fx || 0) - (depth ? 0 : iw), src.foot[1] + (p.fy || 0)] } : {}) };
      if (a.maptext) { e.maptext = a.maptext; e.mtbox = a.maptext_box || null; }
      if (a.render_source) e.rs = a.render_source;
      if (a.render_target) e.rt = a.render_target;
      if (a.filters?.length) e.filters = a.filters;
      if (!keep || keep(e)) { out.push(e); self = e; }
      if (icons && p.icon != null && !icons.get(p.icon)) need.add(p.icon);
      for (const f of a.filters || []) if (f.icon != null && f.icon !== 0xffff && icons && !icons.get(f.icon)) need.add(f.icon);
    }
    for (let i = 0; i < (a.overlays?.length || 0); i++) {
      const b = timed(world.app(a.overlays[i]), a);
      if (b) expand(b, inherit(p, b), src, `${path} > overlay ${i}`, depth + 1, flags, null, true);
    }
    if (more) more();
    if (p.apart) for (let i = start; i < out.length; i++) out[i].apart = true;
    if (p.keepTogether && self && !self.gone) group(start, self);
  };

  // KEEP_TOGETHER (RE notes: "KEEP_TOGETHER groups"): the entries out[start..] are the owner's
  // bracket. Apart entries leave it (those before the owner go just before the group, the others
  // just after); one entry left is no group; otherwise the owner stands for the group, its
  // members (itself included) in .group, sorted in finish()
  const group = (start, owner) => {
    const range = out.splice(start), before = [], after = [], members = [];
    let seen = false;
    for (const e of range) {
      if (e === owner) { seen = true; members.push(e); continue; }
      if (e.apart) (seen ? after : before).push(e);
      else members.push(e);
    }
    if (members.length > 1) owner.group = members;
    out.push(...before, owner, ...after);
  };

  // an atom (turf, area, obj, mob, screen object) at map pixel (px, py)
  const atom = (o, a, px, py, src, flags) => {
    const root = { icon: null, state: '', dir: o?.dir ? world.facing(o) : a.dir || 2, prevDir: o?.cardinal, plane: 0, layer: 0, x: px, y: py, color: null, matrix: null, alpha: 1, transform: null, blend: 0, aflags: 0 };
    const p = inherit(root, a);
    p.fx = p.fy = 0;
    p.icon = hasIcon(a) ? a.icon : null;
    p.state = a.icon_state || '';
    p.dir = root.dir;
    // (anchor: where the atom itself is drawn, map pixels: a click's icon-x/icon-y count from it)
    src.anchor = [p.x, p.y];
    const path = `${src.kind} ${src.id ?? ''}`.trim();
    const first = order, at0 = out.length;
    expand(a, p, src, path, 0, flags, () => {
      // its client images (only this client's), as parts of it. An override image deletes the
      // atom's own entries (underlays, icon, overlays; not images before it) and is drawn in its
      // turn, inheriting colour, alpha, transform and offsets like any image (renderworld override)
      const own1 = out.length;
      if (o && want('image')) for (const i of imagesOn.get(o.kind)?.get(o.id) ?? []) { // local: (was every image in the world, skipping the ones elsewhere)
        const [, b] = lookAt(i, world.app(i.app), 'image', i.id);
        if (b?.override && out[at0] && !out[at0].gone) for (const e of out.splice(at0, own1 - at0)) e.gone = true;
        // (its vis_contents go before it, placed and inherited from it: under it at equal
        // layers, moved with its pixel offsets: renderworld image_vis)
        if (!b) continue;
        const q = inherit(p, b);
        for (const v of i.vis || []) visMember(v, q, { ...src, underImage: i.id }, `${path} > image ${i.id} > vis`, flags, visAnchor(i.vis), true);
        expand(b, q, { ...src, image: i.id }, `${path} > image ${i.id}`, 1, flags, null, true);
      }
      // its vis_contents (VIS_UNDERLAY members: their entries go just before the atom's own, so
      // ties draw them under it)
      const anchor = visAnchor(o?.vis);
      for (const v of o?.vis || []) {
        const n0 = out.length;
        const under = visMember(v, p, src, `${path} > vis`, flags, anchor);
        if (under) for (let k = n0; k < out.length; k++) out[k].order = first - 1 + (k - n0 + 1) / (out.length - n0 + 1);
      }
      // its particle set (render/particles.mjs), after its own icon
      if (o?.particles) { if (opts.particles === false) pstats.off++; else particles(o, p, src, path, flags); }
    });
  };

  // a particle set's entries: dots (1x1 fills) and icon particles, centred on the atom's icon
  const particles = (o, p, src, path, flags) => {
    const ic = p.icon != null ? icons?.get(p.icon) : null;
    const base = { x: p.x, y: p.y, w: ic && !ic.error ? ic.w : tw, h: ic && !ic.error ? ic.h : th };
    const make = (q) => {
      const e = { ...src, path: `${path} > particle ${q.i}`, app: world.app(o.app), icon: q.icon ?? null, state: q.state ?? '', dir: 2, x: q.x, y: q.y, plane: p.plane, layer: p.layer, color: q.color, matrix: null, transform: q.transform ?? null, blend: 0, aflags: 0, flags, order: order++, particle: true };
      if (q.fill) { e.fill = q.fill; e.fillSize = q.fillSize; }
      if (q.clip) e.clip = q.clip;
      if (q.aniso) e.aniso = q.aniso;
      if (q.centreAt) {
        const f = icons?.get(q.icon);
        if (icons && !f) need.add(q.icon);
        const [fw, fh] = f && !f.error ? [f.w, f.h] : [tw, th];
        e.x = q.centreAt[0] - fw / 2; e.y = q.centreAt[1] - fh / 2;
      }
      return e;
    };
    // (the random generator's seed: the mirror's atoms carry one from the object, World's from their id)
    const seed = o.seed ?? (o.id * 2654435761) >>> 0, step = opts.particleStep ?? 1;
    // (particleSets: one entry for the set, which a renderer drawing every frame expands at the
    // frame's moment (particleEntriesOf): the list then doesn't change as the particles move, and
    // these sets count in pstats.frame, not in pstats.sets, the ones simulated here)
    if (opts.particleSets) {
      const set = o.particles;
      const e = { ...src, path: `${path} > particles`, app: world.app(o.app), icon: null, state: '', dir: 2, x: base.x, y: base.y, plane: p.plane, layer: p.layer, color: null, matrix: null, transform: null, blend: 0, aflags: 0, flags, order: order++, particle: true,
        pset: set, pbase: base, pseed: seed, pstep: step };
      if (icons) for (let q = set; q; q = q.prev) for (const [id] of q.vars?.icon?.list || []) if (id != null && !icons.get(id)) need.add(id);
      if (!keep || keep(e)) { out.push(e); pstats.frame++; if (isRandom(set) && !notes.includes(PARTICLE_NOTE)) notes.push(PARTICLE_NOTE); }
      return;
    }
    const r = particleEntries(o.particles, base, make, { ms: opts.time ?? Date.now(), seed, step });
    let n = 0;
    for (const e of r.entries) if (!keep || keep(e)) { out.push(e); n++; }
    pstats.sets++; pstats.drawn += n; if (r.random) pstats.random++;
    if (n && r.random && !notes.includes(PARTICLE_NOTE)) notes.push(PARTICLE_NOTE);
  };

  // the turfs of a vis_contents list are placed from the lowest x and the lowest y among them
  // (renderworld vis_turf: z2 (31, 10) and (30, 11) land one tile right and one tile up)
  const visAnchor = (list) => {
    let ax = Infinity, ay = Infinity;
    for (const v of list || []) if (v.kind === 'turf') { ax = Math.min(ax, v.x); ay = Math.min(ay, v.y); }
    return ax === Infinity ? null : [ax, ay];
  };

  // a turf in vis_contents (RE notes CR "How one atom becomes entries"): the turf and what stands
  // on it, drawn with the holder's settings at the holder's spot, moved by the turf's tiles from
  // the anchor (turned with client.dir: the reference client turns that offset once more than the map,
  // renderworld view_dir). TOPDOWN_MAP's tie-break goes by the turf's own tile (its z left out),
  // as for an obj member: z2 turfs south of the holder draw over equal layers at their spot,
  // whichever way client.dir turns them (vis_turf, view_dir*); SIDE_MAP sorts them by the
  // holder's footprint moved by the offset
  const visTurf = (v, p, src, path, flags, anchor) => {
    const tk = key(v.x, v.y, v.z), tv = world.turfVis.get(tk);
    const b = world.app(tv?.app ?? world.turfAt(v.x, v.y, v.z)?.app);
    if (!b) { notes.push(`${path}: turf ${v.x + 1},${v.y + 1},${v.z + 1} in vis_contents (its appearance isn't known)`); return false; }
    const vf = b.vis_flags || 0;
    if (vf & VIS.HIDE) return false;
    const [ox, oy] = turn(v.x - (anchor?.[0] ?? v.x), v.y - (anchor?.[1] ?? v.y));
    const dx = ox * tw, dy = oy * th;
    const at = (q, m) => { q.x += dx; q.y += dy; q.fx += dx; q.fy += dy; if (m) { const [mx, my] = world.drawOffset(m), pix = m.pixel || [0, 0, 0, 0], st = m.step || [0, 0]; q.x += mx; q.y += my; q.fx += pix[0] + st[0]; q.fy += pix[1] + st[1]; } return q; };
    const q = at(inherit(p, b, { vis: vf, isVis: true }));
    if (!(vf & VIS.INHERIT_ICON)) q.icon = hasIcon(b) ? b.icon : null;
    if (!(vf & VIS.INHERIT_DIR)) q.dir = b.dir || 2;
    const tid = `${v.x + 1},${v.y + 1},${v.z + 1}`;
    const own = { tile: [v.x, v.y], sortTile: [v.x, v.y] };
    const s2 = vf & VIS.INHERIT_ID ? { ...src, ...own } : { ...src, ...own, kind: 'turf', id: tid, name: b.name || '', image: undefined, anchor: [q.x, q.y] };
    expand(b, q, s2, `${path} turf ${tid}`, 1, flags);
    const things = [...(world.byTile.get(tk) || [])];
    for (const kind of ['obj', 'mob']) for (const m of contentsOrder(things.filter((t) => t.kind === kind)).reverse()) {
      const ma = world.app(m.app);
      if (!ma || (sight && (ma.invisibility ?? 0) > world.seeInvisible && !(world.sight & 0x2))) continue;
      const mf = ma.vis_flags || 0;
      if (mf & VIS.HIDE) continue;
      const r = at(inherit(p, ma, { vis: mf, isVis: true }), m);
      if (!(mf & VIS.INHERIT_DIR)) r.dir = world.facing(m);
      if (!(mf & VIS.INHERIT_ICON)) r.icon = hasIcon(ma) ? ma.icon : null;
      const sm = mf & VIS.INHERIT_ID ? { ...src, ...own } : { ...src, ...own, kind, id: m.id, name: ma.name || '', image: undefined, anchor: [r.x, r.y] };
      expand(ma, r, sm, `${path} turf ${tid} ${kind} ${m.id}`, 1, flags);
      // (and its own vis_contents: tgstation's z_holder objs, which show the turf below a solid
      // turf, on a turf shown from above: space beyond MultiZ Debug's edge, two levels down)
      if (m.vis?.length && path.split('> vis').length < 6) { const an = visAnchor(m.vis); for (const w of m.vis) visMember(w, r, sm, `${path} turf ${tid} ${kind} ${m.id} > vis`, flags, an); }
    }
    if (path.split('> vis').length < 6) { const an = visAnchor(tv?.vis); for (const w of tv?.vis || []) visMember(w, q, s2, `${path} turf ${tid} > vis`, flags, an); }
    return !!(vf & VIS.UNDERLAY);
  };

  const visMember = (v, p, src, path, flags, anchor = null, image = false) => {
    if (v.kind === 'turf') return visTurf(v, p, src, path, flags, anchor);
    const m0 = v.kind === 'obj' || v.kind === 'mob' ? world.get(v.kind, v.id) : null;
    const [m, b] = m0 ? lookAt(m0, world.app(m0.app)) : [null, null];
    if (!b) return false;
    const vf = b.vis_flags || 0;
    if (vf & VIS.HIDE) return false;
    const q = inherit(p, b, { vis: vf, isVis: true });
    if (m.pixel) { q.x += m.pixel[0] + m.pixel[2]; q.y += m.pixel[1] + m.pixel[3]; q.fx += m.pixel[0]; q.fy += m.pixel[1]; }
    if (!(vf & VIS.INHERIT_DIR)) q.dir = world.facing(m);
    if (!(vf & VIS.INHERIT_ICON)) q.icon = hasIcon(b) ? b.icon : null;
    // (drawn where the holder is, with the holder's footprint for SIDE_MAP's sort; TOPDOWN_MAP's
    // tie-break goes by the member's own tile, none for a member with no loc, which puts it just
    // above the holder: renderworld `vis`, a VIS_UNDERLAY blob over its box in TOPDOWN, under it
    // in SIDE_MAP; an image's member with no loc goes by its tile, under the image at equal
    // layers: renderworld image_vis. Its id too with VIS_INHERIT_ID)
    const own = world.onMap(m) ? { tile: [m.x, m.y], sortTile: [m.x, m.y] } : image ? {} : { tile: null, sortTile: null };
    const s2 = vf & VIS.INHERIT_ID ? { ...src, ...own } : { ...src, ...own, kind: m.kind, id: m.id, name: b.name || '', image: undefined, anchor: [q.x, q.y] };
    expand(b, q, s2, `${path} ${m.kind} ${m.id}`, 1, flags);
    if (path.split('> vis').length < 5) { const an = visAnchor(m.vis); for (const w of m.vis || []) visMember(w, q, s2, `${path} ${m.kind} ${m.id} > vis`, flags, an); }
    return !!(vf & VIS.UNDERLAY);
  };

  // just one thing (render_thing): drawn at the origin, wherever it is
  if (opts.atom) {
    const [o, a] = lookAt(opts.atom, world.app(opts.atom.app));
    if (a) atom(o, a, 0, 0, { kind: o.kind, id: o.id, name: a.name || '' }, 0);
    if (opts.noParts) for (let i = out.length - 1; i >= 0; i--) if (out[i].path.includes('>')) out.splice(i, 1);
    return opts.raw ? { out, masters, need, notes, particles: pstats, flatNote } : finishList(world, out, masters, { mapFormat, x0, y0, client, notes, need, pstats, flatNote, planes });
  }

  // ---- the map: per tile, area and turf, then objs, then mobs (RE notes: gathered mobs, objs,
  // turf, area and expanded backwards)
  // (noMap: client.screen alone, for the incremental draw list, incremental.mjs)
  if (!mapId && !opts.noMap) for (let y = y0; y <= y1; y++) for (let x = x0; x <= x1; x++) {
    const k = key(x, y, z);
    const inGrid = world.inGrid(x, y, z);
    if (!inGrid && !remembered) continue;
    const px = (x - x0) * tw, py = (y - y0) * th;
    const unseen = sight && inGrid ? world.tileUnseen(x, y, z, 'turf') : null;
    // (an unseen tile with SEE_BLACKNESS, or SEE_PIXELS alone among the SEE_* bits: a cover,
    // RE notes CR "What one tile adds". SEE_PIXELS lists the tile's things before it; SIDE_MAP
    // drops them and its cover draws nothing: renderworld dark_black, dark_pixels)
    const cover = unseen && (world.sight & SIGHT_BLACKNESS || (world.sight & SIGHT_SEE4) === SIGHT_PIXELS);
    const listed = !unseen || (cover && mapFormat === MAP_FORMAT.TOPDOWN_MAP && (world.sight & SIGHT_SEE4) === SIGHT_PIXELS);
    const base = [px, py];
    // (a dark tile our infravision sees (world.infraSeen) shows as if lit, all of it: renderworld
    // infra)
    const shown = listed || (unseen && !cover && /^too dark/.test(unseen) && world.infraSeen(x, y, z));
    if (want('area') && shown) {
      const aid = world.areas.get(k), app = aid != null && aid !== NONE ? world.app(world.areaApps.get(aid)) : null;
      if (app && (hasIcon(app) || app.overlays?.length || app.underlays?.length) && (!sight || (app.invisibility ?? 0) <= world.seeInvisible)) atom(null, app, px, py, { kind: 'area', id: aid, name: app.name || '', tile: [x, y], foot: [px, py], base }, 0);
    }
    const t = world.turfAt(x, y, z);
    // (a turf's images: loc kind 7, its linear id; its vis_contents: 0xd8)
    const W = world.grid.mapW, H = world.grid.mapH;
    const cell = W && H ? x + W * (y + H * z) : -1; // local: (named for the flick below)
    if (t && want('turf') && shown) atom(...lookAt({ kind: 'turf', id: cell, dir: 0, vis: world.turfVis.get(k)?.vis, flick: world.turfFlicks?.get(cell) }, world.app(t.app)), px, py, { kind: 'turf', id: `${x + 1},${y + 1},${z + 1}`, name: t.name || '', tile: [x, y], foot: [px, py], base }, 0); // local: a turf's flick, which seeker's own client never draws
    if (cover && mapFormat === MAP_FORMAT.TOPDOWN_MAP && !flat) out.push({ kind: 'cover', id: `${x + 1},${y + 1},${z + 1}`, name: '', path: `cover ${x + 1},${y + 1},${z + 1}`, cover: true, icon: null, x: px, y: py, tile: [x, y], base, plane: 0, layer: Infinity, color: null, matrix: null, transform: null, blend: 0, aflags: 0, flags: 0, order: order++ });
    // (an unseen tile without a cover: only what our sight shows anyway, canSee: SEE_MOBS,
    // SEE_OBJS, our own mob with SEE_SELF (renderworld see_self), infravision)
    if (!inGrid || (cover && !listed)) continue;
    const things = [...(world.byTile.get(k) || [])];
    for (const kind of ['obj', 'mob']) {
      if (!want(kind)) continue;
      // (the tile's list in the server's order: at equal layers and positions the last in it
      // is drawn last, on top: renderworld order_px, three objs made in turn on one tile, the
      // last made on top; tgstation's spots agree)
      for (const o0 of contentsOrder(things.filter((t) => t.kind === kind))) {
        if (unseen && shown ? (world.app(o0.app)?.invisibility ?? 0) > world.seeInvisible : !visible(o0)) continue;
        const [o, a] = lookAt(o0, world.app(o0.app));
        if (!a) continue;
        const [dx, dy] = world.drawOffset(o), st = o.step || [0, 0];
        // (TOPDOWN_MAP's tie-break counts a thing shifted by a negative pixel offset on the tile
        // it reaches back into)
        const sortTile = [x + (dx < 0 ? Math.floor(dx / tw) : 0), y + (dy < 0 ? Math.floor(dy / th) : 0)];
        // (the footprint: where it stands, its tile moved by step_x/y; SIDE_MAP moves it by
        // pixel_y too, not pixel_z: MATRIX E2; its box is the bounds, bound_x/y in from there,
        // bound_width x bound_height (fsz; one tile without): renderworld_side side_bounds, E4)
        const pix = o.pixel || a.offset || [0, 0, 0, 0], bd = o.bounds;
        // (our mob drawn away from its tile by the browser's smoothing (world.walk: interpolated up
        // to 2 tiles behind, extrapolated a tile ahead): its footprint where it is drawn, to the
        // nearest tile, so SIDE_MAP puts it among what it is drawn over (the app builds its piece
        // again when that tile changes))
        const off = o0.kind === 'mob' && o0.id === world.me && world.walk?.active ? world.walk.offset() : null;
        const lead = off ? [Math.round(off[0] / tw) * tw, Math.round(off[1] / th) * th] : [0, 0];
        // (mover: the thing itself, for its glide: its parts and what it shows glide with it, glide.mjs)
        atom(o, a, px + dx, py + dy, { kind, id: o.id, name: a.name || '', tile: [x, y], sortTile, foot: [px + st[0] + pix[0] + (bd ? bd[0] : 0) + lead[0], py + st[1] + pix[1] + (bd ? bd[1] : 0) + lead[1]], ...(bd ? { fsz: [bd[2], bd[3]] } : {}), base, mover: o0 }, 0);
      }
    }
  }

  // ---- client.screen (positioned in the view: screen tile 1,1 is the rect's bottom-left)
  // (screenKeys: only those client.screen objects, for the incremental draw list's pieces)
  if (screen) for (const sk of opts.screenKeys ?? world.screenSet) { // local: (was every screen object, skipping the others: S² for the incremental list's S pieces)
    const [kind, sid] = sk.split(':');
    const o0 = world.get(kind, +sid);
    const [o, a] = o0 ? lookAt(o0, world.app(o0.app)) : [null, null];
    if (!a) continue;
    // (each map control has its own: renderworld hud_map2's green plane master on map2 leaves
    // the main map alone)
    if (mapOf(a.screen_loc) !== mapId) continue;
    if (appearanceFlags(a) & AF.PLANE_MASTER) {
      if (flat) { flatNote = true; continue; }
      // (its own screen_loc and pixel offsets don't place it: its surface is the whole map, and
      // relays put it back at the screen's bottom-left) // local: (was the view's)
      const e = { kind, id: o.id, name: a.name || '', path: `${kind} ${o.id} (plane master)`, app: a, pm: true, plane: a.plane ?? 0, layer: a.layer ?? 0,
        color: colorOf(a), matrix: a.cm || null, transform: a.transform || null, blend: a.blend_mode || 0, aflags: appearanceFlags(a), order: order++, flags: REC.SCREEN,
        x: screenOrigin[0] + (screenAt ? screenAt[0] * tw : 0), y: screenOrigin[1] + (screenAt ? screenAt[1] * th : 0) }; // local: (was the view's bottom-left: relays at Vanderlin's "-4,1" moved the world 5 tiles a hop)
      if (a.cm && e.color && e.color[3] < 1) e.matrix = cmCompose(a.cm, cmOfColor([1, 1, 1, e.color[3]]));
      if (a.render_target) e.rt = a.render_target;
      if (a.filters?.length) e.filters = a.filters;
      for (const f of a.filters || []) if (f.icon != null && f.icon !== 0xffff && icons && !icons.get(f.icon)) need.add(f.icon);
      masters.push(e);
      continue;
    }
    if (!want('screen') || !a.screen_loc) continue;
    if (flat && a.render_source && !hasIcon(a)) continue;     // (a relay: nothing to draw flat)
    // (hud false: the HUD's buttons and slots left out, not what the picture is made of: relays,
    // render targets, and objects as big as the view: backdrops, covers)
    if (!hud && !a.render_source && !a.render_target && !fullView(a, o)) continue;
    // (a screen object's invisibility counts as on the map, but sight bit 0x2 doesn't skip the
    // test here: renderworld hudinv, invis_sight)
    if (sight && (a.invisibility ?? 0) > world.seeInvisible) continue;
    // (the edge words align the icon's own size: hud_loc)
    const ic = hasIcon(a) && icons ? icons.get(a.icon) : null;
    for (const [sx, sy] of screenCells(onMapLoc(a.screen_loc), view, tw, th, ic && !ic.error && ic.w ? [ic.w, ic.h] : [tw, th])) {
      atom(o, a, sx + screenOrigin[0], sy + screenOrigin[1], { kind, id: o.id, name: a.name || '', screen: true }, REC.SCREEN | REC.NO_POS);
    }
  }

  return opts.raw ? { out, masters, need, notes, particles: pstats, flatNote } : finishList(world, out, masters, { mapFormat, x0, y0, client, notes, need, pstats, flatNote, planes });
}

// The second half of buildDrawList: the client's view (client.dir, pixel offsets, colour), layer
// buckets and the sort, KEEP_TOGETHER groups, plane masters, the flat list. out: the entries
// gathered (buildDrawList's raw: true gives them), masters: the plane masters. Exported for the
// incremental draw list (incremental.mjs), which gathers per tile and finishes the whole each frame.
// merge: entries already finished by an earlier call, in its first-pass order (its `firstPass`,
// less those gone): out are then only the new ones, sorted and merged in (the order is total:
// every entry's `order` differs), and masters all of them.
export function finishList(world, out, masters, { mapFormat = MAP_FORMAT.TOPDOWN_MAP, x0 = 0, y0 = 0, client = null, notes = [], need = new Set(), pstats = null, flatNote = false, planes = new Map(), merge = null, freshMasters = null } = {}) {
  const tw = world.tileW, th = world.tileH;
  const cdir = client?.dir || 1;
  const turn = (x, y) => (cdir === 4 ? [-y, x] : cdir === 2 ? [-x, -y] : cdir === 8 ? [y, -x] : [x, y]);
  return finish();

  // ---- the client's view (only when drawing the view): client.dir turns the map, not the icons
  // (each tile about the view's centre, pixel offsets with it, every dir shown turned, the HUD's
  // too; TOPDOWN_MAP's tie-break still by the unturned tile: renderworld view_dir);
  // client.pixel_x/y/w/z move the map, not the HUD (view_offset); client.color on every icon
  // after its own colour but NO_CLIENT_COLOR ones (inherited by parts even with RESET_COLOR), on
  // a KEEP_TOGETHER group once (client_color, client_cm)
  function viewClient(list) {
    const [cx, cy] = client.centre || [0, 0], [sx, sy] = client.shift || [0, 0];
    const cc = client.color, ccm = cc?.cm || null, crgb = cc?.rgba != null ? colorOf({ rgba: cc.rgba }) : null;
    const place = (e) => {
      if (cdir !== 1) {
        e.dir = turnDir(e.dir, turn); if (e.prevDir) e.prevDir = turnDir(e.prevDir, turn);
        // (a particle set drawn by the browser turns its particles' offsets the same way)
        if (e.pset) e.pcdir = cdir;
        if (e.base) {
          const [bx, by] = turn((e.base[0] - cx) / tw, (e.base[1] - cy) / th), nb = [cx + bx * tw, cy + by * th];
          const [ox, oy] = turn(e.x - e.base[0], e.y - e.base[1]);
          if (e.foot) { const [fx, fy] = turn(e.foot[0] - e.base[0], e.foot[1] - e.base[1]); e.foot = [nb[0] + fx, nb[1] + fy]; }
          if (e.anchor) { const [ax, ay] = turn(e.anchor[0] - e.base[0], e.anchor[1] - e.base[1]); e.anchor = [nb[0] + ax, nb[1] + ay]; }
          e.x = nb[0] + ox; e.y = nb[1] + oy;
        }
      }
      if (e.base && (sx || sy)) { e.x -= sx; e.y -= sy; if (e.anchor) e.anchor = [e.anchor[0] - sx, e.anchor[1] - sy]; }
      // (a KEEP_TOGETHER group's members move with it)
      if (e.group) for (const m of e.group) if (m !== e) place(m);
    };
    for (const e of list) {
      place(e);
      if (cc && !(e.aflags & AF.NO_CLIENT_COLOR) && !e.cover) {
        if (ccm || e.matrix) {
          const own = e.matrix || (e.color ? cmOfColor(e.color) : null);
          const c2 = ccm || cmOfColor(crgb);
          e.matrix = own ? cmCompose(own, c2) : c2; e.color = null;
        } else e.color = e.color ? e.color.map((v, i) => v * crgb[i]) : crgb;
      }
    }
  }

  // ---- layer buckets, then the sort (RE notes: "Layer buckets", "SIDE_MAP order"), each
  // KEEP_TOGETHER group's members sorted among themselves (SubSort), then plane masters given
  // their planes ("Planes": GroupPlanes)
  function finish() {
  const bucket = (e) => {
    if (e.cover) { e.bucket = 0; e.sortLayer = Infinity; return; }
    let l = e.layer, b = 0;
    if (l >= 20000) { l -= 20000; b -= 64; }
    if (l >= 10000 && mapFormat !== MAP_FORMAT.TOPDOWN_MAP) { l -= 10000; b += 32; e.flags |= REC.NO_POS; }
    if (l >= 5000) { l -= 5000; b += 16; }
    if (e.flags & REC.SCREEN) b += 1;
    e.layer = l; e.bucket = b;
    // (TOPDOWN_MAP: equal layers break ties by position, north and east first)
    const st = e.sortTile || e.tile;
    e.sortLayer = mapFormat === MAP_FORMAT.TOPDOWN_MAP && st ? l - (st[0] - x0 + 32 * (st[1] - y0)) / 262144 : l;
    if (e.group) { for (const m of e.group) if (m !== e) bucket(m); e.group.sort(order); if (side) sideMapPass(e.group, (x) => drawnBox(world, x), tw, th); }
  };
  const side = mapFormat === MAP_FORMAT.SIDE_MAP;
  const order = (a, b) => (a.plane - b.plane) || ((b.pm ? 1 : 0) - (a.pm ? 1 : 0)) || (a.bucket - b.bucket)
    || (side && a.foot && b.foot && !(a.flags & REC.NO_POS) && !(b.flags & REC.NO_POS) ? (b.foot[1] + (b.fsz?.[1] ?? th) - a.foot[1] - (a.fsz?.[1] ?? th)) || (a.x - b.x) : 0)
    || (a.sortLayer - b.sortLayer) || (a.order - b.order);
  if (client) viewClient(out);
  for (const e of out) bucket(e);
  for (const m of masters) { m.bucket = 0; m.sortLayer = m.layer; }
  const all = merge ? mergeSorted(merge, [...out, ...(freshMasters || [])].sort(order), order) : [...out, ...masters].sort(order);
  const firstPass = all.slice();
  if (side) sideMapPass(all, (e) => drawnBox(world, e), tw, th);
  // a plane master holds every other entry on its plane; of two masters on one plane the last
  // one does, the other draws nothing (renderworld pm: the second master's alpha, not the
  // first's colour)
  const top = [];
  for (const e of all) {
    if (e.pm) {
      e.kids = [];
      const was = planes.get(e.plane);
      if (was) { notes.push(`two plane masters on plane ${e.plane}: ${e.kind} ${e.id} is used, ${was.kind} ${was.id} draws nothing`); top.splice(top.indexOf(was), 1); }
      planes.set(e.plane, e); top.push(e);
      continue;
    }
    const m = planes.get(e.plane);
    if (m) m.kids.push(e); else top.push(e);
  }
  // every drawable entry in draw order (group members at their owner's spot), and the render
  // targets by name (the first entry with a name makes it)
  const entries = [], targets = new Map();
  const flat = (e) => {
    if (e.rt && !targets.has(e.rt)) targets.set(e.rt, e);
    if (e.pm) { for (const k of e.kids) flat(k); return; }
    if (e.group) { for (const m of e.group) if (m === e) entries.push(e); else flat(m); return; }
    entries.push(e);
  };
  for (const e of top) flat(e);
  for (const m of masters) if (m.rt && !targets.has(m.rt)) targets.set(m.rt, m);
  if (flatNote) notes.push('plane masters and relays not applied (a filter is set): every plane drawn flat, in plane order');
  return { entries, top, planes, targets, need, notes, particles: pstats, firstPass };
  }
}

// two sorted lists as one
function mergeSorted(a, b, cmp) {
  if (!b.length) return a.slice();
  const out = new Array(a.length + b.length);
  let i = 0, j = 0, k = 0;
  while (i < a.length && j < b.length) out[k++] = cmp(a[i], b[j]) <= 0 ? a[i++] : b[j++];
  while (i < a.length) out[k++] = a[i++];
  while (j < b.length) out[k++] = b[j++];
  return out;
}

// a dir (DM bits: NORTH 1, SOUTH 2, EAST 4, WEST 8) turned as turn(x, y) turns a vector
function turnDir(d, turn) {
  if (!d) return d;
  const [x, y] = turn((d & 4 ? 1 : 0) - (d & 8 ? 1 : 0), (d & 1 ? 1 : 0) - (d & 2 ? 1 : 0));
  return (y > 0 ? 1 : y < 0 ? 2 : 0) | (x > 0 ? 4 : x < 0 ? 8 : 0);
}

// the box an entry paints, map pixels y up [x0, y0, x1, y1]: its icon's size (a tile while the
// icon isn't loaded) where it is drawn, grown by its filters as the client's core library reckons it
// (filterGrowth; renderworld_side filters: a glyph whose outline reaches the next tile east is
// drawn over that tile's turf, one with a size-0 drop shadow isn't) and its transform
export function drawnBox(world, e) {
  const ic = e.icon != null ? world.icons?.get(e.icon) : null;
  const w = ic && !ic.error ? ic.w : world.tileW, h = ic && !ic.error ? ic.h : world.tileH;
  if (e.filters?.length) {
    const [l, b, r, t] = filterGrowth(e.filters, w, h);
    if (l || b || r || t) { const g = drawnBox(world, { ...e, filters: null, x: 0, y: 0 }); return [e.x + g[0] - l, e.y + g[1] - b, e.x + g[2] + r, e.y + g[3] + t]; }
  }
  if (!e.transform) return [e.x, e.y, e.x + w, e.y + h];
  const [a, b, c, d, f, g] = e.transform, cx = e.x + w / 2, cy = e.y + h / 2;
  let x0 = Infinity, y0 = Infinity, x1 = -Infinity, y1 = -Infinity;
  for (const [u, v] of [[-w / 2, -h / 2], [w / 2, -h / 2], [-w / 2, h / 2], [w / 2, h / 2]]) {
    const X = cx + a * u + b * v + c, Y = cy + d * u + f * v + g;
    x0 = Math.min(x0, X); y0 = Math.min(y0, Y); x1 = Math.max(x1, X); y1 = Math.max(y1, Y);
  }
  return [x0, y0, x1, y1];
}

// how far a filter chain grows an icon's drawn box, [left, bottom, right, top] pixels, as
// the client's core library reckons it for the sort (FilterChain::Overflow, the engine library 0x25c5b0; render/filters6):
// not the surface the handlers draw. A soft reach is ceil(5·sqrt|size|), at most 15: blur and
// bloom (+ ceil|offset|) on every side, motion_blur per axis; outline ceil|size|; drop_shadow only
// with a size above 0, x ± its soft reach where that passes 0 (renderworld_side `filters`: the
// default shadow, size 0, doesn't push the glyph over the next tile's turf); a run of waves (≤ 10,
// same WAVE_BOUNDED) Σ|size·x/len|, Σ|size·y/len| (≤ 32), ripples Σ|size| (≤ 32), neither when
// bounded; rays from their centre in the box so far (w x h: the icon's)
function filterGrowth(filters, w = 32, h = 32) {
  const g = [0, 0, 0, 0], all = (n) => { for (let i = 0; i < 4; i++) g[i] += n; };
  const soft = (s) => Math.min(15, Math.ceil(Math.fround(Math.fround(Math.sqrt(Math.abs(s || 0))) * 5)));
  const list = filters.map(filterArgs);
  for (let i = 0; i < list.length; i++) {
    const f = list[i];
    if (f.type === 'blur') all(soft(f.size));
    else if (f.type === 'outline') all(Math.ceil(Math.abs(f.size || 0)));
    else if (f.type === 'bloom') all(soft(f.size) + Math.ceil(Math.abs(f.offset || 0)));
    else if (f.type === 'motion_blur') { const sx = soft(f.x), sy = soft(f.y); g[0] += sx; g[2] += sx; g[1] += sy; g[3] += sy; }
    else if (f.type === 'drop_shadow') {
      if (!(f.size > 0)) continue;
      const s = soft(f.size), x = f.x || 0, y = f.y || 0;
      if (x - s < 0) g[0] -= Math.floor(x - s);
      if (x + s > 0) g[2] += Math.ceil(x + s);
      if (y - s < 0) g[1] -= Math.floor(y - s);
      if (y + s > 0) g[3] += Math.ceil(y + s);
    } else if (f.type === 'wave') {
      const b = (f.flags || 0) & 2;
      let dx = 0, dy = 0, n = 0, j = i;
      for (; j < list.length && list[j].type === 'wave' && ((list[j].flags || 0) & 2) === b && n < 10; j++) {
        const v = list[j], x = v.x || 0, y = v.y || 0, len = Math.sqrt(x * x + y * y);
        if (len >= 0.001) { n++; dx += Math.abs(x / len * (v.size || 0)); dy += Math.abs(y / len * (v.size || 0)); }
      }
      i = j - 1;
      if (!b) { const gx = Math.min(32, Math.ceil(dx)), gy = Math.min(32, Math.ceil(dy)); g[0] += gx; g[2] += gx; g[1] += gy; g[3] += gy; }
    } else if (f.type === 'ripple') {
      let sum = 0, n = 0, first = null, j = i;
      for (; j < list.length && list[j].type === 'ripple'; j++) {
        const v = list[j], size = Math.abs(v.size || 0), rep = Math.abs(v.repeat || 0), fall = v.falloff || 0;
        if (!(size >= 0.001 && rep >= 0.001 && fall >= 0)) continue;
        if (!first) first = v;
        else if (n > 9 || ((first.flags || 0) & 2) !== ((v.flags || 0) & 2) || fall !== (first.falloff || 0) || rep !== Math.abs(first.repeat || 0)) break;
        sum += size; n++;
      }
      i = j - 1;
      if (first && !((first.flags || 0) & 2)) all(Math.min(32, Math.ceil(sum)));
    } else if (f.type === 'rays') {
      const W = w + g[0] + g[2], H = h + g[1] + g[3], cx = W * 0.5 + (f.x || 0), cy = H * 0.5 - (f.y || 0), S = Math.abs(f.size || 0);
      if (!(cx > 0 && cx < W && cy > 0 && cy < H)) continue;
      const reach = (d) => Math.min(32, Math.ceil(S - d - 0.0625));
      g[0] += Math.max(0, reach(cx)); g[1] += Math.max(0, reach(cy)); g[2] += Math.max(0, reach(W - cx)); g[3] += Math.max(0, reach(H - cy));
    }
  }
  return g;
}

// SIDE_MAP's second pass (RE notes CR "SIDE_MAP order"): within each run of the same plane and
// bucket (not a run of NO_POS entries), every pair whose drawn boxes overlap is put in this
// order (sidePair): a footprint wholly north of the other is behind; else the higher layer in
// front; same layer: the footprint further south in front; same bottom: identical footprints
// by insertion order, else the drawn box further right in front. Everything else keeps the
// first pass's order as far as those constraints allow.
function sideMapPass(list, boxOf, tw, th) {
  for (let i = 0; i < list.length;) {
    let j = i;
    while (j < list.length && list[j].plane === list[i].plane && list[j].bucket === list[i].bucket && !list[j].pm === !list[i].pm) j++;
    if (j - i > 1 && !(list[i].flags & REC.NO_POS) && !list[i].pm) reorderRun(list, i, j, boxOf, tw, th);
    i = j;
  }
}

export function reorderRun(list, i0, i1, boxOf, tw, th) {
  const n = i1 - i0, items = list.slice(i0, i1).map((e, k) => ({ e, k, box: boxOf(e), foot: e.foot || [e.x, e.y], after: [], deps: 0 }));
  // overlapping drawn boxes, by a sweep along x
  const byX = [...items].sort((a, b) => a.box[0] - b.box[0]);
  let edges = 0;
  for (let p = 0; p < byX.length; p++) {
    const A = byX[p];
    for (let q = p + 1; q < byX.length && byX[q].box[0] < A.box[2]; q++) {
      const B = byX[q];
      if (B.box[1] >= A.box[3] || A.box[1] >= B.box[3] || B.box[0] >= A.box[2]) continue;
      const front = sidePair(A, B, tw, th);
      if (!front) continue;
      const back = front === A ? B : A;
      back.after.push(front); front.deps++; edges++;
    }
  }
  if (!edges) return;
  // the first pass's order wherever the constraints allow (a heap on the old position)
  const heap = [], push = (x) => { heap.push(x); let c = heap.length - 1; while (c) { const p = (c - 1) >> 1; if (heap[p].k <= x.k) break; heap[c] = heap[p]; c = p; } heap[c] = x; };
  const pop = () => { const top = heap[0], last = heap.pop(); if (heap.length) { let c = 0; for (;;) { let m = 2 * c + 1; if (m >= heap.length) break; if (m + 1 < heap.length && heap[m + 1].k < heap[m].k) m++; if (heap[m].k >= last.k) break; heap[c] = heap[m]; c = m; } heap[c] = last; } return top; };
  for (const it of items) if (!it.deps) push(it);
  const out = [];
  while (heap.length) { const it = pop(); out.push(it.e); for (const f of it.after) if (!--f.deps) push(f); }
  if (out.length < n) for (const it of items) if (it.deps > 0) out.push(it.e);   // (a cycle: left in the first pass's order)
  for (let k = 0; k < n; k++) list[i0 + k] = out[k];
}

// which of two overlapping entries is in front (the reverse-engineering notes' side_map_pair_order), or null. A
// footprint is a tile, or the bounds' box (fsz: renderworld_side side_bounds)
function sidePair(A, B, tw, th) {
  const [ax, ay] = A.foot, [bx, by] = B.foot, [aw, ah] = A.e.fsz || [tw, th], [bw, bh] = B.e.fsz || [tw, th];
  if (ay >= by + bh) return B;                  // A wholly north of B: A behind
  if (by >= ay + ah) return A;
  if (A.e.layer !== B.e.layer) return A.e.layer > B.e.layer ? A : B;
  // (an image in front of its own vis_contents members, whatever their offsets: renderworld_side
  // image_vis, members 8 px east or south of it)
  if (A.e.underImage != null && A.e.underImage === B.e.image) return B;
  if (B.e.underImage != null && B.e.underImage === A.e.image) return A;
  if (ay !== by) return ay < by ? A : B;          // further south in front
  if (ax === bx && aw === bw && ah === bh) return A.e.order > B.e.order ? A : B;
  // (the drawn box further right, by its x1 + x2 (the engine library 0x219bd0); a tie by insertion order:
  // a pillar shifted 8 px onto a 64x64 icon's tile from the east is drawn over it (renderworld_side
  // order), a square 4 px left of another on its tile behind it, bounds or not (side_bounds))
  const d = A.box[0] + A.box[2] - B.box[0] - B.box[2];
  return d ? (d > 0 ? A : B) : A.e.order > B.e.order ? A : B;
}

// A tile's objs (or mobs) in the order the server keeps them: each names the next one (0x08/0x07
// section C), the first is the one no other names; any left over (no chain known) after them
export function contentsOrder(list) {
  if (list.length < 2) return list;
  const byId = new Map(list.map((o) => [o.id, o]));
  const named = new Set(list.map((o) => o.next).filter((n) => byId.has(n)));
  const out = [], seen = new Set();
  for (const h of list) {
    if (named.has(h.id) || seen.has(h)) continue;
    for (let o = h; o && !seen.has(o); o = byId.get(o.next)) { seen.add(o); out.push(o); }
  }
  for (const o of list) if (!seen.has(o)) out.push(o);
  return out;
}

// Which planes show as themselves in the view, from the client's plane masters and relays (for
// drawing a thing alone, where they aren't applied): a plane without a master, or whose master is
// drawn in place (no render_target, or one not starting with "*"), or whose target a relay (a
// screen object with that render_source) draws with BLEND_DEFAULT or OVERLAY onto a plane that
// shows. Planes that reach the picture only through ADD, MULTIPLY or SUBTRACT relays or as masks
// (tgstation's lighting and emissives) don't. -> (plane) => boolean
export function planeShows(world) {
  const masters = new Map(), relays = [];
  for (const sk of world.screenSet) {
    const [kind, sid] = sk.split(':');
    const o = world.get(kind, +sid), a = o && world.app(o.app);
    if (!a || mapOf(a.screen_loc)) continue;                // (the main map's only)
    if (appearanceFlags(a) & AF.PLANE_MASTER) masters.set(a.plane ?? 0, a);     // (the last one on a plane)
    else if (a.render_source) relays.push(a);
  }
  const memo = new Map();
  const shows = (plane) => {
    if (memo.has(plane)) return memo.get(plane);
    memo.set(plane, false);                       // (a cycle shows nothing)
    const m = masters.get(plane);
    let v = !m || !m.render_target || m.render_target[0] !== '*';
    if (!v) for (const r of relays) if (r.render_source === m.render_target && (r.blend_mode || 0) <= 1 && shows(r.plane ?? 0)) { v = true; break; }
    memo.set(plane, v);
    return v;
  };
  return shows;
}

// the map control a screen_loc is on: "map2:1,1" -> "map2"; null for the main map
// (a word with its tile offsets, "CENTER-1" in "CENTER-1:16,SOUTH:5", is a position, not a map;
// an id may hold a ref: tgstation's "character_preview_[0x3000123]:1:0,1:0")
const SCREEN_WORDS = /^(SCREEN_)?(EAST|WEST|NORTH|SOUTH|CENTER|MIDDLE|LEFT|RIGHT|TOP|BOTTOM|TOPLEFT|TOPRIGHT|BOTTOMLEFT|BOTTOMRIGHT|SOUTHWEST|SOUTHEAST|NORTHWEST|NORTHEAST)(-[\d.]+%?)*$/i;
export const mapOf = (sl) => { const m = String(sl ?? '').match(/^\s*([A-Za-z_][\w.\-[\]]*)\s*:/); return m && !SCREEN_WORDS.test(m[1]) ? m[1].toLowerCase() : null; };
export const otherMap = (sl) => mapOf(sl) != null;
// a screen_loc without its map ("map2:1,1" -> "1,1")
export const onMapLoc = (sl) => (mapOf(sl) != null ? String(sl).replace(/^\s*[A-Za-z_][\w.\-[\]]*\s*:/, '') : String(sl));

// the map pixels (bottom-left of each cell, from the view's bottom-left) a screen_loc puts an
// icon at: one cell, or every cell of an "A to B" range
export function screenCells(sl, view, tw, th, size = [tw, th]) {
  const ends = String(sl).split(/\s+to\s+/i);
  const at = (s) => {
    const m = screenPos(s, view, [1, 1], [tw, th], size).match(/^(-?\d+):(-?\d+),(-?\d+):(-?\d+)$/);
    return m ? [(+m[1] - 1) * tw + (+m[2] - 1), (+m[3] - 1) * th + (+m[4] - 1)] : null;
  };
  const a = at(ends[0]);
  if (!a) return [];
  if (ends.length < 2) return [a];
  const b = at(ends[1]);
  if (!b) return [a];
  const out = [];
  for (let y = Math.min(a[1], b[1]); y <= Math.max(a[1], b[1]); y += th) for (let x = Math.min(a[0], b[0]); x <= Math.max(a[0], b[0]); x += tw) out.push([x, y]);
  return out.slice(0, 4096);
}

// local: screenLayout's screen once per world and view: the incremental list builds every
// screen object on its own. Keyed on screenSet, the one array a piece's copy of the world
// (incremental.mjs tracked()) shares with it; the replay's never changes once a list is built
const screenAts = new WeakMap(); // local:
function screenAtOf(world, view) { // local:
  let byView = screenAts.get(world.screenSet); // local:
  if (!byView) screenAts.set(world.screenSet, (byView = new Map())); // local:
  if (!byView.has(view)) byView.set(view, screenLayout(world, null, view)?.screen); // local:
  return byView.get(view); // local:
} // local:

// The main map's screen when client.screen objects stand outside the view ("EAST+1"): it grows
// by whole tiles to hold them (the view stays where it is: "1,1" is still its bottom-left), and
// The reference client centres it on the map control (control: [w, h] in screen pixels; null: the whole
// screen shows), then draws map things (not the HUD) only from the first whole tile the control
// shows (left, top) to one tile past the view (right, bottom): the view's half-shown column
// left of it stays background while the border column right of it shows the map (renderworld
// hud_outside, hud_out_*; the same at a 320x320 control). -> null when the screen is the view,
// else {screen: [x0, y0, x1, y1] tiles, crop, clip: [x0, y0, x1, y1] map pixels from the view's
// bottom-left, y up: what the control shows, where map things are drawn}
export function screenLayout(world, control = null, view = world.view) {
  const tw = world.tileW, th = world.tileH, vw = view.w, vh = view.h;
  let x0 = 0, y0 = 0, x1 = vw, y1 = vh;
  for (const sk of world.screenSet) {
    const [kind, sid] = sk.split(':');
    const a = world.app(world.get(kind, +sid)?.app);
    if (!a?.screen_loc || mapOf(a.screen_loc) != null || appearanceFlags(a) & AF.PLANE_MASTER) continue;
    for (const [x, y] of screenCells(onMapLoc(a.screen_loc).replace(/:\s*[-+]?\d+/g, ''), view, tw, th)) { // local: pixel offsets don't widen it ("WEST-5:-48" and "EAST:33" didn't, 516.1687)
      const cx = Math.floor(x / tw), cy = Math.floor(y / th);
      x0 = Math.min(x0, cx); y0 = Math.min(y0, cy); x1 = Math.max(x1, cx + 1); y1 = Math.max(y1, cy + 1);
    }
  }
  if (!x0 && !y0 && x1 === vw && y1 === vh) return null;
  const S = [(x1 - x0) * tw, (y1 - y0) * th], C = control ? [Math.min(S[0], control[0]), Math.min(S[1], control[1])] : S;
  const k = [Math.floor((S[0] - C[0]) / 2), Math.floor((S[1] - C[1]) / 2)];
  const crop = [x0 * tw + k[0], y1 * th - k[1] - C[1], x0 * tw + k[0] + C[0], y1 * th - k[1]];
  const clip = [Math.max(-tw, x0 * tw + Math.ceil(k[0] / tw) * tw), -th, (vw + 1) * tw, Math.min((vh + 1) * th, y1 * th - Math.ceil(k[1] / th) * th)];
  return { screen: [x0, y0, x1, y1], crop, clip };
}
