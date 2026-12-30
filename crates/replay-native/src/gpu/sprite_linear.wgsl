// sprite.wgsl's linear read, through the GPU's sampler. sprite_linear_gl.wgsl
// is the same function for any OpenGL device.

@group(0) @binding(3) var linear_sampler: sampler;

// `uv` in texels, kept inside the draw's own rectangle so nothing next to it
// in the atlas bleeds in
fn sample_linear(s: Sprite, uv: vec2<f32>, layer: i32) -> vec4<f32> {
	let size = vec2<f32>(textureDimensions(atlas));
	let lo = s.rect.xy + 0.5;
	let hi = max(s.rect.xy + s.rect.zw - 0.5, lo);
	return textureSampleLevel(atlas, linear_sampler, clamp(uv, lo, hi) / size, layer, 0.0);
}
