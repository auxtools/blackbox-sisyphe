// Pure helpers on appearances and screen positions, shared by the object and the browser (moved
// from core/world/world.mjs, which imports them back): no protocol code, no Node modules.

// an appearance with an icon of its own (0xffff = none)
export const hasIcon = (a) => a.icon != null && a.icon !== 0xffff && a.icon !== 0xffffffff;
// DM appearance_flags, stored in bits 21.. of the appearance's flags word [verified on tgstation:
// plane masters 0x80, HUD 0x21a = APPEARANCE_UI, render relays 0x430], TILE_MOVER (0x800) in bit 0
// of the high half (flags_hi)
export const appearanceFlags = (a) => ((a?.flags ?? 0) >>> 21 | (a?.flags_hi ?? 0) << 11) >>> 0;

// A DM screen_loc ("SOUTH:6,CENTER-2:24", "1,1", "WEST+1:4, NORTH-2") as the screen-loc a
// click reports: "x:px,y:py", tiles from 1 at the bottom left, the pixel within the tile,
// for the point [px, py] of the icon drawn there (1-based from its bottom-left; default its
// middle, 16,16 of a 32-pixel icon; [1, 1]: where its bottom-left pixel is), on tiles of
// [w, h] pixels (world.icon_size: s2c 0xc8), for an icon of [iw, ih] pixels (default a tile).
// Anchors: WEST 1, EAST the view width, SOUTH 1, NORTH its height, CENTER the middle (x.5 for
// an even view); as the reference client does, a NORTH/SOUTH part is the y even when written first (tgstation:
// "SOUTH:6,CENTER-2:24"). Offsets: tiles (fractions are pixels: "3.5"), "N%" of the view less a
// tile ("WEST+100%" = EAST), ":px". The edge words LEFT, RIGHT, TOP, BOTTOM, MIDDLE (and
// TOPLEFT ... BOTTOMRIGHT) align the icon's own edge with the map's (its size counts; "%" is of
// the map less the icon); SCREEN_* as the plain words (borders aren't counted). Fractional
// pixels are cut toward the bottom left (renderworld hud_loc: "60%,30%" is 153.6, 76.8 -> 153, 76). Only the first position
// counts ("A to B" ranges).
const COMBINED = { TOPLEFT: ['LEFT', 'TOP'], TOPRIGHT: ['RIGHT', 'TOP'], BOTTOMLEFT: ['LEFT', 'BOTTOM'], BOTTOMRIGHT: ['RIGHT', 'BOTTOM'],
  NORTHWEST: ['WEST', 'NORTH'], NORTHEAST: ['EAST', 'NORTH'], SOUTHWEST: ['WEST', 'SOUTH'], SOUTHEAST: ['EAST', 'SOUTH'], CENTER: ['CENTER', 'CENTER'], MIDDLE: ['MIDDLE', 'MIDDLE'] };
export function screenPos(sl, view = { w: 15, h: 15 }, [ix, iy] = [16, 16], [tw, th] = [32, 32], [iw, ih] = [tw, th]) {
  const parts = String(sl).split(/\s+to\s+/i)[0].split(',').map((t) => t.trim()).slice(0, 2);
  const parse = (tok) => {
    // (signs multiply: "CENTER+-1" is one tile left, as the reference client places tgstation's right hand)
    const m = String(tok).match(/^([A-Za-z_]+)?\s*((?:[+-]*\s*\d+(?:\.\d+)?\s*%?\s*)*)(?::\s*(-?\d+))?/) || [];
    const word = m[1]?.toUpperCase().replace(/^SCREEN_/, '');
    let n = 0, pct = 0;
    for (const o of (m[2] || '').matchAll(/([+-]*)\s*(\d+(?:\.\d+)?)\s*(%?)/g)) { const v = ((o[1].split('-').length - 1) % 2 ? -1 : 1) * Number(o[2]); if (o[3]) pct += v; else n += v; }
    return { word, n, pct, px: m[3] ? Number(m[3]) : 0 };
  };
  let [a, b] = parts.map(parse);
  // (one word for both axes: "CENTER", "TOPLEFT", "SOUTHEAST"; its offsets apply to both)
  if (!b) { const c = COMBINED[a.word]; b = c ? { ...a, word: c[1] } : { word: undefined, n: 1, pct: 0, px: 0 }; if (c) a = { ...a, word: c[0] }; }
  const isY = (t) => ['NORTH', 'SOUTH', 'TOP', 'BOTTOM'].includes(t.word);
  const isX = (t) => ['EAST', 'WEST', 'LEFT', 'RIGHT'].includes(t.word);
  if (isY(a) || isX(b)) [a, b] = [b, a];
  // the icon's bottom-left on one axis, in map pixels from the bottom-left
  const axis = (t, size, S, I) => {
    const M = size * S;
    const edge = { LEFT: 0, BOTTOM: 0, RIGHT: M - I, TOP: M - I, MIDDLE: (M - I) / 2 }[t.word];
    if (edge != null) return edge + t.n * S + (t.pct / 100) * (M - I) + t.px;
    const tile = t.word ? ({ WEST: 1, SOUTH: 1, EAST: size, NORTH: size, CENTER: (size + 1) / 2 }[t.word] ?? 1) + t.n : t.n || 1;
    return (tile - 1) * S + (t.pct / 100) * (size - 1) * S + t.px;
  };
  const cell = (px, i, S) => { const v = px + i - 1; return `${Math.floor(v / S) + 1}:${(((v % S) + S) % S) + 1}`; };
  return `${cell(Math.floor(axis(a, view.w, tw, iw)), ix, tw)},${cell(Math.floor(axis(b, view.h, th, ih)), iy, th)}`;
}
