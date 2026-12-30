// A replay or icon worker, by ?kind=. Messages that come before the
// WebAssembly is ready wait in `early`; worker_main takes them first.
const early = [];
self.onmessage = (event) => early.push(event.data);
const { default: init, worker_main } = await import("./pkg/replay-native.js");
await init();
worker_main(new URL(import.meta.url).searchParams.get("kind"), early);
