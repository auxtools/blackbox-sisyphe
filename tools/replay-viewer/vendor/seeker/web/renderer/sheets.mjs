// Icon sheets as the renderer reads them (docs/web/FORMATS.md, "Icon sheets"): a table (JSON)
// and its page images. Which cell a state, a direction and a frame show; which frame a state
// shows at a moment; a loader that fetches tables and pages by URL. Pure functions first (they
// run in Node too: the tests compare them with the server-side code), the loader last.

import { dirIndex } from '../../core/view/icons.mjs';
import { frameAt as sharedFrameAt } from '../../core/view/anim.mjs';

// a table's states by name: a name used twice (a movement state beside the still one) gives the
// still one, else the first. Cached on the table.
function byName(table) {
  if (table._byName) return table._byName;
  const m = new Map();
  for (const s of table.states || []) {
    // (the shared frame code reads `delay`)
    if (s.delays && !s.delay) Object.defineProperty(s, 'delay', { value: s.delays, enumerable: false });
    const was = m.get(s.name); if (!was || (was.movement && !s.movement)) m.set(s.name, s);
  }
  Object.defineProperty(table, '_byName', { value: m, enumerable: false });
  return m;
}

// a table as the shared draw-list code reads an icon (core/view/README.md: world.icons.get):
// {w, h, byName: Map name -> state (frames, delay, loop, rewind, dirs)}; cached on the table
export function iconOf(table) {
  if (!table) return undefined;
  if (!table._icon) Object.defineProperty(table, '_icon', { value: { w: table.w, h: table.h, states: table.states, byName: byName(table) }, enumerable: false });
  return table._icon;
}

// the state an icon_state shows: its own, else the default "" state, else null
export function stateOf(table, name) {
  const m = byName(table);
  return m.get(name || '') || m.get('') || null;
}

// the first state of a table (a filter's icon or a state-less draw), or null
export const firstState = (table) => table.states?.[0] || null;

// which slot a direction shows in a state with `dirs` directions (the shared lookup)
export const dirSlot = dirIndex;

// the frame a state shows `ms` after its animation started (the shared code; table states)
export const frameAt = (st, ms) => { byNameOf(st); return sharedFrameAt(st, ms).frame; };
const byNameOf = (st) => { if (st.delays && !st.delay) Object.defineProperty(st, 'delay', { value: st.delays, enumerable: false }); };

// the frame shown when the start isn't known: the first; the last for one that plays a set
// number of times (a finished one)
export const restFrame = (st) => (st.loop >= 1 && st.frames > 1 ? st.frames - 1 : 0);

// The cell an entry draws: {page, sx, sy, w, h} (sx, sy: the cell's top-left in the page, pixels),
// or null (no such state, nor a "" one). frame: a number (wrapped), or null for restFrame
export function cellOf(table, st, dir, prev, frame = null) {
  if (!st) return null;
  const n = st.frames || 1, f = frame == null ? restFrame(st) : ((frame % n) + n) % n;
  const i = st.index + f * (st.dirs || 1) + dirSlot(st.dirs || 1, dir, prev);
  const cols = table.cols || 1;
  let row = Math.floor(i / cols), page = 0;
  const pages = table.pages;
  if (pages && pages.length > 1) {
    while (page < pages.length - 1 && row >= pages[page].rows) { row -= pages[page].rows; page++; }
  }
  return { page, sx: (i % cols) * table.w, sy: row * table.h, w: table.w, h: table.h };
}

// Every cell of a state (its directions and frames) on page `page`: [[sx, sy, w, h]] (what the
// texture atlas copies at once: a state drawn once is drawn again turned or animated)
export function stateCells(table, st, page) {
  const out = [], n = (st.frames || 1) * (st.dirs || 1), cols = table.cols || 1, pages = table.pages;
  for (let j = 0; j < n; j++) {
    const i = st.index + j;
    let row = Math.floor(i / cols), pg = 0;
    if (pages && pages.length > 1) while (pg < pages.length - 1 && row >= pages[pg].rows) { row -= pages[pg].rows; pg++; }
    if (pg === page) out.push([(i % cols) * table.w, row * table.h, table.w, table.h]);
  }
  return out;
}

// The frame an entry shows at `timeMs` (the game's clock, ms): a flick or a state played a set
// number of times counts from the atom's start (t0), one that loops forever from the clock's
// origin (clock0). Unknown start: null (restFrame)
export function entryFrame(st, { t0 = null, clock0 = null, flick = false } = {}, timeMs = null) {
  if (!st || (st.frames || 1) < 2 || timeMs == null) return null;
  const s = flick && st.loop !== 1 ? { ...st, loop: 1 } : st;
  const start = flick ? t0 : s.loop >= 1 ? t0 : clock0;
  return start == null ? null : frameAt(s, timeMs - start);
}

// ---- the loader (browser): tables and pages by URL, once each

// createSheetLoader({ urlOf(icon) -> base URL ("/a/tg/0123abcd-512", no extension) or null (not
// known yet), refOf(icon) -> what names the icon's file now, compared with === (default urlOf; the
// app's: the mirror's ref, no string made), onReady(icon) (a sheet became drawable: draw again),
// fetch, loadImage(url) ->
// Promise of an image the renderer can upload (ImageBitmap or HTMLImageElement), release })
// -> { get(icon) -> {table, pages: [image]} | null (not ready: its loading starts), decoded(icon),
//      state(icon), peek(icon), counts(), memory() }
// Each page image carries `_page` (not enumerable): the renderer's textures key it by that (the
// image may be replaced) and tell it when the image is uploaded (page.uploaded(img)). release: true
// frees an ImageBitmap's decoded pixels once a renderer has it (close(): the page lives on the GPU,
// its file in the browser's caches); a renderer that needs it again (a new context, an eviction)
// asks for it (page.reload(): fetched and decoded again, onReady when in). Code that draws pages on
// a 2D canvas (the pointer, menus) asks with decoded(icon): the sheet with its pages' pixels, or
// null while they are being decoded again.
// Sheets are kept by their file (the URL), not by the icon's id: an id names a file only in one
// login, and a game restarted makes its icons at run time again in another order, so the ids of
// generated icons name other files then (a page that rejoined drew a tie with an old round's
// canister and canisters with an old round's icons, their bodies missing). An icon whose ref
// changed is looked up again; onReady goes to every icon that waited for the file.
export function createSheetLoader({ urlOf, refOf = urlOf, onReady = () => {}, fetch: f = globalThis.fetch?.bind(globalThis), loadImage = defaultLoadImage, release = false } = {}) {
  const got = new Map();       // base URL -> {state: 'loading'|'ready'|'failed', sheet, base, icons: Set}
  const byIcon = new Map();    // icon -> {key: refOf(icon) when looked up, rec}
  const st = { released: 0, reloads: 0, reloadFailed: 0 };
  // (release: a page's pixels not uploaded within holdMs of coming in (a sheet the view names but
  // doesn't draw, a page decoded again for a 2D canvas) are freed too, a sweep every few seconds)
  const holdMs = 20000, opened = new Map();     // image -> when it came in
  let sweeper = null;
  const hold = (img) => {
    if (!release || typeof ImageBitmap === 'undefined' || !(img instanceof ImageBitmap)) return;
    opened.set(img, performance.now());
    sweeper ??= setInterval(() => {
      const t = performance.now();
      // (not while the page is hidden: what it holds then is drawn again on return; the hidden time
      // doesn't count)
      if (globalThis.document?.hidden) { for (const [im, at] of opened) opened.set(im, at + holdMs / 2); return; }
      for (const [im, at] of opened) if (t - at > holdMs) { opened.delete(im); if (im.width > 0) { im.close(); st.released++; } }
      if (!opened.size) { clearInterval(sweeper); sweeper = null; }
    }, holdMs / 2);
  };
  // a page's handle: which sheet, which page, how to get its pixels again
  const pageOf = (rec, k, url) => {
    let busy = null;
    const page = {
      k,
      uploaded(img) {
        if (!release || typeof ImageBitmap === 'undefined' || !(img instanceof ImageBitmap) || rec.sheet.pages[k] !== img) return;
        img.close(); st.released++; opened.delete(img);
      },
      // -> true when a new fetch started (the page drawn when it is in)
      reload() {
        if (busy) return false;
        st.reloads++;
        busy = loadImage(url).then((img) => { tag(img, page); rec.sheet.pages[k] = img; hold(img); busy = null; ready(rec); })
          .catch(() => { st.reloadFailed++; setTimeout(() => { busy = null; }, 2000); });
        return true;
      },
    };
    return page;
  };
  const tag = (img, page) => { try { Object.defineProperty(img, '_page', { value: page, configurable: true }); } catch { /* frozen */ } return img; };
  const open = (img) => (img.width ?? img.w) > 0;
  // (onReady for every icon that asked for the file)
  const ready = (rec) => { for (const icon of rec.icons) onReady(icon); };
  const start = (base) => {
    const rec = { state: 'loading', sheet: null, base, icons: new Set() };
    got.set(base, rec);
    (async () => {
      // (the table's current format: convert.mjs TABLE_EXT; .json may be an older conversion)
      const r = await f(`${base}.t2.json`);
      if (!r.ok) throw new Error(`table ${r.status}`);
      const table = await r.json();
      const n = table.pages?.length > 1 ? table.pages.length : 1;
      const urls = n > 1 ? Array.from({ length: n }, (_, k) => `${base}.p${k}.png`) : [`${base}.png`];
      const pages = await Promise.all(urls.map(loadImage));
      rec.sheet = { table, pages };
      pages.forEach((img, k) => { tag(img, pageOf(rec, k, urls[k])); hold(img); });
      rec.state = 'ready';
      ready(rec);
    })().catch((err) => { rec.state = 'failed'; rec.error = String(err?.message || err); });
    return rec;
  };
  // the record of an icon's file as its ref names it now (null: no ref yet); start: begin loading
  // a file not asked for yet
  const recOf = (icon, startIt) => {
    if (icon == null) return null;
    const key = refOf(icon), b = byIcon.get(icon);
    if (b && b.key === key) return b.rec;
    if (b) { b.rec.icons.delete(icon); byIcon.delete(icon); }
    if (key == null) return null;
    const base = urlOf(icon);
    if (!base) return null;
    let rec = got.get(base);
    if (!rec) { if (!startIt) return null; rec = start(base); }
    rec.icons.add(icon);
    byIcon.set(icon, { key, rec });
    return rec;
  };
  return {
    get(icon) {
      const rec = recOf(icon, true);
      return rec?.state === 'ready' ? rec.sheet : null;
    },
    // the sheet with every page's pixels at hand (for a 2D canvas), or null (loading, or a freed
    // page being decoded again: onReady when it is)
    decoded(icon) {
      const sh = this.get(icon);
      if (!sh) return null;
      let ok = true;
      for (const img of sh.pages) if (!open(img)) { ok = false; img._page?.reload(); }
      return ok ? sh : null;
    },
    // where an icon is: 'ready', 'loading', 'failed' or null (not asked for)
    state(icon) { return recOf(icon, false)?.state ?? null; },
    // a ready sheet, or null, without starting anything
    peek(icon) { const rec = recOf(icon, false); return rec?.state === 'ready' ? rec.sheet : null; },
    // what the loader holds: {ready, loading, failed}
    counts() { const c = { ready: 0, loading: 0, failed: 0 }; for (const r of got.values()) c[r.state]++; return c; },
    // the pages' decoded pixels held in the page (MB), and how many pages are freed
    memory() {
      let b = 0, held = 0, freed = 0;
      for (const r of got.values()) for (const img of r.sheet?.pages || []) { const w = img.width ?? img.w ?? 0, h = img.height ?? img.h ?? 0; if (w > 0) { b += w * h * 4; held++; } else freed++; }
      return { sheets: got.size, pagesHeld: held, pagesFreed: freed, decodedMB: +(b / 1048576).toFixed(1), ...st };
    },
  };
}

async function defaultLoadImage(url) {
  const r = await fetch(url);
  if (!r.ok) throw new Error(`page ${r.status}`);
  const blob = await r.blob();
  // (no colour conversion, no premultiplying: the pixels as the file has them)
  if (typeof createImageBitmap === 'function') {
    try { return await createImageBitmap(blob, { premultiplyAlpha: 'none', colorSpaceConversion: 'none' }); } catch { /* older engines: an element */ }
  }
  const img = new Image();
  const src = URL.createObjectURL(blob);
  img.src = src;
  try { await img.decode(); } finally { URL.revokeObjectURL(src); }
  return img;
}
