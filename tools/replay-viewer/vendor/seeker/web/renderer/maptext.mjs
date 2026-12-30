// Maptext for the WebGL renderer: a thing's maptext drawn with the browser's own 2D canvas text
// into an image the size of its maptext box, cached by what it draws (an LRU with a byte cap), so
// it is redrawn only when the text, box, stylesheet or fonts change. Approximate by design (the
// owner, 2026-10-12): the layout, markup and stylesheet are the server-side renderer's
// (core/view/maptext.mjs), the glyphs the browser's.
//
//   const mt = createMaptext({ fonts: [{ url }, { bytes }], sheet: mapStyle, tile: [32, 32], onReady, icons });
//   const t = mt.get(entry);   // {image, x, y, w, h} | null
//   mt.stats();                // {entries, bytes, hits, misses, drawn, ms, fonts, fontsFailed, gen}
//
// - `entry`: a draw-list entry with `maptext` (its appearance's markup), `mtbox` ([width, height,
//   x, y]: maptext_width/height and maptext_x/y, or null: one tile at 0, 0), `x`, `y` (map pixels,
//   y up: where the atom's icon goes) and `app.icon_wz`.
// - The result: `image` an ImageData (straight, not premultiplied RGBA, rows from the top),
//   exactly w x h, holding the text in the markup's own colours on transparent, before the
//   entry's colour; `x`, `y` its bottom-left in map pixels (y up): the entry's x, y plus icon_w/z
//   plus maptext_x/y. Text is clipped to the box, as the reference client does. null: no text
//   drawn (empty markup, a zero box).
// - The default font (no font-family): the reference client draws a small raster sans at three
//   sizes (8, 10 or 12 pt, whatever size the markup asks: under 10, under 12, the rest; none
//   given: 10), as our CPU renderer does. Here: the browser's Tahoma-like sans at the size whose
//   width matches that font's (calibrated once per size on a pangram, so it adapts to the
//   platform's sans), with that font's line ascent and descent. Named families: the game's fonts
//   registered from `fonts` (each a font file by URL or bytes; its family name read from the
//   file), then the browser's, then the default sans at the markup's size. Glyphs are thresholded to on/off pixels (`mono`), as the
//   reference client draws small text without antialiasing.
// - Inline icons (<img>: DM's \icon[x], `<IMG CLASS=icon SRC=[0xc000NNNN] ICONSTATE='LMB'>`, a
//   resource by id): `icons(id)` -> the icon's sheet {table, pages} with its pages' pixels at hand
//   (the sheet loader's decoded()), or null while it isn't (its loading starts). Drawn at the size
//   the stylesheet gives (the client's default 16 x 16; tgstation's "auto": the icon's own), its
//   bottom on the line's baseline, unscaled colours. A text drawn while one of its icons wasn't in
//   is drawn again by the first get() after it is.
import { stateOf, cellOf } from './sheets.mjs';
import { parseMarkup, parseSheet, defaultPx, wrapLines, placeLines, fontFamily } from '../../core/view/maptext.mjs';

const DEFAULT_STACK = "Tahoma, 'DejaVu Sans', Verdana, 'Liberation Sans', Arial, sans-serif";
const GENERIC = new Set(['serif', 'sans-serif', 'monospace', 'cursive', 'fantasy', 'system-ui']);
const MAX_SIDE = 2048;
// the reference client's default raster font by size (pt): a pangram's width, the line's ascent
// and descent in px (measured from its bitmaps)
const PANGRAM = 'The quick brown fox jumps over the lazy dog';
const RASTER = { 8: [211, 11, 2], 10: [262, 13, 3], 12: [309, 16, 4] };
const rasterSize = (sizeN) => (sizeN == null ? 10 : sizeN < 10 ? 8 : sizeN < 12 ? 10 : 12);

const quote = (f) => {
  const k = String(f).trim().replace(/^['"]|['"]$/g, '');
  return !k ? null : GENERIC.has(k.toLowerCase()) ? k.toLowerCase() : `"${k.replace(/"/g, '')}"`;
};

export function createMaptext({ fonts = [], sheet = '', tile = [32, 32], maxBytes = 16 << 20, mono = true, onReady = null, icons = null } = {}) {
  const cache = new Map();          // key -> {image, w, h, bytes, pending} (Map order: least recently used first)
  let bytes = 0, gen = 0, rules = parseSheet(sheet);
  const st = { hits: 0, misses: 0, drawn: 0, ms: 0, fonts: 0, fontsFailed: 0, families: [], icons: 0, iconsWaiting: 0 };
  const families = new Set();
  const pending = new Set();
  const scratch = canvas(64, 64);
  const ctx = scratch.getContext('2d', { willReadFrequently: true });
  const metricsOf = new Map();

  // ---- fonts
  const fontSet = typeof document !== 'undefined' ? document.fonts : globalThis.fonts;
  function addFonts(list) {
    for (const f of list || []) {
      const p = (async () => {
        const buf = f.bytes ? f.bytes : await (await fetch(f.url)).arrayBuffer();
        const u8 = buf instanceof Uint8Array ? buf : new Uint8Array(buf);
        const family = f.family || fontFamily(u8);
        if (!family || typeof FontFace === 'undefined' || !fontSet) throw new Error('no family or no FontFace');
        if (families.has(family.toLowerCase())) return;
        const face = new FontFace(family, u8.slice().buffer);
        await face.load();
        fontSet.add(face);
        families.add(family.toLowerCase());
        st.fonts++; st.families.push(family);
      })().catch(() => { st.fontsFailed++; }).finally(() => {
        pending.delete(p);
        // (a font came in: what was drawn with a fallback is drawn again)
        gen++; clear(); metricsOf.clear(); calibrated.clear(); advances.clear();
        onReady?.();
      });
      pending.add(p);
    }
  }
  addFonts(fonts);

  function clear() { cache.clear(); bytes = 0; }

  // ---- drawing
  const cssFont = (s, px) => {
    const fam = s.family.map(quote).filter(Boolean);
    return `${s.italic ? 'italic ' : ''}${s.bold ? 'bold ' : ''}${px}px ${[...fam, DEFAULT_STACK].join(', ')}`;
  };
  // the default font: the size (whole px) at which the default stack is as wide as the
  // raster font at `pt` (the browser's own sans; once per size)
  const calibrated = new Map();
  const defaultSize = (pt) => {
    let px = calibrated.get(pt);
    if (px == null) {
      const want = RASTER[pt][0];
      let lo = 4, hi = 40;
      for (let i = 0; i < 12; i++) { const mid = (lo + hi) / 2; ctx.font = `${mid}px ${DEFAULT_STACK}`; if (ctx.measureText(PANGRAM).width < want) lo = mid; else hi = mid; }
      px = Math.max(6, Math.round((lo + hi) / 2));
      calibrated.set(pt, px);
    }
    return px;
  };
  const fontOf = (run) => {
    const s = run.st;
    if (s.family.length) return { font: cssFont(s, defaultPx(s)), px: defaultPx(s), vm: null };
    const pt = rasterSize(s.sizeN ?? null), px = defaultSize(pt);
    return { font: cssFont(s, px), px, vm: RASTER[pt].slice(1) };
  };
  const advances = new Map();
  const advance = (font, ch) => {
    const k = font + '\u0000' + ch;
    let a = advances.get(k);
    if (a == null) { ctx.font = font; a = Math.round(ctx.measureText(ch).width); if (advances.size > 4096) advances.clear(); advances.set(k, a); }
    return a;
  };
  const vmetrics = (font, px) => {
    let m = metricsOf.get(font);
    if (!m) {
      ctx.font = font;
      const t = ctx.measureText('Hg');
      const a = t.fontBoundingBoxAscent, d = t.fontBoundingBoxDescent;
      m = a > 0 ? [a, d] : [px * 0.9, px * 0.22];
      metricsOf.set(font, m);
    }
    return m;
  };

  // ---- inline icons
  const iconCanvas = canvas(16, 16);
  const ictx = iconCanvas.getContext('2d', { willReadFrequently: true });
  // the sheet an <img> draws from, or null (waits: noted when it may come)
  const sheetOf = (img, waits) => {
    if (img.res == null || !icons) return null;
    let sh = null;
    try { sh = icons(img.res); } catch { sh = null; }
    if (!sh?.table) { waits.add(img.res); return null; }
    return sh;
  };
  // an <img>'s size: the stylesheet's, else the icon's own (scaled with the side given), else 16
  const imgSize = (img, waits) => {
    if (img.w != null && img.h != null) return [img.w, img.h];
    const t = sheetOf(img, waits)?.table;
    if (!t) return [img.w ?? img.h ?? 16, img.h ?? img.w ?? 16];
    if (img.w != null) return [img.w, Math.round((img.w * t.h) / t.w)];
    if (img.h != null) return [Math.round((img.h * t.w) / t.h), img.h];
    return [t.w, t.h];
  };
  // an <img>'s pixels at w x h: straight RGBA, or null
  const imgPixels = (img, w, h, waits) => {
    const sh = sheetOf(img, waits);
    if (!sh || w <= 0 || h <= 0) return null;
    const c = cellOf(sh.table, stateOf(sh.table, img.state), img.dir, 0, img.frame);
    const page = c && sh.pages[c.page];
    if (!page) return null;
    if (iconCanvas.width < w || iconCanvas.height < h) { iconCanvas.width = Math.max(iconCanvas.width, w); iconCanvas.height = Math.max(iconCanvas.height, h); }
    ictx.clearRect(0, 0, w, h);
    ictx.imageSmoothingEnabled = false;
    try { ictx.drawImage(page, c.sx, c.sy, c.w, c.h, 0, 0, w, h); } catch { waits.add(img.res); return null; }
    st.icons++;
    return ictx.getImageData(0, 0, w, h).data;
  };

  function draw(html, bw, bh, waits) {
    const doc = parseMarkup(html, { sheet: rules });
    // (glyph by glyph at whole pixels, each advance rounded, as the server-side renderer places
    // them: a stem then sits the same way in every copy of a letter once thresholded)
    const lines = wrapLines(doc, bw, fontOf, ({ font }, part) => {
      ctx.font = font;
      const xs = [];
      let w = 0;
      for (const ch of part) { xs.push(w); w += advance(font, ch); }
      return { text: part, xs, w };
    }, (img) => imgSize(img, waits));
    placeLines(lines, doc.valign, [0, 0, bw, bh], (it) => it.vm || vmetrics(it.font, it.px));
    const d = new Uint8ClampedArray(bw * bh * 4);
    let drew = false;
    // straight alpha over what is there, clipped to the box (as the server-side renderer's)
    const plot = (x, y, c, k) => {
      if (x < 0 || y < 0 || x >= bw || y >= bh) return;
      const a = Math.round(c[3] * k);
      if (a <= 0) return;
      const i = (y * bw + x) * 4, ia = 255 - a, da = d[i + 3];
      d[i] = Math.round((c[0] * a + d[i] * ia) / 255); d[i + 1] = Math.round((c[1] * a + d[i + 1] * ia) / 255); d[i + 2] = Math.round((c[2] * a + d[i + 2] * ia) / 255);
      d[i + 3] = Math.round(a + (da * ia) / 255);
      drew = true;
    };
    for (const l of lines) {
      const base = l.top + l.asc;
      let x = l.left;
      for (const it of l.items) {
        if (it.img) {
          const px = x < bw && l.top < bh ? imgPixels(it.img, it.w, it.h, waits) : null;
          if (px) for (let yy = 0; yy < it.h; yy++) for (let xx = 0; xx < it.w; xx++) { const i = (yy * it.w + xx) * 4; if (px[i + 3]) plot(x + xx, base - it.h + yy, [px[i], px[i + 1], px[i + 2], px[i + 3]], 1); }
          x += it.w;
          continue;
        }
        if (!it.space && x < bw && l.top < bh) word(it, x, base, plot);
        if (it.st.underline) {
          const y0 = base + Math.max(1, Math.floor(it.px * 0.08)), th = Math.max(1, Math.round(it.px / 16));
          for (let yy = y0; yy < y0 + th; yy++) for (let xx = x; xx < x + it.w; xx++) plot(xx, yy, it.st.color, 1);
        }
        x += it.w;
      }
    }
    return drew ? d : null;
  }

  // one word: its coverage from the canvas (thresholded when mono), then shadow, outline and fill
  function word(it, x0, base, plot) {
    const s = it.st, [asc, desc] = vmetrics(it.font, it.px), oasc = it.vm ? it.vm[0] : asc;
    const pad = Math.ceil((s.outline?.w || 0) + 2) + 1;
    const gw = Math.min(MAX_SIDE, it.w + Math.ceil(it.px * 0.5) + 2 * pad), gh = Math.ceil(Math.max(asc, oasc) + desc) + 2 * pad;
    if (scratch.width < gw || scratch.height < gh) { scratch.width = Math.max(scratch.width, gw); scratch.height = Math.max(scratch.height, gh); }
    ctx.font = it.font;
    ctx.textBaseline = 'alphabetic';
    ctx.fillStyle = '#fff';
    const oy = pad + Math.ceil(Math.max(asc, oasc));
    const k = new Float32Array(gw * gh);
    let j = 0;
    // (one glyph at a time: Chromium softens a pixel font's edges, and two neighbours' soft edges
    // drawn on one canvas add up past the threshold and fill the gap between them)
    for (const ch of it.text) {
      ctx.clearRect(0, 0, gw, gh); // local: per glyph
      ctx.fillText(ch, pad + it.xs[j++], oy);
      const px = ctx.getImageData(0, 0, gw, gh).data; // local: per glyph
      for (let i = 0; i < k.length; i++) { const a = px[i * 4 + 3] / 255; k[i] = Math.max(k[i], mono ? (a >= 0.5 ? 1 : 0) : a); } // local: per glyph
    } // local: per glyph
    const X = x0 - pad, Y = base - oy;
    if (s.shadow) for (let i = 0; i < k.length; i++) if (k[i]) plot(X + (i % gw) + Math.round(s.shadow.x), Y + Math.floor(i / gw) + Math.round(s.shadow.y), s.shadow.color, k[i]);
    if (s.outline) {
      const r = s.outline.w, R = Math.ceil(r);
      for (let y = 0; y < gh; y++) for (let x = 0; x < gw; x++) {
        if (k[y * gw + x] >= 1) continue;
        let m = 0;
        for (let dy = -R; dy <= R && m < 1; dy++) for (let dx = -R; dx <= R; dx++) {
          if (!s.outline.square && dx * dx + dy * dy > r * r + 0.01) continue;
          const xx = x + dx, yy = y + dy;
          if (xx >= 0 && yy >= 0 && xx < gw && yy < gh && k[yy * gw + xx] > m) m = k[yy * gw + xx];
        }
        if (m) plot(X + x, Y + y, s.outline.color, m);
      }
    }
    for (let i = 0; i < k.length; i++) if (k[i]) plot(X + (i % gw), Y + Math.floor(i / gw), s.color, k[i]);
  }

  function get(e) {
    if (!e?.maptext) return null;
    const [mw, mh, mx, my] = e.mtbox || [tile[0], tile[1], 0, 0];
    const w = Math.min(MAX_SIDE, mw | 0), h = Math.min(MAX_SIDE, mh | 0);
    if (w <= 0 || h <= 0) return null;
    const wz = e.app?.icon_wz || [0, 0];
    const x = Math.round(e.x + (wz[0] || 0) + mx), y = Math.round(e.y + (wz[1] || 0) + my);
    const key = `${w}x${h}|${e.maptext}`;
    let c = cache.get(key);
    // (drawn while an icon of it wasn't in: again once one is)
    if (c?.pending && [...c.pending].some((id) => { try { return !!icons(id)?.table; } catch { return false; } })) { cache.delete(key); bytes -= c.bytes + key.length; st.iconsWaiting = Math.max(0, st.iconsWaiting - 1); c = null; }
    if (c) { st.hits++; cache.delete(key); cache.set(key, c); } else {
      st.misses++;
      const t0 = performance.now();
      const waits = new Set();
      const data = draw(String(e.maptext), w, h, waits);
      st.ms += performance.now() - t0; st.drawn++;
      c = { image: data ? image(data, w, h) : null, bytes: data ? w * h * 4 : 0, pending: waits.size ? waits : null };
      if (c.pending) st.iconsWaiting++;
      cache.set(key, c); bytes += c.bytes + key.length;
      for (const [k2, v] of cache) { if (bytes <= maxBytes || k2 === key) break; cache.delete(k2); bytes -= v.bytes + k2.length; }
    }
    return c.image ? { image: c.image, x, y, w, h } : null;
  }

  return {
    get,
    // the map control's stylesheet changed (its `style`): everything drawn again
    setSheet(css) { rules = parseSheet(css); gen++; clear(); },
    addFonts,
    // resolves when every font asked for so far has loaded (or failed)
    ready: () => Promise.all([...pending]),
    clear,
    stats: () => ({ entries: cache.size, bytes, ...st, families: [...st.families], pending: pending.size, gen }),
  };
}

function canvas(w, h) {
  if (typeof OffscreenCanvas !== 'undefined') return new OffscreenCanvas(w, h);
  const c = document.createElement('canvas');
  c.width = w; c.height = h;
  return c;
}
const image = (data, w, h) => (typeof ImageData !== 'undefined' ? new ImageData(data, w, h) : { width: w, height: h, data });
