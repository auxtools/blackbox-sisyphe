// The GPU's time for a frame, where the browser offers it (EXT_disjoint_timer_query_webgl2:
// Chromium and Firefox on most desktops and Android; not Safari, not SwiftShader everywhere).
//   const gpu = createGpuTimer(gl, { onResult(ms) {} })
//   gpu.begin(); ...draw calls...; gpu.end();   // once per frame, around the whole draw
//   gpu.last()      the newest frame's GPU time in ms, or null (none yet, or not supported)
//   gpu.supported   false: begin/end do nothing, last() stays null
//   gpu.pending     queries in flight
// A frame's result is read a few frames later, when the GPU says it's ready: never waited for
// (no stall). Query objects are recycled; at most MAX_PENDING are in flight (more frames go
// untimed until results come back). A disjoint event (the GPU's clock jumped: power state, another
// context) throws away what is in flight. Nested or unbalanced begin/end calls are ignored.

const MAX_PENDING = 8;

export function createGpuTimer(gl, { onResult = null } = {}) {
  const ext = gl && typeof gl.getExtension === 'function' ? gl.getExtension('EXT_disjoint_timer_query_webgl2') : null;
  if (!ext || typeof gl.createQuery !== 'function') return { supported: false, begin() {}, end() {}, poll() {}, last: () => null, results: 0, pending: 0, dispose() {} };
  const free = [], pending = [];
  let active = null, last = null, results = 0;

  // read finished queries, oldest first (they finish in order); stop at the first not ready
  function poll() {
    if (!pending.length) return;
    if (gl.getParameter(ext.GPU_DISJOINT_EXT)) { free.push(...pending.splice(0)); return; }
    while (pending.length && gl.getQueryParameter(pending[0], gl.QUERY_RESULT_AVAILABLE)) {
      const q = pending.shift();
      const ns = gl.getQueryParameter(q, gl.QUERY_RESULT);
      free.push(q);
      if (Number.isFinite(ns)) {
        last = +(ns / 1e6).toFixed(3); results++;
        if (onResult) onResult(last);
      }
    }
  }
  return {
    supported: true,
    poll,
    begin() {
      if (active) return;
      poll();
      if (pending.length >= MAX_PENDING) return;
      const q = free.pop() || gl.createQuery();
      if (!q) return;
      gl.beginQuery(ext.TIME_ELAPSED_EXT, q);
      active = q;
    },
    end() {
      if (!active) return;
      gl.endQuery(ext.TIME_ELAPSED_EXT);
      pending.push(active);
      active = null;
    },
    last: () => last,
    get results() { return results; },
    get pending() { return pending.length; },
    dispose() {
      if (active) { gl.endQuery(ext.TIME_ELAPSED_EXT); pending.push(active); active = null; }
      for (const q of [...free.splice(0), ...pending.splice(0)]) gl.deleteQuery(q);
    },
  };
}

// the GPU's name, short (for the numbers: client_stats): the unmasked renderer string where the
// browser gives it (WEBGL_debug_renderer_info), else gl.RENDERER; ANGLE's wrapping, PCI ids and
// API names dropped. 'ANGLE (Intel, Mesa Intel(R) UHD Graphics 620 (KBL GT2), OpenGL 4.6)' ->
// 'Intel UHD Graphics 620 (KBL GT2)'; Safari says 'Apple GPU'.
export function gpuName(gl) {
  let raw = '';
  try {
    const info = gl.getExtension('WEBGL_debug_renderer_info');
    raw = String((info && gl.getParameter(info.UNMASKED_RENDERER_WEBGL)) || gl.getParameter(gl.RENDERER) || '');
  } catch { raw = ''; }
  return shortGpu(raw);
}
export function shortGpu(raw) {
  let s = String(raw || '').trim();
  const angle = /^ANGLE \((.*)\)$/.exec(s);
  if (angle) { const parts = angle[1].split(', '); s = parts.length > 1 ? parts[1] : parts[0]; }
  s = s.replace(/^ANGLE Metal Renderer:\s*/i, '').replace(/^Vulkan [\d.]+ \((.*)\)$/, '$1').replace(/\s*\(0x[0-9a-f]+\)/gi, '')
    .replace(/\s*Direct3D.*$/i, '').replace(/\s*,?\s*OpenGL.*$/i, '').replace(/\((R|TM)\)/gi, '').replace(/^Mesa\s+/i, '');
  s = s.replace(/[^\w .+\-()/]/g, '').replace(/\s+/g, ' ').trim();
  return s.slice(0, 40) || null;
}
