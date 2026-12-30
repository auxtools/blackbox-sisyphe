// What every filter pass shares. From seeker's passes.mjs (PASS_HEAD and the
// quad) and the SRC and IMG preludes of effects.mjs. A pass draws one quad over
// a rectangle of the frame into a target surface, and its fragment shader
// reads the surface it filters (`src`), maybe a second image (`aux`: a surface
// or an atlas layer) and the numbers in its `Pass`.
//
// Shader math keeps seeker's terms: map pixels with y up, and surface texels
// counted from the frame's bottom-left. wgpu stores rows top-down, so every
// read of a surface goes through `load_src` and `load_aux`, which turn the row
// over, and nothing else flips.

struct Frame {
	// the map pixel at the surfaces' bottom-left, then their size in texels
	x0: f32,
	y0: f32,
	w: f32,
	h: f32,
}

struct Pass {
	// the quad: x0, y0, x1, y1, map pixels
	rect: vec4<f32>,
	// the image being filtered: its box, map pixels
	bx: vec4<f32>,
	// the aux image's texels: x, y, w, h
	img: vec4<f32>,
	// x: aux is 0 nothing, 1 a surface, 2 an atlas layer (rows top-down, as stored)
	// y: the atlas layer; z, w: the shader's own
	info: vec4<i32>,
	ints: vec4<i32>,
	v: array<vec4<f32>, 16>,
}

@group(0) @binding(0) var<uniform> frame: Frame;
// the passes, the taps, and the two surfaces: pass_tables.wgsl, or its _gl twin
@group(0) @binding(3) var linear_sampler: sampler;
@group(1) @binding(2) var atlas: texture_2d_array<f32>;

var<private> P: Pass;

struct VOut {
	@builtin(position) position: vec4<f32>,
	@location(0) @interpolate(flat) index: u32,
}

@vertex
fn vs(@builtin(vertex_index) vertex: u32, @builtin(instance_index) index: u32) -> VOut {
	let corner = vec2<f32>(f32(vertex & 1u), f32((vertex >> 1u) & 1u));
	let r = pass_rect(index);
	let p = mix(r.xy, r.zw, corner);
	var out: VOut;
	out.position = vec4<f32>(
		(p.x - frame.x0) * 2.0 / frame.w - 1.0,
		(p.y - frame.y0) * 2.0 / frame.h - 1.0,
		0.0,
		1.0,
	);
	out.index = index;
	return out;
}

// the map pixel's centre
fn map_pos(position: vec4<f32>) -> vec2<f32> {
	return vec2<f32>(frame.x0 + position.x, frame.y0 + frame.h - position.y);
}

fn texel_of(p: vec2<f32>) -> vec2<i32> {
	return vec2<i32>(floor(p - vec2<f32>(frame.x0, frame.y0)));
}

fn in_frame(t: vec2<i32>) -> bool {
	return t.x >= 0 && t.y >= 0 && f32(t.x) < frame.w && f32(t.y) < frame.h;
}

fn load_src(t: vec2<i32>) -> vec4<f32> {
	if !in_frame(t) {
		return vec4<f32>(0.0);
	}
	return src_load(vec2<i32>(t.x, i32(frame.h) - 1 - t.y));
}

fn load_aux(t: vec2<i32>) -> vec4<f32> {
	if P.info.x == 2 {
		return textureLoad(atlas, t, P.info.y, 0);
	}
	if !in_frame(t) {
		return vec4<f32>(0.0);
	}
	return aux_load(vec2<i32>(t.x, i32(frame.h) - 1 - t.y));
}

// the filtered surface read with a linear filter and clamped at its edges,
// where seeker's sampler did it; `p` in texel space, centres at i + 0.5
fn sample_src(p: vec2<f32>) -> vec4<f32> {
	let dims = vec2<f32>(frame.w, frame.h);
	return src_sample(vec2<f32>(p.x, frame.h - p.y) / dims);
}

// a linear read of src (or aux) at `p` in stored texels (rows top-down, centres
// at i + 0.5), reading 0 outside [lo, hi): the sample is kept inside, and its
// weight cut by how much of the filter's reach falls outside, which is what
// bilinear over zeros past the edge comes to
fn sample_rect(aux: bool, p: vec2<f32>, lo: vec2<f32>, hi: vec2<f32>) -> vec4<f32> {
	if lo.x >= hi.x || lo.y >= hi.y {
		return vec4<f32>(0.0);
	}
	let w = clamp(min(p - lo + 0.5, hi - p + 0.5), vec2<f32>(0.0), vec2<f32>(1.0));
	let cov = w.x * w.y;
	if cov <= 0.0 {
		return vec4<f32>(0.0);
	}
	let uv = clamp(p, lo + 0.5, hi - 0.5) / vec2<f32>(frame.w, frame.h);
	if aux {
		return aux_sample(uv) * cov;
	}
	return src_sample(uv) * cov;
}

// the image's box's first texel in stored texels
fn bx_origin() -> vec2<f32> {
	return vec2<f32>(
		floor(P.bx.x - frame.x0 + 0.5),
		frame.h - 1.0 - floor(P.bx.w - frame.y0 - 0.5),
	);
}

// ---- the effects' view of the image: its box cut out, columns from the left
// and rows from the top, texel centres at i + 0.5 ("cut" coordinates)

fn cut_of(p: vec2<f32>) -> vec2<f32> {
	return vec2<f32>(p.x - P.bx.x, P.bx.w - p.y);
}

// the image's texel (c.x, c.y) in cut coordinates; 0 outside the box
fn src_texel(c: vec2<i32>) -> vec4<f32> {
	let size = P.bx.zw - P.bx.xy;
	if c.x < 0 || c.y < 0 || f32(c.x) >= size.x || f32(c.y) >= size.y {
		return vec4<f32>(0.0);
	}
	let t = vec2<i32>(floor(vec2<f32>(P.bx.x + f32(c.x) + 0.5, P.bx.w - f32(c.y) - 0.5) - vec2<f32>(frame.x0, frame.y0)));
	return load_src(t);
}

// bilinear, 0 outside the box
fn lin_b(uv: vec2<f32>) -> vec4<f32> {
	let origin = bx_origin();
	let size = P.bx.zw - P.bx.xy;
	let lo = max(origin, vec2<f32>(0.0));
	let hi = min(origin + ceil(size), vec2<f32>(frame.w, frame.h));
	return sample_rect(false, origin + uv, lo, hi);
}

// bilinear, clamped to the box
fn lin_c(uv: vec2<f32>) -> vec4<f32> {
	let origin = bx_origin();
	let size = P.bx.zw - P.bx.xy;
	let lo = max(origin, vec2<f32>(0.0));
	let hi = min(origin + ceil(size), vec2<f32>(frame.w, frame.h));
	let inside = clamp(uv, vec2<f32>(0.5), max(floor(size) - 0.5, vec2<f32>(0.5)));
	return sample_rect(false, origin + inside, lo, hi);
}

// the aux image's texel (c.x, c.y), cut coordinates; an atlas layer's rows run
// top-down, a surface's bottom-up
fn img_texel(c: vec2<i32>) -> vec4<f32> {
	if c.x < 0 || c.y < 0 || f32(c.x) >= P.img.z || f32(c.y) >= P.img.w {
		return vec4<f32>(0.0);
	}
	let x = i32(P.img.x) + c.x;
	if P.info.x == 2 {
		return load_aux(vec2<i32>(x, i32(P.img.y) + c.y));
	}
	return load_aux(vec2<i32>(x, i32(P.img.y + P.img.w) - 1 - c.y));
}

fn img_lin(uv: vec2<f32>) -> vec4<f32> {
	if P.info.x == 0 {
		return vec4<f32>(0.0);
	}
	if P.info.x == 2 {
		// the atlas is not frame sized, so sample_rect's sizes do not fit it
		let dims = vec2<f32>(textureDimensions(atlas));
		let origin = vec2<f32>(f32(i32(P.img.x)), f32(i32(P.img.y)));
		let lo = max(origin, vec2<f32>(0.0));
		let hi = min(origin + ceil(P.img.zw), dims);
		if lo.x >= hi.x || lo.y >= hi.y {
			return vec4<f32>(0.0);
		}
		let p = origin + uv;
		let w = clamp(min(p - lo + 0.5, hi - p + 0.5), vec2<f32>(0.0), vec2<f32>(1.0));
		let cov = w.x * w.y;
		if cov <= 0.0 {
			return vec4<f32>(0.0);
		}
		let inside = clamp(p, lo + 0.5, hi - 0.5);
		return textureSampleLevel(atlas, linear_sampler, inside / dims, P.info.y, 0.0) * cov;
	}
	let origin = vec2<f32>(f32(i32(P.img.x)), f32(i32(frame.h) - i32(P.img.y + P.img.w)));
	let lo = max(origin, vec2<f32>(0.0));
	let hi = min(origin + ceil(P.img.zw), vec2<f32>(frame.w, frame.h));
	return sample_rect(true, origin + uv, lo, hi);
}
