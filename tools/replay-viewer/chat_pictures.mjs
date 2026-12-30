// The pictures in chat messages (<img src='\ref[thing]'>, icon2html's asset files), drawn into
// blob URLs for chat.mjs. The recorder worked out what each one showed when the message went out,
// and replay-view kept it: an icon with its state, dir and frame, or an obj or mob's appearance
// with every appearance and icon it draws with. An appearance is drawn the way the map draws one,
// through a second renderer on a canvas that is never shown.
import { appearanceOf, ReplayWorld } from './replay_world.mjs';
import { looker } from './vendor/seeker/core/view/anim.mjs';
import { buildDrawList } from './vendor/seeker/core/view/drawlist.mjs';
import { createRenderer } from './vendor/seeker/web/renderer/index.mjs';
import { cellOf, stateOf } from './vendor/seeker/web/renderer/sheets.mjs';

const SOUTH = 2;
// how long an appearance waits for its icons' sheets before it is drawn as it is
const SHEET_WAIT_MS = 5000;
const SHEET_POLL_MS = 50;

const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));
const blobUrl = (canvas) => new Promise((resolve) => canvas.toBlob((blob) => resolve(blob && URL.createObjectURL(blob)), 'image/png'));

// ask: main.mjs's line to the worker. tables, loadTables, sheets: main.mjs's icon tables and sheet
// loader, shared with the map. Returns url(n) -> Promise of picture n's blob URL, or null when it
// could not be drawn.
export function createPictures({ ask, tables, loadTables, sheets, tile, tickMs }) {
	const urls = new Map();
	let renderer = null, canvas = null;
	// one picture on the shared renderer at a time
	let queue = Promise.resolve();

	async function icon({ icon: id, state, dir, frame }) {
		await loadTables([id]);
		const table = tables.get(id);
		if (!table) return null;
		const page = await createImageBitmap(new Blob([await ask('icon_png', id)], { type: 'image/png' }));
		// (no frame asked for is the first one, as BYOND's browser shows it)
		const cell = cellOf(table, stateOf(table, state), dir || SOUTH, 0, frame ? frame - 1 : 0);
		if (!cell) return null;
		const out = document.createElement('canvas');
		out.width = cell.w;
		out.height = cell.h;
		out.getContext('2d').drawImage(page, cell.sx, cell.sy, cell.w, cell.h, 0, 0, cell.w, cell.h);
		return blobUrl(out);
	}

	async function appearance(picture) {
		await loadTables(picture.icons);
		const body = picture.appearances[picture.appearance];
		const table = body.icon == null ? null : tables.get(body.icon);
		const [w, h] = table ? [table.w, table.h] : [tile, tile];
		// one obj on the only tile of a one-tile map
		const frame = {
			map: [1, 1, 1],
			rect: [0, 0, 0, 0],
			z: 0,
			turfs: [],
			atoms: [{ kind: 'obj', slot: 0, loc: [1, 0], appearance: picture.appearance, dir: body.dir, pixel: [0, 0, 0, 0], step: [0, 0] }],
			appearances: new Map(Object.entries(picture.appearances).map(([id, a]) => [Number(id), appearanceOf(a, tables)])),
		};
		const world = new ReplayWorld(frame, tables, [tile, tile], tickMs);
		const list = buildDrawList(world, { x0: 0, y0: 0, x1: 0, y1: 0, z: 0 }, { sight: false, screen: false, look: looker(world, 0, { clock0: 0 }) });
		if (!renderer) {
			canvas = document.createElement('canvas');
			renderer = createRenderer(canvas, { tile: [tile, tile], background: [0, 0, 0, 0] });
		}
		renderer.resize(w, h, 1);
		const draw = () => renderer.draw(list, { sheets, view: { x: 0, y: 0, w, h, zoom: 1 }, timeMs: 0, clock0: 0 });
		for (let waited = 0; draw().waiting > 0 && waited < SHEET_WAIT_MS; waited += SHEET_POLL_MS) await sleep(SHEET_POLL_MS);
		return blobUrl(canvas);
	}

	return function url(n) {
		if (!urls.has(n)) {
			const made = queue.then(async () => {
				const picture = await ask('picture', n);
				return picture.appearance != null ? appearance(picture) : icon(picture);
			}).catch((err) => {
				console.warn(`chat picture ${n}: ${err.message}`);
				return null;
			});
			queue = made;
			urls.set(n, made);
		}
		return urls.get(n);
	};
}
