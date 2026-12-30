// One frame from worker.mjs (a rectangle of one tick), as the "world" seeker's draw list reads
// (vendor/seeker/core/view/README.md, "The read interface of World"). Cells and tiles: the
// recording counts from 1 at the bottom left, the draw list from 0 with y going up.
import { sightMap, tileUnseen, unseenWhy } from './sight.mjs';
import { appearanceFlags } from './vendor/seeker/core/view/atoms.mjs';
import { AF } from './vendor/seeker/core/view/drawlist.mjs';
import { startGlide } from './vendor/seeker/core/view/glide.mjs';
import { iconsFromTables } from './vendor/seeker/core/view/icons.mjs';

const NONE = 0xffff;
const DIR_SET = 0x200;
const OVERRIDE = 0x40000;
// ?filters=0 and ?maptext=0 leave those out of every appearance. The native viewer draws
// filters and not maptext, so the two pictures are compared with ?maptext=0
const pageParams = new URLSearchParams(globalThis.location?.search ?? '');
const withFilters = pageParams.get('filters') !== '0';
const withMaptext = pageParams.get('maptext') !== '0';

const isCardinal = (dir) => dir !== 0 && (dir & (dir - 1)) === 0;

// replay-view's appearance (the file's own field names) -> what the draw list reads. Optional
// fields are left off when they hold their default, as seeker's own world leaves them. An icon
// whose table is null (the viewer could not read it) goes out as no icon: seeker's renderer
// counts a sheet that failed to load as one still loading, so the page never says ready.
export function appearanceOf(a, tables) {
	const [flags, flagsHi] = a.flags;
	const out = {
		name: a.name ?? '',
		icon: a.icon == null || tables.get(a.icon) === null ? NONE : a.icon,
		icon_state: a.icon_state ?? '',
		maptext: withMaptext ? (a.maptext ?? '') : '',
		dir: a.dir,
		flags,
		layer: a.layer,
		plane: a.plane,
		overlays: a.overlays,
		underlays: a.underlays,
		// seeker's parser drops a pixel offset written with a plus, and BYOND reads it: Monkestation's
		// lobby buttons sit at "TOP:-46,CENTER:+173"
		screen_loc: (a.screen_loc ?? '').replace(/:\s*\+/g, ':'),
		invisibility: a.invisibility,
		alpha: a.color >>> 24,
		vis_flags: a.vis_flags,
	};
	if (flagsHi) out.flags_hi = flagsHi;
	if (flags & DIR_SET) out.dir_set = true;
	if (flags & OVERRIDE) out.override = true;
	if (a.pixel.some(Boolean)) out.offset = a.pixel;
	if (a.icon_w || a.icon_z) out.icon_wz = [a.icon_w, a.icon_z];
	// the file keeps [x, y, w, h]; seeker reads [w, h, x, y]
	if (out.maptext) out.maptext_box = [a.maptext_box[2], a.maptext_box[3], a.maptext_box[0], a.maptext_box[1]];
	if (a.transform) out.transform = a.transform;
	if (a.color_matrix) out.cm = a.color_matrix;
	if (a.color >>> 0 !== 0xffffffff) out.rgba = a.color >>> 0;
	if (a.blend_mode) out.blend_mode = a.blend_mode;
	if (a.glide_size) out.glide_size = a.glide_size;
	if (a.render_source) out.render_source = a.render_source;
	if (a.render_target) out.render_target = a.render_target;
	if (withFilters && a.filters.length) out.filters = a.filters.map((f) => filterOf(f, tables));
	return out;
}

const VALUE_FIELDS = ['u08', 'u0c', 'u10', 'u14', 'u18', 'u1c', 'u20'];
const bits = new DataView(new ArrayBuffer(4));

// A filter as seeker's filterArgs() reads it: fields named by their offset in BYOND's filter
// record, with floats as their bits. A matrix or transform the filter lacks stays off the
// record, since filterArgs copies whatever is there.
// A flick as the draw list plays it, or null. One that names only an icon plays its "" state, as
// seeker's own client does. One whose icon has no table is left out, for the same reason as
// appearanceOf's icons
function flickOf(flick, tables) {
	const named = flick && (flick.state || flick.icon != null);
	if (!named || (flick.icon != null && tables.get(flick.icon) === null)) return null;
	return { state: flick.state, t: flick.t, icon: flick.icon ?? undefined };
}

function filterOf(f, tables) {
	const out = { type: f.kind, w02: f.flags, u24: f.color >>> 0, b3c: f.blend_mode };
	f.values.forEach((v, i) => {
		bits.setFloat32(0, v, true);
		out[VALUE_FIELDS[i]] = bits.getUint32(0, true);
	});
	out.icon = f.icon == null || tables.get(f.icon) === null ? NONE : f.icon;
	if (f.render_source) out.render_source = f.render_source;
	if (f.color_matrix) out.color_matrix = f.color_matrix;
	if (f.transform) out.transform = f.transform;
	return out;
}

// (the draw list skips its "nothing changed" shortcut when this differs, and sight changes with
// the view without any other change: IncrementalView compares each tile's sight then)
let worlds = 0;

export class ReplayWorld {
	// frame: the worker's frame answer made whole (mirror.mjs), with `appearances` as a Map of
	// appearanceOf's output by id. tables: resource id -> the icon's .t2.json. tickMs: the
	// world's tick length, which glide speed is counted in. showRunechat: false leaves out the images
	// the frame marks as runechat. screenPlanes: false keeps none of a borrowed screen's plane
	// masters and relays, for a page that builds its own.
	constructor(frame, tables, [tileW, tileH], tickMs, showRunechat = true, screenPlanes = true) {
		const [maxx, maxy, maxz] = frame.map;
		this.maxx = maxx;
		this.maxy = maxy;
		this.maxz = maxz;
		this.tileW = tileW;
		this.tileH = tileH;
		this.tick = { world: tickMs };
		this.sightRev = ++worlds;
		const [x0, y0, x1, y1] = frame.rect;
		// a followed player's view; without one, screen objects (plane masters, relays) lay out over
		// the drawn rect: screen tile 1,1 is its bottom-left
		const view = frame.view;
		this.view = view ? { w: view.size[0], h: view.size[1] } : { w: x1 - x0 + 1, h: y1 - y0 + 1 };
		this.grid = { mapW: maxx, mapH: maxy };
		this.icons = iconsFromTables((id) => tables.get(id));
		// with no player followed, nothing is hidden from anyone
		this.sight = view?.sight ?? 0;
		this.seeInvisible = view?.see_invisible ?? 0;
		this.me = view?.mob ?? null;
		this.eyePerspective = view?.perspective === 1;
		this.eyeIsMob = view ? view.eye[0] === 3 && view.eye[1] === view.mob : false;
		const [vx, vy, vz] = view?.virtual_eye_tile ?? [];
		this.viewTile = view?.virtual_eye_tile ? { x: vx, y: vy, z: vz } : null;
		this.screenSet = [];
		this.images = new Map();
		this.turfVis = new Map();
		this.areas = new Map();
		this.areaApps = new Map();
		// animate() chains as the message the server sent for them, which is what
		// seeker's anim.mjs plays
		this.anims = new Map(
			Object.entries(frame.anims ?? {}).map(([key, rec]) => {
				const [kind, id] = key.split(':');
				return [key, { kind, id: Number(id), ...rec }];
			}),
		);

		this.appearances = frame.appearances;
		// cell -> appearance: the rect's own, and the cells its vis_contents show from elsewhere
		this.cells = new Map(frame.turfs);
		this.objs = new Map();
		this.mobs = new Map();
		this.byTile = new Map();
		// a vis_contents holder's list, the way seeker's mirror.mjs decodes one
		// cell -> its flick, which the draw list puts on the turf it looks at
		this.turfFlicks = new Map();
		for (const [cell, flick] of frame.turf_flicks ?? []) {
			const f = flickOf(flick, tables);
			if (f) this.turfFlicks.set(cell, f);
		}
		for (const [cell, members] of frame.turf_vis ?? []) {
			const [x, y, z] = this.tileOf(cell);
			this.turfVis.set(`${x},${y},${z}`, { app: this.cells.get(cell), vis: this.visOf(members) });
		}
		for (const atom of frame.atoms) {
			const o = {
				kind: atom.kind,
				id: atom.slot,
				app: atom.appearance,
				dir: atom.dir,
				// the file always has the atom's own dir, never "not sent yet"
				dirSet: true,
				cardinal: isCardinal(atom.dir) ? atom.dir : undefined,
				pixel: atom.pixel,
				step: atom.step,
				// bound_x, bound_y, bound_width, bound_height for SIDE_MAP's sort; null in a file from
				// before v4
				bounds: atom.bounds,
				// when its icon or icon_state last changed, which a state that plays a set number of
				// times counts from; null in a file too old to say
				appT: atom.app_t ?? undefined,
				x: NONE,
				y: NONE,
				z: NONE,
			};
			if (atom.vis) o.vis = this.visOf(atom.vis);
			const flick = flickOf(atom.flick, tables);
			if (flick) o.flick = flick;
			(atom.kind === 'mob' ? this.mobs : this.objs).set(o.id, o);
			const [locTag, locData] = atom.loc;
			// loc tag 1 is a turf; anything else is inside a container or nowhere
			if (locTag !== 1) continue;
			[o.x, o.y, o.z] = this.tileOf(locData);
			const key = `${o.x},${o.y},${o.z}`;
			if (!this.byTile.has(key)) this.byTile.set(key, []);
			this.byTile.get(key).push(o);
		}

		const screen = (frame.screen ?? []).flatMap(([tag, id]) => (tag === 2 ? [this.get('obj', id)] : tag === 3 ? [this.get('mob', id)] : []));
		const shown = screen.filter((o) => o).map((o) => ({ o, a: this.app(o.app) }));
		// the free camera borrows a player's plane masters and relays, and the screen objects below
		// plane 0 (parallax), not their HUD: tgstation's family puts the HUD, fullscreen overlays and
		// splash screens above it
		const targets = new Set(shown.filter(({ a }) => appearanceFlags(a) & AF.PLANE_MASTER && a.render_target).map(({ a }) => a.render_target));
		const planes = ({ a }) => appearanceFlags(a) & AF.PLANE_MASTER || targets.has(a.render_source);
		// (a relay whose plane master the player has hidden, a lower deck's, names nothing among them)
		const kept = view ? shown : shown.filter((s) => (planes(s) ? screenPlanes : s.a.plane < 0 && (screenPlanes || !s.a.render_source)));
		this.screenSet = kept.map(({ o }) => `${o.kind}:${o.id}`);
		for (const image of frame.images ?? []) {
			const [tag, id] = image.loc;
			const kind = { 1: 'turf', 2: 'obj', 3: 'mob' }[tag];
			// (an image on an area draws nowhere here: areas are not recorded)
			if (!kind) continue;
			if (image.runechat && !showRunechat) {
				// (its fade would otherwise keep the page rebuilding every frame for nothing)
				this.anims.delete(`image:${image.id}`);
				continue;
			}
			const i = { kind: 'image', id: image.id, loc: { kind, id }, app: image.appearance, vis: this.visOf(image.vis) };
			const flick = flickOf(image.flick, tables);
			if (flick) i.flick = flick;
			this.images.set(image.id, i);
		}
		// kind -> atom id -> its images, in `images` order, for the draw list. Built here rather than
		// per list: the incremental list builds every tile on its own
		this.imagesOn = new Map();
		for (const i of this.images.values()) {
			let byId = this.imagesOn.get(i.loc.kind);
			if (!byId) this.imagesOn.set(i.loc.kind, (byId = new Map()));
			const list = byId.get(i.loc.id);
			if (list) list.push(i);
			else byId.set(i.loc.id, [i]);
		}
	}

	canSee(o) {
		return !unseenWhy(this, o);
	}

	tileUnseen(x, y, z, kind) {
		return tileUnseen(this, x, y, z, kind);
	}

	infraSeen() {
		return false;
	}

	// the followed mob's line of sight, for a test or the console
	sightMap() {
		return sightMap(this);
	}

	tileOf(cell) {
		const layer = this.maxx * this.maxy;
		return [cell % this.maxx, Math.floor(cell / this.maxx) % this.maxy, Math.floor(cell / layer)];
	}

	// [tag, id] pairs: 1 a turf by cell, 2 an obj, 3 a mob
	visOf(members) {
		return members.flatMap(([tag, id]) => {
			if (tag === 2) return [{ kind: 'obj', id }];
			if (tag === 3) return [{ kind: 'mob', id }];
			if (tag !== 1) return [];
			const [x, y, z] = this.tileOf(id);
			return [{ kind: 'turf', id, x, y, z }];
		});
	}

	app(id) {
		return this.appearances.get(id) ?? null;
	}

	get(kind, id) {
		return (kind === 'mob' ? this.mobs : this.objs).get(id) ?? null;
	}

	turfAt(x, y, z) {
		const id = this.cells.get(x + this.maxx * (y + this.maxy * z));
		return id === undefined || id === NONE ? null : { app: id, ...this.app(id) };
	}

	inGrid() {
		return true;
	}

	onMap(o) {
		return o.x !== NONE;
	}

	facing(o) {
		return o.dir;
	}

	drawOffset(o) {
		const [x, y, w, z] = o.pixel;
		return [x + w + o.step[0], y + z + o.step[1]];
	}
}

// Each obj and mob the last world also drew starts gliding from where it was drawn there, at
// `t` (unix ms, the tick's time). A glide still running carries on, so it has to be copied over:
// every frame makes new objects.
// debt: a slot freed and taken by a new atom in one tick looks like one atom moving, so a new
// atom a tile from the old one's place glides in for one step. The file cannot tell them apart.
export function carryGlides(last, world, t) {
	const place = (o) => [o.x, o.y, o.z, o.step[0], o.step[1]];
	for (const o of [...world.objs.values(), ...world.mobs.values()]) {
		const before = last.get(o.kind, o.id);
		if (!before || before.x === NONE || o.x === NONE) continue;
		o.glide = before.glide;
		o.glide = startGlide(world, o, place(before), place(o), t);
	}
}

const tileKey = (x, y, z) => `${x},${y},${z}`;
const LOC_KINDS = { 1: 'turf', 2: 'obj', 3: 'mob' };

// An atom's id, and the tile it stands on in `world`.
function touchThing(into, world, kind, id) {
	if (kind === 'turf') {
		into.tiles.add(tileKey(...world.tileOf(id)));
		return;
	}
	into.atoms.add(id);
	const o = world.get(kind, id);
	if (o && o.x !== NONE) into.tiles.add(tileKey(o.x, o.y, o.z));
}

// What the tick `next` changed against the tick `last`, in the shape IncrementalView.touch() takes:
// the appearance and atom ids and the tiles whose pieces of the draw list have to be built again.
// Both are { frame, world } as show() holds them. The mirror keeps a body as the same object until
// a new one comes, so `!==` says "changed" however many answers came in between (a seek takes in
// several and shows the last). The answers do not say what went away, so this compares the lists.
export function changes(last, next) {
	const into = { apps: new Set(), atoms: new Set(), tiles: new Set() };
	const [was, now] = [last.world, next.world];

	const held = new Map(last.frame.atom_keys.map((key, i) => [key, last.frame.atoms[i]]));
	next.frame.atom_keys.forEach((key, i) => {
		const before = held.get(key);
		held.delete(key);
		const atom = next.frame.atoms[i];
		if (before === atom) return;
		if (before) touchThing(into, was, before.kind, before.slot);
		touchThing(into, now, atom.kind, atom.slot);
	});
	for (const gone of held.values()) touchThing(into, was, gone.kind, gone.slot);

	const images = new Map(last.frame.images.map((image) => [image.id, image]));
	for (const image of next.frame.images) {
		const before = images.get(image.id);
		images.delete(image.id);
		if (before === image) continue;
		if (before) touchThing(into, was, LOC_KINDS[before.loc[0]], before.loc[1]);
		touchThing(into, now, LOC_KINDS[image.loc[0]], image.loc[1]);
	}
	for (const gone of images.values()) touchThing(into, was, LOC_KINDS[gone.loc[0]], gone.loc[1]);

	for (const [id, app] of now.appearances) if (was.appearances.get(id) !== app) into.apps.add(id);

	for (const [cell, app] of now.cells) if (was.cells.get(cell) !== app) touchThing(into, now, 'turf', cell);
	for (const cell of was.cells.keys()) if (!now.cells.has(cell)) touchThing(into, now, 'turf', cell);
	for (const key of new Set([...was.turfVis.keys(), ...now.turfVis.keys()])) {
		if (JSON.stringify(was.turfVis.get(key)) !== JSON.stringify(now.turfVis.get(key))) into.tiles.add(key);
	}

	// (an animate() chain comes whole every answer: only one that differs touches its target)
	for (const key of new Set([...was.anims.keys(), ...now.anims.keys()])) {
		const [before, after] = [was.anims.get(key), now.anims.get(key)];
		if (JSON.stringify(before) === JSON.stringify(after)) continue;
		for (const [world, anim] of [[was, before], [now, after]]) {
			if (!anim) continue;
			if (anim.kind !== 'image') touchThing(into, world, anim.kind, anim.id);
			else {
				const image = world.images.get(anim.id);
				if (image) touchThing(into, world, image.loc.kind, image.loc.id);
			}
		}
	}

	// (the plane masters the viewer adds itself are in no answer, and their ids follow what the
	// world holds)
	for (const key of new Set([...was.screenSet, ...now.screenSet])) {
		const [kind, id] = key.split(':');
		if (was.get(kind, +id)?.app !== now.get(kind, +id)?.app) into.atoms.add(+id);
	}
	return into;
}
