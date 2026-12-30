// The plane master machinery tgstation and its forks share (code/_onclick/hud/rendering/): one
// plane master per row of a codebase's table, and the render relays that copy it onto other planes.
// A real client gets these in client.screen; a tick with nobody online has none, so a cube in
// cubes/ hands its table to addPlanecube and seeker's draw list combines the planes the way
// DreamSeeker would.
import { AF } from './vendor/seeker/core/view/drawlist.mjs';

const NONE = 0xffff;
const NO_CLIENT_COLOR = 16;
export const BLEND = { DEFAULT: 0, OVERLAY: 1, ADD: 2, MULTIPLY: 4 };
export const FILTER = { ALPHA: 7, COLOR: 9 };
export const MASK_INVERSE = 1;

// a filter's float fields hold the float's bits, the way the recording has them
// (vendor/seeker/core/view/filterargs.mjs)
const bits = new DataView(new ArrayBuffer(4));
export function f32bits(x) {
	bits.setFloat32(0, x, true);
	return bits.getUint32(0, true);
}

// a screen object's appearance, in the shape replay_world.mjs gives the draw list
function screenAppearance({ flags, color, filters, ...rest }) {
	const out = { icon: NONE, icon_state: '', maptext: '', dir: 2, flags: (flags << 21) >>> 0, layer: 0, overlays: [], underlays: [], invisibility: 0, alpha: 255, vis_flags: 0, ...rest };
	if (color) out.cm = color;
	if (filters) out.filters = filters;
	return out;
}

// set_light_cutoff's pair: subtract c, then add it back. Each filter clamps to 0..1, so every
// channel ends up at least c and brighter light is left alone (night vision, in game).
function lightCutoff(cutoff) {
	const c = cutoff / 100;
	return [-c, c].map((k) => ({ type: FILTER.COLOR, color_matrix: [1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, k, k, k, 0], w02: 0 }));
}

// a multi-z deck's planes shrink by this per level below the player (build_planes_offset)
const MULTIZ_SCALE = 0.965;

// One row of `planes` per plane master: name, plane, and optionally relays (its
// render_relay_planes, `defaultRelays` when it doesn't say), extra (add_relay_to calls, as
// {plane, layer, color, blend}), target (its own render_target, ending " #0"), blend,
// blendOverride, color, filters, fixed (BLOCKS_PLANE_OFFSETTING: one copy, never offset), flat
// (multiz_scaled FALSE), mirror (parallax: copied onto every lower level's copy of its plane).
// lowest and range: LOWEST_EVER_PLANE and PLANE_RANGE. master and transparent: the master and
// transparent plates' planes, which stack the levels. lightingPlate gets the cutoff pair, as the
// player's lighting_cutoff (0..100).
export function addPlanecube(world, { planes, lowest, range, defaultRelays, master, transparent, lightingPlate, cutoff }) {
	// A level k decks below the top of its stack draws on planes `range * k` below their true ones
	// (GET_NEW_PLANE). The level shown becomes level 0 here and the decks open space shows below it
	// (through vis_contents) 1, 2 and so on, each with its own copy of the planes, as a player
	// standing on the level shown has them. FLOAT_PLANE and the planes relative to it (below -10000)
	// are never offset. A copy of each appearance: they are shared with other worlds, which may have
	// a recorded screen instead
	const offsetOf = (plane) => (plane < lowest && plane > -10000 ? Math.ceil((lowest - plane) / range) : 0);
	const shown = Math.min(...[...world.cells.values()].map((app) => offsetOf(world.app(app)?.plane ?? 0)));
	let depth = 0;
	for (const [id, a] of world.appearances) {
		const k = offsetOf(a.plane);
		if (!k) continue;
		// (something above the level shown has no planes of its own here: it joins the level shown)
		const plane = k >= shown ? a.plane + range * shown : lowest + (((a.plane - lowest) % range) + range) % range;
		depth = Math.max(depth, offsetOf(plane));
		world.appearances.set(id, { ...a, plane });
	}
	const fixed = new Set(planes.filter((p) => p.fixed).map((p) => p.plane));
	const below = (plane, d) => (fixed.has(plane) ? plane : plane - range * d);
	const retarget = (name, d) => name?.replace(/ #0$/, ` #${d}`);

	let nextApp = [...world.appearances.keys()].reduce((m, k) => Math.max(m, k), 0) + 1;
	let nextObj = [...world.objs.keys()].reduce((m, k) => Math.max(m, k), 0) + 1;
	const add = (appearance) => {
		const app = nextApp++;
		world.appearances.set(app, screenAppearance(appearance));
		const o = { kind: 'obj', id: nextObj++, app, dir: 2, dirSet: true, cardinal: 2, pixel: [0, 0, 0, 0], step: [0, 0], x: NONE, y: NONE, z: NONE };
		world.objs.set(o.id, o);
		world.screenSet.push(`obj:${o.id}`);
	};

	for (let d = 0; d <= depth; d++) {
		for (const p of planes) {
			if (d && p.fixed) continue;
			const plane = below(p.plane, d);
			let relays = [...(p.relays ?? defaultRelays).map((r) => ({ plane: r })), ...(p.extra ?? [])].map((r) => ({ ...r, plane: below(r.plane, d) }));
			// a lower level's finished picture goes onto the transparent plate of the level above it
			// instead of the screen (the master plate's offset_change)
			if (d && p.plane === master) relays = [{ plane: below(transparent, d - 1) }];
			if (!d && p.mirror) relays.push(...Array.from({ length: depth }, (_, i) => ({ plane: below(p.plane, i + 1), blend: BLEND.OVERLAY })));
			const name = `${p.name} #${d}`;
			const target = retarget(p.target, d) ?? (relays.length ? `*${name}: AUTOGENERATED RENDER TGT #${d}` : undefined);
			const blend = p.blend ?? BLEND.OVERLAY;
			const filters = [...(p.filters ?? []), ...(p.plane === lightingPlate && cutoff ? lightCutoff(cutoff) : [])]
				.map((f) => (f.render_source ? { ...f, render_source: retarget(f.render_source, d) } : f));
			const scale = MULTIZ_SCALE ** d;
			add({
				name, plane, flags: AF.PLANE_MASTER, screen_loc: 'CENTER', color: p.color, filters: filters.length ? filters : undefined,
				// (generate_render_relays: the blend moves to the relays, except multiply)
				blend_mode: blend === BLEND.MULTIPLY ? BLEND.MULTIPLY : BLEND.DEFAULT,
				...(target ? { render_target: target } : {}),
				...(d && !p.flat ? { transform: [scale, 0, 0, 0, scale, 0] } : {}),
			});
			for (const r of relays) {
				add({
					name: target, plane: r.plane, flags: AF.PASS_MOUSE | NO_CLIENT_COLOR | AF.KEEP_TOGETHER, screen_loc: '1,1', color: r.color,
					// (a lower plane's relays under a higher one's on the same plate)
					layer: r.layer ?? plane + Math.abs(lowest * 30),
					blend_mode: r.blend ?? p.blendOverride ?? blend, render_source: target,
				});
			}
		}
	}
}
