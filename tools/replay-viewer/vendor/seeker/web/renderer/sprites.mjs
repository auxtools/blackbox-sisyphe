// Sprites: every quad the renderer draws (an icon's cell, a solid fill, a surface composited into
// another, a text image) is one instance of one program, batched in the order it was made into
// runs of one target, one blend and at most `units` textures (docs/web/RENDERER.md).
//
// An instance (STRIDE floats): the quad (origin and two axes, map pixels, y up), the id the pick
// pass writes, its flags, the texel rectangle it samples (sx, sy, w, h), the colour step (a 4x5
// matrix: rows r, g, b, a, constant) and a clip rectangle (map pixels x0, y0, x1, y1).
import { compile, nearest } from './gl.mjs';

export const STRIDE = 36;
// flags: bits 0-1 the pick pass's mouse mode, bits 2-5 the texture slot, then:
export const PM = 64;          // the texels are premultiplied (a surface)
export const UP = 128;         // the texture's rows run bottom-up (a surface; an icon sheet's run top-down)
export const STRAIGHT = 256;   // write straight colour (multiply with a straight source)
export const LINEAR = 512;     // sample bilinearly (a transformed draw without PIXEL_SCALE)
export const UNPM = 1024;      // the colour matrix works on unpremultiplied colour (a matrix on a surface)

const VS = `#version 300 es
layout(location=0) in vec2 a_corner;
layout(location=1) in vec4 i_o;      // origin x, y; axis A x, y (map pixels)
layout(location=2) in vec4 i_b;      // axis B x, y; pick id; flags
layout(location=3) in vec4 i_uv;     // texel rect: x, y (its first row), w, h
layout(location=4) in vec4 i_m0;
layout(location=5) in vec4 i_m1;
layout(location=6) in vec4 i_m2;
layout(location=7) in vec4 i_m3;
layout(location=8) in vec4 i_m4;
layout(location=9) in vec4 i_clip;
uniform vec4 u_view;                 // x0, y0 (map pixels at clip -1, -1), 2 / width, 2 / height (map pixels)
out vec2 v_uv; out vec2 v_map;
flat out vec4 v_m0; flat out vec4 v_m1; flat out vec4 v_m2; flat out vec4 v_m3; flat out vec4 v_m4;
flat out vec4 v_rect; flat out vec4 v_clip;
flat out uint v_id; flat out int v_flags;
void main() {
  vec2 p = i_o.xy + i_o.zw * a_corner.x + i_b.xy * a_corner.y;
  gl_Position = vec4((p.x - u_view.x) * u_view.z - 1.0, (p.y - u_view.y) * u_view.w - 1.0, 0.0, 1.0);
  v_map = p;
  int fl = int(i_b.w + 0.5);
  v_flags = fl;
  v_uv = vec2(i_uv.x + a_corner.x * i_uv.z, (fl & ${UP}) != 0 ? i_uv.y + a_corner.y * i_uv.w : i_uv.y + (1.0 - a_corner.y) * i_uv.w);
  v_rect = i_uv; v_clip = i_clip;
  v_m0 = i_m0; v_m1 = i_m1; v_m2 = i_m2; v_m3 = i_m3; v_m4 = i_m4;
  v_id = uint(i_b.z);
}`;

// a draw samples one of `n` bound textures (its slot): a switch, as GLSL ES 3.00 indexes sampler
// arrays only by constants; texels fetched whole (no filtering state: bilinear is done here,
// clamped to the draw's own rectangle, as the reference client clamps to the frame)
const fetchFn = (n) => `uniform sampler2D u_s[${n}];
vec4 fetch(int s, ivec2 p) {
  switch (s) {
${Array.from({ length: n }, (_, k) => `    case ${k}: return texelFetch(u_s[${k}], p, 0);`).join('\n')}
  }
  return vec4(0.0);
}
vec4 sampleAt(int s, vec2 uv, vec4 rect, bool linear) {
  ivec2 lo = ivec2(rect.xy), hi = ivec2(rect.xy + rect.zw) - 1;
  if (!linear) return fetch(s, clamp(ivec2(floor(uv)), lo, hi));
  vec2 t = uv - 0.5, f0 = floor(t), f = t - f0;
  ivec2 i = ivec2(f0);
  vec4 a = fetch(s, clamp(i, lo, hi)), b = fetch(s, clamp(i + ivec2(1, 0), lo, hi));
  vec4 c = fetch(s, clamp(i + ivec2(0, 1), lo, hi)), d = fetch(s, clamp(i + ivec2(1, 1), lo, hi));
  return mix(mix(a, b, f.x), mix(c, d, f.x), f.y);
}`;

const FS = (n) => `#version 300 es
precision highp float;
precision highp int;
${fetchFn(n)}
in vec2 v_uv; in vec2 v_map;
flat in vec4 v_m0; flat in vec4 v_m1; flat in vec4 v_m2; flat in vec4 v_m3; flat in vec4 v_m4;
flat in vec4 v_rect; flat in vec4 v_clip;
flat in int v_flags;
out vec4 o;
void main() {
  if (v_map.x < v_clip.x || v_map.y < v_clip.y || v_map.x >= v_clip.z || v_map.y >= v_clip.w) discard;
  vec4 c = sampleAt((v_flags >> 2) & 15, v_uv, v_rect, (v_flags & ${LINEAR}) != 0);
  bool unpm = (v_flags & ${UNPM}) != 0;
  if (unpm && c.a > 0.0) c.rgb /= c.a;
  vec4 n = clamp(c.r * v_m0 + c.g * v_m1 + c.b * v_m2 + c.a * v_m3 + v_m4, 0.0, 1.0);
  // (the reference client's alpha test: a pixel whose alpha comes out 0 isn't drawn)
  if (n.a <= 0.0) discard;
  if (unpm || ((v_flags & ${PM}) == 0 && (v_flags & ${STRAIGHT}) == 0)) n.rgb *= n.a;
  o = n;
}`;

// the id pass: the pick id where the icon is opaque (mouse_opacity 1) or anywhere in its quad (2)
const FS_ID = (n) => `#version 300 es
precision highp float;
precision highp int;
${fetchFn(n)}
in vec2 v_uv; in vec2 v_map;
flat in vec4 v_rect; flat in vec4 v_clip;
flat in uint v_id; flat in int v_flags;
out uint o;
void main() {
  int mode = v_flags & 3;
  if (v_id == 0u || mode == 0) discard;
  if (v_map.x < v_clip.x || v_map.y < v_clip.y || v_map.x >= v_clip.z || v_map.y >= v_clip.w) discard;
  if (mode == 1 && sampleAt((v_flags >> 2) & 15, v_uv, v_rect, false).a <= 0.0) discard;
  o = v_id;
}`;

export const IDENTITY = [1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 0, 0, 0, 0];
export const NO_CLIP = [-1e9, -1e9, 1e9, 1e9];

// The sprite programs and their vertex state. -> {main, id, vao, inst, units, bind(ts), draw(runs, data)}
export function createSprites(gl, { units = 4 } = {}) {
  const UNITS = Math.max(1, Math.min(units, gl.getParameter(gl.MAX_TEXTURE_IMAGE_UNITS)));
  const main = compile(gl, VS, FS(UNITS), ['u_view', 'u_s'], 'sprites-main'), idp = compile(gl, VS, FS_ID(UNITS), ['u_view', 'u_s'], 'sprites-id');
  for (const prog of [main, idp]) { gl.useProgram(prog.p); gl.uniform1iv(prog.u.u_s, Array.from({ length: UNITS }, (_, k) => k)); }
  const bound = new Array(UNITS).fill(null);
  const vao = gl.createVertexArray();
  gl.bindVertexArray(vao);
  const quad = gl.createBuffer();
  gl.bindBuffer(gl.ARRAY_BUFFER, quad);
  gl.bufferData(gl.ARRAY_BUFFER, new Float32Array([0, 0, 1, 0, 0, 1, 1, 1]), gl.STATIC_DRAW);
  gl.enableVertexAttribArray(0);
  gl.vertexAttribPointer(0, 2, gl.FLOAT, false, 0, 0);
  const inst = gl.createBuffer();
  gl.bindBuffer(gl.ARRAY_BUFFER, inst);
  for (let k = 0; k < 9; k++) {
    gl.enableVertexAttribArray(1 + k);
    gl.vertexAttribPointer(1 + k, 4, gl.FLOAT, false, STRIDE * 4, k * 16);
    gl.vertexAttribDivisor(1 + k, 1);
  }
  gl.bindVertexArray(null);

  // bind a run's textures to their slots: always (a few calls a run), not skipped when `bound`
  // says the slot holds it already: a bind behind the cache's back (the surface pool's, a
  // texture deleted while bound) left a unit sampling nothing while the cache said the atlas
  const bind = (ts) => ts.forEach((t, k) => {
    gl.activeTexture(gl.TEXTURE0 + k); gl.bindTexture(gl.TEXTURE_2D, t.tex); bound[k] = t.tex;
  });
  // one texture on unit k (tracked)
  const bindUnit = (k, tex) => { gl.activeTexture(gl.TEXTURE0 + k); gl.bindTexture(gl.TEXTURE_2D, tex); bound[k] = tex; };
  // (a texture about to be a target, or deleted: no unit may keep it, or drawing into it is a
  // feedback loop)
  const unbind = (tex) => bound.forEach((b, k) => { if (b === tex) bindUnit(k, null); });
  const forget = () => { for (let k = 0; k < UNITS; k++) bindUnit(k, null); };

  // upload the frame's instances
  const upload = (data, n) => {
    gl.bindBuffer(gl.ARRAY_BUFFER, inst);
    gl.bufferData(gl.ARRAY_BUFFER, data.subarray(0, n * STRIDE), gl.STREAM_DRAW);
  };
  // draw one run (the program, view and blend already set; the vao bound)
  const drawRun = (run) => {
    bind(run.ts);
    // (no base instance in WebGL2: the instance attributes point at the run's first)
    for (let k = 0; k < 9; k++) gl.vertexAttribPointer(1 + k, 4, gl.FLOAT, false, STRIDE * 4, run.from * STRIDE * 4 + k * 16);
    gl.drawArraysInstanced(gl.TRIANGLE_STRIP, 0, 4, run.n);
  };
  const setView = (prog, x0, y0, w, h) => gl.uniform4f(prog.u.u_view, x0, y0, 2 / w, 2 / h);
  return { main, idp, vao, inst, units: UNITS, bind, bindUnit, unbind, forget, upload, drawRun, setView };
}

// One instance into data at instance index i. q: {x, y, w, h (the quad untransformed, map pixels:
// bottom-left and size), tf ([a, b, c, d, e, f] or null: DM's y-up transform about the centre),
// centre ([x, y] map pixels; default the quad's), rect ([sx, sy, w, h] texels), m (20 numbers or
// null: identity), flags, id, clip ([x0, y0, x1, y1] or null)}
export function packQuad(data, i, q) {
  const o = i * STRIDE;
  const { x, y, w, h } = q;
  if (q.tf) {
    const [a, b, c, d, e, f] = q.tf;
    const cx = q.centre ? q.centre[0] : x + w / 2, cy = q.centre ? q.centre[1] : y + h / 2;
    const rx = x - cx, ry = y - cy;
    data[o] = cx + a * rx + b * ry + c; data[o + 1] = cy + d * rx + e * ry + f;
    data[o + 2] = a * w; data[o + 3] = d * w; data[o + 4] = b * h; data[o + 5] = e * h;
  } else {
    data[o] = x; data[o + 1] = y; data[o + 2] = w; data[o + 3] = 0; data[o + 4] = 0; data[o + 5] = h;
  }
  data[o + 6] = q.id || 0;
  data[o + 7] = q.flags || 0;
  const r = q.rect;
  data[o + 8] = r[0]; data[o + 9] = r[1]; data[o + 10] = r[2]; data[o + 11] = r[3];
  const m = q.m || IDENTITY;
  for (let k = 0; k < 20; k++) data[o + 12 + k] = m[k];
  const c = q.clip || NO_CLIP;
  data[o + 32] = c[0]; data[o + 33] = c[1]; data[o + 34] = c[2]; data[o + 35] = c[3];
  // (the quad's bounds, map pixels: what the target's box grows by)
  const X = [data[o], data[o] + data[o + 2], data[o] + data[o + 4], data[o] + data[o + 2] + data[o + 4]];
  const Y = [data[o + 1], data[o + 1] + data[o + 3], data[o + 1] + data[o + 5], data[o + 1] + data[o + 3] + data[o + 5]];
  return [Math.min(...X), Math.min(...Y), Math.max(...X), Math.max(...Y)];
}

// Textures of images (icon sheet pages, text): uploaded once each, as the files have them (no
// premultiplying, no colour conversion). -> {of(img) -> {tex, w, h} | {error} | WAIT,
// cell(img, sx, sy, w, h, more) -> {t, rect} | {error} | WAIT, tick(), clear(), update(img),
// count, bytes, memory()}
// - a sheet page from the loader (sheets.mjs: it carries `_page`) is keyed by its page, not by the
//   image: the loader may hand a new image for the same page. Once uploaded the image is given back
//   to the loader (page.uploaded: it may free the decoded pixels); one freed and not uploaded here
//   (evicted, a new context) is asked for again (page.reload) and is WAIT (not drawn yet) until then.
// - atlas (on): the cells drawn are copied (on the GPU, exact) into atlas textures (atlasSize
//   square, shelves), the whole state at once (more(): its other directions and frames); a draw
//   samples the atlas, so the page's texture is needed only to copy new cells: not drawn from for
//   pageIdleMs, it is deleted. A tgstation view draws a few MB of cells out of ~150 MB of pages.
//   A cell over 256 px a side is copied into a texture of its own (deleted when not drawn for
//   idleMs): tgstation's full-screen overlays are pages of 20 MB. An atlas full: a new one, or past
//   atlasBudgetMB the one drawn from longest ago is emptied (its cells copied again when drawn).
// - budgetMB (null: none): the pages and other images (not the atlases) over it, the pages drawn longest ago are deleted (never one drawn in the
//   last few frames) down to 85 % of it. Other images (maptext) not drawn for idleMs are deleted
//   whatever the budget: the maptext cache makes a new image for each new text, the old one is
//   never drawn again.
export const WAIT = Object.freeze({ wait: true });
const BIG_CELL = 256;
export function createTextures(gl, sprites, { budgetMB = null, idleMs = 20000, atlas = false, atlasSize = 2048, atlasBudgetMB = null, pageIdleMs = 3000, now = () => performance.now() } = {}) {
  const maxTex = gl.getParameter(gl.MAX_TEXTURE_SIZE);
  let textures = new WeakMap();
  const live = new Map();          // key -> t (every texture made, for the sweeps)
  let count = 0, bytes = 0, frame = 0, lastSweep = 0, lastSweepT = -Infinity;
  // (the clock the idle times run on: the time frames were drawn, a gap between two frames counted
  // as at most STEP_MS. A hidden page draws no frames (an alt-tab, a background tab, a locked
  // phone): its pages, big cells and maptext would all look idle on return and be deleted at once,
  // the first frame back re-uploading everything; now a hidden minute is 0.25 s of idle time.)
  const STEP_MS = 250;
  let clock = 0, lastReal = null;
  const drawnTime = () => { const r = now(); clock += lastReal == null ? 0 : Math.max(0, Math.min(r - lastReal, STEP_MS)); lastReal = r; return clock; };
  const ev = { n: 0, mb: 0, reloads: 0, sweeps: 0, copies: 0, resets: 0 };
  const budget = budgetMB ? budgetMB * 1048576 : Infinity;
  const isBitmap = (img) => typeof ImageBitmap !== 'undefined' && img instanceof ImageBitmap;
  const drop = (key, t) => { if (t.tex) { sprites.unbind(t.tex); gl.deleteTexture(t.tex); if (t.fb) gl.deleteFramebuffer(t.fb); count--; bytes -= t.w * t.h * 4; } live.delete(key); textures.delete(key); };
  const of = (img) => {
    const page = img._page || null, key = page || img;
    let t = textures.get(key);
    if (t) { t.used = frame; return t; }
    const w = img.width ?? img.w, h = img.height ?? img.h;
    // (a page whose pixels were freed: asked for again)
    if (page && !(w > 0)) { if (page.reload(img)) ev.reloads++; return WAIT; }
    if (w > maxTex || h > maxTex) { t = { error: `page ${w}x${h} over the GPU's ${maxTex}` }; textures.set(key, t); return t; }
    const tex = gl.createTexture();
    sprites.bindUnit(0, tex);
    gl.pixelStorei(gl.UNPACK_PREMULTIPLY_ALPHA_WEBGL, false);
    gl.pixelStorei(gl.UNPACK_COLORSPACE_CONVERSION_WEBGL, gl.NONE);
    gl.pixelStorei(gl.UNPACK_FLIP_Y_WEBGL, false);
    if (img.data && !isBitmap(img)) {
      // ({w, h, data}: raw RGBA, e.g. from a test; ImageData: maptext)
      gl.texImage2D(gl.TEXTURE_2D, 0, gl.RGBA8, w, h, 0, gl.RGBA, gl.UNSIGNED_BYTE, img.data instanceof Uint8Array ? img.data : new Uint8Array(img.data.buffer, img.data.byteOffset, img.data.byteLength));
    } else gl.texImage2D(gl.TEXTURE_2D, 0, gl.RGBA8, gl.RGBA, gl.UNSIGNED_BYTE, img);
    nearest(gl);
    t = { tex, w, h, used: frame, sheet: !!page, at: clock };
    textures.set(key, t); live.set(key, t);
    count++; bytes += w * h * 4;
    page?.uploaded(img);
    return t;
  };

  // ---- the atlas
  const AS = Math.min(atlasSize, maxTex);
  const atlases = [];              // {t: {tex, w, h}, shelves: [{y, h, x}], top, gen, used}
  let cellsOf = new WeakMap();     // page key -> Map(rect key -> {t, rect, a, gen})
  let readFb = null;
  const newAtlas = () => {
    const tex = gl.createTexture();
    sprites.bindUnit(0, tex);
    gl.texImage2D(gl.TEXTURE_2D, 0, gl.RGBA8, AS, AS, 0, gl.RGBA, gl.UNSIGNED_BYTE, null);
    nearest(gl);
    const a = { t: { tex, w: AS, h: AS }, shelves: [], top: 0, gen: 0, used: frame };
    atlases.push(a); count++; bytes += AS * AS * 4;
    return a;
  };
  // a w x h place in atlas a, or null (no room)
  const fit = (a, w, h) => {
    for (const sh of a.shelves) if (h <= sh.h && h * 2 > sh.h && sh.x + w <= AS) { const p = [sh.x, sh.y]; sh.x += w; return p; }
    if (a.top + h > AS) return null;
    a.shelves.push({ y: a.top, h, x: w });
    const p = [0, a.top]; a.top += h;
    return p;
  };
  const place = (w, h) => {
    for (const a of atlases) { const p = fit(a, w, h); if (p) return [a, p]; }
    const cap = atlasBudgetMB ? Math.max(1, Math.floor((atlasBudgetMB * 1048576) / (AS * AS * 4))) : Infinity;
    if (atlases.length >= cap) {
      // (the one drawn from longest ago emptied, if none of its cells was drawn just now)
      const old = atlases.filter((x) => x.used < frame - 2).sort((x, y) => x.used - y.used)[0];
      if (old) { old.shelves = []; old.top = 0; old.gen++; ev.resets++; const p = fit(old, w, h); if (p) return [old, p]; }
    }
    const a = newAtlas();
    return [a, fit(a, w, h)];
  };
  // copy rects [[sx, sy, w, h]] of page texture pt into the atlas: their records
  const copy = (pt, map, rects) => {
    if (!readFb) readFb = gl.createFramebuffer();
    gl.bindFramebuffer(gl.READ_FRAMEBUFFER, readFb);
    gl.framebufferTexture2D(gl.READ_FRAMEBUFFER, gl.COLOR_ATTACHMENT0, gl.TEXTURE_2D, pt.tex, 0);
    for (const [sx, sy, w, h] of rects) {
      const k = `${sx},${sy},${w},${h}`, was = map.get(k);
      if (was && was.gen === was.a.gen) continue;
      const [a, p] = place(w, h);
      // (drawn this frame: the state's other rects placed after it may not empty this atlas)
      a.used = frame;
      sprites.bindUnit(0, a.t.tex);
      gl.copyTexSubImage2D(gl.TEXTURE_2D, 0, p[0], p[1], sx, sy, w, h);
      map.set(k, { t: a.t, rect: [p[0], p[1], w, h], a, gen: a.gen });
      ev.copies++;
    }
    gl.bindFramebuffer(gl.READ_FRAMEBUFFER, null);
  };
  // a big cell: copied into a texture of its own
  const solos = new Set();
  const solo = (pt, map, k, sx, sy, w, h) => {
    const tex = gl.createTexture();
    sprites.bindUnit(0, tex);
    gl.texImage2D(gl.TEXTURE_2D, 0, gl.RGBA8, w, h, 0, gl.RGBA, gl.UNSIGNED_BYTE, null);
    nearest(gl);
    if (!readFb) readFb = gl.createFramebuffer();
    gl.bindFramebuffer(gl.READ_FRAMEBUFFER, readFb);
    gl.framebufferTexture2D(gl.READ_FRAMEBUFFER, gl.COLOR_ATTACHMENT0, gl.TEXTURE_2D, pt.tex, 0);
    gl.copyTexSubImage2D(gl.TEXTURE_2D, 0, 0, 0, sx, sy, w, h);
    gl.bindFramebuffer(gl.READ_FRAMEBUFFER, null);
    const a = { t: { tex, w, h }, gen: 0, used: frame, at: clock, bytes: w * h * 4 };
    solos.add(a); count++; bytes += a.bytes; ev.copies++;
    map.set(k, { t: a.t, rect: [0, 0, w, h], a, gen: 0 });
  };
  // the cell (sx, sy, w, h) of page image img: {t, rect} (atlas or page), {error}, or WAIT; more():
  // the page's other rects to copy with it (the state's directions and frames)
  const cell = (img, sx, sy, w, h, more = null) => {
    if (!atlas || !img._page) {
      const t = of(img);
      return t.tex ? { t, rect: [sx, sy, w, h] } : t;
    }
    const key = img._page;
    let map = cellsOf.get(key);
    const k = `${sx},${sy},${w},${h}`;
    const r = map?.get(k);
    if (r && r.gen === r.a.gen) { r.a.used = frame; return r; }
    const pt = of(img);
    if (!pt.tex) return pt;
    if (!map) { map = new Map(); cellsOf.set(key, map); }
    if (w > BIG_CELL || h > BIG_CELL) { solo(pt, map, k, sx, sy, w, h); const got = map.get(k); got.a.used = frame; return got; }
    const rects = [[sx, sy, w, h]];
    if (more) for (const q of more()) if (q[2] <= BIG_CELL && q[3] <= BIG_CELL && !(q[0] === sx && q[1] === sy)) rects.push(q);
    copy(pt, map, rects);
    const got = map.get(k);
    got.a.used = frame;
    return got;
  };

  // a new frame: the sweeps (every 30 frames or a second, whichever comes first)
  const tick = () => {
    frame++;
    const tn = drawnTime();
    if (frame - lastSweep < 30 && tn - lastSweepT < 1000) return;
    // (since: the frame the last sweep ran in; what that frame drew came after it (the sweep is at
    // the frame's start), so it counts: used >= since. With > a texture made or drawn in a sweep's
    // frame looked unused at the next sweep, and one made then (at 0) was deleted at once: below a
    // frame a second every frame sweeps, and the frame back from a hidden page is one)
    const since = lastSweep;
    lastSweep = frame; lastSweepT = tn;
    // (drawn since the last sweep: now is the time it was last seen drawn)
    for (const [key, t] of live) {
      if (t.used >= since) t.at = tn;
      else if (t.tex && tn - t.at > (t.sheet ? (atlas ? pageIdleMs : Infinity) : idleMs)) { drop(key, t); ev.n++; ev.mb += (t.w * t.h * 4) / 1048576; }
    }
    // (big cells not drawn for idleMs: deleted)
    for (const a of solos) {
      if (a.used >= since) a.at = tn;
      else if (tn - a.at > idleMs) { sprites.unbind(a.t.tex); gl.deleteTexture(a.t.tex); a.gen++; solos.delete(a); count--; bytes -= a.bytes; ev.n++; ev.mb += a.bytes / 1048576; }
    }
    // (the budget is the pages' and other images': the atlases and big cells have their own)
    let ab = atlases.length * AS * AS * 4;
    for (const a of solos) ab += a.bytes;
    if (bytes - ab <= budget) return;
    ev.sweeps++;
    const old = [...live].filter(([, t]) => t.tex && t.used < frame - 2).sort((a, b) => a[1].used - b[1].used);
    for (const [key, t] of old) {
      if (bytes - ab <= budget * 0.85) break;
      drop(key, t); ev.n++; ev.mb += (t.w * t.h * 4) / 1048576;
    }
  };
  // (an image whose pixels changed: uploaded again)
  const update = (img) => { const key = img._page || img, t = textures.get(key); if (t) drop(key, t); return of(img); };
  const clear = () => {
    for (const t of live.values()) if (t.tex) { gl.deleteTexture(t.tex); if (t.fb) gl.deleteFramebuffer(t.fb); }
    for (const a of atlases) gl.deleteTexture(a.t.tex);
    for (const a of solos) { gl.deleteTexture(a.t.tex); a.gen++; }
    atlases.length = 0; solos.clear(); cellsOf = new WeakMap();
    live.clear(); sprites.forget(); textures = new WeakMap(); count = 0; bytes = 0;
  };
  // what is on the GPU: {textures, texMB, sheetTexMB, sheetTextures, atlases, atlasMB, otherTexMB, evicted, evictedMB, reloads, copies}
  const memory = () => {
    let sb = 0, sn = 0;
    for (const t of live.values()) if (t.sheet && t.tex) { sb += t.w * t.h * 4; sn++; }
    const ab = atlases.length * AS * AS * 4;
    let bb = 0; for (const a of solos) bb += a.bytes;
    return { textures: count, texMB: +(bytes / 1048576).toFixed(1), sheetTextures: sn, sheetTexMB: +(sb / 1048576).toFixed(1), atlases: atlases.length, atlasMB: +(ab / 1048576).toFixed(1), bigCells: solos.size, bigCellMB: +(bb / 1048576).toFixed(1),
      otherTexMB: +((bytes - sb - ab - bb) / 1048576).toFixed(1), evicted: ev.n, evictedMB: +ev.mb.toFixed(1), reloads: ev.reloads, sweeps: ev.sweeps, copies: ev.copies, atlasResets: ev.resets, budgetMB };
  };
  // (a cell drawn again from an earlier lookup (compose.mjs: an entry's last cell while its page is
  // decoded again): its atlas counted as drawn this frame, so it isn't emptied for new cells (the
  // copies run before the frame's draws: this frame's draws would sample the new cells))
  const touch = (r) => { if (r?.a) r.a.used = frame; };
  return { of, cell, touch, update, clear, tick, memory, count: () => count, bytes: () => bytes, maxTex };
}

// (every shader source, for the shader checks: test/web/shaders.mjs)
export const SHADERS = { VS, FS, FS_ID };
