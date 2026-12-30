//! A recorded particle set (`Record::Particles`, the bytes BYOND sends a
//! client) as the simulator's `Set`. Uses the same wire layout that
//! seeker-mcp's `core/byond/messages.mjs` reads.

use super::{Set, Value};
use replay_format::particle_parts;
use std::sync::Arc;

struct Bytes<'a>(&'a [u8]);

impl<'a> Bytes<'a> {
	fn take(&mut self, n: usize) -> Option<&'a [u8]> {
		let (taken, rest) = self.0.split_at_checked(n)?;
		self.0 = rest;
		Some(taken)
	}

	fn u8(&mut self) -> Option<u8> {
		Some(self.take(1)?[0])
	}

	fn u16(&mut self) -> Option<u16> {
		Some(u16::from_le_bytes(self.take(2)?.try_into().ok()?))
	}

	fn u32(&mut self) -> Option<u32> {
		Some(u32::from_le_bytes(self.take(4)?.try_into().ok()?))
	}

	fn f32(&mut self) -> Option<f32> {
		Some(f32::from_le_bytes(self.take(4)?.try_into().ok()?))
	}

	fn v3(&mut self) -> Option<[f32; 3]> {
		Some([self.f32()?, self.f32()?, self.f32()?])
	}

	fn rgba(&mut self) -> Option<[u8; 4]> {
		self.take(4)?.try_into().ok()
	}

	/// NUL-terminated, as BYOND writes an icon_state here.
	fn cstr(&mut self) -> Option<Arc<str>> {
		let end = self.0.iter().position(|&b| b == 0)?;
		let text = String::from_utf8_lossy(&self.0[..end]).into();
		self.0 = &self.0[end + 1..];
		Some(text)
	}
}

/// `bytes` as a set, None when they do not read as one. `born` is when the
/// atom was given this set, unix ms.
pub fn set(bytes: &[u8], id: u32, born: f64) -> Option<Set> {
	let (whole, vars) = particle_parts(bytes)?;
	let mut input = Bytes(whole);
	let mut set = Set {
		id,
		born,
		width: input.u16()?,
		height: input.u16()?,
		count: input.u16()?,
		spawning: input.f32()?,
		bounds: [input.v3()?, input.v3()?],
		gravity: input.v3()?,
		..Set::default()
	};
	let floats = input.u8()?;
	set.transform = (0..floats).map(|_| input.f32()).collect::<Option<_>>()?;
	let stops = input.u16()?;
	set.gradient = (0..stops)
		.map(|_| Some((input.f32()?, input.rgba()?)))
		.collect::<Option<_>>()?;
	// a gradient's loop and space come whenever it has a gradient object, even
	// an empty one
	if let (Some(looping), Some(space)) = (input.u8(), input.u8()) {
		set.looping = looping != 0;
		set.space = space;
	}
	for (var, kind, payload) in vars {
		if let Some(value) = value(kind, payload) {
			set.vars.insert(var, value);
		}
	}
	Some(set)
}

/// One value: `kind` is its type byte (`0xFF` null, bit 7 a constant with only
/// its first half), `payload` the bytes after its length.
fn value(kind: u8, payload: &[u8]) -> Option<Value> {
	if kind == 0xFF {
		return Some(Value::Null);
	}
	let constant = kind & 0x80 != 0;
	let mut input = Bytes(payload);
	let rand = input.u8()?;
	Some(match kind & 0x7F {
		0x00 => {
			let (a, b) = pair(&mut input, constant, Bytes::f32)?;
			Value::Number(a, b, rand)
		}
		0x01 => {
			let (a, b) = pair(&mut input, constant, Bytes::v3)?;
			Value::Vector(a, b, rand)
		}
		0x20 => {
			let (a, b) = pair(&mut input, constant, Bytes::v3)?;
			Value::Box(a, b, rand)
		}
		0x02 => {
			let (a, b) = pair(&mut input, constant, Bytes::rgba)?;
			Value::Color(a, b, rand)
		}
		0x04 => {
			let op = input.u16()?;
			let mut operand = || {
				let kind = input.u8()?;
				let payload = if kind == 0xFF {
					&[][..]
				} else {
					let len = input.u16()?;
					input.take(usize::from(len))?
				};
				value(kind, payload)
			};
			let a = operand()?;
			let b = operand()?;
			Value::Op(op, Box::new(a), Box::new(b))
		}
		0x05 => {
			let count = input.u16()?;
			Value::Icons(
				(0..count)
					.map(|_| Some((input.u32()?, input.f32()?)))
					.collect::<Option<_>>()?,
			)
		}
		0x06 => {
			let count = input.u16()?;
			Value::States(
				(0..count)
					.map(|_| Some((input.cstr()?, input.f32()?)))
					.collect::<Option<_>>()?,
			)
		}
		0x21 => {
			let shape = input.u16()?;
			let (a, b) = pair(&mut input, constant, Bytes::f32)?;
			Value::Shape(shape, a, b, rand)
		}
		// a color matrix (type 3): the simulator colors by a plain color or a
		// gradient only, as seeker's does
		_ => return None,
	})
}

/// A value's two halves; a constant has only the first.
fn pair<'a, T>(
	input: &mut Bytes<'a>,
	constant: bool,
	read: impl Fn(&mut Bytes<'a>) -> Option<T>,
) -> Option<(T, Option<T>)> {
	let a = read(input)?;
	let b = if constant { None } else { Some(read(input)?) };
	Some((a, b))
}

#[cfg(test)]
mod tests {
	use super::*;

	/// Two sample per-particle values (a number pair and a color constant),
	/// after a set-wide block of width 64, height 32, count 5, spawning 2,
	/// default bounds and gravity, no transform and no gradient.
	#[test]
	fn the_documented_examples_read_as_their_values() {
		let mut whole = Vec::new();
		for v in [64u16, 32, 5] {
			whole.extend(v.to_le_bytes());
		}
		whole.extend(2f32.to_le_bytes());
		for v in [
			-1000f32, -1000.0, -1000.0, 1000.0, 1000.0, 1000.0, 0.0, 0.0, 0.0,
		] {
			whole.extend(v.to_le_bytes());
		}
		whole.push(0);
		whole.extend(0u16.to_le_bytes());
		let mut bytes = (whole.len() as u16).to_le_bytes().to_vec();
		bytes.extend(&whole);
		// color = "#888888", then drift = generator("sphere", 0, 1)
		bytes.extend([0xF2, 0x00, 0x82, 0x05, 0x00, 0x00, 0x88, 0x88, 0x88, 0xFF]);
		bytes.extend([0x4C, 0x01, 0x21, 0x0B, 0x00, 0x00, 0x01, 0x00]);
		bytes.extend(0f32.to_le_bytes());
		bytes.extend(1f32.to_le_bytes());
		bytes.extend([0, 0]);
		let set = set(&bytes, 7, 0.0).unwrap();
		assert_eq!(
			(set.width, set.height, set.count, set.spawning),
			(64, 32, 5, 2.0)
		);
		assert!(matches!(
			set.vars[&super::super::COLOR],
			Value::Color([0x88, 0x88, 0x88, 0xFF], None, 0)
		));
		assert!(matches!(
			set.vars[&super::super::DRIFT],
			Value::Shape(1, 0.0, Some(1.0), 0)
		));
	}
}
