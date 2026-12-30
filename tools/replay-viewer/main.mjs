// The player. worker.mjs holds the recording; this asks it for the tick the playback clock is on
// and the tiles the camera sees, builds a world from each answer, and draws the last one every
// animation frame so icon states animate and things glide between ticks. One draw list is kept
// across ticks (seeker's IncrementalView): a new tick is told what changed (replay_world.mjs
// changes()) and builds only those tiles, and a frame between ticks only rebuilds the tiles
// showing an animate() and patches their entries. The clock is unix ms, the same clock the file's
// tick, flick and animation times use. URL parameters: README.md.
import { createCamera } from './camera.mjs';
import { createChat, mmss } from './chat.mjs';
import { createPictures } from './chat_pictures.mjs';
import { createMirror, takeIn, whole } from './mirror.mjs';
import { carryGlides, changes, ReplayWorld } from './replay_world.mjs';
import { stats, timed } from './stats.mjs';
import { listDiff, summarize } from './vendor/seeker/core/view/compare.mjs';
import { screenLayout } from './vendor/seeker/core/view/drawlist.mjs';
import { glideOffset } from './vendor/seeker/core/view/glide.mjs';
import { IncrementalView } from './vendor/seeker/core/view/incremental.mjs';
import { createRenderer } from './vendor/seeker/web/renderer/index.mjs';
import { createMaptext } from './vendor/seeker/web/renderer/maptext.mjs';
import { createSheetLoader } from './vendor/seeker/web/renderer/sheets.mjs';

const params = new URLSearchParams(location.search);
const still = params.has('still');
// builds every list a second time from scratch and counts the ones that differ (profile.py --check)
const check = params.has('check');
const checked = { lists: 0, mismatched: 0, first: [] };
// (left out, each cube picks its own default)
const cutoff = params.has('cutoff') ? Number(params.get('cutoff')) : undefined;
// tiles asked for past each edge of the screen: a big sprite standing just outside still draws,
// and a small pan or a glide needs no new frame. A still picture of the map needs none, but one
// following a player does: client.pixel_* moves the map under the screen
const MARGIN = still && !params.has('follow') ? 0 : 4;
// ticks replayed before one the page seeks to, for the glides running there: a step at
// glide_size 8 or more finishes inside them, a slower one shows only its end
const SEEK_GLIDE_TICKS = 4;
// playback that fell this many ticks behind still carries the glides on from what it showed,
// rather than counting as a seek: a seek fetches SEEK_GLIDE_TICKS + 1 frames, which put it further
// behind every time, so a frame slower than a tick once kept it seeking for good
const CATCH_UP_TICKS = 10;
// how far behind the newest tick a live recording plays: the recorder writes about once a second
// and the page polls the host about once a second, so a new tick is visible up to ~2 s late
const LIVE_DELAY_MS = 3000;
const PROGRESS_POLL_MS = 250;
const $ = (id) => document.getElementById(id);
const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

const worker = new Worker(new URL('worker.mjs', import.meta.url), { type: 'module' });
const waiting = new Map();
let nextId = 0;
worker.onmessage = ({ data: { id, value, error } }) => {
	const { resolve, reject } = waiting.get(id);
	waiting.delete(id);
	if (error === undefined) resolve(value);
	else reject(new Error(error));
};
// (a worker that fails to load, pkg/ never built, says so only here)
worker.onerror = (e) => { document.title = `failed: ${e.message ?? 'the worker did not load'}`; };
function ask(op, ...args) {
	const id = nextId++;
	worker.postMessage({ id, op, args });
	return new Promise((resolve, reject) => waiting.set(id, { resolve, reject }));
}

// the recording: a URL from the page's own URL, else a file picked or dropped on the page
function source() {
	if (params.has('replay')) return Promise.resolve(params.get('replay'));
	const open = $('open');
	open.hidden = false;
	return new Promise((resolve) => {
		const take = (files) => {
			const replay = [...files].find((file) => file.name.endsWith('.replay'));
			if (!replay) return;
			open.hidden = true;
			resolve(replay);
		};
		$('files').onchange = (e) => take(e.target.files);
		addEventListener('dragover', (e) => e.preventDefault());
		addEventListener('drop', (e) => {
			e.preventDefault();
			take(e.dataTransfer.files);
		});
	});
}

// icon id -> its table, or null when the recording's copy of it cannot be drawn: kept for the whole
// page, since an id never names another icon
const tables = new Map();
async function loadTables(ids) {
	await Promise.all(ids.filter((id) => !tables.has(id)).map(async (id) => {
		const table = await ask('icon_table', id).catch((err) => {
			console.warn(err.message);
			return null;
		});
		tables.set(id, table);
	}));
}

// seeker's sheet loader fetches `icons/<id>.t2.json` and `icons/<id>.png`; these answer both from
// the worker instead
const iconId = (url) => Number(url.match(/icons\/(\d+)\./)[1]);
const sheetFetch = async (url) => new Response(JSON.stringify(await ask('icon_table', iconId(url))));
async function sheetImage(url) {
	const blob = new Blob([await ask('icon_png', iconId(url))], { type: 'image/png' });
	// (the pixels as the file has them, as seeker's own loader asks)
	return createImageBitmap(blob, { premultiplyAlpha: 'none', colorSpaceConversion: 'none' });
}

// how much of the recording has come: a percent when the host said how long it is
function loaded(p) {
	if (p.total) return `${Math.min(100, Math.round(p.received / p.total * 100))}%`;
	return `${(p.received / 1048576).toFixed(1)} MB`;
}

const replay = await source();
// (the first tick of a round holds the whole map, so a big recording shows nothing for a while)
const loadingBox = $('loading');
let opened = false;
const loadingTimer = setInterval(async () => {
	const p = await ask('progress', 0);
	// (an answer that comes back after the open would show the box again, for good)
	if (opened) return;
	loadingBox.hidden = false;
	loadingBox.textContent = `loading ${loaded(p)}`;
	document.title = `loading ${loaded(p)}`;
}, PROGRESS_POLL_MS);
await ask('open', replay).catch((err) => {
	document.title = `failed: ${err.message}`;
	throw err;
}).finally(() => {
	opened = true;
	clearInterval(loadingTimer);
	loadingBox.hidden = true;
});
const meta = await ask('meta');
// the world's icon_size and map_format: the header of a v4 file holds them, an older one does
// not, and then ?tile= (default 32) and TOPDOWN_MAP stand in
const fallbackTile = Number(params.get('tile') ?? 32);
const [iconW, iconH] = meta.icon_size ?? [fallbackTile, fallbackTile];
if (iconW !== iconH) throw new Error(`icon_size ${iconW}x${iconH}: the viewer draws square tiles only`);
const tile = iconW;
const mapFormat = meta.map_format ?? 0;
// (printed as they come, by pollProgress)
let warned = 0;

// A recording made with a key names its players by alias. The key unlocks the real ckeys, and
// only changes what is shown: every question to the worker still passes the alias.
const names = new Map();
const label = (ckey) => names.get(ckey) ?? ckey;
const KEY_STORAGE = 'replay-ckey-key';
const keyInput = $('key');
// the key that worked, so aliases that show up later in a growing recording open with it too
let unlockedWith = null;

async function unlock(key) {
	try {
		const ckeys = await ask('unlock', key);
		names.clear();
		for (const [alias, ckey] of Object.entries(ckeys)) names.set(alias, ckey);
	} catch {
		return false;
	}
	unlockedWith = key;
	keyInput.hidden = true;
	try { localStorage.setItem(KEY_STORAGE, key); } catch {}
	return true;
}

keyInput.onchange = async () => {
	keyInput.setCustomValidity(await unlock(keyInput.value) ? '' : 'wrong key');
};

async function refreshKey() {
	if (!meta.anonymized) return;
	if (unlockedWith) {
		await unlock(unlockedWith);
		return;
	}
	// (the key from the last recording that opened, kept in this browser)
	let saved = null;
	try { saved = localStorage.getItem(KEY_STORAGE); } catch {}
	keyInput.hidden = !!saved && await unlock(saved);
}
await refreshKey();

// the plane stack drawn on a tick nobody's screen was recorded for: cubes/<name>.mjs, named by
// ?cube or else by the game that made the recording
async function loadCube() {
	const name = params.get('cube') ?? meta.codebase;
	if (!name) return null;
	try {
		return await import(`./cubes/${name}.mjs`);
	} catch (err) {
		if (params.has('cube')) throw err;
		// (a codebase nobody wrote a cube for still plays, flat)
		console.warn(`no plane stack for ${name}, so every plane draws flat: ${err.message}`);
		return null;
	}
}
const cube = await loadCube().catch((err) => {
	document.title = `failed: ${err.message}`;
	throw err;
});
// runechat is one of the images in client.images, so the free camera needs the game's plane for it
// to tell it from a player's other images. A game replay-view does not know (its game.rs) has
// none, and no way to hide it
const runechatPlane = meta.runechat ?? null;
const RUNECHAT_STORAGE = 'replay-runechat';
let showRunechat = true;
if (params.has('runechat')) showRunechat = params.get('runechat') !== '0';
else {
	try { showRunechat = localStorage.getItem(RUNECHAT_STORAGE) !== '0'; } catch {}
}
// the free camera draws through the borrowed player's own plane masters instead of the cube's
let playerPlanes = false;
// grows while the recording is still arriving
const ticks = meta.ticks;
const firstMs = ticks[0][1];
let lastMs = ticks.at(-1)[1];
// loading, checking (caught up, asking the host if more is coming), live, stalled or done
let netState = 'loading';
let netText = '';
let liveJumped = false;
// the camera and the player clock are set up further down; until then a poll only collects ticks
let started = false;
// the user (or the URL) has picked who to follow, so the first player to show up is not chosen
let followChosen = params.has('follow');

// A recording that is still arriving. Asks the worker what it found since the last ask, once, and
// returns when the answer is in.
async function pollProgress() {
	const p = await ask('progress', ticks.length);
	for (const tick of p.ticks) ticks.push(tick);
	if (p.ticks.length > 0) lastMs = ticks.at(-1)[1];
	meta.tick_ms = p.tick_ms ?? meta.tick_ms;
	for (const warning of p.warnings.slice(warned)) console.warn(warning);
	warned = p.warnings.length;
	const ckeysBefore = meta.ckeys.length;
	meta.ckeys = p.ckeys ?? meta.ckeys;
	meta.anonymized = p.anonymized ?? meta.anonymized;
	if (meta.anonymized && meta.ckeys.length !== ckeysBefore) await refreshKey();
	// (the first player to show up in a recording that began empty)
	if (started && ckeysBefore === 0 && meta.ckeys.length > 0 && !followChosen && !still) cam.follow = meta.ckeys[0];
	netText = netLabel(p);
	netState = p.state;
	if (started && netState === 'live' && !liveJumped && !params.has('tick') && !still) {
		liveJumped = true;
		jumpToLive(!params.has('paused'));
	}
}

function netLabel(p) {
	switch (p.state) {
		case 'loading': return `loading ${loaded(p)}`;
		case 'live': return 'live';
		case 'stalled': return 'waiting for the server';
		case 'checking':
		case 'done': return '';
	}
}

// to LIVE_DELAY_MS behind the newest tick
function jumpToLive(play) {
	player.ms = Math.max(firstMs, lastMs - LIVE_DELAY_MS);
	player.playing = play;
}

// polls until the recording is all in, or it is clear no more is coming
async function followDownload() {
	while (netState !== 'done') {
		await sleep(PROGRESS_POLL_MS);
		await pollProgress();
	}
}
// the last tick at or before `ms`
function tickAt(ms) {
	let lo = 0, hi = ticks.length - 1;
	while (lo < hi) {
		const mid = (lo + hi + 1) >> 1;
		if (ticks[mid][1] <= ms) lo = mid;
		else hi = mid - 1;
	}
	return lo;
}

const start = params.get('tick');
// ?still, ?tick=last and a ?tick=N that has not arrived wait for what they name, or for the
// download to catch up (no more is coming, or the host is being asked)
{
	const wanted = start === null || start === 'last' ? null : Number(start);
	for (;;) {
		await pollProgress();
		const waitingForEnd = still || start === 'last';
		const waitingForTick = wanted !== null && ticks[wanted - 1]?.[0] !== wanted;
		if (netState !== 'loading' || !(waitingForEnd || waitingForTick)) break;
		await sleep(PROGRESS_POLL_MS);
	}
}
const startIndex = start === 'last' ? ticks.length - 1 : Math.max(0, ticks.findIndex(([seq]) => seq === Number(start)));
const player = {
	ms: ticks[startIndex][1] + Number(params.get('ms') ?? 0),
	playing: !still && !params.has('paused'),
	speed: 1,
};

const canvas = $('map');
const sheets = createSheetLoader({ urlOf: (id) => `icons/${id}`, onReady: () => {}, fetch: sheetFetch, loadImage: sheetImage });
// the game's fonts are in the recording; text drawn before they load would stay in the fallback
// sans, so nothing draws until they are in
const maptext = createMaptext({
	tile: [tile, tile],
	sheet: meta.map_style,
	fonts: await Promise.all(meta.fonts.map(async (id) => ({ bytes: await ask('resource', id) }))),
	// (an icon the recording could not give has a null table, and would never finish loading)
	icons: (id) => (tables.get(id) ? sheets.decoded(id) : null),
});
await maptext.ready();
const renderer = createRenderer(canvas, { tile: [tile, tile], maptext });
const cam = createCamera(canvas, tile);
const pictureUrl = createPictures({ ask, tables, loadTables, sheets, tile, tickMs: meta.tick_ms });
const chat = createChat($('chat'), firstMs, ask, label, pictureUrl);

// what the worker's frame answers have given the page; every one of them goes through `frameAt`
const mirror = createMirror();
async function frameAt(index, rect, z, follow) {
	const answer = await timed('frame wait', () => ask('frame', ticks[index][0], rect, z, follow, runechatPlane));
	takeIn(mirror, answer);
	return answer;
}

// the map's size, from a one-tile answer
const probe = await frameAt(startIndex, [0, 0, 0, 0], 0, null);
cam.maxz = probe.map[2];
cam.z = Number(params.get('z') ?? 0);
cam.x = probe.map[0] / 2;
cam.y = probe.map[1] / 2;
cam.follow = params.get('follow') ?? (still ? null : meta.ckeys[0] ?? null);
started = true;
// (a recording that is already live when the page gets this far)
if (netState === 'live' && !still && !params.has('tick')) {
	liveJumped = true;
	jumpToLive(!params.has('paused'));
}
followDownload();

let fixed = null;
// tiles the zoom fits in the window, and the function that fits it
let viewTiles = null, fit = null;
if (params.has('rect')) {
	const [x0, y0, x1, y1] = params.get('rect').split(',').map(Number);
	cam.x = (x0 + x1 + 1) / 2;
	cam.y = (y0 + y1 + 1) / 2;
	if (still) fixed = [x1 - x0 + 1, y1 - y0 + 1];
} else if (still) fixed = [probe.map[0], probe.map[1]];

if (fixed) {
	document.body.classList.add('still');
	renderer.resize(fixed[0] * tile, fixed[1] * tile, 1);
	// only the page scales; the renderer still draws one pixel per map pixel
	canvas.style.width = `${fixed[0] * tile * Number(params.get('zoom') ?? 1)}px`;
	canvas.style.height = 'auto';
} else {
	const view = $('view');
	// Monkestation's default view, until a followed player's own comes in
	viewTiles = (params.get('view') ?? '19x15').split('x').map(Number);
	if (params.has('zoom')) {
		cam.zoom = Number(params.get('zoom'));
		cam.zoomed = true;
	}
	// fits the view to the window until the wheel picks a zoom
	fit = () => {
		renderer.resize(view.clientWidth, view.clientHeight);
		if (!cam.zoomed) cam.zoom = Math.min(view.clientWidth / (viewTiles[0] * tile), view.clientHeight / (viewTiles[1] * tile));
	};
	new ResizeObserver(fit).observe(view);
	fit();
}
const screenSize = () => fixed ? [fixed[0], fixed[1]] : [canvas.clientWidth / (cam.zoom * tile), canvas.clientHeight / (cam.zoom * tile)];

// what is on screen now: {index, frame, world, list, follow, rect, z}
let shown = null;
let busy = false, broken = null;

// the tiles the camera sees, plus the margin, on the map
function wantedRect() {
	const [w, h] = screenSize();
	const clampX = (x) => Math.max(0, Math.min(probe.map[0] - 1, x));
	const clampY = (y) => Math.max(0, Math.min(probe.map[1] - 1, y));
	return [
		clampX(Math.floor(cam.x - w / 2) - MARGIN),
		clampY(Math.floor(cam.y - h / 2) - MARGIN),
		clampX(Math.ceil(cam.x + w / 2) - 1 + MARGIN),
		clampY(Math.ceil(cam.y + h / 2) - 1 + MARGIN),
	];
}

function needsFrame(index) {
	if (!shown || shown.index !== index || shown.follow !== cam.follow) return true;
	if (!cam.follow && shown.z !== cam.z) return true;
	// asked for without the margin: refetch only once the screen leaves what came. Clamped to the
	// map, since no answer holds tiles past its edge: a view there otherwise refetched every frame
	const [w, h] = screenSize();
	const [x0, y0, x1, y1] = shown.rect;
	const [mapW, mapH] = probe.map;
	return Math.max(0, cam.x - w / 2) < x0 || Math.max(0, cam.y - h / 2) < y0 || Math.min(mapW, cam.x + w / 2) > x1 + 1 || Math.min(mapH, cam.y + h / 2) > y1 + 1;
}

async function fetchWorld(index, rect, z, follow) {
	const answer = await frameAt(index, rect, z, follow);
	for (const note of answer.notes) console.warn(note);
	await timed('loadTables', () => loadTables(answer.icons));
	const frame = timed('whole', () => whole(mirror, answer, tables));
	// The free camera draws through the cube and keeps only the borrowed screen's parallax, so no
	// player's night vision, glasses or filters tint it. With the player's planes asked for: a lower
	// deck's turfs sit below the cube's lowest plane, and a borrowed screen draws that deck only when
	// its player's eye is on it (anyone else has it shrunk or hidden, so it comes out black)
	const ownPlanes = cube && !frame.view && !playerPlanes;
	const lowerDeck = () => frame.screen_z !== frame.z && frame.turfs.some(([, app]) => frame.appearances.get(app)?.plane < cube.lowestPlane);
	if (cube && !frame.view && playerPlanes && lowerDeck()) frame.screen = [];
	const world = timed('world', () => new ReplayWorld(frame, tables, [tile, tile], meta.tick_ms, showRunechat, !ownPlanes));
	// the hand-built plane stack also stands in when nobody's screen was recorded
	if (cube && (ownPlanes || !world.screenSet.length)) cube.addPlanes(world, { cutoff });
	return { frame, world };
}

// A followed player's view as seeker's scene.mjs sets one up (viewSetup): the HUD's origin and the
// client option (the view's center, client.pixel_* moving the map but not the HUD), in map pixels
// from the rect's bottom-left.
function viewSetup(frame, world) {
	const v = frame.view;
	if (!v?.virtual_eye_tile) return { screenOrigin: [0, 0], client: null };
	const [vx, vy] = v.virtual_eye_tile;
	const mid = [(vx - frame.rect[0]) * tile, (vy - frame.rect[1]) * tile];
	const screenOrigin = [mid[0] - (world.view.w >> 1) * tile, mid[1] - (world.view.h >> 1) * tile];
	const [px, py, pw, pz] = v.pixel;
	return { screenOrigin, client: { dir: 1, shift: [px + pw, py + pz], centre: mid } };
}

// `inc`'s draw list for a tick at `clock`, animations on. `name` is what the build is timed as
function buildList(inc, frame, world, clock, name) {
	const [x0, y0, x1, y1] = frame.rect;
	const big = { x0, y0, x1, y1, z: frame.z };
	const { screenOrigin, client } = viewSetup(frame, world);
	const setup = { rect: big, big, so: screenOrigin, pad: 0, sv: world.view, client, mapFormat, layout: null };
	const build = (what) => timed(what, () => inc.build({ time: clock, animate: true, sight: !!frame.view, clock0: firstMs, setup }));
	let list = build(name).dl;
	// (the pieces are built without their animations: the first animate() puts them on)
	if (timed('animate', () => inc.animate(clock)).rebuild) {
		list = build('drawlist rebuild').dl;
		timed('animate', () => inc.animate(clock));
	}
	return list;
}

// a list built from nothing says what the kept one should have said
function checkList(list, frame, world, clock) {
	const fresh = buildList(new IncrementalView(world), frame, world, clock, 'check build');
	const omit = { omit: ['order'] };
	const diff = listDiff(summarize(list, null, omit), summarize(fresh, null, omit));
	checked.lists++;
	if (!diff.length) return;
	checked.mismatched++;
	if (checked.first.length < 5) checked.first.push({ tick: ticks[shown.index][0], diff });
	console.warn(`list differs at tick ${ticks[shown.index][0]}: ${diff.join(' | ')}`);
}

// the shown tick's draw list at `clock`: built the first time, after that only its animate()s
// moved on, and built again when a change is more than a patch can make
function update(clock) {
	const { inc, frame, world } = shown;
	if (shown.list && !timed('animate', () => inc.animate(clock)).rebuild) return;
	const first = !shown.list;
	shown.list = buildList(inc, frame, world, clock, first ? 'drawlist tick' : 'drawlist rebuild');
	if (first) {
		// (what show() compares the next tick against)
		inc.builtFrom = { frame, world };
		// (a render target named wrong draws nothing and says so only here)
		for (const note of shown.list.notes) console.warn(note);
	}
	if (check) checkList(shown.list, frame, world, clock);
}

async function show(index) {
	const rect = wantedRect(), z = cam.z, follow = cam.follow;
	// a glide needs the ticks before: the last one shown when playback just stepped on, else the
	// last few fetched now, so a seek lands with things mid-glide the way playing up to it would. A
	// pan on the tick shown keeps the glides it has, so it fetches only the new rect: the few
	// before cost a rewind through a snapshot each time
	const same = shown && shown.follow === follow;
	const stepped = same && (index === shown.index ? shown.z === z : index > shown.index && index - shown.index <= CATCH_UP_TICKS);
	let last = stepped ? shown : null;
	for (let i = stepped ? index : Math.max(0, index - SEEK_GLIDE_TICKS); i <= index; i++) {
		const next = await fetchWorld(i, rect, z, follow);
		if (last && last.frame.z === next.frame.z) carryGlides(last.world, next.world, ticks[i][1]);
		last = next;
	}
	const { frame, world } = last;
	// the followed player's screen, in tiles from the view's bottom-left: HUD objects outside the
	// view (Vanderlin's at WEST-5) widen it, and the zoom fits all of it
	const lay = frame.view && screenLayout(world);
	const screen = lay ? lay.screen : frame.view && [0, 0, ...frame.view.size];
	if (fit && screen && (screen[2] - screen[0] !== viewTiles[0] || screen[3] - screen[1] !== viewTiles[1])) {
		viewTiles = [screen[2] - screen[0], screen[3] - screen[1]];
		fit();
	}
	// The list is kept while the same view goes on at the same level. It is told what changed from
	// the tick it last built, which is not always `shown`: a tick that was replaced before the next
	// frame drew it never built anything. (draw() builds for its own clock, which has moved on by
	// the time this tick shows)
	const keep = shown?.follow === follow && shown.z === frame.z && shown.inc.builtFrom;
	let inc;
	if (keep) {
		inc = shown.inc;
		inc.world = world;
		inc.touch(timed('touch', () => changes(inc.builtFrom, last)));
	} else {
		// (no pieces outside the tiles asked for: the next tick's diff cannot see those)
		inc = new IncrementalView(world, { keepTiles: 0 });
	}
	shown = { index, frame, world, inc, list: null, follow, rect: frame.rect, z: frame.z, screen };
	cam.z = frame.z;
	cam.maxz = frame.map[2];
}

function pump() {
	const index = tickAt(player.ms);
	if (busy || broken || !needsFrame(index)) return;
	busy = true;
	timed('show', () => show(index))
		.catch((err) => {
			broken = err;
			document.title = `failed: ${err.message}`;
			console.error(err);
		})
		.finally(() => { busy = false; });
}

function draw() {
	if (!shown) return;
	const clock = player.ms;
	// (paused, the clock stands still and so does the list)
	if (clock !== shown.builtAt) {
		update(clock);
		shown.builtAt = clock;
	}
	const { world, list, frame } = shown;
	const client = cam.follow && frame.clients.find((c) => c.ckey === cam.follow);
	// where the view is centered (the eye's tile, else the mob's) and what is there, for its glide
	const center = frame.view?.virtual_eye_tile ?? client?.tile;
	const eye = frame.view?.virtual_eye;
	const eyeKind = eye && { 2: 'obj', 3: 'mob' }[eye[0]];
	const mover = frame.view ? eyeKind && world.get(eyeKind, eye[1]) : client && world.get('mob', client.mob);
	// the camera's glide: the HUD moves with it, so it stays put on screen
	let camGlide = null;
	if (center) {
		// the drawn place, glide included, or the camera jumps a tile a tick while it slides
		camGlide = mover ? glideOffset(world, mover, clock) : null;
		// the camera sits on the middle of the screen, HUD included. The view starts (size >> 1)
		// tiles left of the eye's tile, so an even size is centered on the tile's edge, not its
		// middle, and the HUD clips by half a tile if the camera is not
		const [vw, vh] = frame.view?.size ?? [1, 1];
		const [sx0, sy0, sx1, sy1] = shown.screen ?? [0, 0, 1, 1];
		cam.x = center[0] - (vw >> 1) + (sx0 + sx1) / 2 + (camGlide?.[0] ?? 0) / tile;
		cam.y = center[1] - (vh >> 1) + (sy0 + sy1) / 2 + (camGlide?.[1] ?? 0) / tile;
	}
	const [w, h] = screenSize();
	const view = {
		x: (cam.x - w / 2 - frame.rect[0]) * tile,
		y: (cam.y - h / 2 - frame.rect[1]) * tile,
		w: w * tile,
		h: h * tile,
		zoom: fixed ? 1 : cam.zoom,
	};
	const { waiting } = timed('draw', () => renderer.draw(list, {
		sheets, view, timeMs: clock, clock0: firstMs,
		// (the renderer hands over a record whose `e` is the entry, or the entry itself)
		offset: (r) => {
			const e = r.e ?? r;
			if (e.screen) return camGlide;
			// (a kept entry names the atom of the tick it was built on, whose glide this tick's atom has)
			const mover = e.mover && world.get(e.mover.kind, e.mover.id);
			return mover ? glideOffset(world, mover, clock) : null;
		},
	}));
	// (sheets only the text asked for are not in `waiting`)
	if (!broken) document.title = waiting === 0 && sheets.counts().loading === 0 && !busy && shown.index === tickAt(clock) ? 'ready' : 'loading';
}

function setFollowOptions(clients) {
	const select = $('follow');
	const needle = $('find').value.trim().toLowerCase();
	const described = (c) => [label(c.ckey), c.name].filter(Boolean).join(' - ') + (c.online ? '' : ' (offline)');
	// (the followed player stays listed, or the select would snap to free camera mid-search)
	const shownClients = clients.filter((c) => c.ckey === cam.follow || !needle || described(c).toLowerCase().includes(needle) || c.ckey.toLowerCase().includes(needle));
	const options = [['', 'free camera'], ...shownClients.map((c) => [c.ckey, described(c)])];
	if (select.options.length !== options.length) select.replaceChildren(...options.map(() => document.createElement('option')));
	options.forEach(([value, label], i) => {
		const option = select.options[i];
		option.value = value;
		option.textContent = label;
	});
	select.value = cam.follow ?? '';
}

function setLevelOptions() {
	const select = $('level');
	if (select.options.length !== cam.maxz) {
		select.replaceChildren(...Array.from({ length: cam.maxz }, (_, z) => new Option(`level ${z + 1}`, z)));
	}
	select.value = cam.z;
}

function updateControls() {
	const index = tickAt(player.ms);
	$('play').textContent = player.playing ? 'Pause' : 'Play';
	$('seek').max = lastMs - firstMs;
	$('seek').value = player.ms - firstMs;
	$('clock').textContent = `${mmss(player.ms - firstMs)} / ${mmss(lastMs - firstMs)}  tick ${ticks[index][0]}${netText && `  ${netText}`}`;
	$('live').hidden = netState !== 'live' && netState !== 'stalled';
	if (shown) setFollowOptions(shown.frame.clients);
	setLevelOptions();
	chat(ticks[index][0], cam.follow);
}

const stepTo = (index) => {
	player.playing = false;
	player.ms = ticks[Math.max(0, Math.min(ticks.length - 1, index))][1];
};
$('play').onclick = () => {
	if (netState === 'done' && player.ms >= lastMs) player.ms = firstMs;
	player.playing = !player.playing;
};
$('live').onclick = () => jumpToLive(true);
$('back').onclick = () => stepTo(tickAt(player.ms) - 1);
$('next').onclick = () => stepTo(tickAt(player.ms) + 1);
$('seek').oninput = (e) => { player.ms = firstMs + Number(e.target.value); };
$('speed').onchange = (e) => { player.speed = Number(e.target.value); };
$('follow').onchange = (e) => {
	followChosen = true;
	cam.follow = e.target.value || null;
};
$('find').onkeydown = (e) => {
	if (e.key !== 'Enter') return;
	const first = [...$('follow').options].find((o) => o.value && o.value !== cam.follow);
	if (!first) return;
	followChosen = true;
	cam.follow = first.value;
};
$('runechat-label').hidden = !runechatPlane;
$('runechat').checked = showRunechat;
$('runechat').onchange = (e) => {
	showRunechat = e.target.checked;
	try { localStorage.setItem(RUNECHAT_STORAGE, showRunechat ? '1' : '0'); } catch {}
	// the world is built from the frame with this choice in it, so build it again
	shown = null;
};
$('player-planes-label').hidden = !cube;
$('player-planes').onchange = (e) => {
	playerPlanes = e.target.checked;
	shown = null;
};
$('level').onchange = (e) => {
	followChosen = true;
	cam.follow = null;
	cam.z = Number(e.target.value);
};
addEventListener('keydown', (e) => {
	if (e.target instanceof HTMLInputElement || e.target instanceof HTMLSelectElement) return;
	if (e.code === 'Space') $('play').click();
	else if (e.code === 'Comma') $('back').click();
	else if (e.code === 'Period') $('next').click();
	else return;
	e.preventDefault();
});

// for profile.py: where the time went, on both sides, and where playback stands
window.replayStats = async () => ({
	// a copy, so two answers can be subtracted
	page: structuredClone(stats),
	worker: await ask('stats'),
	state: netState,
	ticks: ticks.length,
	index: tickAt(player.ms),
	shown: shown?.index ?? null,
	check: structuredClone(checked),
	renderer: renderer.stats(),
});

let lastReal = performance.now();
function loop(now) {
	if (player.playing) {
		player.ms = Math.min(lastMs, player.ms + (now - lastReal) * player.speed);
		// (while the recording is still arriving, the end is only as far as it has come: wait)
		if (player.ms >= lastMs && netState === 'done') player.playing = false;
	}
	lastReal = now;
	pump();
	draw();
	if (!fixed) updateControls();
	requestAnimationFrame(loop);
}
requestAnimationFrame(loop);
