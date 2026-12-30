// The chat panel's page: shows the feed src/chat.rs sends, the way tgchat shows it in game. On the
// desktop it runs in WebView2 or WebKitGTK (src/chat_view.rs), in a browser beside the map's
// canvas (src/web/mod.rs). Text against HTML, the repeat badge and the scroll pinning are from
// tgui-panel's chat/renderer.tsx.

const INLINE_PNG = 'data:image/png;base64,';

// tgui-panel's chat/constants.ts
const COMBINE_MAX_MESSAGES = 5;
const COMBINE_MAX_TIME_WINDOW = 5000;
// tgui's default scrollTrackingTolerance
const PIN_TOLERANCE = 24;

// milliseconds as m:ss
const mmss = (ms) => {
	const s = Math.max(0, Math.floor(ms / 1000));
	return `${Math.floor(s / 60)}:${String(s % 60).padStart(2, '0')}`;
};

// tgui sets a message's html with innerHTML on a div, so this does too (a DOMParser body would drop
// leading whitespace). The parser's own document is inert: no scripts run, no images load. Made on
// first use: the browser build's Web Workers import this module too, and have no DOMParser
let inert = null;
function inertNode(tag) {
	inert ??= new DOMParser().parseFromString('', 'text/html');
	return inert.createElement(tag);
}
let holder = null;
let decoder = null;
// a src as the DOM reads it: the recording keeps it as written, &amp; and all
const decoded = (src) => {
	decoder ??= inertNode('textarea');
	decoder.innerHTML = src;
	return decoder.value;
};

let file = null;
// line index -> its row: a row costs an HTML parse, and the feed comes again with every new line. A
// line never changes, whoever's feed it shows up in
let built = new Map();
// picture number -> its inline PNG, or null for one that cannot be drawn yet
const urls = new Map();
// picture number -> the <img>s waiting for it. One that cannot be drawn stays hidden and waiting:
// an icon pack dropped on the window later can still draw it
const waiting = new Map();
let pinned = true;
let panel = null;

function panelNode() {
	if (panel) return panel;
	panel = document.getElementById('chat');
	panel.addEventListener('scroll', () => {
		pinned = panel.scrollHeight - (panel.scrollTop + panel.clientHeight) < PIN_TOLERANCE;
	});
	const keepPinned = () => {
		if (pinned) panel.scrollTop = panel.scrollHeight;
	};
	new ResizeObserver(keepPinned).observe(panel);
	// a picture that comes after its row grows the row, not the panel; load does not bubble, so
	// this listens on the way down
	panel.addEventListener('load', keepPinned, true);
	// a link in a recording is a game command or a web page, and a click must not take the viewer
	// somewhere else
	panel.addEventListener('click', (event) => {
		if (event.target.closest('a')) event.preventDefault();
	});
	// egui takes keys only while its canvas has focus, and a click here moves focus to the body:
	// give it back, unless the click selected text to copy. The desktop page has no canvas
	panel.addEventListener('pointerup', () => {
		if (document.getSelection()?.isCollapsed) document.getElementById('map')?.focus({ preventScroll: true });
	});
	return panel;
}

// img is a chat picture's tag, so its src is replaced by the picture's own PNG as soon as there is one
function attachPicture(img, n) {
	img.removeAttribute('src');
	const url = urls.get(n);
	if (url) {
		img.src = url;
		return;
	}
	img.hidden = url === null;
	if (!waiting.has(n)) waiting.set(n, new Set());
	waiting.get(n).add(img);
}

function buildRow(line) {
	const row = document.createElement('div');
	row.className = 'ChatMessage';
	row.title = mmss(line.ms);
	if (!line.html) {
		row.append(line.text);
		return row;
	}
	const pictures = new Map(line.images.map(([src, n]) => [decoded(src), n]));
	holder ??= inertNode('div');
	holder.innerHTML = line.text;
	// before the nodes reach the page: an <img> with a web address would start loading there
	for (const img of holder.querySelectorAll('img')) {
		const src = img.getAttribute('src') ?? '';
		const n = pictures.get(src);
		if (n != null) attachPicture(img, n);
		else if (!src.startsWith(INLINE_PNG)) img.remove();
	}
	row.append(...holder.childNodes);
	return row;
}

function setBadge(row, times) {
	let badge = row.querySelector(':scope > .Chat__badge');
	if (times < 2) {
		badge?.remove();
		return;
	}
	if (!badge) {
		badge = document.createElement('div');
		badge.className = 'Chat__badge';
		row.append(badge);
	}
	badge.textContent = times;
}

// payload: {file, title, lines: [{index, ms, kind, html, text, images: [[src, n]]}]}
export function show(payloadJson) {
	const payload = JSON.parse(payloadJson);
	if (payload.file !== file) {
		file = payload.file;
		built = new Map();
		urls.clear();
		waiting.clear();
	}
	// tgui's getCombinableMessage: a line the same as one of the last few shown, within a few
	// seconds of that one's first time, counts on its badge instead of showing again
	const shown = [];
	for (const line of payload.lines) {
		const same = shown.slice(-COMBINE_MAX_MESSAGES).findLast((was) =>
			was.line.html === line.html && was.line.text === line.text
			&& line.ms < was.line.ms + COMBINE_MAX_TIME_WINDOW);
		if (same) same.times += 1;
		else shown.push({ line, times: 1 });
	}
	const title = document.createElement('h3');
	title.className = 'Chat__title';
	title.textContent = payload.title;
	const kept = new Map();
	const rows = shown.map(({ line, times }) => {
		const row = built.get(line.index) ?? buildRow(line);
		setBadge(row, times);
		kept.set(line.index, row);
		return row;
	});
	built = kept;
	const node = panelNode();
	node.replaceChildren(title, ...rows);
	if (pinned) node.scrollTop = node.scrollHeight;
}

export function picture(n, url) {
	urls.set(n, url);
	const imgs = waiting.get(n);
	if (!imgs) return;
	for (const img of imgs) {
		img.hidden = !url;
		if (url) img.src = url;
	}
	if (url) waiting.delete(n);
}

// The browser's panel over the egui panel's rect, in CSS pixels; a zero width hides it
export function place(x, y, width, height) {
	const node = panelNode();
	node.hidden = width <= 0;
	Object.assign(node.style, { left: `${x}px`, top: `${y}px`, width: `${width}px`, height: `${height}px` });
}
