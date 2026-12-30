// Icon sheet lookups on a parsed table, shared by the object and the browser (moved from
// core/render/icons.mjs, which imports them back): no image decoding here. An icon: {w, h,
// states, byName: Map name -> state}; a state: {name, dirs, frames, delay, loop, rewind, movement}.

// which of a state's dirs a DM dir shows: index in S, N, E, W, SE, SW, NE, NW. With 4 dirs a
// diagonal shows one of its two cardinals (the reference client keeps the one closest to the
// previous facing: `prev`, else east/west)
const DIR_INDEX = { 2: 0, 1: 1, 4: 2, 8: 3, 6: 4, 10: 5, 5: 6, 9: 7 };
export function dirIndex(dirs, dir, prev) {
  if (dirs < 4) return 0;
  const d = DIR_INDEX[dir] != null ? dir : 2;
  if (dirs >= 8 || !(d & (d - 1))) return DIR_INDEX[d] ?? 0;
  const ns = d & 3, ew = d & 12;
  return DIR_INDEX[prev === ns ? ns : ew];
}

// the state an icon_state shows: its own, else the default "" state (DM reference: "If a
// state is specified that does not exist in the icon file, the default null state will be
// displayed if it exists"), else null
export function iconState(icon, name) {
  return icon.byName.get(name || '') || icon.byName.get('') || null;
}

// An icon sheet's JSON table (docs/web/FORMATS.md, "Icon sheets") as the draw list reads an icon:
// {w, h, states, byName} (a name used twice: the still state, else the first)
const fromTable = new WeakMap();
export function iconFromTable(t) {
  if (!t || t.error) return t ? { error: true } : undefined;
  let ic = fromTable.get(t);
  if (ic) return ic;
  const states = (t.states || []).map((s) => ({ name: s.name, dirs: s.dirs || 1, frames: s.frames || 1, delay: s.delays, loop: s.loop || 0, rewind: !!s.rewind, movement: !!s.movement }));
  const byName = new Map();
  for (const s of states) { const was = byName.get(s.name); if (!was || (was.movement && !s.movement)) byName.set(s.name, s); }
  fromTable.set(t, ic = { w: t.w, h: t.h, states, byName });
  return ic;
}

// the mirror's icon provider (FORMATS.md, "The icon provider") from the loaded tables:
// table(resourceId) -> the parsed JSON table, {error: true}, or undefined (not loaded yet)
export const iconsFromTables = (table) => ({ get: (id) => iconFromTable(table(id)) });
