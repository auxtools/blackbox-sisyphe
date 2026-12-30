// The incremental draw list (README, "Incremental"): the view's draw list each animation frame,
// rebuilding only what a frame of the view protocol touched. The same result as viewDrawList
// (scene.mjs) but for the entries' `order` numbers (the same order, other values).
//
//   const inc = new IncrementalView(mirror)
//   inc.touch(mirror.frame(f))                // after every frame; inc.touchIcons(ids) when sheets load
//   const { dl, stats } = inc.build({ time })  // each animation frame
//
// Or, in the browser: inc.build({ time, animate: true }) when a frame touched something, and
// inc.animate(time) every animation frame: the pieces are built without animate()'s appearances
// and the entries of those showing one are patched in place at each moment (animate(), below).
//
// The map part is kept per tile (a piece: the tile's raw entries, before the sort, built by
// buildDrawList with raw: true for that tile alone, with what it read recorded: the appearances,
// atoms, tiles and icons). A piece is built again when anything it read was touched, when the tile
// leaves or enters the server's grid or its sight changes, every frame when it shows an animation
// (animate(), a flick) or a particle set, and all of them when something every tile reads changes
// (sight, see_invisible, map format, our mob, the view's size). The screen (client.screen) is one
// piece the same way. Each frame the pieces' entries are copied, moved to the frame's rect, and
// finished together (finishList: the client's view, buckets, the sort, plane masters).
import { buildDrawList, finishList, drawnBox, reorderRun, colorOf, cmOfColor, cmCompose, AF, REC } from './drawlist.mjs';
import { looker, animatedApp, flickEnd } from './anim.mjs';

const FLICK_MS = 10000;            // a flick's piece is rebuilt every frame this long (its state's length isn't known here)
const TILE_ORDER = 1 << 20;          // a piece's entries' order numbers: its tile's index times this, plus its own
const key = (x, y, z) => `${x},${y},${z}`;

export class IncrementalView {
  constructor(world, { keepTiles = 4 } = {}) {
    this.world = world;
    this.keepTiles = keepTiles;       // pieces kept this many tiles outside the rect
    this.pieces = new Map();          // tile key -> piece
    this.screens = new Map();         // 'screen:obj:5' -> piece: each client.screen object its own
    this.index = { apps: new Map(), atoms: new Map(), tiles: new Map(), icons: new Map() };   // what -> Set of piece keys ('screen' too)
    this.dirty = new Set();
    this.sig = '';
    this.stats = { frames: 0, built: 0, reused: 0 };
    this.animated = new Set();        // pieces showing an atom with an animate() record (animate mode): evaluated each frame
    this.animBuild = new Set();       // pieces built with their animations (a change a patch can't make): see animate()
    this.patched = [];                // [copy, its fields before the patch]: animate()'s, undone before each build
  }

  // a frame applied to the mirror: Mirror.frame's answer
  touch(d) {
    if (!d) return;
    if (d.all) { this.clear(); return; }
    for (const [what, set] of [['apps', d.apps], ['atoms', d.atoms], ['tiles', d.tiles], ['icons', d.icons]]) for (const k of set || []) for (const p of this.index[what].get(k) || []) this.dirty.add(p);
  }
  touchIcons(ids) { for (const id of ids) for (const p of this.index.icons.get(id) || []) this.dirty.add(p); }
  clear() { this.restore(); this.last = null; this.animated.clear(); this.animBuild.clear(); this.pieces.clear(); this.screens.clear(); for (const m of Object.values(this.index)) m.clear(); this.dirty.clear(); }

  // what every piece reads: a change rebuilds them all
  signature(v) {
    const w = this.world;
    // (client.dir turns the offsets of turfs shown in vis_contents, inside a piece)
    return [w.sight, w.seeInvisible, w.seeInDark, v.mapFormat, v.client?.dir, w.tileW, w.tileH, w.me, w.view?.w, w.view?.h, w.grid?.mapW, w.grid?.mapH].join();
  }

  build(opts = {}) {
    const t0 = performance.now();
    const w = this.world, { time = Date.now(), look = null, animate = false, sight = true, hud = true, particles, particleStep, particleSets = false, clock0 = null } = opts; // local: clock0
    // (what animate() patched goes back first: the pieces and the last list as they were built)
    this.restore();
    const v = opts.setup; // local: the caller's view setup (scene.mjs's viewSetup works the rect out from the mirror; the replay's comes from the worker)
    this.clock0 = clock0; // local:
    this.now = time;
    if (!v) return null;
    const sig = this.signature(v);
    if (sig !== this.sig) { this.clear(); this.sig = sig; }
    const { big } = v, tw = w.tileW, th = w.tileH, z = big.z;
    // (animate: pieces built without animate() (flicks and icon-state start times as ever), the
    // animations evaluated each frame by animate(); a piece animate() couldn't patch is built with
    // them: lookFor)
    this.mode = animate && !look ? 'animate' : 'look';
    this.client = v.client; this.mapFormat = v.mapFormat;
    const lookAt = this.mode === 'animate' ? looker(w, time, { animate: false, clock0 }) : look; // local: clock0
    let full = null;
    const lookFor = (k) => (this.mode === 'animate' && this.animBuild.has(k) ? (full ??= looker(w, time, { clock0 })) : lookAt); // local: clock0
    let built = 0, reused = 0;
    // (nothing rebuilt and the view where it was: the last list as it is)
    // (sightRev: the mirror's sight codes changed, a frame that may touch nothing else: each
    // tile's code is compared below)
    const fsig = `${JSON.stringify(big)}|${v.so}|${JSON.stringify(v.client)}|${hud}|${w.sightRev ?? ''}`;
    const skeys = [...w.screenSet].filter((k) => !k.endsWith(':?')), sj = skeys.join('|');
    if (this.last && fsig === this.last.fsig && sj === this.last.sj && !this.dirty.size && !this.anyTimed(big, z, time) && skeys.every((k) => this.screens.get(`screen:${k}`) && !due(this.screens.get(`screen:${k}`), time))) {
      this.stats.frames++; this.stats.reused += this.pieces.size;
      return { ...this.last.r, stats: { built: 0, reused: this.pieces.size, ms: performance.now() - t0, same: true } };
    }
    const out = [], need = new Set(), notes = [], pstats = { sets: 0, drawn: 0, random: 0, off: 0 };
    // (the view where it was last frame: what wasn't rebuilt stays as that frame finished it, and
    // only the rebuilt pieces' entries are finished and merged into its order)
    // (or moved by whole tiles, the same size, client.dir north: what stays is moved with it; its
    // order stays a sort's, checked below)
    const msig = `${big.x1 - big.x0}x${big.y1 - big.y0},${big.z}|${v.so}|${JSON.stringify(v.client)}|${hud}`;
    // (client.screen in another order: its pieces' order numbers change, so no merge)
    const lb = this.last?.big, merging = !!(this.last?.firstPass && msig === this.last.msig && sj === this.last.sj && (fsig === this.last.fsig || (v.client?.dir || 1) === 1));
    const sdx = merging ? (lb.x0 - big.x0) * tw : 0, sdy = merging ? (lb.y0 - big.y0) * th : 0;
    const sOrder = merging ? ((lb.y0 - big.y0) * (big.x1 - big.x0 + 1) + (lb.x0 - big.x0)) * TILE_ORDER : 0;
    const sLayer = merging && v.mapFormat === 0 ? ((big.x0 - lb.x0) + 32 * (big.y0 - lb.y0)) / 262144 : 0;
    const keep = merging ? new Set() : null;
    const frameNo = (this.frameNo = (this.frameNo || 0) + 1);
    const add = (piece, dx, dy, base, fresh) => {
      // (a piece not in the last frame's list: kept outside the rect then, its copies made again)
      if (merging && piece.drawnIn !== frameNo - 1) fresh = true;
      piece.drawnIn = frameNo;
      if (fresh || !merging) { piece.copies = piece.out.map((e) => frameCopy(e, dx, dy, base)); for (const c of piece.copies) out.push(c); }
      else for (const c of piece.copies) { keep.add(c); if (sdx || sdy) shift(c, sdx, sdy, sOrder, sLayer); }
      if (piece.need.length) for (const n of piece.need) need.add(n);
      if (piece.notes.length) for (const n of piece.notes) if (!notes.includes(n) || !n.startsWith('particles:')) notes.push(n);
      if (piece.pstats?.sets || piece.pstats?.off) for (const k in pstats) pstats[k] += piece.pstats[k] || 0;
    };
    const rebuild = (k, make) => this.piece(k, make, lookFor(k), time);
    // the map, tile by tile in the full build's order
    const W = big.x1 - big.x0 + 1;
    for (let y = big.y0; y <= big.y1; y++) for (let x = big.x0; x <= big.x1; x++) {
      const k = key(x, y, z);
      let p = this.pieces.get(k), fresh = false;
      const inGrid = w.inGrid(x, y, z), seen = sightKey(w, x, y, z);
      if (!p || due(p, time) || this.dirty.has(k) || p.inGrid !== inGrid || p.seen !== seen) {
        p = rebuild(k, (wv, lk, at) => buildDrawList(wv, { x0: x, y0: y, x1: x, y1: y, z }, { raw: true, sight, screen: false, view: v.sv, mapFormat: v.mapFormat, client: v.client, time: at, particleStep, particles, particleSets, look: lk }));
        p.x = x; p.y = y; p.inGrid = inGrid; p.seen = seen;
        built++; fresh = true;
      } else reused++;
      // (a piece was built with its tile at the rect's corner: moved to its place)
      add(p, (x - big.x0) * tw, (y - big.y0) * th, ((y - big.y0) * W + (x - big.x0)) * TILE_ORDER, fresh);
    }
    // the screen, each object its own piece, in client.screen's order
    const ssig = `${v.so}|${v.sv.w}x${v.sv.h}|${hud}`, sBase = W * (big.y1 - big.y0 + 1) * TILE_ORDER;
    const masters = [], freshMasters = [];
    let flatNote = false;
    skeys.forEach((sk, n) => {
      const k = `screen:${sk}`;
      let s = this.screens.get(k), fresh = false;
      if (!s || due(s, time) || this.dirty.has(k) || s.ssig !== ssig) {
        s = rebuild(k, (wv, lk, at) => buildDrawList(wv, big, { raw: true, noMap: true, screenKeys: new Set([sk]), sight, screen: true, hud, view: v.sv, screenOrigin: v.so, mapFormat: v.mapFormat, time: at, particleStep, particles, particleSets, look: lk }));
        s.ssig = ssig;
        built++; fresh = true;
      } else reused++;
      const base = sBase + n * TILE_ORDER;
      const wasIn = s.drawnIn === frameNo - 1;
      add(s, 0, 0, base, fresh);
      if (fresh || !merging || !wasIn) { s.masterCopies = s.masters.map((m) => frameCopy(m, 0, 0, base)); freshMasters.push(...s.masterCopies); }
      else for (const c of s.masterCopies) keep.add(c);
      masters.push(...s.masterCopies);
      if (s.flatNote) flatNote = true;
    });
    for (const k of [...this.screens.keys()]) if (!skeys.includes(k.slice(7))) this.drop(k);
    // (dirty marks stay on pieces this frame didn't visit: a tile kept outside the rect comes back stale otherwise)
    // (pieces far outside the rect go)
    const K = this.keepTiles;
    for (const [k, p] of this.pieces) if (p.x < big.x0 - K || p.x > big.x1 + K || p.y < big.y0 - K || p.y > big.y1 + K || k.split(',')[2] !== String(z)) this.drop(k);
    const dl = finishList(w, out, masters, { mapFormat: v.mapFormat, x0: big.x0, y0: big.y0, client: v.client, notes, need, pstats, flatNote,
      ...(merging ? { merge: kept(this.last.firstPass, keep, v.mapFormat, th), freshMasters } : {}) });
    this.stats.frames++; this.stats.built += built; this.stats.reused += reused;
    const r = { dl, rect: v.rect, big, so: v.so, pad: v.pad, layout: v.layout };
    this.last = { fsig, msig, sj, big, r, firstPass: dl.firstPass, frameNo };
    this.runs = null; this.boxes = null; this.pos = null; this.ids = null;
    return { ...r, stats: { built, reused, ms: performance.now() - t0 } };
  }

  // whether a piece in the rect is rebuilt this frame (or one is missing: then it is built)
  anyTimed(big, z, time) {
    for (let y = big.y0; y <= big.y1; y++) for (let x = big.x0; x <= big.x1; x++) { const p = this.pieces.get(key(x, y, z)); if (!p || due(p, time)) return true; }
    return false;
  }

  // build one piece, recording what it reads, and index it. make(world, look, time) -> buildDrawList's raw result
  piece(k, make, look = null, time = this.now) {
    this.drop(k); this.dirty.delete(k);
    const deps = this.deps = { apps: new Set(), atoms: new Set(), tiles: new Set([k]), icons: new Set(), timed: false, anims: new Set(), until: null };
    const r = make(this.tracked(k), look && this.lookTracker(look), time);
    this.deps = null;
    const p = { out: r.out, masters: r.masters, need: [...r.need], notes: r.notes, pstats: r.particles, flatNote: r.flatNote, deps, timed: deps.timed || (r.particles?.sets > 0), make, until: deps.until, anims: deps.anims, pix: deps.pix, animBuilt: this.mode === 'animate' && this.animBuild.has(k) };
    for (const what of ['apps', 'atoms', 'tiles', 'icons']) for (const x of deps[what]) { const m = this.index[what]; if (!m.has(x)) m.set(x, new Set()); m.get(x).add(k); }
    (k.startsWith('screen:') ? this.screens : this.pieces).set(k, p);
    if (this.mode === 'animate' && deps.anims.size) this.animated.add(k); else { this.animated.delete(k); this.animBuild.delete(k); }
    return p;
  }
  drop(k) {
    const where = k.startsWith('screen:') ? this.screens : this.pieces, p = where.get(k);
    this.animated.delete(k);
    if (!p) return;
    for (const what of ['apps', 'atoms', 'tiles', 'icons']) for (const x of p.deps[what]) { const s = this.index[what].get(x); if (s) { s.delete(k); if (!s.size) this.index[what].delete(x); } }
    where.delete(k);
  }

  // the world as a piece reads it, with what it reads recorded
  tracked() {
    const w = this.world, self = this;
    const p = Object.create(w);
    const rec = (what, x) => self.deps?.[what].add(x);
    p.app = function (id) { rec('apps', id); return w.app.call(this, id); };
    p.get = function (kind, id) { rec('atoms', id); return w.get.call(this, kind, id); };
    p.byTile = { get: (k) => { rec('tiles', k); return w.byTile.get(k); } };
    p.turfVis = { get: (k) => { rec('tiles', k); return w.turfVis.get(k); } };
    p.icons = { get: (id) => { rec('icons', id); return w.icons?.get(id); } };
    return p;
  }
  // an animate()d or flicked atom makes its piece rebuilt every frame
  // (an animation that is over, or a flick played out, doesn't: looker's `used` names the
  // animations it drew from at this moment; a flick counts for FLICK_MS)
  // (animate mode: an atom with an animate() record puts its piece among those evaluated each
  // frame; a flick rebuilds its piece when it ends (until), its start time is on the entries)
  lookTracker(look) {
    const animate = this.mode === 'animate';
    return (o, a, kind = o?.kind, id = o?.id) => {
      const r = look(o, a, kind, id);
      const d = this.deps;
      if (!d) return r;
      const k = `${kind}:${id}`;
      if (animate) {
        if (this.world.anims?.has(k)) { d.anims.add(k); if (r[0] && (kind === 'obj' || kind === 'mob')) (d.pix ??= new Map()).set(k, r[0].pixel || this.world.app(r[0].app)?.offset || ZERO4); }
        if (look.used?.has(k)) d.anims.add(k);
        // (a flick that hasn't started yet: its start)
        const end = !o?.flick ? null : this.now < o.flick.t ? o.flick.t : flickEnd(this.world, o, r[1]);
        if (end != null && end > this.now && (d.until == null || end < d.until)) d.until = end;
      } else if ((o?.flick && this.now - o.flick.t < FLICK_MS) || look.used?.has(k)) d.timed = true;
      return r;
    };
  }

  // ---- animation each frame (animate mode)
  //
  // After build({ time, animate: true }), animate(time) each frame: the pieces showing an atom with
  // an animate() are built again at `time` (into a scratch list, no bookkeeping), their entries
  // paired with the piece's own one by one and the differences written into the last list's
  // entries in place (x, y, dir, colour, matrix, transform, icon, state, maptext, filters' values,
  // app). What a patch can't do (an entry more or less, another plane, layer, blend, render
  // target, filter types, KEEP_TOGETHER, or SIDE_MAP's order changing) builds that piece again
  // with its animations: -> { rebuild: true } (build again now). A flick's end does the same.
  // The patches are undone by the next build() or animate().
  animate(time) {
    const t0 = performance.now();
    this.restore();
    const out = { pieces: 0, patched: 0, rebuild: false, ms: 0, why: null };
    const last = this.last;
    if (!last || this.mode !== 'animate') return out;
    const w = this.world, side = this.mapFormat === 2;
    let look = null;
    const moved = side ? [] : null;
    for (const k of [...this.animated, ...this.untilKeys(time)]) {
      const p = k.startsWith('screen:') ? this.screens.get(k) : this.pieces.get(k);
      if (!p || p.drawnIn !== last.frameNo) continue;
      if (p.until != null && time >= p.until) { out.rebuild = true; out.why ??= 'a flick ended'; continue; }
      if (!this.animated.has(k)) continue;
      // (every animation over: the model's appearances again; a piece built with them is built again)
      let live = false;
      for (const a of p.anims) if (animatedApp(w, a, time)) { live = true; break; }
      if (!live) { if (p.animBuilt) { this.dirty.add(k); this.animBuild.delete(k); out.rebuild = true; out.why ??= 'an animation ended'; } else this.animated.delete(k); continue; }
      look ??= looker(w, time, { clock0: this.clock0 }); // local: clock0
      const pairs = [];
      if (!this.pairAtoms(k, p, look, time, pairs, side)) {
        this.dirty.add(k); this.animBuild.add(k); out.rebuild = true; out.why ??= `a change a patch can't make (${k})`; continue;
      }
      out.pieces++;
      for (let i = 0; i < pairs.length; i += 3) {
        const c = pairs[i][COPY];
        if (c && this.patch(c, pairs[i], pairs[i + 1], pairs[i + 2], moved, k)) out.patched++;
      }
    }
    // (SIDE_MAP: a drawn box that moved may change the order, which only a build works out)
    if (moved?.length) for (const k of this.sideOrderChanged(moved)) { this.dirty.add(k); this.animBuild.add(k); out.rebuild = true; out.why ??= 'SIDE_MAP order'; }
    out.ms = performance.now() - t0;
    return out;
  }
  // a piece's entries paired with the same built at `time`: only its animated things when they
  // are objs or mobs standing on its tile (each built alone: its entries are a run of the
  // piece's, by their path's first part), else the whole piece. -> false: a patch can't do it
  pairAtoms(k, p, look, time, pairs, side) {
    const w = this.world;
    const atoms = p.x == null ? null : [];
    if (atoms) for (const a of p.anims) {
      const [kind, id] = a.split(':'), o = (kind === 'obj' || kind === 'mob') && w.get(kind, +id);
      const here = w.byTile.get(k); // local:
      if (!o || `${o.x},${o.y},${o.z}` !== k || !(Array.isArray(here) ? here.includes(o) : here?.has?.(o))) return this.pairWhole(p, look, time, pairs, side); // local: replay_world.mjs's byTile holds arrays
      atoms.push(o);
    }
    if (!atoms) return this.pairWhole(p, look, time, pairs, side);
    if (!p.byRoot) { p.byRoot = new Map(); for (const e of p.out) { const r = rootOf(e.path); let l = p.byRoot.get(r); if (!l) p.byRoot.set(r, (l = [])); l.push(e); } }
    const [x, y, z] = k.split(',').map(Number);
    for (const o of atoms) {
      // (the world with this tile holding only o: no turf, no area, no other things)
      const one = Object.create(w);
      one.byTile = { get: (t) => (t === k ? [o] : w.byTile.get(t)) };
      one.turfAt = (tx, ty, tz) => (tx === x && ty === y && tz === z ? null : w.turfAt(tx, ty, tz));
      one.areas = { get: (t) => (t === k ? undefined : w.areas.get(t)) };
      const root = `${o.kind} ${o.id}`;
      if (this.pairShift(o, root, p, time, pairs)) continue;
      const r = p.make(one, look, time);
      if (!pairUp(p.byRoot.get(root) || [], r.out.filter((e) => rootOf(e.path) === root), pairs, side, false)) return false;
    }
    return true;
  }
  // the quick way for an animation of an obj's or mob's pixel_w/pixel_z alone (a bob): its
  // entries moved by the change from the offsets its piece was built with, without building them
  // (what the looker does: the offsets as
  // the atom's own, its appearance's left out). -> false: not that case
  pairShift(o, root, p, time, pairs) {
    const w = this.world, an = animatedApp(w, `${o.kind}:${o.id}`, time);
    if (!an?.fields || an.fields.size !== 1 || !an.fields.has('offset')) return false;
    const P0 = p.pix?.get(`${o.kind}:${o.id}`), P1 = an.app.offset || ZERO4;
    if (!P0) return false;
    if (P0[0] !== P1[0] || P0[1] !== P1[1]) return false;
    const run = p.byRoot.get(root);
    if (!run || run.some((e) => e.particle || e.clip || e.group)) return false;
    const dx = P1[2] - P0[2], dy = P1[3] - P0[3];
    for (const e of run) {
      const n = { ...e, x: e.x + dx, y: e.y + dy };
      if (e.anchor) n.anchor = [e.anchor[0] + dx, e.anchor[1] + dy];
      // (the atom's own entry: its appearance without the offsets, as the looker gives it)
      if (e.path === root && e.app?.offset !== undefined) n.app = noOffset(e.app);
      pairs.push(e, n, false);
    }
    return true;
  }
  pairWhole(p, look, time, pairs, side) {
    const r = p.make(this.world, look, time);
    return pairUp(p.out, r.out, pairs, side, false) && pairUp(p.masters, r.masters, pairs, side, false);
  }

  // pieces in the last list waiting for a flick's end
  untilKeys(time) {
    const out = [];
    for (const m of [this.pieces, this.screens]) for (const [k, p] of m) if (p.until != null && time >= p.until && !this.animated.has(k)) out.push(k);
    return out;
  }

  // one copy c (finished) of raw entry s; n: s's counterpart built at the frame's time. member:
  // a KEEP_TOGETHER member (client.color isn't put on those: the group gets it once)
  patch(c, s, n, member, moved, k) {
    let saved = null;
    const set = (f, v) => { saved ??= {}; if (!(f in saved)) saved[f] = c[f]; c[f] = v; };
    const cl = this.client, cdir = cl?.dir || 1;
    // (finishList turns the map's entries (those with a base) about the view's centre)
    const turned = (dx, dy) => (c.base && cdir !== 1 ? turnVec(cdir, dx, dy) : [dx, dy]);
    const box0 = moved && !(c.flags & REC.NO_POS) ? this.boxOf(c) : null;
    if (n.x !== s.x || n.y !== s.y) { const [dx, dy] = turned(n.x - s.x, n.y - s.y); set('x', c.x + dx); set('y', c.y + dy); }
    for (const f of ['anchor', 'foot']) {
      if (!s[f] || !n[f] || !c[f] || (n[f][0] === s[f][0] && n[f][1] === s[f][1])) continue;
      const [dx, dy] = turned(n[f][0] - s[f][0], n[f][1] - s[f][1]);
      set(f, [c[f][0] + dx, c[f][1] + dy]);
    }
    if (n.dir !== s.dir) set('dir', cdir !== 1 && n.dir ? turnDir(n.dir, cdir) : n.dir);
    if (n.prevDir !== s.prevDir) set('prevDir', cdir !== 1 && n.prevDir ? turnDir(n.prevDir, cdir) : n.prevDir);
    if (!sameNums(n.color, s.color) || !sameNums(n.matrix, s.matrix)) {
      let color = n.color, matrix = n.matrix;
      const cc = cl?.color;
      if (cc && !member && !(n.aflags & AF.NO_CLIENT_COLOR) && !n.cover) {
        const ccm = cc.cm || null, crgb = cc.rgba != null ? colorOf({ rgba: cc.rgba }) : null;
        if (ccm || matrix) { const own = matrix || (color ? cmOfColor(color) : null), c2 = ccm || cmOfColor(crgb); matrix = own ? cmCompose(own, c2) : c2; color = null; }
        else color = color ? color.map((v, i) => v * crgb[i]) : crgb;
      }
      set('color', color); set('matrix', matrix);
    }
    if (!sameNums(n.transform, s.transform)) set('transform', n.transform);
    if (!sameNums(n.clip, s.clip)) set('clip', n.clip && c.clip && s.clip ? c.clip.map((v, i) => v + n.clip[i] - s.clip[i]) : n.clip);
    for (const f of ['icon', 'state', 'maptext', 'mtbox', 'filters', 'fill', 'fillSize', 'aniso']) if (n[f] !== s[f]) set(f, n[f]);
    // (the appearance as it looks then: what the renderer reads the animation's start times from)
    if (n.app !== s.app && !sameApp(n.app, s.app)) set('app', n.app);
    if (!saved) return false;
    this.patched.push([c, saved]);
    if (box0) { const b1 = drawnBox(this.world, c); if (b1.some((v, i) => v !== box0[i])) moved.push({ c, box0, box1: b1, k }); }
    return true;
  }
  // undo animate()'s patches
  restore() {
    for (let i = this.patched.length - 1; i >= 0; i--) Object.assign(this.patched[i][0], this.patched[i][1]);
    this.patched.length = 0;
  }

  // ---- SIDE_MAP: the order of a run (one plane and bucket) follows the drawn boxes that overlap
  // (drawlist.mjs sideMapPass): it can only change when an entry overlaps other entries than it
  // did, or one it overlaps moved sideways (the tie-break by x). -> the pieces to build again
  boxOf(c) {
    this.boxes ??= new Map();
    let b = this.boxes.get(c);
    if (!b) { b = drawnBox(this.world, c); this.boxes.set(c, b); }
    return b;
  }
  // the entries of a run whose boxes (as built) can meet either box, and every moved one: a hash
  // of the run's boxes by tiles (made once a build; a box over 64 tiles is always looked at)
  near(run, b0, b1, now) {
    const S = this.world.tileW, T = this.world.tileH;
    if (!run.cells) {
      run.cells = new Map(); run.big = [];
      for (const e of run.list) {
        const b = this.boxOf(e), x0 = Math.floor(b[0] / S), x1 = Math.floor(b[2] / S), y0 = Math.floor(b[1] / T), y1 = Math.floor(b[3] / T);
        if ((x1 - x0 + 1) * (y1 - y0 + 1) > 64) { run.big.push(e); continue; }
        for (let x = x0; x <= x1; x++) for (let y = y0; y <= y1; y++) { const k = x * 65536 + y; let l = run.cells.get(k); if (!l) run.cells.set(k, (l = [])); l.push(e); }
      }
    }
    // (an entry may come more than once: harmless)
    const out = [run.big, run.moved];
    const x0 = Math.floor(Math.min(b0[0], b1[0]) / S), x1 = Math.floor(Math.max(b0[2], b1[2]) / S), y0 = Math.floor(Math.min(b0[1], b1[1]) / T), y1 = Math.floor(Math.max(b0[3], b1[3]) / T);
    if ((x1 - x0 + 1) * (y1 - y0 + 1) > 256) return [run.list];
    for (let x = x0; x <= x1; x++) for (let y = y0; y <= y1; y++) { const l = run.cells.get(x * 65536 + y); if (l) out.push(l); }
    return out;
  }
  sideOrderChanged(moved) {
    const last = this.last;
    if (!this.runs) {
      // (the runs as sideMapPass takes them: one plane and bucket, in the first pass's order; a
      // KEEP_TOGETHER group's members are their own run, kept as finished)
      this.runs = new Map(); this.runList = [];
      let run = null;
      for (const e of last.firstPass) {
        if (!run || e.plane !== run.list[0].plane || e.bucket !== run.list[0].bucket || !e.pm !== !run.list[0].pm) { run = { list: [] }; this.runList.push(run); }
        run.list.push(e);
        if (!e.pm) this.runs.set(e, run);
        if (e.group) { const g = { list: e.group, group: true }; this.runList.push(g); for (const m of e.group) if (m !== e) this.runs.set(m, g); }
      }
    }
    const now = new Map(moved.map((m) => [m.c, m.box1]));
    const box = (e) => now.get(e) || this.boxOf(e);
    const ov = (a, b) => a[0] < b[2] && b[0] < a[2] && a[1] < b[3] && b[1] < a[3];
    const out = new Set(), sigs = new Map();
    for (const r of this.runList) r.moved = [];
    for (const m of moved) this.runs.get(m.c)?.moved.push(m.c);
    // (what differs from the build in a run's constraints: the pairs that overlap or stopped, the
    // sideways moves of overlapping ones. The same overlaps, nothing sideways: the same order)
    for (const m of moved) {
      const { c, box0, box1, k } = m;
      const run = this.runs.get(c);
      if (!run || run.list.length < 2 || run.list[0].flags & REC.NO_POS) continue;
      const sx = box1[0] + box1[2], sideways = box0[0] + box0[2] !== sx;
      let sig = null;
      for (const l of this.near(run, box0, box1, now)) for (const o of l) {
        if (o === c) continue;
        const b0 = this.boxOf(o), b1 = box(o), was = ov(box0, b0), is = ov(box1, b1);
        if (was !== is || ((is || was) && (sideways || b0[0] + b0[2] !== b1[0] + b1[2]))) (sig ??= []).push(`${this.idOf(o)}:${is ? 1 : 0}:${b1[0] + b1[2]}`);
      }
      if (!sig) continue;
      if (run.group) { out.add(k); continue; }
      let r = sigs.get(run);
      if (!r) sigs.set(run, (r = { parts: [], keys: [] }));
      r.parts.push(`${this.idOf(c)}@${sx}>${sig.join(',')}`); r.keys.push(k);
    }
    // (else the run's order worked out again with the boxes as they are now, once for those
    // constraints: a build only when it differs)
    for (const [run, { parts, keys }] of sigs) {
      const sig = parts.join(';');
      run.seen ??= new Map();
      let same = run.seen.get(sig);
      if (same == null) {
        if (!this.pos) { this.pos = new Map(); this.last.r.dl.entries.forEach((e, i) => this.pos.set(e, i)); }
        const l = run.list.slice();
        reorderRun(l, 0, l.length, box, this.world.tileW, this.world.tileH);
        same = true;
        for (let i = 1; i < l.length && same; i++) if (!((this.pos.get(l[i - 1]) ?? -1) < (this.pos.get(l[i]) ?? -1))) same = false;
        if (run.seen.size < 256) run.seen.set(sig, same);
      }
      if (!same) for (const k of keys) out.add(k);
    }
    return out;
  }
  // a number for an entry of the last list (its place in the first pass)
  idOf(e) {
    if (!this.ids) { this.ids = new Map(); this.last.firstPass.forEach((x, i) => { this.ids.set(x, i); if (x.group) x.group.forEach((m, j) => { if (m !== x) this.ids.set(m, `${i}.${j}`); }); }); }
    return this.ids.get(e);
  }


}

const ZERO4 = [0, 0, 0, 0];
const noOffsets = new WeakMap();
const noOffset = (a) => { let b = noOffsets.get(a); if (!b) noOffsets.set(a, (b = { ...a, offset: undefined })); return b; };
const rootOf = (path) => { const i = path.indexOf(' >'); return i < 0 ? path : path.slice(0, i); };

// whether a piece is built again this frame: every frame (particles, or animations in look mode),
// or a flick it shows has ended
const due = (p, time) => p.timed || (p.until != null && time >= p.until);

// the raw entries of a piece (s) and the same built at another moment (n), paired: [s, n, member]
// triples into `pairs`; false when they differ in what a patch can't change
const SHAPE = ['path', 'kind', 'id', 'plane', 'layer', 'blend', 'aflags', 'flags', 'rs', 'rt', 'pm', 'cover', 'particle', 'apart', 'gone', 'image', 'underImage'];
function pairUp(sl, nl, pairs, side, member) {
  if (sl.length !== nl.length) return false;
  for (let i = 0; i < sl.length; i++) {
    const s = sl[i], n = nl[i];
    for (const f of SHAPE) if (s[f] !== n[f]) return false;
    if ((s.filters?.length || 0) !== (n.filters?.length || 0) || s.filters?.some((f, j) => f.type !== n.filters[j].type)) return false;
    // (SIDE_MAP sorts by the footprint)
    if (side && (!sameNums(s.foot, n.foot) || !sameNums(s.fsz, n.fsz))) return false;
    // (TOPDOWN_MAP breaks ties by the tile a negative pixel offset reaches into)
    if (!sameNums(s.sortTile, n.sortTile) || !sameNums(s.tile, n.tile)) return false;
    pairs.push(s, n, member);
    if (s.group || n.group) {
      if (!s.group || !n.group || s.group.length !== n.group.length) return false;
      const sg = s.group.filter((m) => m !== s), ng = n.group.filter((m) => m !== n);
      if (s.group.indexOf(s) !== n.group.indexOf(n) || !pairUp(sg, ng, pairs, side, true)) return false;
    }
  }
  return true;
}
const sameApp = (a, b) => {
  if (!a || !b) return a === b;
  let n = 0;
  for (const k in a) { if (a[k] !== b[k] || !(k in b)) return false; n++; }
  for (const k in b) n--;
  return n === 0;
};
const sameNums = (a, b) => a === b || (!!a && !!b && a.length === b.length && a.every((v, i) => v === b[i]));
// a vector and a dir turned as finishList turns them for client.dir
const turnVec = (cdir, x, y) => (cdir === 4 ? [-y, x] : cdir === 2 ? [-x, -y] : cdir === 8 ? [y, -x] : [x, y]);
function turnDir(d, cdir) {
  const [x, y] = turnVec(cdir, (d & 4 ? 1 : 0) - (d & 8 ? 1 : 0), (d & 1 ? 1 : 0) - (d & 2 ? 1 : 0));
  return (y > 0 ? 1 : y < 0 ? 2 : 0) | (x > 0 ? 4 : x < 0 ? 8 : 0);
}

// a tile's sight as the draw list reads it
function sightKey(w, x, y, z) {
  if (typeof w.seenCode === 'function') return w.seen ? w.seenCode(x, y, z) : 0;
  return `${w.tileUnseen(x, y, z, 'turf')}|${w.tileUnseen(x, y, z, 'obj')}|${w.tileUnseen(x, y, z, 'mob')}|${w.infraSeen(x, y, z)}`;
}

// an entry for this frame: moved by (dx, dy), its order after its tile's. finishList changes
// entries, so each raw entry has one copy, made once and reset each frame: the fields finishList
// writes (the list a build returns is good until the next build)
const COPY = Symbol('frame copy');
// (an [x, y] of the raw entry moved, into the copy's own array: viewClient may have put a new one)
const moved = (into, from, dx, dy) => { const a = Array.isArray(into) && into !== from ? into : [0, 0]; a[0] = from[0] + dx; a[1] = from[1] + dy; return a; };
function frameCopy(e, dx, dy, base) {
  let c = e[COPY];
  if (!c) { c = { ...e }; Object.defineProperty(e, COPY, { value: c }); c.foot = c.base = c.anchor = c.clip = undefined; }
  c.x = e.x + dx; c.y = e.y + dy; c.order = e.order + base;
  c.layer = e.layer; c.flags = e.flags; c.dir = e.dir; c.prevDir = e.prevDir; c.color = e.color; c.matrix = e.matrix;
  if (e.foot) c.foot = moved(c.foot, e.foot, dx, dy);
  if (e.base) c.base = moved(c.base, e.base, dx, dy);
  if (e.anchor) c.anchor = moved(c.anchor, e.anchor, dx, dy);
  if (e.clip) c.clip = [e.clip[0] + dx, e.clip[1] + dy, e.clip[2] + dx, e.clip[3] + dy];
  if (e.group) c.group = e.group.map((m) => (m === e ? c : frameCopy(m, dx, dy, base)));
  if (e.kids) c.kids = [];
  return c;
}

// a finished entry of the last frame moved with the rect (map entries only: the screen's stay)
// (TOPDOWN_MAP's tie-break counts tiles from the rect's corner: a screen object's vis_contents
// member on the map has one too)
function shift(c, dx, dy, dOrder, dLayer) {
  if (dLayer && (c.sortTile || c.tile) && !c.cover) c.sortLayer += dLayer;
  if (c.base) {
    c.x += dx; c.y += dy; c.order += dOrder;
    for (const a of [c.foot, c.base, c.anchor]) if (a) { a[0] += dx; a[1] += dy; }
    if (c.clip) c.clip = [c.clip[0] + dx, c.clip[1] + dy, c.clip[2] + dx, c.clip[3] + dy];
  }
  if (c.group) for (const m of c.group) if (m !== c) shift(m, dx, dy, dOrder, dLayer);
}

// the last frame's first-pass order, less what went, still sorted (else sorted again: a move
// can reorder TOPDOWN_MAP's ties between things with a tile and things without)
function kept(list, keep, mapFormat, th) {
  const out = list.filter((c) => keep.has(c));
  const side = mapFormat === 2;
  const cmp = (a, b) => (a.plane - b.plane) || ((b.pm ? 1 : 0) - (a.pm ? 1 : 0)) || (a.bucket - b.bucket)
    || (side && a.foot && b.foot && !(a.flags & 0x100) && !(b.flags & 0x100) ? (b.foot[1] + (b.fsz?.[1] ?? th) - a.foot[1] - (a.fsz?.[1] ?? th)) || (a.x - b.x) : 0)
    || (a.sortLayer - b.sortLayer) || (a.order - b.order);
  for (let i = 1; i < out.length; i++) if (cmp(out[i - 1], out[i]) > 0) return out.sort(cmp);
  return out;
}
