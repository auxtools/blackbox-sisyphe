// The frame's last step: the composed picture (one texel a map pixel, the root surface) scaled to the
// canvas with the player's choice of filter (Options > View > Scaling, web/app.mjs). One pass over
// the canvas, a fragment a device pixel: where it falls on the frame (p, in texels) and the texels
// around it give its colour. Nearest is drawn by index.mjs as before (the sprite program's quad);
// everything else is this pass. Picking is untouched (pick.mjs: its own id pass on the geometry).
//
//   bilinear  the four texels around p, weighted
//   sharp     sharp bilinear: as if the picture were first scaled up by the whole factor under the
//             zoom (nearest) and that then linearly to the canvas: texel interiors stay solid, only
//             a band one prescaled pixel wide at each texel edge is mixed
//   scale2x   EPX / Scale2x (Andrea Mazzoleni's AdvMAME2x rules): each texel made 2x2 from its four
//             neighbours, a corner taking a neighbour's colour where two neighbours meeting at it agree
//             and the other two don't; that 2x picture then nearest to the canvas
//   scale3x   Scale3x (AdvMAME3x): the same idea at 3x3 from the eight neighbours
//   xbr       an xBR-style edge-directed filter (after Hyllian's xBR "level 2", written here from the
//             algorithm's description): at each texel corner, the colour differences along the two
//             diagonals (weighted YUV) say whether an edge runs across the corner; if so the corner is
//             cut by a 45-degree line (or a shallow or steep 2:1 one where the next texels continue
//             it) and painted the closer neighbour's colour, antialiased over one device pixel. Flat
//             areas and straight edges are left as they are
//   mmpx      MMPX (Morgan McGuire and Mara Gagiu, "MMPX Style-Preserving Pixel-Art Magnification",
//             JCGT 10(2), 2021; their reference code is MIT-licensed, Copyright 2020 Morgan McGuire &
//             Mara Gagiu, https://opensource.org/licenses/MIT): its 2x rules (1:1 slopes,
//             intersections, 2:1 slopes) ported to this pass, y flipped (our texel rows go up); the 2x
//             picture then nearest to the canvas
//
// Exact colour equality (the pixel-art rules) is on 8-bit RGBA, as the surfaces hold it.
import { compile } from './gl.mjs';

export const SCALINGS = [['nearest', 'Nearest'], ['bilinear', 'Bilinear'], ['sharp', 'Sharp bilinear'], ['scale2x', 'Scale2x (EPX)'], ['scale3x', 'Scale3x'], ['xbr', 'xBR'], ['mmpx', 'MMPX']];
const MODE = { bilinear: 1, sharp: 2, scale2x: 3, scale3x: 4, xbr: 5, mmpx: 6 };

const VS = `#version 300 es
void main() {
  // (one triangle over the whole canvas)
  vec2 p = vec2(float((gl_VertexID << 1) & 2), float(gl_VertexID & 2));
  gl_Position = vec4(p * 2.0 - 1.0, 0.0, 1.0);
}`;

// (one program a filter, compiled the first time it is used: MODE picks its code, the rest is left out)
const FS = (mode) => `#version 300 es
#define MODE ${mode}
precision highp float;
precision highp int;
uniform highp sampler2D uTex;
uniform vec2 uOrigin;   // the frame's texel at the canvas's bottom-left corner
uniform float uScale;   // device pixels a texel
uniform vec4 uBg;
out vec4 outColor;
ivec2 SZ;
ivec2 I0;               // the texel p falls in

vec4 tx(ivec2 i) { return texelFetch(uTex, clamp(i, ivec2(0), SZ - 1), 0); }
// a neighbour in picture terms: dx to the right, dy downward (texel rows go up)
vec4 nb(int dx, int dy) { return tx(I0 + ivec2(dx, -dy)); }
uint pk(vec4 c) { uvec4 u = uvec4(c * 255.0 + 0.5); return u.r | (u.g << 8) | (u.b << 16) | (u.a << 24); }
uint nk(int dx, int dy) { return pk(nb(dx, dy)); }
vec4 unpk(uint c) { return vec4(float(c & 255u), float((c >> 8) & 255u), float((c >> 16) & 255u), float(c >> 24)) / 255.0; }

vec4 bilinear(vec2 q) {
  // q: texel coordinates with texel centres on whole numbers
  vec2 i = floor(q), f = q - i;
  ivec2 b = ivec2(i);
  vec4 a = mix(tx(b), tx(b + ivec2(1, 0)), f.x), c = mix(tx(b + ivec2(0, 1)), tx(b + ivec2(1, 1)), f.x);
  return mix(a, c, f.y);
}

// ---- Scale2x / Scale3x
vec4 scale2x(vec2 f) {
  uint E = nk(0, 0), B = nk(0, -1), D = nk(-1, 0), F = nk(1, 0), H = nk(0, 1);
  bool right = f.x >= 0.5, top = f.y >= 0.5;
  uint X = right ? F : D, X2 = right ? D : F, Y = top ? B : H, Y2 = top ? H : B;
  return unpk(X == Y && X != Y2 && Y != X2 ? X : E);
}
vec4 scale3x(vec2 f) {
  uint A = nk(-1, -1), B = nk(0, -1), C = nk(1, -1), D = nk(-1, 0), E = nk(0, 0), F = nk(1, 0), G = nk(-1, 1), H = nk(0, 1), I = nk(1, 1);
  if (B == H || D == F) return unpk(E);
  int cx = min(int(f.x * 3.0), 2), cy = 2 - min(int(f.y * 3.0), 2), k = cy * 3 + cx;
  uint r = E;
  if (k == 0) r = D == B ? D : E;
  else if (k == 1) r = (D == B && E != C) || (B == F && E != A) ? B : E;
  else if (k == 2) r = B == F ? F : E;
  else if (k == 3) r = (D == B && E != G) || (D == H && E != A) ? D : E;
  else if (k == 5) r = (B == F && E != I) || (H == F && E != C) ? F : E;
  else if (k == 6) r = D == H ? D : E;
  else if (k == 7) r = (D == H && E != I) || (H == F && E != G) ? H : E;
  else if (k == 8) r = H == F ? F : E;
  return unpk(r);
}

// ---- xBR-style
float yd(vec4 a, vec4 b) {
  vec3 d = abs(a.rgb - b.rgb);
  vec3 dy = vec3(dot(a.rgb - b.rgb, vec3(0.299, 0.587, 0.114)), dot(a.rgb - b.rgb, vec3(-0.169, -0.331, 0.5)), dot(a.rgb - b.rgb, vec3(0.5, -0.419, -0.081)));
  return dot(abs(dy), vec3(48.0, 7.0, 6.0)) + 32.0 * abs(a.a - b.a);
}
vec4 xbr(vec2 f) {
  // the corner of the texel p is in: sx to the right (1) or left (-1), sy down (1) or up (-1)
  int sx = f.x >= 0.5 ? 1 : -1, sy = f.y < 0.5 ? 1 : -1;
  float u = sx > 0 ? f.x : 1.0 - f.x, v = sy > 0 ? 1.0 - f.y : f.y;   // toward the corner: 0.5..1
  #define R(a, b) nb((a) * sx, (b) * sy)
  vec4 E = R(0, 0), F = R(1, 0), H = R(0, 1), I = R(1, 1), B = R(0, -1), D = R(-1, 0), C = R(1, -1), G = R(-1, 1);
  vec4 F4 = R(2, 0), I4 = R(2, 1), H5 = R(0, 2), I5 = R(1, 2);
  // (an edge along H-F: the differences across it smaller than those along it)
  float across = yd(E, C) + yd(E, G) + yd(I, F4) + yd(I, H5) + 4.0 * yd(H, F);
  float along = yd(H, D) + yd(H, I5) + yd(F, I4) + yd(F, B) + 4.0 * yd(E, I);
  bool eq_FB = yd(F, B) < 1.0, eq_HD = yd(H, D) < 1.0, eq_EI = yd(E, I) < 1.0, eq_FI4 = yd(F, I4) < 1.0, eq_HI5 = yd(H, I5) < 1.0, eq_EG = yd(E, G) < 1.0, eq_EC = yd(E, C) < 1.0;
  bool edge = across < along && ((!eq_FB && !eq_HD) || (eq_EI && !eq_FI4 && !eq_HI5) || eq_EG || eq_EC);
  if (!edge) return E;
  vec4 px = yd(E, F) <= yd(E, H) ? F : H;
  float ke = yd(F, G), ki = yd(H, C);
  bool shallow = ke * 2.0 <= ki && yd(E, G) >= 1.0 && yd(D, G) >= 1.0;
  bool steep = ki * 2.0 <= ke && yd(E, C) >= 1.0 && yd(B, C) >= 1.0;
  // the cut: signed distance past each line (texels), the one reaching furthest in
  float w = 1.0 / max(uScale, 1.0);
  float d = (u + v - 1.5) / 1.41421;
  if (shallow) d = max(d, (v + 0.5 * u - 1.0) / 1.11803);
  if (steep) d = max(d, (u + 0.5 * v - 1.0) / 1.11803);
  float a = clamp(d / w + 0.5, 0.0, 1.0);
  return mix(E, px, a);
}

// ---- MMPX (McGuire & Gagiu 2021; MIT): src(x, y) is nk(x, y), y down
uint luma(uint c) { uint a = c >> 24; return (((c >> 16) & 255u) + ((c >> 8) & 255u) + (c & 255u) + 1u) * (256u - a); }
bool all2(uint b, uint a0, uint a1) { return b == a0 && b == a1; }
bool all3(uint b, uint a0, uint a1, uint a2) { return b == a0 && b == a1 && b == a2; }
bool all4(uint b, uint a0, uint a1, uint a2, uint a3) { return b == a0 && b == a1 && b == a2 && b == a3; }
bool any3(uint b, uint a0, uint a1, uint a2) { return b == a0 || b == a1 || b == a2; }
bool none2(uint b, uint a0, uint a1) { return b != a0 && b != a1; }
bool none4(uint b, uint a0, uint a1, uint a2, uint a3) { return b != a0 && b != a1 && b != a2 && b != a3; }
vec4 mmpx(vec2 f) {
  uint A = nk(-1, -1), B = nk(0, -1), C = nk(1, -1), D = nk(-1, 0), E = nk(0, 0), F = nk(1, 0), G = nk(-1, 1), H = nk(0, 1), I = nk(1, 1);
  uint J = E, K = E, L = E, M = E;
  if (A != E || B != E || C != E || D != E || F != E || G != E || H != E || I != E) {
    uint P = nk(0, -2), S = nk(0, 2), Q = nk(-2, 0), Rr = nk(2, 0);
    uint Bl = luma(B), Dl = luma(D), El = luma(E), Fl = luma(F), Hl = luma(H);
    // 1:1 slopes
    if ((D == B && D != H && D != F) && (El >= Dl || E == A) && any3(E, A, C, G) && ((El < Dl) || A != D || E != P || E != Q)) J = D;
    if ((B == F && B != D && B != H) && (El >= Bl || E == C) && any3(E, A, C, I) && ((El < Bl) || C != B || E != P || E != Rr)) K = B;
    if ((H == D && H != F && H != B) && (El >= Hl || E == G) && any3(E, A, G, I) && ((El < Hl) || G != H || E != S || E != Q)) L = H;
    if ((F == H && F != B && F != D) && (El >= Fl || E == I) && any3(E, C, G, I) && ((El < Fl) || I != H || E != Rr || E != S)) M = F;
    // intersections
    if ((E != F && all4(E, C, I, D, Q) && all2(F, B, H)) && (F != nk(3, 0))) { K = F; M = F; }
    if ((E != D && all4(E, A, G, F, Rr) && all2(D, B, H)) && (D != nk(-3, 0))) { J = D; L = D; }
    if ((E != H && all4(E, G, I, B, P) && all2(H, D, F)) && (H != nk(0, 3))) { L = H; M = H; }
    if ((E != B && all4(E, A, C, H, S) && all2(B, D, F)) && (B != nk(0, -3))) { J = B; K = B; }
    if (Bl < El && all4(E, G, H, I, S) && none4(E, A, D, C, F)) { J = B; K = B; }
    if (Hl < El && all4(E, A, B, C, P) && none4(E, D, G, I, F)) { L = H; M = H; }
    if (Fl < El && all4(E, A, D, G, Q) && none4(E, B, C, I, H)) { K = F; M = F; }
    if (Dl < El && all4(E, C, F, I, Rr) && none4(E, B, A, G, H)) { J = D; L = D; }
    // 2:1 slopes
    if (H != B) {
      if (H != A && H != E && H != C) {
        if (all3(H, G, F, Rr) && none2(H, D, nk(2, -1))) L = M;
        if (all3(H, I, D, Q) && none2(H, F, nk(-2, -1))) M = L;
      }
      if (B != I && B != G && B != E) {
        if (all3(B, A, F, Rr) && none2(B, D, nk(2, 1))) J = K;
        if (all3(B, C, D, Q) && none2(B, F, nk(-2, 1))) K = J;
      }
    }
    if (F != D) {
      if (D != I && D != E && D != C) {
        if (all3(D, A, H, S) && none2(D, B, nk(1, 2))) J = L;
        if (all3(D, G, B, P) && none2(D, H, nk(1, -2))) L = J;
      }
      if (F != E && F != A && F != G) {
        if (all3(F, C, H, S) && none2(F, B, nk(-1, 2))) K = M;
        if (all3(F, I, B, P) && none2(F, H, nk(-1, -2))) M = K;
      }
    }
  }
  // J top-left, K top-right, L bottom-left, M bottom-right (texel rows go up: top is f.y >= 0.5)
  bool right = f.x >= 0.5, top = f.y >= 0.5;
  return unpk(top ? (right ? K : J) : (right ? M : L));
}

void main() {
  SZ = textureSize(uTex, 0);
  vec2 p = gl_FragCoord.xy / uScale + uOrigin;
  if (p.x < 0.0 || p.y < 0.0 || p.x >= float(SZ.x) || p.y >= float(SZ.y)) { outColor = uBg; return; }
  I0 = ivec2(floor(p));
  vec2 f = p - floor(p);
  vec4 c;
#if MODE == 1
  c = bilinear(p - 0.5);
#elif MODE == 2
  // (the whole factor under the zoom: each texel a k x k block, then linear)
  float k = max(floor(uScale), 1.0), r = 0.5 - 0.5 / k;
  vec2 cd = f - 0.5;
  c = bilinear(floor(p) + (cd - clamp(cd, -r, r)) * k);
#elif MODE == 3
  c = scale2x(f);
#elif MODE == 4
  c = scale3x(f);
#elif MODE == 5
  c = xbr(f);
#elif MODE == 6
  c = mmpx(f);
#else
  c = tx(I0);
#endif
  outColor = vec4(c.rgb, 1.0);
}`;

// createScaler(gl, sprites) -> {draw(tex, {W, H, origin: [x, y] texels, scale: device pixels a texel,
// mode, background}) -> drawn}; texture unit 0 through the sprites' cache (sprites.bindUnit). A
// filter whose program doesn't compile on this GPU draws nothing (false: the caller draws nearest),
// noted once in failed
export function createScaler(gl, sprites) {
  const progs = {}, failed = {};
  return {
    failed,
    has: (mode) => !!MODE[mode] && !failed[mode],
    draw(tex, { W, H, origin, scale, mode, background }) {
      if (!(mode in progs)) {
        try { progs[mode] = compile(gl, VS, FS(MODE[mode] || 0), ['uTex', 'uOrigin', 'uScale', 'uBg'], `scale-${mode}`); }
        catch (e) { progs[mode] = null; failed[mode] = String(e.message || e).split('\n')[0]; console.warn(`scaling ${mode}: ${failed[mode]}`); }
      }
      const prog = progs[mode];
      if (!prog) return false;
      gl.bindFramebuffer(gl.FRAMEBUFFER, null);
      gl.viewport(0, 0, W, H);
      gl.disable(gl.BLEND);
      gl.useProgram(prog.p);
      gl.bindVertexArray(null);
      sprites.bindUnit(0, tex);
      gl.uniform1i(prog.u.uTex, 0);
      gl.uniform2f(prog.u.uOrigin, origin[0], origin[1]);
      gl.uniform1f(prog.u.uScale, scale);
      gl.uniform4f(prog.u.uBg, background[0] / 255, background[1] / 255, background[2] / 255, 1);
      gl.drawArrays(gl.TRIANGLES, 0, 3);
      sprites.bindUnit(0, null);
      gl.enable(gl.BLEND);
      return true;
    },
  };
}

// (the shader sources, for the shader checks: test/web/shaders.mjs)
export const SCALE_SHADERS = { VS, FS, MODE };
