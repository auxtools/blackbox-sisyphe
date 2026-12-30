// Filters as shader passes (docs/web/PLAN.md, "Filters"; the semantics are our CPU renderer's,
// core/render/filters.mjs and fx.mjs, checked against the reference client). One module per
// filter family; this table maps a filter's type (core/view/filterargs.mjs names) to its apply().
//
// apply(fx, s, p, ctx) -> {s, box} | null (not drawn: the walk notes it)
//   s:   the surface holding the image so far (premultiplied; s.gs.tex its texture, s.box its
//        content box in map pixels [x0, y0, x1, y1) y up, or null when empty)
//   p:   the filter's arguments (filterArgs: DM's names; colours 0..255; p.batch for waves and
//        ripples in a row)
//   ctx: {box (the image's box: a plane's is the view; masks centre on it), grown (how far the
//        chain grew the image so far: [left, bottom, right, top] map pixels), what, plane}
//   fx:  the walk's helpers:
//        fx.surface() a new cleared surface (released by the walk when the chain is done with it;
//          return it as `s`), fx.release(s),
//        fx.pass(target, exec): schedule GPU work on target in the frame's order; exec(gl, run)
//          runs later with run = the passes module (passes.mjs: run.program(key, fs, names),
//          run.run(gs, rect, prog, setup, {blend})),
//        fx.slate(name) -> {s, at, box (its picture: a plane's is the view, fx.view, not the frame
//          its surface covers)} | null (a render target), fx.icon(id) -> {t: {tex, w, h},
//          rect: [sx, sy, w, h] (texels, rows top-down), w, h} | null (an icon's first frame, straight
//          colour), fx.frame ({x0, y0, w, h}: what surfaces cover), fx.view, fx.note(text),
//        fx.env.quality ({blurScale, ...}: blurs at half resolution on phones).
//   Return the surface with the result (a new one, or s when drawn in place: never read and write
//   one texture in the same pass) and its new box.
import { alphaMask } from './mask.mjs';
import { colorFilter } from './color.mjs';
import { BLUR_FILTERS } from './blur.mjs';
import { EFFECT_FILTERS } from './effects.mjs';

export const FILTERS = {
  alpha: alphaMask,
  color: colorFilter,
  ...BLUR_FILTERS,
  ...EFFECT_FILTERS,
};

// more families register here (filters/<family>.mjs: export a table {type: apply})
export function withFilters(...tables) { return Object.assign({}, FILTERS, ...tables); }
