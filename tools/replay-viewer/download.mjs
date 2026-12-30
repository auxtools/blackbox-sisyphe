// Gets a recording's bytes into a Blob that keeps growing, for worker.mjs. It reads the first
// response as it arrives; when a recording is still being written, `tail` then asks the host for
// whatever was appended since. Everything lands in `blob`, and `onChange` runs each time that,
// or the state beside it, changes.

// pieces are gathered up to this size before the Blob is rebuilt from them, so a long download
// makes thousands of reads but only dozens of parts
const PART_BYTES = 1 << 20;
const POLL_MS = 1000;
// the recorder writes at least once a second while the game ticks, so a minute of nothing means
// the game stopped ticking or died; it may still start again, so polling only slows down
const STALL_MS = 60_000;
const STALLED_POLL_MS = 10_000;

const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

export class Download {
	blob = new Blob([]);
	received = 0;
	// (the first response's Content-Length, or null when the host did not send one)
	total = null;
	// the first response has ended; more may follow through `tail`
	finished = false;
	// nothing more will arrive: the host stopped, refused ranges, or `finish` was called
	final = false;
	// a poll brought new bytes after the first response ended
	live = false;
	stalled = false;
	warnings = [];
	#url;
	#onChange;
	#retrying = false;
	#parts = [];
	#waiting = [];
	#waitingBytes = 0;

	constructor(url, onChange) {
		this.#url = url;
		this.#onChange = onChange;
	}

	// Starts the request and returns once the host has answered it, so a wrong URL fails here.
	// The body keeps arriving in the background.
	async begin() {
		const response = await fetch(this.#url, { cache: 'no-store' });
		if (!response.ok) throw new Error(`${this.#url}: ${response.status}`);
		const length = response.headers.get('content-length');
		this.total = length ? Number(length) : null;
		this.#pump(response.body.getReader());
	}

	async #pump(reader) {
		try {
			for (;;) {
				const { done, value } = await reader.read();
				if (done) break;
				this.#add(value);
			}
		} catch (err) {
			this.#stop(`the download stopped: ${err.message}`);
		}
		this.#flush();
		this.finished = true;
		this.#onChange();
	}

	// Polls for appended bytes until `final`. Only for a recording with no End record yet.
	async tail() {
		let lastGrowth = performance.now();
		const checkStalled = () => {
			if (this.stalled || performance.now() - lastGrowth <= STALL_MS) return;
			this.stalled = true;
			this.#onChange();
		};
		while (!this.final) {
			await sleep(this.stalled ? STALLED_POLL_MS : POLL_MS);
			if (this.final) break;
			let response;
			let bytes = null;
			try {
				response = await fetch(this.#url, {
					cache: 'no-store',
					headers: { Range: `bytes=${this.received}-` },
				});
				// (all or nothing: a body that breaks off throws, so `received` never counts half a poll)
				if (response.status === 206) bytes = new Uint8Array(await response.arrayBuffer());
			} catch (err) {
				// a dropped poll costs nothing, since the next one asks from `received` again
				if (!this.#retrying) this.warnings.push(`lost the connection (${err.message}), trying again`);
				this.#retrying = true;
				checkStalled();
				continue;
			}
			this.#retrying = false;
			if (bytes) {
				// (cross-origin, Content-Range is hidden unless the host exposes it, so only a
				// visible one that disagrees counts; the status alone says it starts at `received`)
				const range = response.headers.get('content-range');
				if (range && !range.startsWith(`bytes ${this.received}-`)) {
					this.#stop(NO_RANGES);
					break;
				}
				if (bytes.length > 0) {
					this.#add(bytes);
					this.#flush();
					this.live = true;
					this.stalled = false;
					lastGrowth = performance.now();
					this.#onChange();
					continue;
				}
			} else if (response.status !== 416) {
				// 200 is the whole file again: the host ignored the Range header
				this.#stop(NO_RANGES);
				break;
			}
			checkStalled();
		}
	}

	// the recording is complete (its End record came), so stop polling
	finish() {
		this.final = true;
		this.#onChange();
	}

	#stop(warning) {
		this.warnings.push(warning);
		this.final = true;
		this.#onChange();
	}

	#add(bytes) {
		this.received += bytes.length;
		this.#waiting.push(bytes);
		this.#waitingBytes += bytes.length;
		if (this.#waitingBytes >= PART_BYTES) {
			this.#flush();
			this.#onChange();
		}
	}

	#flush() {
		if (this.#waiting.length === 0) return;
		this.#parts.push(new Blob(this.#waiting));
		this.#waiting = [];
		this.#waitingBytes = 0;
		this.blob = new Blob(this.#parts);
	}
}

const NO_RANGES = "the host does not answer Range requests, so this recording can't be followed live";
