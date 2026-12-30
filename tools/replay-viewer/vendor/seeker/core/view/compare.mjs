// Draw-list entries as comparable summaries: what an entry draws, with the World's ids turned into
// the mirror's, so a draw list built from the object's World and one built from the browser's
// mirror can be compared entry by entry (the web-mirror test groups, the gate's test hook), and
// so an incremental draw list (README, "Incremental") can be checked against a full rebuild.
//   summarize(dl, idOf) -> [summary]; listDiff(a, b) -> [what differs]

// what an entry is compared by (its appearance by the fields drawing reads)
const ENTRY_FIELDS = ['kind', 'name', 'icon', 'state', 'dir', 'prevDir', 'x', 'y', 'plane', 'layer', 'bucket', 'sortLayer', 'flags', 'order', 'color', 'matrix', 'transform', 'blend', 'aflags',
  'tile', 'sortTile', 'foot', 'fsz', 'pm', 'rs', 'rt', 'filters', 'maptext', 'mtbox', 'apart', 'cover', 'particle', 'fill', 'fillSize', 'clip', 'screen', 'gone', 'anchor'];
const APP_SEEN = ['icon', 'icon_state', 'dir', 'layer', 'plane', 'overlays', 'underlays', 'rgba', 'cm', 'transform', 'offset', 'alpha', 'blend_mode', 'flags', 'maptext', 'filters', '_t0', '_clock0', '_flick'];
const IDS = ['obj', 'mob', 'image', 'area'];
const mapText = (s, idOf) => (idOf ? String(s).replace(/\b(obj|mob|image|area) (\d+)/g, (m, k, id) => `${k} ${idOf(k, +id) ?? `?${id}`}`) : String(s));

const round = (v) => (typeof v === 'number' ? Math.round(v * 1e6) / 1e6 : Array.isArray(v) ? v.map(round)
  : v && typeof v === 'object' ? Object.fromEntries(Object.entries(v).sort(([a], [b]) => (a < b ? -1 : 1)).map(([k, x]) => [k, round(x)])) : v);
// a value as text, numbers to 6 places, keys sorted
export const canon = (v) => JSON.stringify(round(v));

// one entry; idOf(kind, id) -> the mirror's id (null: the ids are the mirror's already)
export function summary(e, idOf = null, omit = null) {
  const out = {};
  for (const k of ENTRY_FIELDS) if (e[k] !== undefined && e[k] !== null && e[k] !== false && !omit?.includes(k)) out[k] = e[k];
  out.id = idOf && IDS.includes(e.kind) && typeof e.id === 'number' ? idOf(e.kind, e.id) : e.id;
  out.path = mapText(e.path, idOf);
  if (e.image != null) out.image = idOf ? idOf('image', e.image) : e.image;
  if (e.underImage != null) out.underImage = idOf ? idOf('image', e.underImage) : e.underImage;
  if (e.group) out.group = e.group.map((m) => mapText(m.path, idOf));
  if (e.mover) out.mover = idOf ? idOf(e.mover.kind, e.mover.id) : e.mover.id;
  if (e.app) { const a = {}; for (const k of APP_SEEN) if (e.app[k] !== undefined) a[k] = e.app[k]; out.app = a; }
  return out;
}

// a whole draw list: its entries in order, its plane masters' planes, the icons it needs, its notes
export function summarize(dl, idOf = null, { omit = null } = {}) {
  return { entries: dl.entries.map((e) => canon(summary(e, idOf, omit))), planes: [...dl.planes.keys()].sort((a, b) => a - b), need: [...dl.need].sort((a, b) => a - b), notes: dl.notes.map((n) => mapText(n, idOf)) };
}

// -> [what differs between two summaries] (empty: the same), at most max lines
export function listDiff(a, b, max = 6) {
  const out = [];
  if (a.entries.length !== b.entries.length) out.push(`entries: ${a.entries.length} vs ${b.entries.length}`);
  for (let i = 0; i < Math.max(a.entries.length, b.entries.length) && out.length < max; i++) {
    if (a.entries[i] === b.entries[i]) continue;
    const x = a.entries[i] ? JSON.parse(a.entries[i]) : {}, y = b.entries[i] ? JSON.parse(b.entries[i]) : {};
    const which = [...new Set([...Object.keys(x), ...Object.keys(y)])].filter((k) => canon(x[k]) !== canon(y[k]));
    out.push(`entry ${i} (${x.path ?? '-'} / ${y.path ?? '-'}): ${which.map((k) => `${k} ${String(canon(x[k])).slice(0, 80)} vs ${String(canon(y[k])).slice(0, 80)}`).join('; ')}`);
  }
  if (canon(a.planes) !== canon(b.planes)) out.push(`plane masters on planes ${a.planes} vs ${b.planes}`);
  if (canon(a.need) !== canon(b.need)) out.push(`icons needed ${String(a.need).slice(0, 80)} vs ${String(b.need).slice(0, 80)}`);
  if (canon(a.notes) !== canon(b.notes)) out.push(`notes ${canon(a.notes).slice(0, 160)} vs ${canon(b.notes).slice(0, 160)}`);
  return out;
}
