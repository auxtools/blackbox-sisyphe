//! The seek box's text: `1:02:30` or `62:30` is a time from the recording's
//! start, `t123` or `123` a tick number.

#[derive(Debug, PartialEq)]
pub enum Goto {
	/// Milliseconds from the first tick.
	Ms(f64),
	Tick(u32),
}

pub fn parse(text: &str) -> Result<Goto, String> {
	let text = text.trim().to_lowercase();
	let bad = || format!("{text}? a time is 1:02:30 or 62:30, a tick t123 or 123");
	if !text.contains(':') {
		let number = text.strip_prefix('t').unwrap_or(&text).trim();
		return number.parse().map(Goto::Tick).map_err(|_| bad());
	}
	let parts: Vec<&str> = text.split(':').collect();
	let [whole @ .., seconds] = &parts[..] else {
		unreachable!("split gives at least one part");
	};
	if whole.len() > 2 {
		return Err(bad());
	}
	let seconds: f64 = seconds.parse().map_err(|_| bad())?;
	if !(0.0..60.0).contains(&seconds) {
		return Err(bad());
	}
	let mut total: u64 = 0;
	for (i, part) in whole.iter().enumerate() {
		let value: u64 = part.parse().map_err(|_| bad())?;
		// the first part may run over: 62:30 is an hour in
		if i > 0 && value >= 60 {
			return Err(bad());
		}
		total = total
			.checked_mul(60)
			.and_then(|total| total.checked_add(value))
			.ok_or_else(bad)?;
	}
	Ok(Goto::Ms((total as f64 * 60.0 + seconds) * 1000.0))
}

#[cfg(test)]
mod tests {
	use super::{Goto, parse};

	#[test]
	fn times_and_ticks() {
		assert_eq!(parse("1:02:30"), Ok(Goto::Ms(3_750_000.0)));
		assert_eq!(parse("62:30"), Ok(Goto::Ms(3_750_000.0)));
		assert_eq!(parse(" 0:05.5 "), Ok(Goto::Ms(5_500.0)));
		assert_eq!(parse("t123"), Ok(Goto::Tick(123)));
		assert_eq!(parse("T 123"), Ok(Goto::Tick(123)));
		assert_eq!(parse("123"), Ok(Goto::Tick(123)));
	}

	#[test]
	fn junk_is_refused() {
		for junk in [
			"",
			"abc",
			"t",
			"1:2:3:4",
			"1:75",
			"1:60:00",
			"-1:00",
			"1:-5",
			":30",
			"1.5",
			"307445734561825861:00:00",
		] {
			assert!(parse(junk).is_err(), "{junk:?} parsed");
		}
	}
}
