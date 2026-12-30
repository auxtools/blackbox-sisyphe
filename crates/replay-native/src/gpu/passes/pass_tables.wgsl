// What the pass shaders read their passes, kernel taps and two surfaces
// through, where the device has storage buffers. pass_tables_gl.wgsl is the
// same set of functions for WebGL2.

@group(0) @binding(1) var<storage, read> passes: array<Pass>;
@group(0) @binding(2) var<storage, read> taps: array<f32>;
@group(1) @binding(0) var src_tex: texture_2d<f32>;
@group(1) @binding(1) var aux_tex: texture_2d<f32>;

fn pass_at(i: u32) -> Pass {
	return passes[i];
}

fn pass_rect(i: u32) -> vec4<f32> {
	return passes[i].rect;
}

fn tap_at(i: i32) -> f32 {
	return taps[i];
}

fn src_load(t: vec2<i32>) -> vec4<f32> {
	return textureLoad(src_tex, t, 0);
}

fn aux_load(t: vec2<i32>) -> vec4<f32> {
	return textureLoad(aux_tex, t, 0);
}

// `uv` from 0 to 1 over the stored texture, rows top-down
fn src_sample(uv: vec2<f32>) -> vec4<f32> {
	return textureSampleLevel(src_tex, linear_sampler, uv, 0.0);
}

fn aux_sample(uv: vec2<f32>) -> vec4<f32> {
	return textureSampleLevel(aux_tex, linear_sampler, uv, 0.0);
}
