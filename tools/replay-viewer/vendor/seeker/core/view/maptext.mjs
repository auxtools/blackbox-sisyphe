// Maptext's pure parts, shared by the server-side renderer (core/render/maptext.mjs: its own
// TrueType rasteriser) and the browser's (web/renderer/maptext.mjs: the 2D canvas): the HTML/CSS
// subset maptext takes (b, i, u, br, font, span/div/p with style and class, a; color incl.
// #rrggbbaa, font-family, font-size, font-weight, font-style, text-align, vertical-align,
// line-height, -dm-text-outline, text-shadow), the map control's `style` stylesheet, colours, word
// wrapping and where the lines go in the box (text at the box's bottom unless vertical-align says
// otherwise), inline icons (<img>: DM's \icon[x] in a string, sent as `<IMG CLASS=icon
// SRC=[0xc000NNNN] ICONSTATE='state'>`, a resource by its id; their size from the stylesheet, the
// reference client's default `img.icon {width: 16px; height: 16px}`), and a font file's family
// name. No glyphs or icon pixels here: the measuring and drawing are the caller's.

export const DEFAULT_PX = 14;

// ---- colours

const NAMED = { white: '#ffffff', black: '#000000', red: '#ff0000', green: '#008000', lime: '#00ff00', blue: '#0000ff', yellow: '#ffff00', cyan: '#00ffff', aqua: '#00ffff',
  magenta: '#ff00ff', fuchsia: '#ff00ff', gray: '#808080', grey: '#808080', silver: '#c0c0c0', maroon: '#800000', olive: '#808000', navy: '#000080', purple: '#800080',
  teal: '#008080', orange: '#ffa500', pink: '#ffc0cb', brown: '#a52a2a', gold: '#ffd700', transparent: '#00000000' };
// a CSS colour (#rgb, #rgba, #rrggbb, #rrggbbaa, rgb(), rgba(), a name) -> [r, g, b, a] (0-255), or null
export function cssColor(v) {
  if (!v) return null;
  v = String(v).trim().toLowerCase();
  v = NAMED[v] || v;
  let m = v.match(/^#([0-9a-f]{3,4})$/);
  if (m) v = '#' + [...m[1]].map((c) => c + c).join('');
  m = v.match(/^#([0-9a-f]{6})([0-9a-f]{2})?$/);
  if (m) { const n = parseInt(m[1], 16); return [n >> 16, (n >> 8) & 255, n & 255, m[2] ? parseInt(m[2], 16) : 255]; }
  m = v.match(/^rgba?\(([^)]*)\)$/);
  if (m) { const p = m[1].split(',').map((x) => parseFloat(x)); return [p[0] | 0, p[1] | 0, p[2] | 0, p[3] != null ? Math.round(p[3] * 255) : 255]; }
  return null;
}

// ---- sizes

// The default font at a size given in pt or px: the reference client draws three sizes only,
// whatever the unit (6-9 alike, 10-11, 12-20 alike; 24 drew nothing in a 32 px box): as a
// Tahoma-like sans they measure 12, 14 (the default's) and 17 px. A named font keeps its size.
export const defaultPx = (st) => (st.family.length || st.sizeN == null ? st.px : st.sizeN < 10 ? 12 : st.sizeN < 12 ? 14 : st.sizeN <= 20 ? 17 : st.px);
const size = (v, base) => {
  const m = String(v).trim().match(/^([\d.]+)\s*(px|pt|em|%)?$/i);
  if (!m) return base;
  const n = +m[1], u = (m[2] || 'px').toLowerCase();
  return u === 'pt' ? (n * 96) / 72 : u === 'em' ? n * base : u === '%' ? (n * base) / 100 : n;
};
// a font-size: the reference client takes a size in px as the same number of pt (renderworld
// tut_sizes: VCR OSD Mono at 22px and 22pt alike, 4/3 of CSS's 22 px; Grand9K Pixel 8px as 8pt;
// tgstation's tutorials ask for 22px), a bare number too; em and % of the size around it
const fontSize = (v, base) => {
  const m = String(v).trim().match(/^([\d.]+)\s*(px|pt)?$/i);
  return m ? (+m[1] * 96) / 72 : size(v, base);
};
const DIRS = { north: 1, south: 2, east: 4, west: 8, northeast: 5, northwest: 9, southeast: 6, southwest: 10 };
const ENT = { amp: '&', lt: '<', gt: '>', quot: '"', apos: "'", nbsp: ' ' };
const entities = (s) => s.replace(/&(#x[0-9a-f]+|#\d+|\w+);/gi, (m, e) => (e[0] === '#' ? String.fromCodePoint(e[1] === 'x' || e[1] === 'X' ? parseInt(e.slice(2), 16) : +e.slice(1)) : ENT[e.toLowerCase()] ?? m));

// ---- inline icons

// The reference client's own rule for icons in text (its default stylesheet, in its core
// library and the client: "img.icon {width: 16px; height: 16px}"); a game's map style may override
// it (tgstation: "img.icon { width: auto; height: auto }", the icon at its own size)
export const DEFAULT_IMG_RULES = [{ tag: 'img', classes: ['icon'], decls: 'width: 16px; height: 16px' }];

// An <img>'s SRC as the server sends it: a ref in brackets, "[0xc00071f]" (\icon[x] and \ref[x]
// of a file: ref type 0x0c, a resource by its id, the id the client fetches it by) -> {res: id},
// or null (a file name, a URL, an atom's ref: nothing to draw from here)
export function imgSource(src) {
  const m = String(src || '').trim().match(/^\[?0x([0-9a-f]+)\]?$/i);
  if (!m) return null;
  const v = parseInt(m[1], 16);
  return (v >>> 24) === 0x0c ? { res: v & 0xffffff } : null;
}

// the resource ids of the icons a maptext's markup draws (for the view builder: their files sent)
export function maptextIcons(html) {
  const out = [];
  if (!html || !/<img\b/i.test(html)) return out;
  for (const m of String(html).matchAll(/<img\b([^>]*)>/gi)) {
    const a = m[1].match(/\bsrc\s*=\s*("([^"]*)"|'([^']*)'|([^\s>]+))/i);
    const r = a && imgSource(a[2] ?? a[3] ?? a[4]);
    if (r) out.push(r.res);
  }
  return out;
}

// a CSS width/height for an icon: a number of px, or null for auto (the icon's own size)
const imgLen = (v, px) => {
  if (v == null) return undefined;
  const t = String(v).trim().toLowerCase();
  if (t === 'auto' || t === '') return null;
  const n = size(t, px);
  return Number.isFinite(n) && n >= 0 ? Math.round(n) : undefined;
};

// ---- markup

// a stylesheet ("sel { decls } ...") -> [{tag, classes: [..], decls}]
export function parseSheet(css) {
  const out = [];
  for (const m of String(css || '').matchAll(/([^{}]+)\{([^}]*)\}/g)) {
    for (const sel of m[1].split(',')) {
      const t = sel.trim().split(/\s+/).pop();      // (descendant selectors: the last part only)
      const mm = t.match(/^([a-z0-9]*)((?:\.[\w-]+)*)$/i);
      if (mm) out.push({ tag: mm[1].toLowerCase(), classes: mm[2].split('.').filter(Boolean), decls: m[2] });
    }
  }
  return out;
}

function applyDecls(st, decls) {
  for (const d of String(decls).split(';')) {
    const i = d.indexOf(':');
    if (i < 0) continue;
    const k = d.slice(0, i).trim().toLowerCase(), v = d.slice(i + 1).trim();
    if (k === 'color') st.color = cssColor(v) || st.color;
    else if (k === 'font-family') st.family = v.split(',').map((x) => x.trim());
    else if (k === 'font-size') { st.px = fontSize(v, st.px); st.sizeN = /^[\d.]+\s*(px|pt)?$/i.test(v) ? parseFloat(v) : null; }
    else if (k === 'font-weight') st.bold = /bold|[6-9]00/.test(v);
    else if (k === 'font-style') st.italic = /italic|oblique/.test(v);
    else if (k === 'text-align') st.align = v.toLowerCase();
    else if (k === 'vertical-align') st.valign = v.toLowerCase();
    else if (k === 'line-height') st.lh = /^[\d.]+$/.test(v) ? +v : size(v, st.px) / st.px;
    else if (k === 'text-decoration') st.underline = /underline/.test(v);
    else if (k === '-dm-text-outline') {
      const p = v.split(/\s+/);
      const w = size(p[0], st.px);
      st.outline = w > 0 ? { w, color: cssColor(p[1]) || [0, 0, 0, 255], sharp: /sharp/.test(v), square: /square/.test(v) } : null;
    } else if (k === 'text-shadow') {
      const p = v.split(/\s+/);
      st.shadow = v === 'none' ? null : { x: size(p[0], st.px), y: size(p[1], st.px), color: cssColor(p[p.length - 1]) || [0, 0, 0, 255] };
    }
  }
}

// html -> {blocks: [{align, runs: [{text, st}]}] (lines before wrapping), valign}; st: a run's
// style {family: [..], px, sizeN, bold, italic, underline, color, align, valign, lh, outline, shadow}.
// An <img> is a run {img: {res, state, dir, frame, w, h}, st} (res null: nothing to draw from;
// w, h: px, or null for the icon's own size)
export function parseMarkup(html, { sheet = [], base = {} } = {}) {
  const root = { family: [], px: DEFAULT_PX, bold: false, italic: false, underline: false, color: [255, 255, 255, 255], align: 'left', valign: null, lh: 1, outline: null, shadow: null, ...base };
  const stack = [root];
  const blocks = [{ align: root.align, runs: [] }];
  const cur = () => stack[stack.length - 1];
  const newBlock = () => { const b = blocks[blocks.length - 1]; if (b.runs.length || blocks.length === 1) blocks.push({ align: cur().align, runs: [] }); else b.align = cur().align; };
  let valign = null;
  for (const m of String(html).matchAll(/<(\/?)([a-zA-Z][a-zA-Z0-9]*)([^>]*)>|([^<]+)/g)) {
    // (a line takes the alignment of its first text: the reference client centres a span with
    // text-align, as in "<span class='context' style='text-align: center'>")
    if (m[4] != null) { const b = blocks[blocks.length - 1]; if (!b.runs.length) b.align = cur().align; b.runs.push({ text: entities(m[4]), st: cur() }); continue; }
    const close = !!m[1], tag = m[2].toLowerCase(), attrs = {};
    for (const a of m[3].matchAll(/([\w-]+)\s*=\s*("([^"]*)"|'([^']*)'|([^\s>]+))/g)) attrs[a[1].toLowerCase()] = a[3] ?? a[4] ?? a[5];
    if (tag === 'br') { blocks.push({ align: cur().align, runs: [] }); continue; }
    if (tag === 'img') {
      if (close) continue;
      // (its size: the client's default rule, the map style's img rules, its style, its width and
      // height attributes, in that order)
      const classes = (attrs.class || '').split(/\s+/).filter(Boolean).map((c) => c.toLowerCase());
      const dim = {};
      const take = (decls) => { for (const d of String(decls).split(';')) { const i = d.indexOf(':'); if (i < 0) continue; const k = d.slice(0, i).trim().toLowerCase(); if (k === 'width' || k === 'height') { const v = imgLen(d.slice(i + 1), cur().px); if (v !== undefined) dim[k] = v; } } };
      for (const r of [...DEFAULT_IMG_RULES, ...sheet]) if ((!r.tag || r.tag === 'img') && (r.classes.length ? r.classes.every((c) => classes.includes(c.toLowerCase())) : r.tag === 'img')) take(r.decls);
      if (attrs.style) take(attrs.style);
      for (const k of ['width', 'height']) if (attrs[k] != null) { const v = imgLen(/^\d+$/.test(attrs[k]) ? `${attrs[k]}px` : attrs[k], cur().px); if (v !== undefined) dim[k] = v; }
      const src = imgSource(attrs.src);
      const dir = attrs.icondir != null ? (DIRS[String(attrs.icondir).toLowerCase()] ?? (+attrs.icondir || 2)) : 2;
      const b = blocks[blocks.length - 1];
      if (!b.runs.length) b.align = cur().align;
      b.runs.push({ text: '', img: { res: src ? src.res : null, state: attrs.iconstate ?? '', dir, frame: Math.max(0, (+attrs.iconframe || 1) - 1), w: dim.width ?? null, h: dim.height ?? null }, st: cur() });
      continue;
    }
    if (close) {
      for (let i = stack.length - 1; i > 0; i--) if (stack[i].tag === tag) { stack.length = i; break; }
      if (['div', 'p', 'center'].includes(tag)) newBlock();
      continue;
    }
    const st = { ...cur(), tag };
    if (tag === 'b' || tag === 'strong') st.bold = true;
    else if (tag === 'i' || tag === 'em') st.italic = true;
    else if (tag === 'u') st.underline = true;
    else if (tag === 'center') st.align = 'center';
    else if (tag === 'font') {
      if (attrs.color) st.color = cssColor(attrs.color) || st.color;
      if (attrs.face) st.family = attrs.face.split(',');
      if (attrs.size) { const n = +attrs.size; st.px = [10, 13, 16, 18, 24, 32, 48][Math.max(1, Math.min(7, /^[+-]/.test(attrs.size) ? 3 + n : n)) - 1]; }
    }
    // (the stylesheet: tag rules, then class rules, then the inline style)
    const classes = (attrs.class || '').split(/\s+/).filter(Boolean);
    for (const r of sheet) if ((!r.tag || r.tag === tag) && (r.classes.length ? r.classes.every((c) => classes.includes(c)) : r.tag === tag)) applyDecls(st, r.decls);
    if (attrs.style) applyDecls(st, attrs.style);
    if (attrs.align) st.align = attrs.align.toLowerCase();
    if (st.valign && !valign) valign = st.valign;
    stack.push(st);
    if (['div', 'p', 'center'].includes(tag)) newBlock();
  }
  return { blocks: blocks.filter((b, i) => b.runs.length || i < blocks.length - 1), valign: valign || root.valign || 'bottom' };
}

// ---- layout

// Words into lines: each block's runs split at spaces (runs of white space are one space), a word
// that doesn't fit in `bw` (> 0) starts a new line (a line keeps at least one word), trailing
// spaces dropped. fontOf(run) -> the run's font data (spread into its items) or null (the run is
// left out); measure(font, part, run) -> {w, ...} (spread into the item). -> [{align, items:
// [{...font, ...measured, w, st, space}], w}]. An <img> run is an item {img, w, h, st} of the size
// imgSize(img) -> [w, h] gives (default: its own w, h, else 16 x 16), wrapped as a word.
export function wrapLines(doc, bw, fontOf, measure, imgSize = (img) => [img.w ?? 16, img.h ?? 16]) {
  const lines = [];
  for (const block of doc.blocks) {
    let line = { align: block.align, items: [], w: 0 };
    const push = () => { lines.push(line); line = { align: block.align, items: [], w: 0 }; };
    for (const run of block.runs) {
      if (run.img) {
        const [w, h] = imgSize(run.img);
        if (bw > 0 && line.w + w > bw && line.items.length) {
          while (line.items.length && line.items[line.items.length - 1].space) line.w -= line.items.pop().w;
          push();
        }
        line.items.push({ img: run.img, w, h, st: run.st, space: false });
        line.w += w;
        continue;
      }
      const f = fontOf(run);
      if (!f) continue;
      for (const part of run.text.replace(/[ \t\r\n]+/g, ' ').split(/( )/)) {
        if (!part) continue;
        if (part === ' ' && !line.items.length) continue;
        const m = measure(f, part, run);
        if (part !== ' ' && bw > 0 && line.w + m.w > bw && line.items.length) {
          while (line.items.length && line.items[line.items.length - 1].space) line.w -= line.items.pop().w;
          push();
        }
        line.items.push({ ...f, ...m, st: run.st, space: part === ' ' });
        line.w += m.w;
      }
    }
    while (line.items.length && line.items[line.items.length - 1].space) line.w -= line.items.pop().w;
    push();
  }
  return lines;
}

// Where the lines go: each line's ascent and descent the largest of its items' (metrics(item) ->
// [ascent, descent] before line-height; times the item's line-height, rounded; an icon stands on
// the baseline: its height is ascent, line-height aside), an empty line the
// default size's; the first line's top from vertical-align (bottom by default). Sets asc, desc,
// top (from the box's top, y down) and left on each line. box: [left, top, width, height].
// -> the total height
export function placeLines(lines, valign, [bx, by, bw, bh], metrics) {
  let total = 0;
  for (const l of lines) {
    let asc = 0, desc = 0;
    for (const it of l.items) { if (it.img) { asc = Math.max(asc, it.h); continue; } const [a, d] = metrics(it); asc = Math.max(asc, Math.round(a * it.st.lh)); desc = Math.max(desc, Math.round(d * it.st.lh)); }
    if (!l.items.length) { asc = Math.round(DEFAULT_PX * 0.85); desc = Math.round(DEFAULT_PX * 0.2); }
    Object.assign(l, { asc, desc });
    total += asc + desc;
  }
  let y = valign === 'top' ? by : valign === 'middle' ? by + Math.floor((bh - total) / 2) : by + bh - total;
  for (const l of lines) {
    l.top = y;
    l.left = bx + (l.align === 'center' ? Math.floor((bw - l.w) / 2) : l.align === 'right' ? bw - l.w : 0);
    y += l.asc + l.desc;
  }
  return total;
}

// ---- font files

// a TrueType/OpenType file's family name (its 'name' table: the typographic family, else the
// family), or null
export function fontFamily(bytes) {
  try {
    const b = bytes instanceof Uint8Array ? bytes : new Uint8Array(bytes);
    const dv = new DataView(b.buffer, b.byteOffset, b.byteLength);
    const n = dv.getUint16(4);
    let off = -1;
    for (let i = 0; i < n; i++) {
      const r = 12 + i * 16;
      if (String.fromCharCode(b[r], b[r + 1], b[r + 2], b[r + 3]) === 'name') { off = dv.getUint32(r + 8); break; }
    }
    if (off < 0) return null;
    const count = dv.getUint16(off + 2), strings = off + dv.getUint16(off + 4);
    const found = {};
    for (let i = 0; i < count; i++) {
      const r = off + 6 + i * 12;
      const platform = dv.getUint16(r), id = dv.getUint16(r + 6), len = dv.getUint16(r + 8), at = strings + dv.getUint16(r + 10);
      if (id !== 1 && id !== 16) continue;
      let s = '';
      if (platform === 3 || platform === 0) for (let k = 0; k + 1 < len; k += 2) s += String.fromCharCode(dv.getUint16(at + k));
      else for (let k = 0; k < len; k++) s += String.fromCharCode(b[at + k]);
      // (Windows' or Unicode's names before the Mac's)
      if (s && (!found[id] || platform !== 1)) found[id] = s;
    }
    return found[16] || found[1] || null;
  } catch { return null; }
}
