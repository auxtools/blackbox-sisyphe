// A filter's DM arguments from its wire record (s2c 0x26 xflags 0x800, as messages.mjs filters()
// keeps it: fields named by their offset in the reverse-engineering notes' filter record, u32s holding floats' bits).
// The mapping per type is docs/protocol.md "Filter arguments" [verified: wireworld, every type
// with distinct values and with its defaults, read back by DM]. Decoding only: drawing them is
// filters.mjs's job.
//   filterArgs(record) -> { type: 'outline', size: 2.5, color: [255, 128, 0, 255], flags: 3 }
// Colours are [r, g, b, a] 0..255 (the wire's u32 is 0xAABBGGRR); a colour matrix is 20 numbers
// in DM's order (rr rg rb ra, gr .., br .., ar .., then the constants cr cg cb ca), and a plain
// colour given to color/layer/rays arrives as that matrix's diagonal (#ff8000 -> 1, 0.502, 0, 1).

export const FILTER_TYPES = { 1: 'blur', 2: 'outline', 3: 'drop_shadow', 4: 'motion_blur', 5: 'wave', 6: 'ripple', 7: 'alpha',
  8: 'displace', 9: 'color', 10: 'radial_blur', 11: 'angular_blur', 12: 'rays', 13: 'layer', 14: 'bloom' };
// the flags' DM constants [verified: wireworld, by value]; FILTER_COLOR_HSL/HCY [inferred: the reverse-engineering notes'
// shader order]
export const FILTER_FLAGS = { OUTLINE_SHARP: 1, OUTLINE_SQUARE: 2, WAVE_SIDEWAYS: 1, WAVE_BOUNDED: 2, MASK_INVERSE: 1, MASK_SWAP: 2,
  FILTER_OVERLAY: 1, FILTER_UNDERLAY: 2 };
export const FILTER_COLOR = { RGB: 0, HSV: 1, HSL: 2, HCY: 3 };

const buf = new DataView(new ArrayBuffer(4));
const f32 = (u) => { buf.setUint32(0, u >>> 0, true); return buf.getFloat32(0, true); };
const rgba = (u) => [u & 0xff, (u >>> 8) & 0xff, (u >>> 16) & 0xff, u >>> 24];

// per type: [DM argument, record field, kind]; f = float bits, c = colour, n = number as sent,
// m = colour matrix, s = string, i = icon (resource id; 0xffff none), t = transform
export const FILTER_SPEC = {
  blur: [['size', 'u08', 'f']],
  outline: [['size', 'u08', 'f'], ['color', 'u24', 'c'], ['flags', 'w02', 'n']],
  drop_shadow: [['x', 'u10', 'f'], ['y', 'u14', 'f'], ['size', 'u08', 'f'], ['offset', 'u0c', 'f'], ['color', 'u24', 'c']],
  motion_blur: [['x', 'u10', 'f'], ['y', 'u14', 'f']],
  wave: [['x', 'u10', 'f'], ['y', 'u14', 'f'], ['size', 'u08', 'f'], ['offset', 'u0c', 'f'], ['flags', 'w02', 'n']],
  ripple: [['x', 'u10', 'f'], ['y', 'u14', 'f'], ['size', 'u08', 'f'], ['repeat', 'u18', 'f'], ['radius', 'u0c', 'f'], ['falloff', 'u1c', 'f'], ['flags', 'w02', 'n']],
  alpha: [['x', 'u10', 'f'], ['y', 'u14', 'f'], ['icon', 'icon', 'i'], ['render_source', 'render_source', 's'], ['flags', 'w02', 'n']],
  displace: [['x', 'u10', 'f'], ['y', 'u14', 'f'], ['size', 'u08', 'f'], ['icon', 'icon', 'i'], ['render_source', 'render_source', 's'], ['flags', 'w02', 'n']],
  color: [['color', 'color_matrix', 'm'], ['space', 'w02', 'n']],
  radial_blur: [['x', 'u10', 'f'], ['y', 'u14', 'f'], ['size', 'u08', 'f'], ['offset', 'u0c', 'f']],
  angular_blur: [['x', 'u10', 'f'], ['y', 'u14', 'f'], ['size', 'u08', 'f'], ['offset', 'u0c', 'f']],
  rays: [['x', 'u10', 'f'], ['y', 'u14', 'f'], ['size', 'u08', 'f'], ['color', 'color_matrix', 'm'], ['offset', 'u0c', 'f'], ['density', 'u18', 'f'],
    ['threshold', 'u1c', 'f'], ['factor', 'u20', 'f'], ['flags', 'w02', 'n']],
  layer: [['x', 'u10', 'f'], ['y', 'u14', 'f'], ['icon', 'icon', 'i'], ['render_source', 'render_source', 's'], ['flags', 'w02', 'n'],
    ['color', 'color_matrix', 'm'], ['transform', 'transform', 't'], ['blend_mode', 'b3c', 'n']],
  // threshold: the colour's rgb; alpha: its top byte
  bloom: [['threshold', 'u24', 'c'], ['size', 'u08', 'f'], ['offset', 'u0c', 'f']],
};

export function filterArgs(rec) {
  const type = FILTER_TYPES[rec.type];
  if (!type) return { type: rec.type ? `type ${rec.type}` : null };
  const out = { type };
  for (const [name, field, kind] of FILTER_SPEC[type]) {
    const v = rec[field];
    if (v === undefined) { if (kind === 't') out[name] = null; continue; }
    out[name] = kind === 'f' ? f32(v) : kind === 'c' ? rgba(v) : kind === 'i' ? (v === 0xffff || v === 0xffffffff ? null : v)
      : kind === 's' ? v || null : kind === 'm' ? v.slice() : kind === 't' ? v.slice() : v;
  }
  if (type === 'bloom' && out.threshold) { out.alpha = out.threshold[3]; out.threshold = out.threshold.slice(0, 3); }
  return out;
}
