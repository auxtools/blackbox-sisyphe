// tgstation's plane masters and relays, as its main HUD builds them for a player standing on the
// level drawn (offset 0), copied from code/_onclick/hud/rendering/ in tgstation at 2fcccb1e599.
// OculisStation's rendering code is the same. Picks for the player settings a recording doesn't
// hold: no field of vision, ambient occlusion on, emissive bloom 2 and light cutoff 0 (each
// preference's and the mob's default), and no parallax, so space draws its own sprites.
import { addPlanecube, BLEND, f32bits, FILTER, MASK_INVERSE } from '../planecube.mjs';

const LOWEST_EVER_PLANE = -50, PLANE_RANGE = 107;
// a plane below this belongs to a lower deck
export const lowestPlane = LOWEST_EVER_PLANE;
const RENDER_PLANE_TRANSPARENT = -11, RENDER_PLANE_GAME_WORLD = -1, RENDER_PLANE_TURF_LIGHTING = 12, RENDER_PLANE_EMISSIVE = 14;
const RENDER_PLANE_EMISSIVE_BLOOM_MASK = 15, RENDER_PLANE_EMISSIVE_BLOOM = 16, RENDER_PLANE_SPECULAR_MASK = 17;
const RENDER_PLANE_UNLIT_GAME = 20, RENDER_PLANE_O_LIGHTING = 21, RENDER_PLANE_LIGHTING = 22, RENDER_PLANE_LIGHT_MASK = 23;
const RENDER_PLANE_SPECULAR = 24, RENDER_PLANE_GAME = 50, RENDER_PLANE_NON_GAME = 55, RENDER_PLANE_MASTER = 57;
// every render target gets its level's offset appended (OFFSET_RENDER_TARGET)
const EMISSIVE_RENDER_TARGET = '*RENDER_PLANE_EMISSIVE #0';
const EMISSIVE_BLOOM_MASK_RENDER_TARGET = '*RENDER_PLANE_EMISSIVE_BLOOM_MASK #0';
const SPECULAR_MASK_RENDER_TARGET = '*RENDER_PLANE_SPECULAR_MASK #0';
// __DEFINES/lighting.dm
const EM_BLOCK_COLOR = [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0];
const EM_MASK_MATRIX = [0, 0, 0, 1 / 3, 0, 0, 0, 1 / 3, 0, 0, 0, 1 / 3, 0, 0, 0, 0, 1, 1, 1, 0];
const SPECULAR_EMISSIVE_CUTOFF = 0.3, SPECULAR_EMISSIVE_OVERLAY_CONTRAST = 1.4, OVERLAY_LIGHTING_WEIGHT = 0.4;
const em_block_relay = (layer) => ({ plane: RENDER_PLANE_EMISSIVE, layer, color: EM_BLOCK_COLOR });
const alpha_mask = (render_source, flags = 0) => ({ type: FILTER.ALPHA, render_source, w02: flags });
// filter types and record fields: vendor/seeker/core/view/filterargs.mjs; colors are 0xAABBGGRR
const FILTER_DROP_SHADOW = 3, FILTER_OUTLINE = 2, FILTER_BLOOM = 14, OUTLINE_SQUARE = 2;
const DEFAULT_EMISSIVE_BLOOM_SIZE = 2;

// One row per plane master type the group builds and shows by default; see addPlanecube for the
// fields. Left out, because they start hidden or only show for some players: field of vision
// blocker and the two FOV plates, displacement, seethrough, default, both weather planes and
// their plates, weather mask, weather glow, pipecrawl, camera static and escape menu.
// Checked field by field against a lobby client's recorded screen. fixed and flat from
// offsetting_flags and multiz_scaled (every rendering_plate is flat), read at 9842b007244.
const PLANES = [
	{ name: 'Click Catcher', plane: -40, flat: true },
	{ name: 'Parallax whitifier', plane: -21, relays: [RENDER_PLANE_UNLIT_GAME, RENDER_PLANE_LIGHT_MASK], extra: [{ plane: RENDER_PLANE_EMISSIVE, layer: 3 }] },
	{ name: 'Parallax', plane: -20, blend: BLEND.MULTIPLY, flat: true, mirror: true },
	// (holds the picture of the level below)
	{ name: 'Transparent plate', plane: RENDER_PLANE_TRANSPARENT, color: [0.9, 0, 0, 0, 0, 0.9, 0, 0, 0, 0, 0.9, 0, 0, 0, 0, 1, 0, 0, 0, 0], flat: true },
	{ name: 'Transparent Floor', plane: -10, relays: [RENDER_PLANE_LIGHT_MASK] },
	{ name: 'Floor', plane: -6, relays: [RENDER_PLANE_UNLIT_GAME, RENDER_PLANE_LIGHT_MASK], extra: [em_block_relay(2)] },
	{ name: 'Wall', plane: -5, relays: [RENDER_PLANE_GAME_WORLD, RENDER_PLANE_LIGHT_MASK], extra: [em_block_relay(4)] },
	{ name: 'Game', plane: -4, relays: [RENDER_PLANE_GAME_WORLD] },
	{ name: 'Upper Game', plane: -3, relays: [RENDER_PLANE_GAME_WORLD] },
	// (ambient occlusion)
	{ name: 'Game world plate', plane: RENDER_PLANE_GAME_WORLD, flat: true,
		filters: [{ type: FILTER_DROP_SHADOW, u10: f32bits(0), u14: f32bits(-2), u08: f32bits(4), u0c: f32bits(0), u24: 0xaa0f0804 }] },
	{ name: 'Area', plane: 3 },
	{ name: 'Massive object', plane: 4 },
	{ name: 'Ghost', plane: 5, relays: [RENDER_PLANE_NON_GAME] },
	{ name: 'Point', plane: 6 },
	{ name: 'Turf Lighting', plane: 10, relays: [RENDER_PLANE_TURF_LIGHTING], blendOverride: BLEND.ADD },
	{ name: 'Overlight light visual', plane: 11, relays: [RENDER_PLANE_O_LIGHTING], blend: BLEND.ADD },
	// (flashlights get the cutoff here but not overlay light's contrast, so they reflect better)
	{ name: 'Turf lighting post-processing plate', plane: RENDER_PLANE_TURF_LIGHTING, relays: [RENDER_PLANE_LIGHTING], blend: BLEND.ADD, flat: true,
		extra: [{ plane: RENDER_PLANE_SPECULAR, color: [1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, -SPECULAR_EMISSIVE_CUTOFF, -SPECULAR_EMISSIVE_CUTOFF, -SPECULAR_EMISSIVE_CUTOFF, 0] }] },
	// one relay per channel: red and green glow, red also blooms, blue is shine
	{ name: 'Emissive', plane: 13, relays: [], extra: [
		{ plane: RENDER_PLANE_EMISSIVE, color: [1, 1, 1, 0, 1, 1, 1, 0, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0] },
		{ plane: RENDER_PLANE_EMISSIVE_BLOOM, color: [255, 255, 255, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0] },
		{ plane: RENDER_PLANE_EMISSIVE_BLOOM_MASK, color: [1, 1, 1, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0] },
		{ plane: RENDER_PLANE_SPECULAR_MASK, color: [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 1, 1, 0] },
	] },
	{ name: 'Emissive Plate', plane: RENDER_PLANE_EMISSIVE, target: EMISSIVE_RENDER_TARGET, relays: [], flat: true,
		filters: [{ type: FILTER.COLOR, color_matrix: EM_MASK_MATRIX, w02: 0 }] },
	{ name: 'Emissive bloom mask plate', plane: RENDER_PLANE_EMISSIVE_BLOOM_MASK, target: EMISSIVE_BLOOM_MASK_RENDER_TARGET, relays: [], flat: true },
	{ name: 'Emissive bloom plate', plane: RENDER_PLANE_EMISSIVE_BLOOM, relays: [RENDER_PLANE_O_LIGHTING], blend: BLEND.ADD, flat: true,
		filters: [
			alpha_mask(EMISSIVE_BLOOM_MASK_RENDER_TARGET),
			// threshold black, offset ceil(size / 2)
			{ type: FILTER_BLOOM, u24: 0xff000000, u08: f32bits(DEFAULT_EMISSIVE_BLOOM_SIZE), u0c: f32bits(Math.ceil(DEFAULT_EMISSIVE_BLOOM_SIZE / 2)) },
		] },
	{ name: 'Specular mask plate', plane: RENDER_PLANE_SPECULAR_MASK, target: SPECULAR_MASK_RENDER_TARGET, relays: [], flat: true },
	{ name: 'Unlit Game rendering plate', plane: RENDER_PLANE_UNLIT_GAME, relays: [RENDER_PLANE_GAME], flat: true,
		extra: [{ plane: RENDER_PLANE_EMISSIVE_BLOOM, blend: BLEND.MULTIPLY }] },
	{ name: 'Overlight plate', plane: RENDER_PLANE_O_LIGHTING, relays: [RENDER_PLANE_LIGHTING], blend: BLEND.ADD, flat: true, extra: [
		// dims turf light where overlay light is
		{ plane: RENDER_PLANE_TURF_LIGHTING, blend: BLEND.MULTIPLY, color: [-1, -1, -1, 0, -1, -1, -1, 0, -1, -1, -1, 0, 0, 0, 0, OVERLAY_LIGHTING_WEIGHT, 1, 1, 1, 0] },
		{ plane: RENDER_PLANE_SPECULAR, color: [
			SPECULAR_EMISSIVE_OVERLAY_CONTRAST, 0, 0, 0, 0, SPECULAR_EMISSIVE_OVERLAY_CONTRAST, 0, 0, 0, 0, SPECULAR_EMISSIVE_OVERLAY_CONTRAST, 0,
			0, 0, 0, 1, -SPECULAR_EMISSIVE_CUTOFF, -SPECULAR_EMISSIVE_CUTOFF, -SPECULAR_EMISSIVE_CUTOFF, 0,
		] },
	] },
	{ name: 'Lighting plate', plane: RENDER_PLANE_LIGHTING, relays: [RENDER_PLANE_GAME], blendOverride: BLEND.MULTIPLY, flat: true,
		filters: [alpha_mask(EMISSIVE_RENDER_TARGET, MASK_INVERSE)] },
	// (handle_sight's relay, alpha forced to 1, so an empty pixel multiplies the game plate black)
	{ name: 'Light Mask', plane: RENDER_PLANE_LIGHT_MASK, target: '*RENDER_PLANE_LIGHT_MASK #0', relays: [], blend: BLEND.MULTIPLY, flat: true,
		color: [255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 0, 0, 0, 0],
		extra: [{ plane: RENDER_PLANE_GAME, color: [1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 0, 0, 0, 1] }] },
	{ name: 'Specular plate', plane: RENDER_PLANE_SPECULAR, relays: [RENDER_PLANE_GAME], blend: BLEND.ADD, flat: true,
		filters: [alpha_mask(SPECULAR_MASK_RENDER_TARGET)] },
	{ name: 'Above lighting', plane: 25, relays: [RENDER_PLANE_GAME] },
	{ name: 'High Game', plane: 32, relays: [RENDER_PLANE_GAME] },
	{ name: 'Fullscreen', plane: 33, relays: [RENDER_PLANE_NON_GAME], fixed: true },
	// (ambient occlusion)
	{ name: 'Runechat', plane: 34, relays: [RENDER_PLANE_NON_GAME],
		filters: [{ type: FILTER_OUTLINE, u08: f32bits(2), u24: 0x200f0804, w02: OUTLINE_SQUARE }] },
	{ name: 'Balloon chat', plane: 35, relays: [RENDER_PLANE_NON_GAME] },
	{ name: 'HUD', plane: 40, relays: [RENDER_PLANE_NON_GAME], fixed: true },
	{ name: 'Above HUD', plane: 41, relays: [RENDER_PLANE_NON_GAME], fixed: true },
	{ name: 'Splashscreen', plane: 42, relays: [RENDER_PLANE_NON_GAME], fixed: true },
	{ name: 'Game rendering plate', plane: RENDER_PLANE_GAME, relays: [RENDER_PLANE_MASTER], flat: true },
	{ name: 'Non-Game rendering plate', plane: RENDER_PLANE_NON_GAME, relays: [RENDER_PLANE_MASTER], flat: true },
	{ name: 'Master rendering plate', plane: RENDER_PLANE_MASTER, relays: [], flat: true },
];

// cutoff: the player's lighting_cutoff, 0..100; 0 is a mob's default
export function addPlanes(world, { cutoff = 0 }) {
	addPlanecube(world, {
		planes: PLANES, lowest: LOWEST_EVER_PLANE, range: PLANE_RANGE, defaultRelays: [RENDER_PLANE_UNLIT_GAME],
		master: RENDER_PLANE_MASTER, transparent: RENDER_PLANE_TRANSPARENT, lightingPlate: RENDER_PLANE_LIGHTING, cutoff,
	});
}
