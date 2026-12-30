// pass_tables.wgsl for WebGL2, which has no storage buffers: the passes and
// taps are in textures of four-word texels, 1024 a row (table.rs), and the two
// surfaces are arrays whose first layer is the picture (a one-layer texture
// would be a flat one, which an array binding cannot read).

@group(0) @binding(1) var pass_texels: texture_2d<u32>;
@group(0) @binding(2) var tap_texels: texture_2d<u32>;
@group(1) @binding(0) var src_tex: texture_2d_array<f32>;
@group(1) @binding(1) var aux_tex: texture_2d_array<f32>;

// a Pass is 21 texels: rect, bx, img, info, ints, then the sixteen of v
const PASS_TEXELS: u32 = 21u;

fn pass_texel(n: u32) -> vec4<u32> {
	return textureLoad(pass_texels, vec2<i32>(i32(n & 1023u), i32(n >> 10u)), 0);
}

fn pass_rect(i: u32) -> vec4<f32> {
	return bitcast<vec4<f32>>(pass_texel(i * PASS_TEXELS));
}

fn pass_at(i: u32) -> Pass {
	let n = i * PASS_TEXELS;
	var p: Pass;
	p.rect = bitcast<vec4<f32>>(pass_texel(n));
	p.bx = bitcast<vec4<f32>>(pass_texel(n + 1u));
	p.img = bitcast<vec4<f32>>(pass_texel(n + 2u));
	p.info = bitcast<vec4<i32>>(pass_texel(n + 3u));
	p.ints = bitcast<vec4<i32>>(pass_texel(n + 4u));
	for (var k = 0u; k < 16u; k++) {
		p.v[k] = bitcast<vec4<f32>>(pass_texel(n + 5u + k));
	}
	return p;
}

fn tap_at(i: i32) -> f32 {
	let n = u32(i);
	let t = textureLoad(tap_texels, vec2<i32>(i32((n >> 2u) & 1023u), i32(n >> 12u)), 0);
	return bitcast<f32>(t[n & 3u]);
}

fn src_load(t: vec2<i32>) -> vec4<f32> {
	return textureLoad(src_tex, t, 0, 0);
}

fn aux_load(t: vec2<i32>) -> vec4<f32> {
	return textureLoad(aux_tex, t, 0, 0);
}

fn src_sample(uv: vec2<f32>) -> vec4<f32> {
	return textureSampleLevel(src_tex, linear_sampler, uv, 0, 0.0);
}

fn aux_sample(uv: vec2<f32>) -> vec4<f32> {
	return textureSampleLevel(aux_tex, linear_sampler, uv, 0, 0.0);
}
