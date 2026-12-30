// sprite_tables.wgsl for WebGL2, which has no storage buffers: the sprites and
// steps are in textures of four-word texels, 1024 a row (table.rs).

@group(0) @binding(1) var sprite_texels: texture_2d<u32>;
@group(0) @binding(2) var step_texels: texture_2d<u32>;

// a Sprite is 80 bytes, five texels; a Step is five vec4s, five texels
const TEXELS: u32 = 5u;

fn sprite_texel(n: u32) -> vec4<u32> {
	return textureLoad(sprite_texels, vec2<i32>(i32(n & 1023u), i32(n >> 10u)), 0);
}

fn step_texel(n: u32) -> vec4<f32> {
	return bitcast<vec4<f32>>(textureLoad(step_texels, vec2<i32>(i32(n & 1023u), i32(n >> 10u)), 0));
}

fn sprite_at(i: u32) -> Sprite {
	let n = i * TEXELS;
	let a = bitcast<vec4<f32>>(sprite_texel(n));
	let b = sprite_texel(n + 1u);
	let d = sprite_texel(n + 3u);
	let e = bitcast<vec4<f32>>(sprite_texel(n + 4u));
	var s: Sprite;
	s.origin = a.xy;
	s.axis_a = a.zw;
	s.axis_b = bitcast<vec2<f32>>(b.xy);
	s.layer = b.z;
	s.flags = b.w;
	s.rect = bitcast<vec4<f32>>(sprite_texel(n + 2u));
	s.step = d.x;
	s.pad0 = d.y;
	s.pad1 = d.z;
	s.pad2 = d.w;
	s.warp = e.xy;
	s.warp_pad = e.zw;
	return s;
}

fn step_at(i: u32) -> Step {
	var s: Step;
	for (var k = 0u; k < 5u; k++) {
		s.m[k] = step_texel(i * TEXELS + k);
	}
	return s;
}
