// Gliding, as the reference client does it: a thing that moves a tile or less is drawn sliding
// from where it was drawn to its new place, at its glide_size, from when the move arrives.
//
// o.glide = {dx, dy, t}: the offset (map pixels) from its new place back to where it was drawn
// when the move arrived (t, the game clock). Speed: glide_size pixels a server tick (the mirror's
// tick.world, ms); glide_size 0 is the engine's automatic glide, taken as a tile a tick
// [approximation]. Without LONG_GLIDE each axis moves at that speed; with it the speed is along
// the path (a diagonal takes sqrt(2) as long). A move of more than a tile, or to another z, jumps.
// A move that comes before the last glide ended starts from where that one is drawn and covers
// the rest in its own time (startGlide), at most two tiles behind on each axis, our mob a tile
// (more jumps): the camera, which is our mob's drawn place, never trails more than a tile, so the
// sight codes' one-tile ring past the view covers what it shows.
//
// Our walk led at its steady pace (web/walk.mjs, the browser's) replaces our mob's glide while it
// leads: up to a tile past its tile, so a late move doesn't stop it; when it ends, what is left
// becomes our mob's glide.
//
// The draw list is built now and then and drawn every frame until the next build: markBuilt
// records the view's centre and each mover's place at a build; staleShift and cameraShift add what
// moved since.
import { appearanceFlags } from './atoms.mjs';

const LONG_GLIDE = 1;
const myMob = (world) => (world.me != null ? world.get('mob', world.me) : null);

// [dx, dy] to add to where atom o is drawn at `now` (the game clock, ms), or null (in place)
export function glideOffset(world, o, now) {
  // (our walk drawn at its steady pace, the browser's: world.walk, web/walk.mjs: while it leads, it
  // alone says where our mob is drawn)
  if (world.walk?.active && o && o === myMob(world)) return world.walk.offset();
  return glideAlone(world, o, now);
}
function glideAlone(world, o, now) {
  const g = o?.glide;
  if (!g) return null;
  let left;
  if (g.dur > 0) left = 1 - (now - g.t) / g.dur;
  else {
    const a = world.app(o.app);
    const dist = appearanceFlags(a) & LONG_GLIDE ? Math.hypot(g.dx, g.dy) : Math.max(Math.abs(g.dx), Math.abs(g.dy));
    left = 1 - ((now - g.t) * glideSpeed(world, a)) / Math.max(dist, 1e-9);
  }
  return left > 0 ? [g.dx * Math.min(1, left), g.dy * Math.min(1, left)] : null;
}
// px a ms at glide_size (a tile a tick for 0)
const glideSpeed = (world, a) => (a?.glide_size > 0 ? a.glide_size : world.tileW) / (world.tick?.world || 100);

// a move seen by the mirror: atom o went from `from` to `to` ([x, y, z, stepX, stepY]) -> its glide
// from t, or null (a jump, or no move)
// The glide lasts what this step alone takes at glide_size (less when less is left to go); a move
// that comes before the last glide ended carries what was left of it in that same time (a little
// faster: no jump), up to two tiles
// behind (our mob: one, the camera's ring); more than that jumps. (tgstation's diagonals glide
// sqrt(2) longer (LONG_GLIDE) than its moves come: each move came with ~0.3 tile left, and the
// one-tile cap jumped it every step; now the walk settles ~0.4 tile behind at a steady speed.)
export function startGlide(world, o, from, to, t) {
  if (!from || !to || from[2] !== to[2] || Math.abs(from[0] - to[0]) > 1 || Math.abs(from[1] - to[1]) > 1) return null;
  const tw = world.tileW, th = world.tileH, rest = glideOffset(world, o, t);
  const clamp = (v, max) => Math.max(-max, Math.min(max, v));
  const sx = (from[0] - to[0]) * tw + from[3] - to[3], sy = (from[1] - to[1]) * th + from[4] - to[4];
  if (!sx && !sy) return o.glide || null;
  const a = world.app(o.app);
  const long = appearanceFlags(a) & LONG_GLIDE, len = (x, y) => (long ? Math.hypot(x, y) : Math.max(Math.abs(x), Math.abs(y)));
  const cap = o === myMob(world) ? 1 : 2;
  const dx = clamp(sx + (rest?.[0] || 0), cap * tw), dy = clamp(sy + (rest?.[1] || 0), cap * th);
  // (never slower than glide_size: less than the step left at its speed)
  return dx || dy ? { dx, dy, t, dur: Math.min(len(sx, sy), len(dx, dy)) / glideSpeed(world, a) } : null;
}

// the glide of a draw-list entry: its atom's (`mover`: parts, images and what its vis_contents
// show glide with it)
export const entryGlide = (world, e, now) => (e.mover ? glideOffset(world, e.mover, now) : null);

// our mob's glide
export const viewGlide = (world, now) => glideOffset(world, myMob(world), now);

// after a build: where the view's centre and each mover were
// (at: the tile the list was built around when not the eye: [x, y, z])
export function markBuilt(world, dl, at = null) {
  const c = at ? { x: at[0], y: at[1], z: at[2] } : world.viewAt?.() ?? null;
  dl._at = c && c.z != null ? [c.x, c.y, c.z] : null;
  for (const e of dl.entries || []) {
    const m = e.mover;
    if (m) e._at = [m.x, m.y, m.z, m.step?.[0] || 0, m.step?.[1] || 0];
  }
}

// a mover's move since the build (map pixels)
export function staleShift(world, e) {
  const a = e._at, m = e.mover;
  if (!a || !m || m.z !== a[2]) return [0, 0];
  return [(m.x - a[0]) * world.tileW + (m.step?.[0] || 0) - a[3], (m.y - a[1]) * world.tileH + (m.step?.[1] || 0) - a[4]];
}

// the camera (map pixels from the centre the list was built around): our mob's drawn place while
// the view is on it or a tile from it (the view's centre comes with the game server's map updates,
// which can come a tick after our mob's move), else the view's centre
export function cameraShift(world, dl, now) {
  const at = dl?._at, me = myMob(world), c = world.viewAt?.() ?? null;
  if (!at || !c) return [0, 0];
  const onMe = me && me.z === c.z && Math.abs(me.x - c.x) <= 1 && Math.abs(me.y - c.y) <= 1;
  const p = onMe ? me : c, g = onMe ? glideOffset(world, me, now) : null;
  if (p.z !== at[2]) return [0, 0];
  return [(p.x - at[0]) * world.tileW + (g?.[0] || 0), (p.y - at[1]) * world.tileH + (g?.[1] || 0)];
}
