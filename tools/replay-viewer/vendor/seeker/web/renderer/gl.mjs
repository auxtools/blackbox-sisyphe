// WebGL2 plumbing shared by the renderer's parts: programs, the blend states of the six blend
// modes, surfaces (render targets the size of the frame) and full-surface shader passes.
//
// Surfaces are premultiplied RGBA8 textures, as the reference client's render targets are, one
// texel a map pixel; GL's rows run bottom-up, so a surface's texel (x, y) is map pixel
// (frame x0 + x, frame y0 + y) with y up, as the draw list counts.

// Shader failures since the page loaded (every renderer's, every context's): a driver that rejects a
// program rejects it every time, so each program is compiled once and its failure kept (passes.mjs,
// scale.mjs, sprites.mjs) and counted here for client_stats (web/stats.mjs: glFail, glFailN).
// codes: code -> times seen; first: the first code (the most telling: later ones may follow from it).
export const shaderFailures = { n: 0, first: null, codes: new Map() };

// A failure as a short code that carries no data of anyone's: "<program>.<stage>:<log>", the
// program's family (its key up to '|', letters and '-' only), the stage (vs, fs, link, lost: the
// context was gone), the driver's log's first 80 characters with digits as #, only letters and a
// little punctuation kept ("empty": the driver said nothing). gate/src/clientstats.mjs keeps only
// this shape.
export function shaderCode(key, stage, log) {
  const fam = String(key ?? '').split('|')[0].toLowerCase().replace(/[^a-z-]/g, '').slice(0, 16) || 'other';
  let l = String(log ?? '').replace(/\d+/g, '#').replace(/\s+/g, ' ').replace(/[^A-Za-z#:;.,'()_ <>=!+*/-]/g, '').trim().slice(0, 80).trim();
  if (!l) l = 'empty';
  return `${fam}.${stage}:${l}`;
}
export class ShaderError extends Error {
  constructor(code, detail) { super(`shader: ${code}`); this.name = 'ShaderError'; this.code = code; this.detail = detail; }
}
function failed(code, detail) {
  shaderFailures.n++;
  shaderFailures.first ??= code;
  shaderFailures.codes.set(code, (shaderFailures.codes.get(code) || 0) + 1);
  try { console.warn(`WebGL ${code}${detail ? `\n${detail}` : ''}`); } catch { /* no console */ }
  return new ShaderError(code, detail);
}

// compiled vertex shaders by source, per context: every pass program shares the passes' one
const vsCache = new WeakMap();

// (a new renderer on a context, a restored one too: its shaders made again)
export const forgetShaders = (gl) => vsCache.delete(gl);

// compile(gl, vs, fs, names, key) -> {p, u}; throws a ShaderError (counted in shaderFailures) when
// the driver rejects it or the context is gone. Callers keep the failure: never compile a failed
// program again (each try is a driver compile, every frame otherwise).
export function compile(gl, vs, fs, names = [], key = '?') {
  const lost = () => (gl.isContextLost?.() ? failed(shaderCode(key, 'lost', ''), null) : null);
  const sh = (type, src, stage) => {
    const s = gl.createShader(type);
    if (!s) throw lost() || failed(shaderCode(key, stage, 'no shader object'), null);
    gl.shaderSource(s, src); gl.compileShader(s);
    if (!gl.getShaderParameter(s, gl.COMPILE_STATUS)) {
      const log = gl.getShaderInfoLog(s);
      gl.deleteShader(s);
      throw lost() || failed(shaderCode(key, stage, log), `${log}\n${src.split('\n').map((l, i) => `${i + 1}: ${l}`).join('\n')}`);
    }
    return s;
  };
  let vsc = vsCache.get(gl);
  if (!vsc) vsCache.set(gl, (vsc = new Map()));
  let v = vsc.get(vs);
  if (v instanceof Error) throw v;
  if (!v) { try { v = sh(gl.VERTEX_SHADER, vs, 'vs'); } catch (e) { vsc.set(vs, e); throw e; } vsc.set(vs, v); }
  const f = sh(gl.FRAGMENT_SHADER, fs, 'fs');
  const p = gl.createProgram();
  if (!p) { gl.deleteShader(f); throw lost() || failed(shaderCode(key, 'link', 'no program object'), null); }
  gl.attachShader(p, v); gl.attachShader(p, f);
  gl.linkProgram(p);
  const ok = gl.getProgramParameter(p, gl.LINK_STATUS);
  // (the fragment shader isn't needed once linked: freed with the program)
  gl.detachShader(p, f); gl.deleteShader(f);
  if (!ok) {
    const log = gl.getProgramInfoLog(p);
    gl.deleteProgram(p);
    throw lost() || failed(shaderCode(key, 'link', log), log);
  }
  const u = {};
  for (const n of names) u[n] = gl.getUniformLocation(p, n);
  return { p, u };
}

// The blend modes (the appearance's blend_mode) on premultiplied colour, as our CPU compositor
// (core/render/compose.mjs blendPixel) does them: colour and alpha separately.
//   0, 1 default/overlay: src + dst (1 - srcA); alpha the same
//   2 add:       src + dst;                 alpha srcA (1 - dstA) + dstA
//   3 subtract:  dst - src;                 alpha kept
//   4 multiply:  src * dst + dst (1 - srcA) (src as the draw gives it: straight for an icon,
//                premultiplied for a surface); alpha kept
//   5 inset overlay: src + dst (1 - srcA);  alpha kept
export function setBlend(gl, mode) {
  switch (mode) {
    case 2: gl.blendEquation(gl.FUNC_ADD); gl.blendFuncSeparate(gl.ONE, gl.ONE, gl.ONE_MINUS_DST_ALPHA, gl.ONE); return;
    case 3: gl.blendEquationSeparate(gl.FUNC_REVERSE_SUBTRACT, gl.FUNC_ADD); gl.blendFuncSeparate(gl.ONE, gl.ONE, gl.ZERO, gl.ONE); return;
    case 4: gl.blendEquation(gl.FUNC_ADD); gl.blendFuncSeparate(gl.DST_COLOR, gl.ONE_MINUS_SRC_ALPHA, gl.ZERO, gl.ONE); return;
    case 5: gl.blendEquation(gl.FUNC_ADD); gl.blendFuncSeparate(gl.ONE, gl.ONE_MINUS_SRC_ALPHA, gl.ZERO, gl.ONE); return;
    default: gl.blendEquation(gl.FUNC_ADD); gl.blendFuncSeparate(gl.ONE, gl.ONE_MINUS_SRC_ALPHA, gl.ONE, gl.ONE_MINUS_SRC_ALPHA);
  }
}

export function nearest(gl) {
  gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MIN_FILTER, gl.NEAREST);
  gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MAG_FILTER, gl.NEAREST);
  gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_WRAP_S, gl.CLAMP_TO_EDGE);
  gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_WRAP_T, gl.CLAMP_TO_EDGE);
}

// A pool of surfaces of one size (w x h texels): get() a cleared-on-request one, put() it back.
// Each: {tex, fb, w, h, id}. resize() drops them all when the frame's size changes.
export function createSurfacePool(gl) {
  let w = 0, h = 0, free = [], all = [], made = 0;
  const make = () => {
    // (the active unit's texture put back after: the sprites keep track of what each unit holds
    // (sprites.mjs bind) and skip binding what they think is there; left at null, the next draw
    // from that unit's texture (the atlas, mostly) sampled nothing: opaque black)
    const was = gl.getParameter(gl.TEXTURE_BINDING_2D);
    const tex = gl.createTexture();
    gl.bindTexture(gl.TEXTURE_2D, tex);
    gl.texImage2D(gl.TEXTURE_2D, 0, gl.RGBA8, w, h, 0, gl.RGBA, gl.UNSIGNED_BYTE, null);
    nearest(gl);
    gl.bindTexture(gl.TEXTURE_2D, was);
    const fb = gl.createFramebuffer();
    gl.bindFramebuffer(gl.FRAMEBUFFER, fb);
    gl.framebufferTexture2D(gl.FRAMEBUFFER, gl.COLOR_ATTACHMENT0, gl.TEXTURE_2D, tex, 0);
    gl.bindFramebuffer(gl.FRAMEBUFFER, null);
    const s = { tex, fb, w, h, id: ++made };
    all.push(s);
    return s;
  };
  return {
    resize(nw, nh) {
      if (nw === w && nh === h) return;
      for (const s of all) { gl.deleteTexture(s.tex); gl.deleteFramebuffer(s.fb); }
      all = []; free = []; w = nw; h = nh;
    },
    get() { return free.pop() || make(); },
    // (every surface free again: a frame that threw midway kept some out; nothing outlives a frame)
    reclaim() { free = all.slice(); },
    put(s) { if (s && s.w === w && s.h === h) free.push(s); },
    size: () => [w, h],
    count: () => all.length,
    bytes: () => all.length * w * h * 4,
  };
}
