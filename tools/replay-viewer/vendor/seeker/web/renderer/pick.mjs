// Picking: what a click at a point of the drawn picture hits (docs/web/RENDERER.md, "Pick"). The
// things that may cover the point and take clicks, in draw order, are drawn as quads into a 1x1
// integer target at the point (the sprites' id pass: an id where the icon is opaque, mouse_opacity
// 1, or anywhere in its quad, 2); the last written id is read back.
//
// Which things, in which order and as whom: the click code's rules (flat.mjs pickList and
// clickRules), not the picture's surfaces: every plane's things in place, whether they reach the
// picture through relays, render targets or blends; a relay without PASS_MOUSE takes its plane's
// clicks; a render_source copy of a thing is hit on its source's pixels and takes the click (its
// source does with PASS_MOUSE); a plane master with mouse_opacity 2 takes what nothing on its
// plane or above takes; planes whose master has mouse_opacity 0 take none.
//
// The list's structure is worked out once per list (cached on its `top`); positions, transforms,
// icon states and glides are read at the click, as the last draw showed them.
//
// createPicker(gl, sprites, textures, {tile}) -> {pick(last, x, y, {W, H, dpr}) -> {kind, id,
// name, screen, iconX, iconY, mapX, mapY} | null, stats()}
//   last: what the renderer's last draw drew ({list, flatIn, flat, sheets, view, zoom, timeMs,
//   clock0, offset})
import { pickList, iconPoint, foldGroupTf } from './flat.mjs';
import { stateOf, cellOf, entryFrame } from './sheets.mjs';
import { packQuad, STRIDE } from './sprites.mjs';

const ASYNC_MAX_MS = 1000;
// (a draw's shift as the draw applies it: whole map pixels, compose.mjs pos(); a fraction here put
// the hit test and icon-x/icon-y half a pixel off what the picture shows)
const whole = (o) => (o ? [Math.round(o[0]), Math.round(o[1])] : null);
const WHITE = { w: 1, h: 1, data: new Uint8Array([255, 255, 255, 255]) };

export function createPicker(gl, sprites, textures, { tile = [32, 32] } = {}) {
  const UNITS = sprites.units;
  const cache = new WeakMap();
  let idFb = null, idTex = null, pdata = new Float32Array(STRIDE * 64);
  const st = { lists: 0, items: 0, candidates: 0, ms: 0 };
  const idTarget = () => {
    if (idFb) return idFb;
    idTex = gl.createTexture();
    sprites.bindUnit(0, idTex);
    gl.texImage2D(gl.TEXTURE_2D, 0, gl.R32UI, 1, 1, 0, gl.RED_INTEGER, gl.UNSIGNED_INT, null);
    gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MIN_FILTER, gl.NEAREST);
    gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MAG_FILTER, gl.NEAREST);
    sprites.bindUnit(0, null);
    idFb = gl.createFramebuffer();
    gl.bindFramebuffer(gl.FRAMEBUFFER, idFb);
    gl.framebufferTexture2D(gl.FRAMEBUFFER, gl.COLOR_ATTACHMENT0, gl.TEXTURE_2D, idTex, 0);
    return idFb;
  };

  // the list's pick view: from the full list when there is one (a flat list made here keeps it),
  // else the flat records as they are (a flat list from JSON)
  function viewOf(last) {
    const list = last.flatIn ? last.flat.list : last.list;
    if (!list) return null;
    const key = Array.isArray(list) ? list : list.top;
    let v = cache.get(key);
    if (!v) { v = pickList(list); cache.set(key, v); st.lists++; }
    return v;
  }

  // a thing to draw in the id pass, as the last draw showed it: {icon, state, dir, prev, x, y,
  // tf, fill, fw, fh, t0, clock0, flick, mo}
  function liveOf(it, sizeOf, offset) {
    const e = it.e, app = e.app || {};
    let tf = it.plain ? null : e.transform || null;
    if (it.g?.tf) tf = foldGroupTf(e, tf, it.g.owner, it.g.tf, sizeOf);
    const off = whole(offset ? offset(it.src || e) : null);
    return { icon: e.icon, state: e.state || '', dir: e.dir || 2, prev: e.prevDir, x: e.x + it.dx + (off ? off[0] : 0), y: e.y + it.dy + (off ? off[1] : 0), tf,
      fill: e.fill || null, fw: e.fillSize?.[0] || 1, fh: e.fillSize?.[1] || 1, t0: app._t0 ?? null, clock0: app._clock0 ?? null, flick: !!app._flick, src: !!it.src };
  }

  // What a click at (x, y) (CSS pixels from the canvas's top-left) hits, as the last draw showed it
  function pick(last, x, y, o) {
    const p = prepare(last, x, y, o);
    return p && p.finish(p.drawn ? readSync() : 0);
  }
  // the same, with the id read back without stalling the page (pickAsync: latency, LAT stream):
  // -> a Promise of what pick() returns
  async function pickAsync(last, x, y, o) {
    const p = prepare(last, x, y, o);
    return p && p.finish(p.drawn ? await readAsync() : 0);
  }

  // the id pass at the point drawn (its candidates' quads into the 1x1 target, left bound to it);
  // -> {drawn, finish(id) -> the hit} or null (outside the picture)
  function prepare(last, x, y, { W, H, dpr = 1 }) {
    if (!last) return null;
    const t0 = performance.now();
    const { view, zoom, sheets, timeMs, clock0, offset } = last;
    const k = zoom * dpr, dx = Math.floor(x * dpr), dy = Math.floor(H - y * dpr - 1e-9);
    if (dx < 0 || dy < 0 || dx >= W || dy >= H) return null;
    const mx0 = view.x + dx / k, my0 = view.y + dy / k;
    const sizeOf = (icon) => { const s = icon != null && sheets.get(icon); return s ? [s.table.w, s.table.h] : tile; };
    const v = viewOf(last);
    // (a flat list's glide offset takes a record: the entry wrapped)
    const live = v && offset ? (last.flatIn ? (e) => offset({ e }) : offset) : null;
    // (the things in draw order: the pick view's items, or the flat records)
    const things = v ? v.items : last.flat.records;
    const picks = v ? v.picks : last.flat.picks;
    const grab = v ? v.grab : last.flat.grab || null;
    const white = textures.of(WHITE);
    const cand = [], runs = [];
    let run = null;
    for (let ti = 0; ti < things.length; ti++) {
      const t = things[ti];
      if (t.pick < 0) continue;
      const p = picks[t.pick];
      if (!p.mo) continue;
      const r = v ? liveOf(t, sizeOf, live) : t;
      const off = !v && offset ? whole(offset(t)) : null;
      let tex, rect, w, h;
      if (r.fill) { tex = white; rect = [0, 0, 1, 1]; w = r.fw; h = r.fh; }
      else {
        const sh = sheets.get(r.icon);
        if (!sh) continue;
        // (not near the point: no cell looked up)
        if (!r.tf) { const X = r.x + (off ? off[0] : 0), Y = r.y + (off ? off[1] : 0); if (mx0 + 1 / k <= X || mx0 >= X + sh.table.w || my0 + 1 / k <= Y || my0 >= Y + sh.table.h) continue; }
        const s = stateOf(sh.table, r.state);
        const fr = s && s.frames > 1 ? entryFrame(s, r.clock0 == null && clock0 != null ? { t0: r.t0, clock0, flick: r.flick } : r, timeMs) : null;
        const c = cellOf(sh.table, s, r.dir, r.prev, fr);
        if (!c) continue;
        const a = textures.cell(sh.pages[c.page], c.sx, c.sy, c.w, c.h);
        if (a.error || a.wait) continue;
        tex = a.t; rect = a.rect; w = c.w; h = c.h;
      }
      const j = cand.length;
      if (pdata.length < (j + 1) * STRIDE) { const d = new Float32Array(pdata.length * 2); d.set(pdata); pdata = d; }
      // (a copy is hit on its source's opaque pixels, whatever its mouse_opacity)
      const mo = r.src ? 1 : p.mo;
      const b = packQuad(pdata, j, { x: r.x + (off ? off[0] : 0), y: r.y + (off ? off[1] : 0), w, h, tf: r.tf, rect, id: ti + 1, flags: mo });
      if (!(mx0 + 1 / k > b[0] && mx0 < b[2] && my0 + 1 / k > b[1] && my0 < b[3])) continue;
      let slot = run ? run.ts.indexOf(tex) : -1;
      if (slot < 0) {
        if (!run || run.ts.length >= UNITS) { run = { ts: [], from: j, n: 0 }; runs.push(run); }
        slot = run.ts.length; run.ts.push(tex);
      }
      pdata[j * STRIDE + 7] = mo + 4 * slot;
      cand.push(ti); run.n++;
    }
    st.items = things.length; st.candidates = cand.length;
    let n = 0;
    if (cand.length) {
      gl.bindFramebuffer(gl.FRAMEBUFFER, idTarget());
      gl.viewport(0, 0, 1, 1);
      gl.clearBufferuiv(gl.COLOR, 0, new Uint32Array([0, 0, 0, 0]));
      gl.disable(gl.BLEND);
      gl.useProgram(sprites.idp.p);
      sprites.setView(sprites.idp, mx0, my0, 1 / k, 1 / k);
      gl.bindVertexArray(sprites.vao);
      sprites.upload(pdata, cand.length);
      for (const r of runs) sprites.drawRun(r);
      gl.bindVertexArray(null);
    }
    const finish = (n) => {
      st.ms = performance.now() - t0;
      // (nothing on the grabbing plane or above took it: the plane master does)
      let pi = n ? things[n - 1].pick : grab ? grab.pick : -1;
      if (pi < 0) return null;
      if (picks[pi].as != null) pi = picks[pi].as;
      const p = picks[pi];
      const px = view.x + (x * dpr) / k, py = view.y + (H - y * dpr) / k;
      // (icon-x/icon-y from the list's anchors: the point taken back by the shift the thing hit was
      // drawn with (gliding: the HUD with the camera, a moving thing on its way), as its hit test
      // placed it. Measured without it, a click while walking found the HUD where it would be with
      // the camera at rest: icon-y up to a tile past a button's top walking down, icon-x past its
      // right side walking left, and the object refused the press: the click lost)
      const ht = n ? things[n - 1] : null;
      const sh = whole(!ht ? null : v ? (live ? live(ht.src || ht.e) : null) : (offset ? offset(ht) : null));
      const [iconX, iconY] = iconPoint(p, Math.floor(px - (sh?.[0] || 0)), Math.floor(py - (sh?.[1] || 0)), tile);
      return { kind: p.kind, id: p.id, name: p.name, screen: p.screen, iconX, iconY, mapX: Math.floor(px), mapY: Math.floor(py) };
    };
    return { drawn: cand.length > 0, finish };
  }

  // the id at the target's pixel, read now (the page waits for the GPU to finish everything before)
  function readSync() {
    const out = new Uint32Array(4);
    gl.readPixels(0, 0, 1, 1, gl.RGBA_INTEGER, gl.UNSIGNED_INT, out);
    gl.bindFramebuffer(gl.FRAMEBUFFER, null);
    gl.enable(gl.BLEND);
    return out[0];
  }
  // the same into a pixel buffer, fenced; read once the GPU got there (the page goes on meanwhile;
  // polled every ms, at most ASYNC_MAX_MS, then read as readSync does)
  function readAsync() {
    const buf = gl.createBuffer();
    gl.bindBuffer(gl.PIXEL_PACK_BUFFER, buf);
    gl.bufferData(gl.PIXEL_PACK_BUFFER, 16, gl.STREAM_READ);
    gl.readPixels(0, 0, 1, 1, gl.RGBA_INTEGER, gl.UNSIGNED_INT, 0);
    gl.bindBuffer(gl.PIXEL_PACK_BUFFER, null);
    gl.bindFramebuffer(gl.FRAMEBUFFER, null);
    gl.enable(gl.BLEND);
    const sync = gl.fenceSync(gl.SYNC_GPU_COMMANDS_COMPLETE, 0);
    gl.flush();
    const t = performance.now();
    return new Promise((resolve) => {
      const poll = () => {
        const s = gl.isContextLost() ? gl.ALREADY_SIGNALED : gl.clientWaitSync(sync, 0, 0);
        if (s === gl.TIMEOUT_EXPIRED && performance.now() - t < ASYNC_MAX_MS) { setTimeout(poll, 1); return; }
        gl.deleteSync(sync);
        const out = new Uint32Array(4);
        if (!gl.isContextLost()) { gl.bindBuffer(gl.PIXEL_PACK_BUFFER, buf); gl.getBufferSubData(gl.PIXEL_PACK_BUFFER, 0, out); gl.bindBuffer(gl.PIXEL_PACK_BUFFER, null); }
        gl.deleteBuffer(buf);
        resolve(out[0]);
      };
      poll();
    });
  }

  return { pick, pickAsync, stats: () => ({ ...st }) };
}
