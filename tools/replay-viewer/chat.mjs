// The chat panel: the followed player's own chat log up to the tick shown, or the feed everyone
// can read with the free camera. The game's HTML is rebuilt from an allowlist of tags and
// attributes and styled by chat.css, the game's own tgui chat styles.
import { timed } from './stats.mjs';

const MIN_GAP_MS = 250;

// a recording can come from any server, so nothing but these gets through: no scripts, no
// handlers, no links. An <img> is rebuilt by pictureOf, never with a src the recording chose
// unless that src is an inline PNG, which cannot load anything
const KEEP = new Set(['span', 'div', 'p', 'b', 'i', 'u', 's', 'em', 'strong', 'small', 'big', 'tt', 'sub', 'sup',
	'center', 'font', 'br', 'hr', 'a', 'h1', 'h2', 'h3', 'h4', 'h5', 'h6', 'ul', 'ol', 'li',
	'table', 'tbody', 'tr', 'td', 'th']);
const DROP = new Set(['script', 'style', 'iframe', 'object', 'embed', 'link', 'meta', 'template', 'svg', 'math']);
const COLOR = /^#[0-9a-f]{3,8}$|^[a-z]{3,20}$/i;
const INLINE_PNG = 'data:image/png;base64,';

function copyAttrs(from, to) {
	const classes = from.getAttribute('class');
	if (classes) to.className = classes.replace(/[^\w -]/g, '');
	if (from.localName !== 'font') return;
	const color = from.getAttribute('color');
	if (color && COLOR.test(color)) to.setAttribute('color', color);
}

// pictureOf(src) -> an <img> to show for that src, or null
function cleanInto(parent, source, pictureOf) {
	for (const node of source.childNodes) {
		if (node.nodeType === Node.TEXT_NODE) {
			parent.append(node.textContent);
			continue;
		}
		if (node.nodeType !== Node.ELEMENT_NODE || DROP.has(node.localName)) continue;
		if (node.localName === 'img') {
			const img = pictureOf(node.getAttribute('src') ?? '');
			if (img) {
				copyAttrs(node, img);
				parent.append(img);
			}
			continue;
		}
		if (!KEEP.has(node.localName)) {
			cleanInto(parent, node, pictureOf);
			continue;
		}
		const out = document.createElement(node.localName);
		copyAttrs(node, out);
		cleanInto(out, node, pictureOf);
		parent.append(out);
	}
}

// milliseconds as m:ss
export const mmss = (ms) => {
	const s = Math.max(0, Math.floor(ms / 1000));
	return `${Math.floor(s / 60)}:${String(s % 60).padStart(2, '0')}`;
};

// ask: main.mjs's line to the worker. label: the name to show for a ckey, which is the alias until
// the recording's key is entered. pictureUrl(n): chat_pictures.mjs's url
export function createChat(panel, firstMs, ask, label, pictureUrl) {
	// tgui sets a message's html with innerHTML on a div, so this does too (a DOMParser body would
	// drop leading whitespace). The parser's own document is inert: no scripts run, no images load.
	// Line breaks come from the panel's white-space: pre-wrap in index.html, as in tgui's ChatPanel.
	const inert = new DOMParser().parseFromString('', 'text/html');
	const holder = inert.createElement('div');
	const decoder = inert.createElement('textarea');
	// a src as the DOM reads it: the recording keeps it as written, &amp; and all
	const decoded = (src) => {
		decoder.innerHTML = src;
		return decoder.value;
	};
	const appendMessage = (row, html, images) => {
		const pictures = new Map(Object.entries(images).map(([src, n]) => [decoded(src), n]));
		holder.innerHTML = html;
		cleanInto(row, holder, (src) => {
			const n = pictures.get(src);
			if (n == null && !src.startsWith(INLINE_PNG)) return null;
			const img = document.createElement('img');
			if (n == null) img.src = src;
			else pictureUrl(n).then((url) => (url ? (img.src = url) : img.remove()));
			return img;
		});
	};
	let shown = null, busy = false, lastAsked = 0;
	// line index -> its row, for the lines on screen: a row costs an HTML parse and the allowlist
	// walk, and playback asks again every MIN_GAP_MS for mostly the same lines. A line never
	// changes, whoever's feed it shows up in
	let built = new Map();

	function render(lines, ckey) {
		const title = document.createElement('h3');
		title.textContent = label(ckey) ?? 'everyone';
		const kept = new Map();
		const rows = lines.map((line) => {
			let row = built.get(line.index);
			if (!row) {
				row = document.createElement('div');
				row.className = 'ChatMessage';
				const time = document.createElement('time');
				time.textContent = mmss(line.time_ms - firstMs);
				row.append(time);
				appendMessage(row, line.text, line.images);
			}
			kept.set(line.index, row);
			return row;
		});
		built = kept;
		panel.replaceChildren(title, ...rows);
		panel.scrollTop = panel.scrollHeight;
	}

	// asks again at most every MIN_GAP_MS, and only when the tick, the feed or the name shown changed
	return function update(seq, ckey) {
		const key = `${seq} ${label(ckey) ?? ''}`;
		const now = performance.now();
		if (key === shown || busy || now - lastAsked < MIN_GAP_MS) return;
		busy = true;
		lastAsked = now;
		ask('chat', seq, ckey)
			.then((lines) => {
				timed('chat render', () => render(lines, ckey));
				shown = key;
			})
			.catch((err) => console.error(err))
			.finally(() => { busy = false; });
	};
}
