// What a followed player's mob sees, cut down from seeker-mcp's core/world/world.mjs (sightMap,
// tileUnseen, unseenWhy; WTFPL, vendor/seeker/LICENSE). Nothing here reads luminosity or
// areas, so every tile counts as lit, which is seeker's own default for an area it does not know:
// only opacity, the sight bits and see_invisible hide anything, and infravision never has a dark
// tile to show. Things off the map (HUD, carried, shown through vis_contents) are never hidden.
//
// The world needs: me (the mob's slot), viewTile ({x, y, z}, where the view is centered),
// eyePerspective, eyeIsMob, view {w, h}, sight, seeInvisible, turfAt, byTile, app, get, onMap.

export const SIGHT = { BLIND: 0x1, SEE_INVISIBLE_ALL: 0x2, SEE_MOBS: 0x4, SEE_OBJS: 0x8, SEE_TURFS: 0x10, SEE_SELF: 0x20, SEE_THRU: 0x200 };
const OPAQUE = 0x1;
const DIRS4 = [[0, 1], [0, -1], [1, 0], [-1, 0]];
const DIRS8 = [...DIRS4, [1, 1], [1, -1], [-1, 1], [-1, -1]];
const key = (x, y, z) => `${x},${y},${z}`;

// {x0, y0, z, w, h, cx, cy (the viewer), vx, vy (the view's center), hw, hh, bits (1 seen, 2 in
// line of sight), all, blind, away}, or null with no view. Built once per world.
export function sightMap(world) {
	if (world.sightCache !== undefined) return world.sightCache;
	world.sightCache = null;
	const me = world.me != null ? world.get('mob', world.me) : null;
	const at = world.viewTile;
	if (!at) return null;
	// MOB_PERSPECTIVE sees from the mob; a mob inside something sees from the view's center while
	// client.eye is still the mob, and sees nothing while the eye is elsewhere
	const eye = world.eyePerspective ? at : me && world.onMap(me) ? { x: me.x, y: me.y, z: me.z } : world.eyeIsMob ? at : null;
	const hw = world.view.w >> 1, hh = world.view.h >> 1, M = 1;
	const x0 = Math.max(0, at.x - hw - M), y0 = Math.max(0, at.y - hh - M);
	const x1 = Math.min(world.maxx - 1, at.x + hw + M), y1 = Math.min(world.maxy - 1, at.y + hh + M);
	const w = x1 - x0 + 1, h = y1 - y0 + 1, n = w * h, z = at.z;
	// (a viewer more than 2 tiles outside the view sees nothing)
	const inside = eye && eye.z === z && Math.abs(eye.x - at.x) <= hw + 2 && Math.abs(eye.y - at.y) <= hh + 2 && eye.x >= x0 && eye.x <= x1 && eye.y >= y0 && eye.y <= y1;
	const cx = inside ? eye.x - x0 : -1, cy = inside ? eye.y - y0 : -1, ci = cx + cy * w;
	const bits = new Uint8Array(n);
	const map = { x0, y0, z, w, h, cx, cy, vx: at.x - x0, vy: at.y - y0, bits, hw, hh, sight: world.sight };
	const ALL = SIGHT.SEE_MOBS | SIGHT.SEE_OBJS | SIGHT.SEE_TURFS;
	if ((world.sight & ALL) === ALL) { bits.fill(3); map.all = true; }
	else if (world.sight & SIGHT.BLIND) map.blind = true;
	else if (!inside) map.away = true;
	else {
		const thru = new Uint8Array(n);
		for (let j = 0; j < h; j++) for (let i = 0; i < w; i++) {
			const x = x0 + i, y = y0 + j;
			let opaque = !!(world.turfAt(x, y, z)?.flags & OPAQUE);
			for (const o of world.byTile.get(key(x, y, z)) || []) if (world.app(o.app)?.flags & OPAQUE) opaque = true;
			thru[i + j * w] = !opaque || world.sight & SIGHT.SEE_THRU ? 1 : 0;
		}
		thru[ci] = 1;                    // (our own tile doesn't hide the world from us)
		// two floods, ring by ring: a tile is in sight when both reach it
		const r1 = new Uint8Array(n), r2 = new Uint8Array(n);
		r1[ci] = r2[ci] = 1;
		const cheb = (i, j) => Math.max(Math.abs(i - cx), Math.abs(j - cy));
		const manh = (i, j) => Math.abs(i - cx) + Math.abs(j - cy);
		const flood = (reach, dist, nbrs, only) => {
			const byRing = [];
			for (let j = 0; j < h; j++) for (let i = 0; i < w; i++) { const d = dist(i, j); (byRing[d] ||= []).push(i + j * w); }
			for (let d = 1; d < byRing.length; d++) for (const k of byRing[d] || []) {
				if (only && !only[k]) continue;
				const i = k % w, j = (k - i) / w;
				for (const [dx, dy] of nbrs) {
					const a = i + dx, b = j + dy;
					if (a < 0 || b < 0 || a >= w || b >= h) continue;
					const q = a + b * w;
					if (reach[q] && thru[q] && dist(a, b) === d - 1) { reach[k] = 1; break; }
				}
			}
		};
		flood(r1, cheb, DIRS8);
		flood(r2, manh, DIRS4, r1);
		for (let k = 0; k < n; k++) bits[k] = r1[k] && r2[k] ? 3 : 0;
		// corners: an opaque tile between two seen ones shows
		const seenAt = (a, b) => a >= 0 && b >= 0 && a < w && b < h && bits[a + b * w] & 1;
		const fill = [];
		for (let k = 0; k < n; k++) {
			if (thru[k] || bits[k] & 1) continue;
			const i = k % w, j = (k - i) / w;
			if ((seenAt(i - 1, j) && seenAt(i + 1, j)) || (seenAt(i, j - 1) && seenAt(i, j + 1))) { fill.push(k); continue; }
			for (const [dx, dy] of [[1, 1], [1, -1], [-1, 1], [-1, -1]]) if (seenAt(i + dx, j) && seenAt(i, j + dy) && seenAt(i + dx, j + dy)) { fill.push(k); break; }
		}
		for (const k of fill) bits[k] |= 1;
	}
	world.sightCache = map;
	return map;
}

// whether the mob sees 0-based tile x, y, z: null when it does or the tile is out of view, else
// why not. kind: 'mob', 'obj' or 'turf' (SEE_MOBS, SEE_OBJS, SEE_TURFS show that kind anywhere)
export function tileUnseen(world, x, y, z, kind = 'turf') {
	const m = sightMap(world);
	if (!m || z !== m.z) return null;
	const i = x - m.x0, j = y - m.y0;
	if (Math.abs(i - m.vx) > m.hw || Math.abs(j - m.vy) > m.hh || i < 0 || j < 0 || i >= m.w || j >= m.h) return null;
	if (m.bits[i + j * m.w] & 1) return null;
	const flag = { mob: SIGHT.SEE_MOBS, obj: SIGHT.SEE_OBJS, turf: SIGHT.SEE_TURFS }[kind];
	if (m.sight & flag) return null;
	if (m.blind) return 'blind';
	if (m.away) return 'out of sight: client.eye is away from the mob, under MOB_PERSPECTIVE';
	return 'out of sight: something opaque is in the way';
}

// why the mob does not see an obj or mob, or null
export function unseenWhy(world, o) {
	if (!o || (o.kind !== 'obj' && o.kind !== 'mob')) return null;
	const self = o.kind === 'mob' && o.id === world.me;
	if (self && world.sight & SIGHT.SEE_SELF) return null;
	const inv = world.app(o.app)?.invisibility ?? 0;
	if (!self) {
		if (inv >= 101) return `invisibility ${inv}: never drawn`;
		if (inv > world.seeInvisible && !(world.sight & SIGHT.SEE_INVISIBLE_ALL)) return `invisibility ${inv} > see_invisible ${world.seeInvisible}`;
	}
	if (!world.onMap(o)) return null;
	return tileUnseen(world, o.x, o.y, o.z, o.kind);
}
