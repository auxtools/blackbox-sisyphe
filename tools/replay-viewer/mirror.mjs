// What the worker has given the page so far. A frame answer carries only the appearances, atoms
// and images that are new to the page or changed (crates/replay-view/src/sent.rs keeps the same
// list on the worker's side), plus every id it shows; this keeps the bodies and fills each answer
// back in. Most of a tick is the same as the one before: a busy round's answers went from 2.5 MB
// to tens of KB.
import { appearanceOf } from './replay_world.mjs';

export function createMirror() {
	// appearances as the worker sent them, and as appearanceOf converted them
	return { atoms: new Map(), images: new Map(), appearances: new Map(), converted: new Map() };
}

// Takes the bodies in. Every answer has to come through here the moment it arrives, before
// anything that can throw, or the worker goes on thinking the page has bodies it never kept.
export function takeIn(mirror, answer) {
	for (const atom of answer.atoms) mirror.atoms.set(`${atom.kind}:${atom.slot}`, atom);
	for (const image of answer.images) mirror.images.set(image.id, image);
	for (const [id, body] of Object.entries(answer.appearances)) {
		mirror.appearances.set(Number(id), body);
		mirror.converted.delete(Number(id));
	}
}

// The answer whole, the way ReplayWorld reads it. Only once its icons' tables are loaded: an icon
// whose table is null converts to no icon, and a table never changes once set, so a converted
// appearance stays right. Each world gets its own Map, so taking in the next answer (a seek
// fetches several) never changes the one on screen.
export function whole(mirror, answer, tables) {
	const appearances = new Map(answer.shown.map((id) => {
		let converted = mirror.converted.get(id);
		if (!converted) {
			converted = appearanceOf(mirror.appearances.get(id), tables);
			mirror.converted.set(id, converted);
		}
		return [id, converted];
	}));
	return {
		...answer,
		atoms: answer.atom_keys.map((key) => mirror.atoms.get(key)),
		images: answer.image_ids.map((id) => mirror.images.get(id)),
		appearances,
	};
}
