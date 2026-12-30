// The camera: the tile at the centre of the view (from 0, y up, fractions allowed), its level,
// its zoom (screen pixels a map pixel; zoomed once someone picked it) and the ckey whose mob it
// follows, if any. Dragging, the
// keys and the level keys switch to the free camera from wherever it is; the wheel zooms around
// the cursor.
const MIN_ZOOM = 0.5, MAX_ZOOM = 8;
const PAN = {
	ArrowLeft: [-1, 0], KeyA: [-1, 0],
	ArrowRight: [1, 0], KeyD: [1, 0],
	ArrowUp: [0, 1], KeyW: [0, 1],
	ArrowDown: [0, -1], KeyS: [0, -1],
};

export function createCamera(canvas, tile) {
	const cam = { x: 0, y: 0, z: 0, zoom: 1, zoomed: false, follow: null, maxz: 1 };
	let drag = null;

	canvas.addEventListener('pointerdown', (e) => {
		drag = { x: e.clientX, y: e.clientY };
		canvas.setPointerCapture(e.pointerId);
	});
	canvas.addEventListener('pointermove', (e) => {
		if (!drag) return;
		cam.follow = null;
		cam.x -= (e.clientX - drag.x) / (cam.zoom * tile);
		cam.y += (e.clientY - drag.y) / (cam.zoom * tile);
		drag = { x: e.clientX, y: e.clientY };
	});
	canvas.addEventListener('pointerup', () => { drag = null; });
	canvas.addEventListener('wheel', (e) => {
		e.preventDefault();
		const box = canvas.getBoundingClientRect();
		const zoom = Math.min(MAX_ZOOM, Math.max(MIN_ZOOM, cam.zoom * (e.deltaY < 0 ? 1.25 : 0.8)));
		// the map point under the cursor stays under it (following, the mob stays centred instead)
		if (!cam.follow) {
			const px = e.clientX - box.left - box.width / 2, py = box.height / 2 - (e.clientY - box.top);
			cam.x += px / (cam.zoom * tile) - px / (zoom * tile);
			cam.y += py / (cam.zoom * tile) - py / (zoom * tile);
		}
		cam.zoom = zoom;
		cam.zoomed = true;
	}, { passive: false });
	addEventListener('keydown', (e) => {
		if (e.target instanceof HTMLInputElement || e.target instanceof HTMLSelectElement) return;
		const pan = PAN[e.code];
		const level = { PageUp: 1, PageDown: -1 }[e.code];
		if (!pan && !level) return;
		e.preventDefault();
		cam.follow = null;
		if (pan) {
			cam.x += pan[0];
			cam.y += pan[1];
		} else cam.z = Math.min(cam.maxz - 1, Math.max(0, cam.z + level));
	});
	return cam;
}
