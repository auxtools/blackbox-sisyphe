// Holds the recording, in WebAssembly built from crates/replay-view (build.ps1 puts it in pkg/). It
// has to be a worker: the Rust side reads the files with FileReaderSync, which only workers have,
// and a seek through a big recording would freeze the page otherwise. Messages are
// {id, op, args}; the answer is {id, value} or {id, error}.
//
// The recording is read while it arrives (download.mjs): `index` feeds the Rust side the chunks
// that have come, and `progress` tells the page what was found since it last asked.
import init, { WebViewer } from './pkg/replay_view.js';
import { Download } from './download.mjs';
import { stats, timed } from './stats.mjs';

const ready = init();
let viewer = null;
// null for a File the page was given, which is all there already
let download = null;
let file = null;
// every downloaded chunk has been read, and nothing more will come
let done = false;
// the first response has ended and indexing has read all of it
let caughtUp = false;
let tailing = false;
let failure = null;

let changes = 0;
let wake = null;
function changed() {
	changes++;
	wake?.();
}

// (lets frame and chat requests run between batches of records)
const yieldToMessages = () => new Promise((resolve) => setTimeout(resolve));

async function index() {
	for (;;) {
		const seen = changes;
		// read before the bytes, so bytes that land in between are not missed by a "nothing more"
		// or an "all of the first response"
		const last = download === null || download.final;
		const finished = download === null || download.finished;
		const bytes = download?.blob ?? file;
		if (viewer) viewer.grow(bytes);
		else viewer = WebViewer.start(bytes) ?? null;
		if (viewer) {
			while (timed('advance', () => viewer.advance(40000, false)) > 0) await timed('yield', yieldToMessages);
			caughtUp = last || finished;
			if (last || viewer.ended()) {
				download?.finish();
				timed('advance', () => viewer.advance(0xffffffff, true));
				done = true;
				return;
			}
			if (caughtUp && !tailing) {
				tailing = true;
				download.tail().catch((err) => {
					download.warnings.push(`the download stopped: ${err.message}`);
					download.finish();
				});
			}
		}
		if (changes !== seen) continue;
		await new Promise((resolve) => { wake = resolve; });
		wake = null;
	}
}

function state() {
	if (done) return 'done';
	if (!caughtUp) return 'loading';
	if (download.stalled) return 'stalled';
	return download.live ? 'live' : 'checking';
}

const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

const ops = {
	async open(source) {
		await ready;
		if (source instanceof Blob) file = source;
		else {
			download = new Download(source, changed);
			await download.begin();
		}
		index().catch((err) => {
			failure = err;
			done = true;
		});
		while (!failure && !(viewer && viewer.tick_count() > 0)) {
			if (done) throw new Error('the file has no ticks');
			await sleep(20);
		}
		if (failure) throw failure;
		return null;
	},
	progress(from) {
		const found = viewer ? JSON.parse(viewer.progress(from)) : { ticks: [], warnings: [] };
		// (the page asks before `open` has taken a source, to show how far the download is)
		const received = download?.received ?? file?.size ?? 0;
		return {
			...found,
			warnings: [...found.warnings, ...(download?.warnings ?? []), ...(failure ? [String(failure)] : [])],
			received,
			total: download?.total ?? received,
			state: state(),
		};
	},
	meta: () => JSON.parse(viewer.meta()),
	unlock: (key) => JSON.parse(viewer.unlock(key)),
	frame(tick, rect, z, follow, runechat) {
		const text = viewer.frame(tick, new Uint32Array(rect), z, follow ?? undefined, runechat ? new Int32Array(runechat) : undefined);
		return timed('frame parse', () => JSON.parse(text));
	},
	chat(tick, ckey) {
		const text = viewer.chat(tick, ckey ?? undefined);
		return timed('chat parse', () => JSON.parse(text));
	},
	picture: (n) => JSON.parse(viewer.picture(n)),
	icon_table: (id) => JSON.parse(viewer.icon_table(id)),
	icon_png: (id) => viewer.icon_png(id),
	resource: (id) => viewer.resource(id),
	stats: () => stats,
};

onmessage = async ({ data: { id, op, args } }) => {
	try {
		const value = await timed(op, () => ops[op](...args));
		postMessage({ id, value });
	} catch (err) {
		postMessage({ id, error: String(err?.message ?? err) });
	}
};
