// Where the page's and the worker's time goes, for profile.py: name -> [count, total ms, max ms].
// The page and the worker each keep their own copy.
export const stats = {};

export function note(name, ms) {
	stats[name] ??= [0, 0, 0];
	const s = stats[name];
	s[0]++;
	s[1] += ms;
	s[2] = Math.max(s[2], ms);
}

// runs `fn` and notes how long it took, async or not
export function timed(name, fn) {
	const t = performance.now();
	const out = fn();
	if (out instanceof Promise) return out.finally(() => note(name, performance.now() - t));
	note(name, performance.now() - t);
	return out;
}
