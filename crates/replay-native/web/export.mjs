// Browser H.264 video encoding via WebCodecs (`VideoEncoder` + `VideoFrame`)
// and `<a download>` Blob saving (works from eframe's `requestAnimationFrame`
// loop across Chromium, Firefox, and embedded webviews without user-gesture
// expiry).

export function webcodecs_supported() {
	return typeof VideoEncoder === "function" && typeof VideoFrame === "function";
}

function splitAnnexB(bytes) {
	const starts = [];
	let i = 0;
	while (i + 3 <= bytes.length) {
		if (i + 4 <= bytes.length && bytes[i] === 0 && bytes[i + 1] === 0 && bytes[i + 2] === 0 && bytes[i + 3] === 1) {
			starts.push([i, i + 4]);
			i += 4;
		} else if (bytes[i] === 0 && bytes[i + 1] === 0 && bytes[i + 2] === 1) {
			starts.push([i, i + 3]);
			i += 3;
		} else {
			i += 1;
		}
	}
	const nalus = [];
	for (let k = 0; k < starts.length; k++) {
		const start = starts[k][1];
		const end = k + 1 < starts.length ? starts[k + 1][0] : bytes.length;
		if (start < end) {
			nalus.push(bytes.subarray(start, end));
		}
	}
	return nalus;
}

function ensureAvccFromAnnexB(session) {
	let sps = null;
	let pps = null;
	for (let c = 0; c < session.chunks.length; c++) {
		const nalus = splitAnnexB(session.chunks[c]);
		if (nalus.length === 0) continue;
		let total = 0;
		for (const n of nalus) total += 4 + n.length;
		const out = new Uint8Array(total);
		const view = new DataView(out.buffer);
		let pos = 0;
		for (const n of nalus) {
			const kind = n[0] & 0x1f;
			if (kind === 7 && !sps) sps = n.slice();
			if (kind === 8 && !pps) pps = n.slice();
			view.setUint32(pos, n.length, false);
			out.set(n, pos + 4);
			pos += 4 + n.length;
		}
		session.chunks[c] = out;
		session.metas[c * 4] = out.byteLength;
	}
	if (!sps || !pps || sps.length < 4) {
		throw new Error("H.264 encoder omitted avcC decoder description and SPS/PPS");
	}
	const avcc = new Uint8Array(11 + sps.length + pps.length);
	let p = 0;
	avcc[p++] = 1;
	avcc[p++] = sps[1];
	avcc[p++] = sps[2];
	avcc[p++] = sps[3];
	avcc[p++] = 0xff;
	avcc[p++] = 0xe1;
	avcc[p++] = (sps.length >> 8) & 0xff;
	avcc[p++] = sps.length & 0xff;
	avcc.set(sps, p);
	p += sps.length;
	avcc[p++] = 1;
	avcc[p++] = (pps.length >> 8) & 0xff;
	avcc[p++] = pps.length & 0xff;
	avcc.set(pps, p);
	session.avcc = avcc;
}

async function pickEncoderConfig(width, height, fps, bitrate) {
	const pixels = width * height;
	const preferredLevel = pixels > 2073600 ? "34" : pixels > 921600 || fps > 30 ? "2a" : "28";
	const levels = [preferredLevel, "33", "34", "2a", "28", "1f"];
	const profiles = ["6400", "4d00", "42e0", "4200"];
	const accels = ["prefer-hardware", "no-preference"];

	for (const hardwareAcceleration of accels) {
		for (const profile of profiles) {
			for (const level of levels) {
				const config = {
					codec: `avc1.${profile}${level}`,
					width,
					height,
					bitrate,
					framerate: fps,
					avc: { format: "avc" },
					hardwareAcceleration,
				};
				try {
					const res = await VideoEncoder.isConfigSupported(config);
					if (res && res.supported) {
						return res.config || config;
					}
				} catch (_) {
					// Unsupported profile/level combination on this browser.
				}
			}
		}
	}
	throw new Error(
		`This browser could not configure an H.264 encoder for ${width}x${height} at ${fps} fps`
	);
}

export async function create_encoder(width, height, fps, bitrate) {
	const config = await pickEncoderConfig(width, height, fps, bitrate);
	const session = {
		chunks: [],
		// Packed 4 numbers per chunk: [byteLen, timestampUs, durationUs, isKey (1|0)]
		metas: [],
		avcc: null,
		error: null,
		waiters: [],
		encoder: null,
	};
	const wakeWaiters = () => {
		const list = session.waiters.splice(0);
		for (const fn of list) fn();
	};
	const encoder = new VideoEncoder({
		output(chunk, meta) {
			if (!session.avcc && meta && meta.decoderConfig && meta.decoderConfig.description) {
				const desc = meta.decoderConfig.description;
				session.avcc = desc instanceof ArrayBuffer
					? new Uint8Array(desc.slice(0))
					: new Uint8Array(desc.buffer.slice(desc.byteOffset, desc.byteOffset + desc.byteLength));
			}
			const data = new Uint8Array(chunk.byteLength);
			chunk.copyTo(data);
			session.chunks.push(data);
			session.metas.push(
				data.byteLength,
				chunk.timestamp,
				chunk.duration || 0,
				chunk.type === "key" ? 1 : 0,
			);
		},
		error(err) {
			session.error = String((err && err.message) || err || "VideoEncoder error");
			wakeWaiters();
		},
	});
	encoder.addEventListener("dequeue", wakeWaiters);
	encoder.configure(config);
	session.encoder = encoder;
	return session;
}

export async function encode_rgba(session, rgbaBytes, width, height, timestampUs, durationUs, keyFrame) {
	if (session.error) {
		throw new Error(session.error);
	}
	const frame = new VideoFrame(rgbaBytes, {
		format: "RGBA",
		codedWidth: width,
		codedHeight: height,
		timestamp: timestampUs,
		duration: durationUs,
	});
	try {
		session.encoder.encode(frame, { keyFrame });
	} finally {
		frame.close();
	}
	while (!session.error && session.encoder.encodeQueueSize > 8) {
		await new Promise((resolve) => {
			let settled = false;
			const done = () => {
				if (!settled) {
					settled = true;
					resolve();
				}
			};
			session.waiters.push(done);
			setTimeout(done, 40);
		});
	}
	if (session.error) {
		throw new Error(session.error);
	}
}

export async function flush_encoder(session) {
	if (session.error) {
		throw new Error(session.error);
	}
	await session.encoder.flush();
	if (session.error) {
		throw new Error(session.error);
	}
	try {
		session.encoder.close();
	} catch (_) {}
	if ((!session.avcc || session.avcc.length === 0) && session.chunks.length > 0) {
		ensureAvccFromAnnexB(session);
	}
}

export function session_avcc(session) {
	return session.avcc || new Uint8Array(0);
}

export function session_metas(session) {
	return Float64Array.from(session.metas);
}

export function save_mp4_download(session, filename, headerBytes) {
	const name = filename || "clip.mp4";
	const blob = new Blob([headerBytes, ...session.chunks], { type: "video/mp4" });
	session.chunks = [];
	const url = URL.createObjectURL(blob);
	const link = document.createElement("a");
	link.href = url;
	link.download = name;
	document.body.appendChild(link);
	link.click();
	link.remove();
	setTimeout(() => URL.revokeObjectURL(url), 60_000);
	return name;
}

export function abort_encoder(session) {
	if (!session) return;
	session.chunks = [];
	session.metas = [];
	try {
		if (session.encoder && session.encoder.state !== "closed") {
			session.encoder.close();
		}
	} catch (_) {}
}

export function yield_macrotask() {
	return new Promise((resolve) => {
		const ch = new MessageChannel();
		ch.port1.onmessage = () => resolve();
		ch.port2.postMessage(null);
	});
}
