//! Finding the pictures in a chat message's HTML. A browser control takes
//! `<img src='\ref[thing]'>`: `\ref` has already become `[0xTTNNNNNN]` by the
//! time the recorder sees it (the Value tag on top, the id under it), and an
//! icon's ref can carry `?state=..&dir=..&frame=..`. `\icon[x]` gives the same
//! ref with `ICONSTATE`, `ICONDIR` and `ICONFRAME` attributes instead.

/// One `<img>`'s src as the HTML has it, and where it points when it is a ref.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImgSrc<'a> {
	pub src: &'a [u8],
	pub value: Option<u32>,
	pub state: Vec<u8>,
	/// 0 when it did not ask for one.
	pub dir: u8,
	/// From 1; 0 when it did not ask for one.
	pub frame: u16,
}

/// Whether `html` contains an `<img ` tag at all.
pub fn has_img(html: &[u8]) -> bool {
	find_tag(html).is_some()
}

/// Every `<img>` with a src, in order.
pub fn img_srcs(html: &[u8]) -> impl Iterator<Item = ImgSrc<'_>> {
	let mut rest = html;
	std::iter::from_fn(move || {
		loop {
			let at = find_tag(rest)?;
			let (attrs, after) = attributes(&rest[at + 4..]);
			rest = after;
			let Some(src) = attrs.src else {
				continue;
			};
			let mut found = ImgSrc {
				src,
				value: None,
				state: attrs.iconstate.map(<[u8]>::to_vec).unwrap_or_default(),
				dir: attrs.icondir.map_or(0, dir_of),
				frame: attrs.iconframe.map_or(0, number),
			};
			if let Some((value, query)) = ref_of(src) {
				found.value = Some(value);
				query_into(query, &mut found);
			}
			return Some(found);
		}
	})
}

/// Where the next `<img` (any case, then a space) starts.
fn find_tag(text: &[u8]) -> Option<usize> {
	let mut at = 0;
	while let Some(rel) = text[at..].iter().position(|&byte| byte == b'<') {
		let start = at + rel;
		if text.len() - start < 5 {
			return None;
		}
		if text[start + 1..start + 4].eq_ignore_ascii_case(b"img")
			&& text[start + 4].is_ascii_whitespace()
		{
			return Some(start);
		}
		at = start + 1;
	}
	None
}

#[derive(Default)]
struct ImgAttrs<'a> {
	src: Option<&'a [u8]>,
	iconstate: Option<&'a [u8]>,
	icondir: Option<&'a [u8]>,
	iconframe: Option<&'a [u8]>,
}

/// The attributes up to the tag's `>`, and what follows it.
fn attributes(text: &[u8]) -> (ImgAttrs<'_>, &[u8]) {
	let mut attrs = ImgAttrs::default();
	let mut at = 0;
	loop {
		while at < text.len() && (text[at].is_ascii_whitespace() || text[at] == b'/') {
			at += 1;
		}
		if at >= text.len() {
			return (attrs, &[]);
		}
		if text[at] == b'>' {
			return (attrs, &text[at + 1..]);
		}
		let name_start = at;
		while at < text.len()
			&& !matches!(text[at], b'=' | b'>' | b'/')
			&& !text[at].is_ascii_whitespace()
		{
			at += 1;
		}
		let name = &text[name_start..at];
		let value = if text.get(at) != Some(&b'=') {
			&text[at..at]
		} else {
			at += 1;
			match text.get(at) {
				Some(&quote @ (b'\'' | b'"')) => {
					let start = at + 1;
					let len = text[start..]
						.iter()
						.position(|&byte| byte == quote)
						.unwrap_or(text.len() - start);
					at = (start + len + 1).min(text.len());
					&text[start..start + len]
				}
				_ => {
					let start = at;
					while at < text.len() && text[at] != b'>' && !text[at].is_ascii_whitespace() {
						at += 1;
					}
					&text[start..at]
				}
			}
		};
		if name.eq_ignore_ascii_case(b"src") {
			attrs.src.get_or_insert(value);
		} else if name.eq_ignore_ascii_case(b"iconstate") {
			attrs.iconstate.get_or_insert(value);
		} else if name.eq_ignore_ascii_case(b"icondir") {
			attrs.icondir.get_or_insert(value);
		} else if name.eq_ignore_ascii_case(b"iconframe") {
			attrs.iconframe.get_or_insert(value);
		}
	}
}

/// `[0xTTNNNNNN]` and anything after it.
fn ref_of(src: &[u8]) -> Option<(u32, &[u8])> {
	let rest = src.strip_prefix(b"[0x")?;
	let digits = rest
		.iter()
		.take_while(|byte| byte.is_ascii_hexdigit())
		.count();
	let value = u32::from_str_radix(str::from_utf8(&rest[..digits]).ok()?, 16).ok()?;
	let rest = rest[digits..].strip_prefix(b"]")?;
	Some((value, rest))
}

/// `?state=..&dir=..&frame=..` into `found`; HTML may write the `&` as `&amp;`.
fn query_into(query: &[u8], found: &mut ImgSrc) {
	let Some(query) = query.strip_prefix(b"?") else {
		return;
	};
	for pair in query.split(|&byte| byte == b'&') {
		let pair = pair.strip_prefix(b"amp;").unwrap_or(pair);
		let (key, value) = match pair.iter().position(|&byte| byte == b'=') {
			Some(at) => (&pair[..at], &pair[at + 1..]),
			None => (pair, &pair[pair.len()..]),
		};
		match key {
			b"state" => found.state = url_decode(value),
			b"dir" => found.dir = number(value),
			b"frame" => found.frame = number(value),
			_ => {}
		}
	}
}

fn number<T: std::str::FromStr + Default>(text: &[u8]) -> T {
	str::from_utf8(text)
		.ok()
		.and_then(|text| text.trim().parse().ok())
		.unwrap_or_default()
}

/// A dir as a number or as DM's name for it.
fn dir_of(text: &[u8]) -> u8 {
	const NAMES: [(&[u8], u8); 8] = [
		(b"north", 1),
		(b"south", 2),
		(b"east", 4),
		(b"west", 8),
		(b"northeast", 5),
		(b"northwest", 9),
		(b"southeast", 6),
		(b"southwest", 10),
	];
	NAMES
		.iter()
		.find(|(name, _)| text.eq_ignore_ascii_case(name))
		.map_or_else(|| number(text), |&(_, dir)| dir)
}

// url_encode() writes a real '+' as %2B, so a bare '+' can only be a space
fn url_decode(text: &[u8]) -> Vec<u8> {
	let mut out = Vec::with_capacity(text.len());
	let mut at = 0;
	while at < text.len() {
		let byte = match text[at] {
			b'%' if at + 2 < text.len() => {
				match str::from_utf8(&text[at + 1..at + 3])
					.ok()
					.and_then(|hex| u8::from_str_radix(hex, 16).ok())
				{
					Some(byte) => {
						at += 2;
						byte
					}
					None => b'%',
				}
			}
			b'+' => b' ',
			byte => byte,
		};
		out.push(byte);
		at += 1;
	}
	out
}

#[cfg(test)]
mod tests {
	use super::*;

	fn one(html: &[u8]) -> ImgSrc<'_> {
		let mut all: Vec<_> = img_srcs(html).collect();
		assert_eq!(all.len(), 1, "{all:?}");
		all.remove(0)
	}

	#[test]
	fn an_atom_ref_in_single_quotes() {
		let found = one(b"<span><img class='icon' src='[0x2000123]' style='a: b'> fizzes</span>");
		assert_eq!(found.src, b"[0x2000123]");
		assert_eq!(found.value, Some(0x0200_0123));
	}

	#[test]
	fn an_icon_ref_with_its_query() {
		let found =
			one(b"<img class='icon bigicon' src='[0xc000427]?state=a%20b+c&amp;dir=4&frame=2'>");
		assert_eq!(found.value, Some(0x0c00_0427));
		assert_eq!(
			(found.state.as_slice(), found.dir, found.frame),
			(&b"a b c"[..], 4, 2)
		);
	}

	#[test]
	fn the_icon_macro_form_unquoted_and_uppercase() {
		let found =
			one(b"x <IMG CLASS=icon SRC=[0xc000427] ICONSTATE='radio' ICONDIR=NORTH ICONFRAME=3>!");
		assert_eq!(found.value, Some(0x0c00_0427));
		assert_eq!(
			(found.state.as_slice(), found.dir, found.frame),
			(&b"radio"[..], 1, 3)
		);
	}

	#[test]
	fn a_src_that_is_not_a_ref_still_comes_back() {
		let html = b"<img class=' icon icon-' src='asset.39730fb016a368108d9c4a5994a171f1.png'><img src=\"data:image/png;base64,AAAA\">";
		let found: Vec<_> = img_srcs(html).collect();
		assert_eq!(found.len(), 2);
		assert_eq!(found[0].src, b"asset.39730fb016a368108d9c4a5994a171f1.png");
		assert_eq!(found[1].src, b"data:image/png;base64,AAAA");
		assert!(found.iter().all(|found| found.value.is_none()));
	}

	#[test]
	fn other_tags_and_imgs_without_src_are_skipped() {
		let html =
			b"<image src='[0x2000001]'><img alt=x><imgx src='[0x2000002]'><img\tsrc=[0x3000003]>";
		let found: Vec<_> = img_srcs(html).map(|found| found.value).collect();
		assert_eq!(found, [Some(0x0300_0003)]);
	}
}
