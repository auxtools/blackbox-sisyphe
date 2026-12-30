// Shader passes over surfaces (the filters' work): a quad over a rectangle of the frame (map
// pixels, y up) into a target surface, with a fragment shader of the filter's own. Programs are
// compiled once per renderer, by key.
//
// A pass's fragment shader gets `in vec2 v_map` (the map pixel's centre, y up) and the uniform
// `u_frame` (vec4: the frame's x0, y0, w, h in map pixels): a frame surface's texel for v_map is
// ivec2(floor(v_map - u_frame.xy)). Write `out vec4 o` (premultiplied).
import { compile, setBlend } from './gl.mjs';

const VS = `#version 300 es
layout(location=0) in vec2 a_corner;
uniform vec4 u_rect;   // x0, y0, x1, y1 (map pixels): the quad
uniform vec4 u_view;   // the target's x0, y0, 2 / w, 2 / h (map pixels)
out vec2 v_map;
void main() {
  vec2 p = mix(u_rect.xy, u_rect.zw, a_corner);
  v_map = p;
  gl_Position = vec4((p.x - u_view.x) * u_view.z - 1.0, (p.y - u_view.y) * u_view.w - 1.0, 0.0, 1.0);
}`;

// the header every pass shader starts with
export const PASS_HEAD = `#version 300 es
precision highp float;
precision highp int;
in vec2 v_map;
uniform vec4 u_frame;
out vec4 o;
ivec2 texelOf(vec2 p) { return ivec2(floor(p - u_frame.xy)); }
`;

export function createPasses(gl, sprites) {
  const vao = gl.createVertexArray();
  gl.bindVertexArray(vao);
  const quad = gl.createBuffer();
  gl.bindBuffer(gl.ARRAY_BUFFER, quad);
  gl.bufferData(gl.ARRAY_BUFFER, new Float32Array([0, 0, 1, 0, 0, 1, 1, 1]), gl.STATIC_DRAW);
  gl.enableVertexAttribArray(0);
  gl.vertexAttribPointer(0, 2, gl.FLOAT, false, 0, 0);
  gl.bindVertexArray(null);
  const programs = new Map();
  let frame = null, count = 0;

  // a program by key (fs: a fragment shader starting with PASS_HEAD; names: its uniforms). One the
  // driver rejects is compiled once: kept as {failed: code}, its passes run as copies (run below)
  const NO_UNIFORMS = new Proxy({}, { get: () => null });
  const program = (key, fs, names = []) => {
    let p = programs.get(key);
    if (!p) {
      try { p = compile(gl, VS, fs, ['u_rect', 'u_view', 'u_frame', ...names], key); } catch (e) { p = { p: null, u: NO_UNIFORMS, failed: e.code || String(e.message || e).slice(0, 100) }; }
      programs.set(key, p);
    }
    return p;
  };
  let failedRuns = 0;

  // a failed program's pass: the source (what the pass reads on unit 0) copied into the target over
  // the rect, as if the filter weren't there (the picture drawn without the effect, not black)
  let readFb = null;
  const copy = (gs, rect, prog, setup) => {
    failedRuns++;
    let src = null;
    try { setup(gl, prog, (k, tex) => { if (k === 0) src = tex; }); } catch { /* (its uniforms: none to set) */ }
    if (!src || src === gs.tex) return;
    const x0 = Math.max(0, Math.floor(rect[0] - frame.x0)), y0 = Math.max(0, Math.floor(rect[1] - frame.y0));
    const x1 = Math.min(gs.w, Math.ceil(rect[2] - frame.x0)), y1 = Math.min(gs.h, Math.ceil(rect[3] - frame.y0));
    if (x1 <= x0 || y1 <= y0) return;
    readFb ??= gl.createFramebuffer();
    gl.bindFramebuffer(gl.READ_FRAMEBUFFER, readFb);
    gl.framebufferTexture2D(gl.READ_FRAMEBUFFER, gl.COLOR_ATTACHMENT0, gl.TEXTURE_2D, src, 0);
    gl.bindFramebuffer(gl.DRAW_FRAMEBUFFER, gs.fb);
    gl.blitFramebuffer(x0, y0, x1, y1, x0, y0, x1, y1, gl.COLOR_BUFFER_BIT, gl.NEAREST);
    gl.framebufferTexture2D(gl.READ_FRAMEBUFFER, gl.COLOR_ATTACHMENT0, gl.TEXTURE_2D, null, 0);
    gl.bindFramebuffer(gl.FRAMEBUFFER, null);
    count++;
  };

  // Draw a quad over rect ([x0, y0, x1, y1] map pixels) into surface gs (a pool surface, or null:
  // the canvas is not a pass target) with program prog. setup(gl, prog, unit) binds its textures
  // (unit(k, tex): texture tex on unit k, uniform sampler k) and uniforms. blend: null (replace)
  // or a blend mode.
  const run = (gs, rect, prog, setup, { blend = null } = {}) => {
    if (!prog.p) { copy(gs, rect, prog, setup); return; }
    gl.bindFramebuffer(gl.FRAMEBUFFER, gs.fb);
    gl.viewport(0, 0, gs.w, gs.h);
    gl.useProgram(prog.p);
    gl.bindVertexArray(vao);
    gl.uniform4f(prog.u.u_rect, rect[0], rect[1], rect[2], rect[3]);
    gl.uniform4f(prog.u.u_view, frame.x0, frame.y0, 2 / gs.w, 2 / gs.h);
    gl.uniform4f(prog.u.u_frame, frame.x0, frame.y0, frame.w, frame.h);
    if (blend == null) gl.disable(gl.BLEND); else { gl.enable(gl.BLEND); setBlend(gl, blend); }
    sprites.unbind(gs.tex);
    setup(gl, prog, (k, tex) => sprites.bindUnit(k, tex));
    gl.drawArrays(gl.TRIANGLE_STRIP, 0, 4);
    gl.bindVertexArray(null);
    gl.enable(gl.BLEND);
    count++;
  };
  return { program, run, setFrame: (f) => { frame = f; count = 0; }, count: () => count, failedRuns: () => failedRuns, failed: () => [...programs].filter(([, p]) => p.failed).map(([k]) => k) };
}

// (the pass vertex shader, for the shader checks: test/web/shaders.mjs)
export const PASS_VS = VS;
