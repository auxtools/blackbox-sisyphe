// sprite_linear.wgsl for OpenGL, desktop or WebGL2: bilinear by hand, since
// naga's GLSL output refuses one texture read through two samplers and the
// atlas already has particle_sampler. Texels clamped to the draw's own
// rectangle.

fn sample_linear(s: Sprite, uv: vec2<f32>, layer: i32) -> vec4<f32> {
	let lo = vec2<i32>(s.rect.xy);
	let hi = vec2<i32>(s.rect.xy + s.rect.zw) - vec2<i32>(1, 1);
	let t = uv - 0.5;
	let f0 = floor(t);
	let f = t - f0;
	let i = vec2<i32>(f0);
	let a = textureLoad(atlas, clamp(i, lo, hi), layer, 0);
	let b = textureLoad(atlas, clamp(i + vec2<i32>(1, 0), lo, hi), layer, 0);
	let c = textureLoad(atlas, clamp(i + vec2<i32>(0, 1), lo, hi), layer, 0);
	let d = textureLoad(atlas, clamp(i + vec2<i32>(1, 1), lo, hi), layer, 0);
	return mix(mix(a, b, f.x), mix(c, d, f.x), f.y);
}
