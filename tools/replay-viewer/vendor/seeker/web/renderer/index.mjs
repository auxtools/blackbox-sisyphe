// The WebGL2 renderer (docs/web/PLAN.md, "Renderer (WebGL2)"; docs/web/RENDERER.md). A draw
// list is composed as our CPU compositor composes it (compose.mjs: plane masters as surfaces,
// relays, render targets, KEEP_TOGETHER, every blend mode, filters as shader passes), one texel a
// map pixel, into a frame surface that is scaled to the canvas at the end; clicks are answered by
// an id pass into a 1x1 integer target at the point. Interface: README.md.
import { createPicker } from './pick.mjs';
import { createSurfacePool, setBlend, forgetShaders, shaderFailures } from './gl.mjs';
import { createSprites, createTextures, packQuad, STRIDE, PM, UP } from './sprites.mjs';
import { createPasses } from './passes.mjs';
import { walk } from './compose.mjs';
import { FILTERS } from './filters/index.mjs';
import { createGpuTimer } from './gputime.mjs';
import { createScaler } from './scale.mjs';

// createRenderer(canvas, { background: [r, g, b, a] 0..255, tile: [w, h], units (textures a draw
// call may use, 1..16), filters (type -> apply: filters/index.mjs), maptext (null or the maptext
// module: {get(entry, [x, y]) -> {image, x, y, w, h} | null}), quality ({blurScale, ...}) })
export function createRenderer(canvas, { background = [0, 0, 0, 255], tile = [32, 32], units = 4, filters = FILTERS, maptext = null, quality = {}, onGpuTime = null } = {}) {
  const gl = canvas.getContext('webgl2', { alpha: background[3] < 255, antialias: false, premultipliedAlpha: true, preserveDrawingBuffer: true, powerPreference: 'high-performance' }); // local: a see-through background makes a see-through canvas
  if (!gl) throw new Error('WebGL2 is not available');
  forgetShaders(gl);
  const sprites = createSprites(gl, { units });
  // (quality.texBudgetMB: sheet pages over it evicted, least recently drawn first: sprites.mjs)
  // (quality.atlas: the cells drawn copied into atlas textures, pages kept only to copy from:
  // sprites.mjs createTextures)
  const textures = createTextures(gl, sprites, { budgetMB: quality?.texBudgetMB ?? null, atlas: quality?.atlas ?? true, atlasBudgetMB: quality?.atlasBudgetMB ?? null, pageIdleMs: quality?.pageIdleMs ?? 3000 });
  // (each entry's last cell: drawn while its page is decoded again)
  const lastCell = new WeakMap();
  const pool = createSurfacePool(gl);
  const passes = createPasses(gl, sprites);
  const UNITS = sprites.units;
  // (the GPU's time per frame, where the browser can measure it: gputime.mjs)
  const gpu = createGpuTimer(gl, { onResult: onGpuTime });
  // (the frame scaled to the canvas: nearest by the sprite program, any other filter by scale.mjs)
  const scaler = createScaler(gl, sprites);
  let scaling = 'nearest';

  // a 1x1 white texture for solid fills
  const whiteImg = { w: 1, h: 1, data: new Uint8Array([255, 255, 255, 255]) };
  let white = null;

  let data = new Float32Array(STRIDE * 2048);
  let W = canvas.width, H = canvas.height, dpr = 1;
  let last = null;             // what the last draw drew: for pick()
  let cleared = 0;             // texels cleared in the last frame
  const st = { entries: 0, records: 0, drawn: 0, waiting: 0, batches: 0, ms: 0, frames: 0, notes: [], perf: {} };

  // a flat list's records ({records, picks}: what older tests pass as JSON) as plain entries
  const fromFlat = (flat) => flat.records.map((r) => ({
    icon: r.icon, state: r.state, dir: r.dir, prevDir: r.prev, x: r.x, y: r.y, matrix: r.m || null, transform: r.tf || null, blend: r.blend || 0,
    aflags: r.point ? 512 : 0, _t0: r.t0, _clock0: r.clock0, _flick: r.flick, ...(r.fill ? { fill: r.fill, fillSize: [r.fw, r.fh] } : {}), _rec: r,
  }));

  // Draw a list. list: buildDrawList's result (or its `top`), or flatten()'s result.
  // opts: {sheets: {get(icon) -> {table, pages} | null}, view: {x, y, w, h, zoom} (map pixels:
  // the bottom-left of what shows, its size; zoom: CSS pixels per map pixel), timeMs (the game's
  // clock: icon animation frames), clock0 (the clock's origin for states that loop forever,
  // where the entries don't carry one), offset(entry) -> [dx, dy] | null (gliding), clip ([x0, y0,
  // x1, y1) map pixels: the map control's viewport, for map things drawn straight onto the picture),
  // haze ({plane, sources: [{x, y, r, k}], t}: heat haze on that plane master, haze.mjs)}
  function draw(list, opts = {}) {
    // (a context gone without its event reaching the page (seen on Firefox for Android): nothing
    // drawn, nothing made; the context keeper (context.mjs) takes it as lost)
    if (gl.isContextLost()) { st.lost = true; return { drawn: 0, waiting: 0, batches: 0, lost: true }; }
    // (every surface back in the pool whatever happens: a frame that throws never keeps any)
    pool.reclaim();
    try { return drawFrame(list, opts); } finally { pool.reclaim(); gpu.end(); }
  }
  function drawFrame(list, { sheets, view, timeMs = null, offset = null, clock0 = null, clip = null, haze = null } = {}) {
    const t0 = performance.now();
    gpu.begin();
    const flatIn = !!(list && list.records);
    const top = flatIn ? fromFlat(list) : list;
    const off = flatIn && offset ? (e) => offset(e._rec) : offset;
    // (the view on whole map pixels: the camera moves a pixel at a time, every surface on one grid;
    // view.exact (a phone's pinch zoom, web/pinch.mjs): the view's part shown from any point, the
    // frame still on whole map pixels around it, only its picture placed at the fraction; view.keep:
    // the whole view's box [x0, y0, x1, y1], what the planes keep, the part shown cut from it)
    view = view.exact ? { ...view } : { ...view, x: Math.round(view.x), y: Math.round(view.y) };
    const zoom = view.zoom || 1;
    // the frame: the view and a tile around it, one texel a map pixel
    const M = tile[0], gx = Math.floor(view.x), gy = Math.floor(view.y);
    const F = { x0: gx - M, y0: gy - M, w: Math.ceil(view.x + view.w) - gx + 2 * M, h: Math.ceil(view.y + view.h) - gy + 2 * M };
    pool.resize(F.w, F.h);
    passes.setFrame(F);
    textures.tick();
    // (looked up each frame: a texture may be evicted)
    white = textures.of(whiteImg);
    const env = { frame: F, view: view.keep || [view.x, view.y, view.x + view.w, view.y + view.h], sheets, textures, white, timeMs, clock0, offset: off, background, tile, maptext, pool, filters, units: UNITS, data, quality, clip, lastCell, haze };
    const res = walk(top, env);
    data = res.data;
    // the frame's picture onto the canvas: one more instance, the root surface scaled
    if (data.length < (res.n + 1) * STRIDE) { const d = new Float32Array((res.n + 1) * STRIDE * 2); d.set(data); data = d; }
    packQuad(data, res.n, { x: F.x0, y: F.y0, w: F.w, h: F.h, rect: [0, 0, F.w, F.h], flags: PM | UP });
    const tWalk = performance.now();
    execute(res, F);
    // the canvas
    if (!(scaling !== 'nearest' && scaler.has(scaling) && scaler.draw(res.rootTex, { W, H, origin: [view.x - F.x0, view.y - F.y0], scale: zoom * dpr, mode: scaling, background }))) {
      gl.bindFramebuffer(gl.FRAMEBUFFER, null);
      gl.viewport(0, 0, W, H);
      gl.clearColor(background[0] / 255, background[1] / 255, background[2] / 255, background[3] / 255); // local: the background's alpha, not 1
      gl.clear(gl.COLOR_BUFFER_BIT);
      gl.useProgram(sprites.main.p);
      gl.bindVertexArray(sprites.vao);
      sprites.setView(sprites.main, view.x, view.y, W / (zoom * dpr), H / (zoom * dpr));
      gl.disable(gl.BLEND);
      sprites.drawRun({ ts: [{ tex: res.rootTex }], from: res.n, n: 1 });
      gl.enable(gl.BLEND);
      gl.bindVertexArray(null);
    }
    // (every surface back to the pool)
    for (const s of res.surfaces) if (s.gs) { pool.put(s.gs); s.gs = null; }
    const runs = res.ops.filter((o) => o.t === 'run');
    last = { list: top, flatIn, flat: flatIn ? list : null, sheets, view, zoom, timeMs, clock0, offset, flatten: null };
    st.entries = list?.entries?.length ?? (flatIn ? list.records.length : top.length);
    st.records = res.n; st.drawn = res.n; st.waiting = res.waiting; st.batches = runs.length;
    st.notes = res.notes;
    const why = {}; for (const x of res.surfaces) why[x.why] = (why[x.why] || 0) + 1;
    st.why = why;
    st.perf = { surfaces: res.surfaces.length, pooled: pool.count(), poolMB: +(pool.bytes() / 1048576).toFixed(1), passes: passes.count(), runs: runs.length, instances: res.n, walkMs: +(tWalk - t0).toFixed(2), clearedMpx: +(cleared / 1e6).toFixed(2) };
    st.ms = performance.now() - t0; st.frames++;
    gpu.end();
    return { drawn: res.n, waiting: res.waiting, batches: runs.length };
  }

  // run the frame's ops in order (each names its pool surface: gs)
  function execute(res, F) {
    sprites.upload(data, res.n + 1);
    let target = null;
    cleared = 0;
    const bindTarget = (gs) => {
      gl.bindFramebuffer(gl.FRAMEBUFFER, gs.fb);
      gl.viewport(0, 0, gs.w, gs.h);
      sprites.unbind(gs.tex);
      target = gs;
    };
    gl.enable(gl.BLEND);
    for (const op of res.ops) {
      if (op.t === 'clear') {
        // (only what the frame drew there, and a little around it: nothing reads further, but
        // filters, which read around their source: those are cleared whole)
        const b = op.s.wide ? null : op.s.box;
        if (!op.s.wide && !b) continue;
        bindTarget(op.gs);
        const c = op.rgba;
        gl.clearColor(c[0] / 255, c[1] / 255, c[2] / 255, c[3] / 255);
        if (b) {
          const x0 = Math.max(0, Math.floor(b[0] - F.x0) - 2), y0 = Math.max(0, Math.floor(b[1] - F.y0) - 2);
          const x1 = Math.min(F.w, Math.ceil(b[2] - F.x0) + 2), y1 = Math.min(F.h, Math.ceil(b[3] - F.y0) + 2);
          if (x1 <= x0 || y1 <= y0) continue;
          gl.enable(gl.SCISSOR_TEST); gl.scissor(x0, y0, x1 - x0, y1 - y0);
          gl.clear(gl.COLOR_BUFFER_BIT);
          gl.disable(gl.SCISSOR_TEST);
          cleared += (x1 - x0) * (y1 - y0);
        } else { gl.clear(gl.COLOR_BUFFER_BIT); cleared += F.w * F.h; }
      } else if (op.t === 'keep') {
        bindTarget(op.gs);
        // (everything outside the box cleared: four strips)
        const bx0 = Math.max(0, Math.round(op.box[0] - F.x0)), by0 = Math.max(0, Math.round(op.box[1] - F.y0)), bx1 = Math.min(F.w, Math.round(op.box[2] - F.x0)), by1 = Math.min(F.h, Math.round(op.box[3] - F.y0));
        gl.enable(gl.SCISSOR_TEST);
        gl.clearColor(0, 0, 0, 0);
        for (const [x, y, w, h] of [[0, 0, F.w, by0], [0, by1, F.w, F.h - by1], [0, by0, bx0, by1 - by0], [bx1, by0, F.w - bx1, by1 - by0]]) {
          if (w <= 0 || h <= 0) continue;
          gl.scissor(x, y, w, h); gl.clear(gl.COLOR_BUFFER_BIT);
        }
        gl.disable(gl.SCISSOR_TEST);
      } else if (op.t === 'run') {
        if (target !== op.gs) bindTarget(op.gs);
        gl.useProgram(sprites.main.p);
        gl.bindVertexArray(sprites.vao);
        sprites.setView(sprites.main, F.x0, F.y0, F.w, F.h);
        setBlend(gl, op.blend);
        sprites.drawRun(op);
      } else if (op.t === 'pass') {
        target = null;
        op.exec(gl, passes);
      }
    }
    gl.bindVertexArray(null);
  }

  // ---- picking (pick.mjs): what a click at (x, y) (CSS pixels from the canvas's top-left) hits,
  // as the last draw showed it: {kind, id, name, screen, iconX, iconY, mapX, mapY} or null
  const picker = createPicker(gl, sprites, textures, { tile });
  function pick(x, y) { return picker.pick(last, x, y, { W, H, dpr }); }
  // (the same, read back without stalling the page: a Promise)
  function pickAsync(x, y) { return picker.pickAsync(last, x, y, { W, H, dpr }); }
  // (the map point (map pixels, the list's own) under (x, y), as the last draw showed it: where
  // nothing was hit, the pinch zoom's part of the view included) -> [x, y] or null
  function mapAt(x, y) { if (!last) return null; const k = last.zoom * dpr; return [last.view.x + (x * dpr) / k, last.view.y + (H - y * dpr) / k]; }

  // the canvas's size in CSS pixels and the device pixel ratio
  // (quality.maxDpr: the canvas at most that many pixels a CSS pixel; quality.maxZoom with the map's
  // zoom (CSS pixels a map pixel): at most that many canvas pixels a map pixel; the page scales it up)
  function resize(w, h, ratio = globalThis.devicePixelRatio || 1, zoom = null) {
    dpr = quality?.maxDpr ? Math.min(ratio, quality.maxDpr) : ratio;
    if (quality?.maxZoom && zoom > 0) dpr = Math.min(dpr, Math.max(1, quality.maxZoom / zoom));
    W = canvas.width = Math.max(1, Math.round(w * dpr));
    H = canvas.height = Math.max(1, Math.round(h * dpr));
    if (canvas.style) { canvas.style.width = `${w}px`; canvas.style.height = `${h}px`; canvas.style.imageRendering = 'pixelated'; }
  }

  // drop every uploaded page (a new sheet loader replaces the old one: its images are new)
  function clearTextures() { textures.clear(); white = null; last = null; }

  // the filter the frame is scaled to the canvas with (scale.mjs SCALINGS: nearest, bilinear, sharp,
  // scale2x, scale3x, xbr, mmpx)
  function setScaling(mode) { scaling = mode || 'nearest'; }

  // what the renderer holds on the GPU, from its own accounting (MB): sheet pages and other
  // textures, the surface pool, the canvas's buffers (front, back and the preserved copy: 3)
  function memory() {
    const m = textures.memory(), surfMB = +(pool.bytes() / 1048576).toFixed(1), backbufferMB = +((W * H * 4 * 3) / 1048576).toFixed(1);
    return { ...m, surfaces: pool.count(), surfMB, backbufferMB, gpuMB: +(m.texMB + surfMB + backbufferMB).toFixed(1), canvas: [W, H], dpr };
  }

  function stats() { return { ...st, glFail: shaderFailures.first, glFailN: shaderFailures.codes.size, passFailed: passes.failed(), passFallbacks: passes.failedRuns(), scaleFailed: { ...scaler.failed }, scaling, gpuMs: gpu.last(), quality: quality?.name ?? null, units: UNITS, textures: textures.count(), textureMB: +(textures.bytes() / 1048576).toFixed(1), maxTexture: textures.maxTex, canvas: [W, H], dpr }; }

  return { draw, pick, pickAsync, mapAt, resize, stats, memory, clearTextures, setScaling, gl };
}

export { flatten } from './flat.mjs';
export { createSheetLoader } from './sheets.mjs';
export { SCALINGS } from './scale.mjs';
