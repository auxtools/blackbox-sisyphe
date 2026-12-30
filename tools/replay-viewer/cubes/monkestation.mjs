// Monkestation's plane masters and relays, as its main HUD builds them for a player standing on
// the level drawn (offset 0), copied from code/_onclick/hud/rendering/ in Monkestation-jit. Picks
// for the player settings a recording doesn't hold: no field of vision, ambient occlusion on and
// light cutoff 0 (each preference's and the mob's default).
import { addPlanecube, BLEND, f32bits, FILTER, MASK_INVERSE } from '../planecube.mjs';

const LOWEST_EVER_PLANE = -100, PLANE_RANGE = 210;
// a plane below this belongs to a lower deck
export const lowestPlane = LOWEST_EVER_PLANE;
const PLANE_SPACE_PARALLAX = -20, RENDER_PLANE_TRANSPARENT = -15, RENDER_PLANE_GAME_WORLD = -1, EMISSIVE_RENDER_PLATE = 14, RENDER_PLANE_LIGHTING = 15, LIGHT_MASK_PLANE = 16;
const RENDER_PLANE_GAME = 100, RENDER_PLANE_NON_GAME = 101, RENDER_PLANE_MASTER = 110;
// every render target gets its level's offset appended (OFFSET_RENDER_TARGET)
const EMISSIVE_RENDER_TARGET = '*EMISSIVE_PLANE #0', O_LIGHTING_VISUAL_RENDER_TARGET = 'O_LIGHT_VISUAL_PLANE #0';
// __DEFINES/lighting.dm
const EM_BLOCK_COLOR = [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0];
const EM_MASK_MATRIX = [0, 0, 0, 1 / 3, 0, 0, 0, 1 / 3, 0, 0, 0, 1 / 3, 0, 0, 0, 0, 1, 1, 1, 0];
const em_block_relay = (layer) => ({ plane: EMISSIVE_RENDER_PLATE, layer, color: EM_BLOCK_COLOR });
// filter types and record fields: vendor/seeker/core/view/filterargs.mjs; colors are 0xAABBGGRR
const FILTER_DROP_SHADOW = 3, FILTER_OUTLINE = 2, OUTLINE_SQUARE = 2;

// One row per plane master type the group builds and shows by default. relays: its
// render_relay_planes (RENDER_PLANE_GAME when the type doesn't say), extra: its add_relay_to calls.
// Left out, because they start hidden or only show for some players: gravpulse,
// field_of_vision_blocker, seethrough, default, pipecrawl, camera_static, escape_menu, weather and
// weather_glow. The light cutoff filters on the lighting plate come from addPlanes' cutoff instead:
// a mob's default lighting_cutoff is 0, which makes the pair change nothing. Checked field by field
// against two recorded screens, a lobby client's and a player's on the top deck. fixed and flat
// from offsetting_flags and multiz_scaled (every rendering_plate is flat).
const PLANES = [
	{ name: 'Click Catcher', plane: -80, flat: true },
	{ name: 'Parallax whitifier', plane: -25, relays: [RENDER_PLANE_GAME, LIGHT_MASK_PLANE], extra: [{ plane: EMISSIVE_RENDER_PLATE, layer: 3 }] },
	{ name: 'Parallax', plane: PLANE_SPACE_PARALLAX, blend: BLEND.MULTIPLY, flat: true, mirror: true },
	// (holds the picture of the level below)
	{ name: 'Transparent plate', plane: RENDER_PLANE_TRANSPARENT, color: [0.9, 0, 0, 0, 0, 0.9, 0, 0, 0, 0, 0.9, 0, 0, 0, 0, 1, 0, 0, 0, 0], flat: true },
	{ name: 'Transparent Floor', plane: -14, relays: [LIGHT_MASK_PLANE] },
	{ name: 'Floor', plane: -13, relays: [RENDER_PLANE_GAME, LIGHT_MASK_PLANE], extra: [em_block_relay(2)] },
	{ name: 'Wall', plane: -12, relays: [RENDER_PLANE_GAME_WORLD, LIGHT_MASK_PLANE], extra: [em_block_relay(4)] },
	{ name: 'Lower game world', plane: -11, relays: [RENDER_PLANE_GAME_WORLD] },
	// (both fov hidden planes have an FOV mask that names the blocker plane's render target, which is
	// hidden here, and a mask with no source leaves the plane alone in game too)
	{ name: 'lower game world fov hidden', plane: -10, relays: [RENDER_PLANE_GAME_WORLD] },
	{ name: 'Upper game world', plane: -9, relays: [RENDER_PLANE_GAME_WORLD] },
	{ name: 'Upper wall', plane: -8, relays: [RENDER_PLANE_GAME_WORLD, LIGHT_MASK_PLANE], extra: [em_block_relay(4)] },
	{ name: 'Upper game world fov hidden', plane: -7, relays: [RENDER_PLANE_GAME_WORLD] },
	{ name: 'Above game world', plane: -2, relays: [RENDER_PLANE_GAME_WORLD] },
	// (ambient occlusion)
	{ name: 'Game world plate', plane: RENDER_PLANE_GAME_WORLD, flat: true,
		filters: [{ type: FILTER_DROP_SHADOW, u10: f32bits(0), u14: f32bits(-2), u08: f32bits(4), u0c: f32bits(0), u24: 0xaa0f0804 }] },
	{ name: 'Area', plane: 2 },
	{ name: 'Massive object', plane: 3 },
	{ name: 'Ghost', plane: 4, relays: [RENDER_PLANE_NON_GAME] },
	{ name: 'Point', plane: 5 },
	{ name: 'Turf Lighting', plane: 10, relays: [RENDER_PLANE_LIGHTING], blendOverride: BLEND.ADD },
	{ name: 'Overlight light visual', plane: 12, target: O_LIGHTING_VISUAL_RENDER_TARGET, blend: BLEND.MULTIPLY },
	{ name: 'Emissive', plane: 13, relays: [EMISSIVE_RENDER_PLATE] },
	{ name: 'Emissive Plate', plane: EMISSIVE_RENDER_PLATE, target: EMISSIVE_RENDER_TARGET, relays: [], flat: true,
		filters: [{ type: FILTER.COLOR, color_matrix: EM_MASK_MATRIX, w02: 0 }] },
	{ name: 'Lighting plate', plane: RENDER_PLANE_LIGHTING, blendOverride: BLEND.MULTIPLY, flat: true,
		filters: [
			{ type: FILTER.ALPHA, render_source: EMISSIVE_RENDER_TARGET, w02: MASK_INVERSE },
			{ type: FILTER.ALPHA, render_source: O_LIGHTING_VISUAL_RENDER_TARGET, w02: MASK_INVERSE },
		] },
	// (handle_sight's relay, alpha forced to 1, so an empty pixel multiplies the game plate black)
	{ name: 'Light Mask', plane: LIGHT_MASK_PLANE, target: '*LIGHT_MASK_PLANE #0', relays: [], blend: BLEND.MULTIPLY, flat: true,
		color: [255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 0, 0, 0, 0],
		extra: [{ plane: RENDER_PLANE_GAME, color: [1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 0, 0, 0, 1] }] },
	{ name: 'Above lighting', plane: 17 },
	{ name: 'High Game', plane: 22 },
	{ name: 'Fullscreen', plane: 23, relays: [RENDER_PLANE_NON_GAME], fixed: true },
	// (ambient occlusion)
	{ name: 'Runechat', plane: 30, relays: [RENDER_PLANE_NON_GAME],
		filters: [{ type: FILTER_OUTLINE, u08: f32bits(3), u24: 0x200f0804, w02: OUTLINE_SQUARE }] },
	{ name: 'Balloon chat', plane: 31, relays: [RENDER_PLANE_NON_GAME] },
	{ name: 'HUD', plane: 40, relays: [RENDER_PLANE_NON_GAME], fixed: true },
	{ name: 'Above HUD', plane: 41, relays: [RENDER_PLANE_NON_GAME], fixed: true },
	{ name: 'Splashscreen', plane: 50, relays: [RENDER_PLANE_NON_GAME], fixed: true },
	{ name: 'Game rendering plate', plane: RENDER_PLANE_GAME, relays: [RENDER_PLANE_MASTER], flat: true },
	{ name: 'Non-Game rendering plate', plane: RENDER_PLANE_NON_GAME, relays: [RENDER_PLANE_MASTER], flat: true },
	{ name: 'Master rendering plate', plane: RENDER_PLANE_MASTER, relays: [], flat: true },
];

// add_parallax (hud/parallax.dm) gives the whitifier this, so space turns white and the parallax
// plane's multiply leaves the parallax itself. Without parallax, space draws its own sprites
const PARALLAX_WHITE = [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 0, 0, 0, 0];

// cutoff: the player's lighting_cutoff, 0..100; 0 is a mob's default
export function addPlanes(world, { cutoff = 0 }) {
	// the free camera keeps a borrowed player's parallax objects, on any level's copy of the plane
	const parallax = world.screenSet.some((key) => {
		const [kind, id] = key.split(':');
		return (world.app(world.get(kind, Number(id)).app).plane - PLANE_SPACE_PARALLAX) % PLANE_RANGE === 0;
	});
	const planes = parallax ? PLANES.map((p) => (p.name === 'Parallax whitifier' ? { ...p, color: PARALLAX_WHITE } : p)) : PLANES;
	addPlanecube(world, {
		planes, lowest: LOWEST_EVER_PLANE, range: PLANE_RANGE, defaultRelays: [RENDER_PLANE_GAME],
		master: RENDER_PLANE_MASTER, transparent: RENDER_PLANE_TRANSPARENT, lightingPlate: RENDER_PLANE_LIGHTING, cutoff,
	});
}
