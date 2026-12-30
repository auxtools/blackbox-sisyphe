// The effect filters: displace, layer, rays, wave, ripple, motion_blur,
// radial_blur, angular_blur and the alpha mask's MASK_SWAP. From seeker's
// filters/effects.mjs. Each is a pass from the image's surface into a new one,
// in "cut" coordinates (common.wgsl): the image's box cut out, columns from the
// left and rows from the top, so the arithmetic reads as the reference
// client's. The image is read with zero outside its box.

// float `i` of the numbers packed from v[base]
fn nth(base: i32, i: i32) -> f32 {
	return P.v[base + i / 4][i % 4];
}

// ---- displace: the map centred on the image, moved by x, y; each pixel samples
// the image at its own place pushed by ((map.rg - 1) * 2.00787 + 1) * map.a *
// size (a premultiplied map: (rg - a) * 2.00787 + a); outside the map's box no
// push. FILTER_OVERLAY: the sample over the image.
//   v[0]: the map's top-left in cut coordinates, its size; v[1].x: size, v[1].y: flags
//   (1 overlay, 2 the map premultiplied)
@fragment
fn fs_displace(in: VOut) -> @location(0) vec4<f32> {
	P = pass_at(in.index);
	let uv = cut_of(map_pos(in.position));
	let m0 = P.v[0];
	let q = uv - m0.xy;
	var d = vec2<f32>(0.0);
	let fl = i32(P.v[1].y);
	if q.x >= 0.0 && q.y >= 0.0 && q.x <= m0.z && q.y <= m0.w && m0.z > 0.0 {
		let m = img_lin(clamp(q, vec2<f32>(0.5), m0.zw - 0.5));
		if (fl & 2) != 0 {
			d = (m.rg - m.a) * 2.00787 + m.a;
		} else {
			d = ((m.rg - 1.0) * 2.00787 + 1.0) * m.a;
		}
	}
	var c = lin_b(uv + d * P.v[1].x);
	if (fl & 1) != 0 {
		c += src_texel(vec2<i32>(floor(uv))) * (1.0 - c.a);
	}
	return c;
}

// ---- layer: another image centred on the image, moved by x, y, with its color
// (a tint, or a color matrix), transform (about its own centre) and blend_mode,
// over the image (FILTER_UNDERLAY: under it, the image drawn with the blend
// mode).
//   v[0]: the layer's centre in cut coordinates, its size; v[1]: the inverse of
//   the transform's 2x2; v[2].xy: the transform's offset (y up); v[3]: the tint;
//   v[4..8]: the matrix's columns; v[8]: its added row;
//   ints: blend mode, under, has a matrix, the layer premultiplied
fn blend_over(s: vec4<f32>, raw: vec3<f32>, d: vec4<f32>, mode: i32) -> vec4<f32> {
	if s.a <= 0.0 {
		return d;
	}
	if mode == 2 {
		return vec4<f32>(s.rgb + d.rgb, s.a * (1.0 - d.a) + d.a);
	}
	if mode == 3 {
		return vec4<f32>(max(d.rgb - s.rgb, vec3<f32>(0.0)), d.a);
	}
	if mode == 4 {
		return vec4<f32>(raw * d.rgb + d.rgb * (1.0 - s.a), d.a);
	}
	if mode == 5 {
		return vec4<f32>(s.rgb + d.rgb * (1.0 - s.a), d.a);
	}
	return s + d * (1.0 - s.a);
}

@fragment
fn fs_layer(in: VOut) -> @location(0) vec4<f32> {
	P = pass_at(in.index);
	let uv = cut_of(map_pos(in.position));
	let l0 = P.v[0];
	let t = P.v[1];
	// y up about the layer's centre, back through the transform
	let q = vec2<f32>(uv.x - l0.x, l0.y - uv.y) - P.v[2].xy;
	let l = vec2<f32>(t.x * q.x + t.y * q.y, t.z * q.x + t.w * q.y);
	let lc = vec2<f32>(l.x + l0.z * 0.5, l0.w * 0.5 - l.y);
	var raw = vec4<f32>(0.0);
	// the quad drawn with a clamping sampler: its edge texels reach its edge
	if lc.x >= 0.0 && lc.y >= 0.0 && lc.x <= l0.z && lc.y <= l0.w {
		raw = img_lin(clamp(lc, vec2<f32>(0.5), l0.zw - 0.5));
	}
	raw = raw * P.v[3];
	let premultiplied = P.ints.w == 1;
	if P.ints.z == 1 {
		var st = raw;
		if premultiplied && st.a > 0.0 {
			st = vec4<f32>(st.rgb / st.a, st.a);
		}
		let cm = mat4x4<f32>(P.v[4], P.v[5], P.v[6], P.v[7]);
		st = clamp(cm * st + P.v[8], vec4<f32>(0.0), vec4<f32>(1.0));
		if premultiplied {
			raw = vec4<f32>(st.rgb * st.a, st.a);
		} else {
			raw = st;
		}
	}
	var layer = vec4<f32>(raw.rgb * raw.a, raw.a);
	if premultiplied {
		layer = raw;
	}
	let image = src_texel(vec2<i32>(floor(uv)));
	if P.ints.y == 1 {
		return blend_over(image, image.rgb, layer, P.ints.x);
	}
	return blend_over(layer, raw.rgb, image, P.ints.x);
}

// ---- rays: from the centre (the image's centre moved by x, y), a gradient
// noise around it (repeating every `period` turns), thresholded and faded out
// along its length; the color (the matrix's diagonal) times that, over the
// image (FILTER_OVERLAY) or under it (FILTER_UNDERLAY; neither: the rays alone).
//   v[0]: the centre in cut coordinates, size, threshold; v[1]: period, factor,
//   offset (time), flags; v[2]: the color
const K0: f32 = 0.3183099;
const K1: f32 = 0.3678794;

fn hash(p: vec2<f32>) -> vec2<f32> {
	let x = p.x * K0 + K1;
	let y = p.y * K1 + K0;
	let q = fract(x * y * (x + y));
	return vec2<f32>(-1.0 + 2.0 * fract(16.0 * (K0 * q)), -1.0 + 2.0 * fract(16.0 * (K1 * q)));
}

fn fmod_t(a: f32, b: f32) -> f32 {
	return a - b * trunc(a / b);
}

fn noise(p: vec2<f32>, r: vec2<f32>) -> f32 {
	let i = vec2<f32>(fmod_t(floor(p.x), r.x), fmod_t(floor(p.y), r.y));
	let j = vec2<f32>(fmod_t(i.x + 1.0, r.x), fmod_t(i.y + 1.0, r.y));
	let f = p - floor(p);
	let u = f * f * (3.0 - 2.0 * f);
	let a = dot(hash(i), f);
	let b = dot(hash(vec2<f32>(j.x, i.y)), f - vec2<f32>(1.0, 0.0));
	let c = dot(hash(vec2<f32>(i.x, j.y)), f - vec2<f32>(0.0, 1.0));
	let d = dot(hash(j), f - vec2<f32>(1.0, 1.0));
	return mix(mix(a, b, u.x), mix(c, d, u.x), u.y);
}

@fragment
fn fs_rays(in: VOut) -> @location(0) vec4<f32> {
	P = pass_at(in.index);
	let uv = cut_of(map_pos(in.position));
	let cc = P.v[0];
	let rr = P.v[1];
	let col = P.v[2];
	let d = uv - cc.xy;
	let thr = cc.w;
	var v = noise(vec2<f32>(atan2(d.y, d.x) * rr.x * 0.159154937, rr.z), vec2<f32>(rr.x, 1000.0)) * 1.5 + 0.5;
	v = clamp((v - thr) / (1.0 - thr), 0.0, 1.0);
	let r = ((v - 1.0) * rr.y + 1.0) * cc.z;
	v = v * clamp(1.0 - length(d) / r, 0.0, 1.0);
	var ray = vec4<f32>(0.0);
	if v * col.a > 0.0 {
		ray = vec4<f32>(col.rgb * v, col.a * v);
	}
	let image = src_texel(vec2<i32>(floor(uv)));
	let fl = i32(rr.w);
	if fl == 1 {
		return ray + image * (1.0 - ray.a);
	}
	if fl == 2 {
		return image + ray * (1.0 - image.a);
	}
	return ray;
}

// ---- wave: up to 10 in a row in one pass. Per wave: phase = (q . (x, -y)) / d2 +
// fract(offset), q the pixel's offset from the image's centre scaled by the
// grown size over the size; push = size / d * (x, -y) (sideways: turned) *
// sin(2 pi phase).
//   v[0..10]: per wave, direction (x, y) / d2 and push; v[10..13]: the offsets;
//   v[13]: the image's size, the grown size's ratio to it; ints: n, bounded
@fragment
fn fs_wave(in: VOut) -> @location(0) vec4<f32> {
	P = pass_at(in.index);
	var uv = cut_of(map_pos(in.position));
	let g = P.v[13];
	let q = (uv - g.xy * 0.5) * g.zw;
	for (var i = 0; i < 10; i++) {
		if i >= P.ints.x {
			break;
		}
		let w = P.v[i];
		let a = sin((dot(q, w.xy) + nth(10, i)) * 6.28318531);
		uv += w.zw * a;
	}
	if P.ints.y == 1 {
		return lin_c(uv);
	}
	return lin_b(uv);
}

// ---- ripple: up to 10 in a row in one pass. Centre (w/2 + x, h/2 - y); r =
// max(radius / repeat - dist / |repeat|, 0); push = sin(2 pi r) * size / (2.5
// falloff r^2 + 1) away from the centre.
//   v[0..10]: per ripple, the centre, |repeat|, 2.5 falloff; v[10..15]: per
//   ripple, size and radius / repeat, two to a row; ints: n, bounded
@fragment
fn fs_ripple(in: VOut) -> @location(0) vec4<f32> {
	P = pass_at(in.index);
	let uv = cut_of(map_pos(in.position));
	var push = vec2<f32>(0.0);
	for (var i = 0; i < 10; i++) {
		if i >= P.ints.x {
			break;
		}
		let r0 = P.v[i];
		let r2 = P.v[10 + i / 2];
		var size_radius = r2.xy;
		if (i % 2) == 1 {
			size_radius = r2.zw;
		}
		let r = uv - r0.xy;
		let len = length(r);
		let q = max(size_radius.y - len / r0.z, 0.0);
		if len == 0.0 {
			continue;
		}
		push += r * (sin(6.28318531 * q) * size_radius.x / (r0.w * q * q + 1.0) / len);
	}
	if P.ints.y == 1 {
		return lin_c(uv + push);
	}
	return lin_b(uv + push);
}

// ---- the blurs along a line: motion_blur (the Gaussian along (x, -y)),
// radial_blur (along the line from the centre, scaled by the distance beyond
// `offset`; read clamped) and angular_blur (the taps as angles about the centre;
// read clamped)
//   v[0..5]: the kernel, offsets then weights; v[5..8]: cos of each angle;
//   v[8..11]: sin of each; v[11]: motion: the direction (cut coordinates);
//   radial, angular: the centre, offset; ints: n, kind (0 motion, 1 radial, 2 angular)
@fragment
fn fs_fx_line(in: VOut) -> @location(0) vec4<f32> {
	P = pass_at(in.index);
	let uv = cut_of(map_pos(in.position));
	let n = P.ints.x;
	let kind = P.ints.y;
	let v = P.v[11];
	var c: vec4<f32>;
	if kind == 0 {
		c = lin_b(uv) * nth(0, 10);
		for (var i = 1; i < 10; i++) {
			if i >= n {
				break;
			}
			let d = v.xy * nth(0, i);
			c += (lin_b(uv - d) + lin_b(uv + d)) * nth(0, 10 + i);
		}
		return c;
	}
	var d = uv - v.xy;
	let len = max(length(d), 0.0001);
	d = d * (max(len - v.z, 0.0) / len);
	c = lin_c(uv) * nth(0, 10);
	let o0 = uv - d;
	let sd = vec2<f32>(d.y, -d.x);
	for (var i = 1; i < 10; i++) {
		if i >= n {
			break;
		}
		if kind == 1 {
			c += (lin_c(uv - d * nth(0, i)) + lin_c(uv + d * nth(0, i))) * nth(0, 10 + i);
		} else {
			let p = o0 + d * nth(5, i);
			c += (lin_c(p - sd * nth(8, i)) + lin_c(p + sd * nth(8, i))) * nth(0, 10 + i);
		}
	}
	return c;
}

// ---- the alpha mask's MASK_SWAP: the mask is drawn and the image masks it. The
// mask's texels times the image's alpha (bilinear, 0 outside), the image moved
// by x, y from the centres' offset; an icon's straight texels end premultiplied
// by the result's alpha.
//   v[0]: the new image's left and top (map pixels), the image's offset in it;
//   ints.x: inverse, ints.y: the mask premultiplied
@fragment
fn fs_swap(in: VOut) -> @location(0) vec4<f32> {
	P = pass_at(in.index);
	let p = map_pos(in.position);
	let s = P.v[0];
	// in the mask (rows from its top)
	let mc = vec2<f32>(p.x - s.x, s.y - p.y);
	// in the image (cut)
	let x = mc - s.zw;
	let size = P.bx.zw - P.bx.xy;
	var k = 0.0;
	if x.x >= 0.0 && x.y >= 0.0 && x.x <= size.x && x.y <= size.y {
		k = lin_b(x).a;
	}
	var w = k;
	if P.ints.x == 1 {
		w = 1.0 - k;
	}
	let m = img_texel(vec2<i32>(floor(mc))) * w;
	if m.a <= 0.0 {
		return vec4<f32>(0.0);
	}
	if P.ints.y == 1 {
		return m;
	}
	return vec4<f32>(m.rgb * m.a, m.a);
}
