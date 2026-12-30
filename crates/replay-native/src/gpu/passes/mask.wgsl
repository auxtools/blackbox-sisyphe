// The alpha filter without MASK_SWAP. From seeker's filters/mask.mjs: the image
// times a mask's alpha, the mask centred on the image's box and moved by x, y.
// Outside the mask's own box its alpha is 0; MASK_INVERSE uses 1 - alpha.
//   v[0]: the mask's bottom-left (map pixels) and its size (0 when it has none)
//   img: the mask's texels; ints.x: 1 inverse, 2 the mask's rows run top-down

@fragment
fn fs_mask(in: VOut) -> @location(0) vec4<f32> {
	P = pass_at(in.index);
	let p = map_pos(in.position);
	let c = load_src(texel_of(p));
	let m = P.v[0];
	let q = floor(p - m.xy);
	var k = 0.0;
	if q.x >= 0.0 && q.y >= 0.0 && q.x < m.z && q.y < m.w {
		var t: vec2<i32>;
		if (P.ints.x & 2) != 0 {
			t = vec2<i32>(i32(P.img.x + q.x), i32(P.img.y + P.img.w - 1.0 - q.y));
		} else {
			t = vec2<i32>(i32(P.img.x + q.x), i32(P.img.y + q.y));
		}
		k = load_aux(t).a;
	}
	if (P.ints.x & 1) != 0 {
		k = 1.0 - k;
	}
	return c * k;
}
