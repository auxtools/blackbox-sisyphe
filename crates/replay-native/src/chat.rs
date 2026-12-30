//! The chat panel's side in the UI: the chat the replay worker has read, the
//! feed on screen, and its icon pictures as inline PNGs. The page that shows
//! it is `web/chat.mjs`; `chat_view.rs` carries the calls to it on the
//! desktop, `web/mod.rs` in a browser.

use crate::{
	icons::{IconSlot, Icons},
	sheets::{Sheet, cell_of},
	types::{FastMap, FastSet},
};
use base64::{Engine, engine::general_purpose::STANDARD};
use replay_view::{CHAT_LINES, ChatLine, TickInfo};
use serde::{Deserialize, Serialize};
use std::io::Cursor;

/// A chat picture of an icon. `frame` counts from 1, 0 for none given.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct IconPicture {
	pub icon: u32,
	pub state: String,
	pub dir: u8,
	pub frame: u16,
}

/// Chat read since the last `Progress`: new lines, the new end of each feed
/// as places in the whole chat, and new pictures, None for an obj or mob's,
/// which the panel leaves out.
#[derive(Default, Serialize, Deserialize)]
pub struct NewChat {
	pub lines: Vec<ChatLine>,
	pub global: Vec<usize>,
	pub of: Vec<(String, Vec<usize>)>,
	pub pictures: Vec<Option<IconPicture>>,
}

/// A call into the chat page.
pub enum ToPanel {
	/// `show(payload)`, the payload as JSON.
	Show(String),
	/// `picture(n, url)`: chat picture `n` as an inline PNG, or None when it
	/// cannot be drawn.
	Picture(usize, Option<String>),
}

#[derive(Default)]
pub struct Chat {
	/// The open file's number: the page drops what it built for another.
	file: u64,
	lines: Vec<ChatLine>,
	global: Vec<usize>,
	of: FastMap<String, Vec<usize>>,
	pictures: Vec<Option<IconPicture>>,
	/// Pictures the page has been given.
	told: FastSet<usize>,
	/// Pictures a line on the page names, waiting for their icon.
	waiting: Vec<usize>,
	/// Pictures told null because their icon failed. An icon pack dropped on
	/// the window forgets failed icons, and then these are asked for again.
	failed: Vec<usize>,
	/// What the page shows: the feed's ckey, its last line, the title.
	shown: Option<(Option<String>, Option<usize>, String)>,
}

#[derive(Serialize)]
struct Payload<'a> {
	file: u64,
	title: &'a str,
	lines: Vec<Line<'a>>,
}

#[derive(Serialize)]
struct Line<'a> {
	index: usize,
	/// From the first tick.
	ms: f64,
	html: bool,
	text: &'a str,
	images: &'a [(String, usize)],
}

impl Chat {
	pub fn open(&mut self, file: u64) {
		*self = Self {
			file,
			..Self::default()
		};
	}

	pub fn extend(&mut self, new: NewChat) {
		self.lines.extend(new.lines);
		self.global.extend(new.global);
		for (ckey, tail) in new.of {
			self.of.entry(ckey).or_default().extend(tail);
		}
		self.pictures.extend(new.pictures);
	}

	/// The last lines at or before `tick`: `ckey`'s own log, as the file names
	/// it, or without one the feed everyone can read. `Viewer::chat`'s rule.
	pub fn feed(&self, tick: u32, ckey: Option<&str>) -> &[usize] {
		let feed = match ckey {
			Some(ckey) => self.of.get(ckey).map_or(&[][..], Vec::as_slice),
			None => &self.global,
		};
		let end = feed.partition_point(|&index| self.lines[index].tick <= tick);
		&feed[end.saturating_sub(CHAT_LINES)..end]
	}

	/// What the page has to be told: the feed again when its last line or
	/// title changed, and any picture whose icon has come. `ticks` are the
	/// recording's, for each line's time.
	pub fn update(
		&mut self,
		tick: u32,
		ckey: Option<&str>,
		title: &str,
		ticks: &[TickInfo],
		icons: &mut Icons,
	) -> Vec<ToPanel> {
		let mut calls = Vec::new();
		let feed = self.feed(tick, ckey);
		let last = feed.last().copied();
		let same = self
			.shown
			.as_ref()
			.is_some_and(|(was_ckey, was_last, was_title)| {
				was_ckey.as_deref() == ckey && *was_last == last && was_title == title
			});
		if !same {
			let first_ms = ticks.first().map_or(0.0, |tick| tick.time_ms);
			let lines = feed
				.iter()
				.map(|&index| {
					let line = &self.lines[index];
					let at = ticks.partition_point(|tick| tick.seq < line.tick);
					Line {
						index,
						ms: ticks.get(at).map_or(0.0, |tick| tick.time_ms - first_ms),
						html: line.html,
						text: &line.text,
						images: &line.images,
					}
				})
				.collect();
			let payload = Payload {
				file: self.file,
				title,
				lines,
			};
			calls.push(ToPanel::Show(
				serde_json::to_string(&payload).expect("the chat payload encodes"),
			));
			let named: Vec<usize> = feed
				.iter()
				.flat_map(|&index| self.lines[index].images.iter().map(|&(_, n)| n))
				.collect();
			for n in named {
				if !self.told.contains(&n) && !self.waiting.contains(&n) {
					self.waiting.push(n);
				}
			}
			self.shown = Some((ckey.map(str::to_owned), last, title.to_owned()));
		}
		self.tell_pictures(icons, &mut calls);
		calls
	}

	fn tell_pictures(&mut self, icons: &mut Icons, calls: &mut Vec<ToPanel>) {
		let Self {
			waiting,
			failed,
			pictures,
			told,
			..
		} = self;
		let icon_of = |n: usize| pictures.get(n)?.as_ref().map(|picture| picture.icon);
		failed.retain(|&n| {
			let still = icon_of(n)
				.is_some_and(|icon| matches!(icons.slots.get(&icon), Some(IconSlot::Failed(_))));
			if !still {
				waiting.push(n);
			}
			still
		});
		if waiting.is_empty() {
			return;
		}
		// asked again after `Icons::keep` dropped one, or a new pack came
		icons.want(waiting.iter().filter_map(|&n| icon_of(n)));
		waiting.retain(|&n| {
			let url = match pictures.get(n) {
				Some(Some(picture)) => match icons.slots.get(&picture.icon) {
					None => return true,
					Some(IconSlot::Failed(_)) => {
						failed.push(n);
						None
					}
					Some(IconSlot::Ready(sheet)) => png_url(sheet, picture),
				},
				_ => None,
			};
			calls.push(ToPanel::Picture(n, url));
			told.insert(n);
			false
		});
	}

	/// Whether a picture waiting to be drawn needs this icon, so it is not let
	/// go before then. A failed icon is held too: let go, it would be asked
	/// for and fail again on every tick shown.
	pub fn holds(&self, icon: u32) -> bool {
		self.waiting
			.iter()
			.chain(&self.failed)
			.any(|&n| matches!(self.pictures.get(n), Some(Some(picture)) if picture.icon == icon))
	}
}

fn png_url(sheet: &Sheet, picture: &IconPicture) -> Option<String> {
	let state = sheet.state_of(&picture.state)?;
	let dir = if picture.dir == 0 { 2 } else { picture.dir };
	// always a frame: with none, cell_of picks the last frame of a state that
	// plays a set number of times, and BYOND's browser shows the first
	let frame = u32::from(picture.frame.saturating_sub(1));
	let cell = sheet
		.cells(state)
		.get(cell_of(&sheet.states[state], dir, None, Some(frame)))?;
	let mut png = Vec::new();
	cell.write_to(&mut Cursor::new(&mut png), image::ImageFormat::Png)
		.ok()?;
	Some(format!("data:image/png;base64,{}", STANDARD.encode(png)))
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::source::{Said, new_chat};
	use serde_json::json;

	fn line(tick: u32) -> ChatLine {
		ChatLine {
			tick,
			kind: "say".to_owned(),
			text: format!("line {tick}"),
			html: false,
			images: Vec::new(),
		}
	}

	/// The worker sends what reading in learned since its last message; the
	/// counters it keeps are where a line would go missing.
	#[test]
	fn chat_read_in_two_parts_shows_what_it_shows_read_in_one() {
		let lines = [line(1), line(2), line(3), line(4)];
		let global = [1, 3];
		let pictures = [
			json!({"icon": 7, "state": "a", "dir": 4, "frame": 2}),
			json!({"appearance": 5, "icons": [], "appearances": {}}),
		];
		// after two lines alice has one; bob's only line comes in the second
		let early: FastMap<String, Vec<usize>> =
			[("alice".to_owned(), vec![0])].into_iter().collect();
		let all: FastMap<String, Vec<usize>> = [
			("alice".to_owned(), vec![0, 2]),
			("bob".to_owned(), vec![3]),
		]
		.into_iter()
		.collect();

		let mut said = Said::default();
		let mut split = Chat::default();
		split.extend(new_chat(
			&lines[..2],
			&global[..1],
			&early,
			&pictures[..1],
			&mut said,
		));
		split.extend(new_chat(&lines, &global, &all, &pictures, &mut said));

		let mut whole = Chat::default();
		whole.extend(new_chat(
			&lines,
			&global,
			&all,
			&pictures,
			&mut Said::default(),
		));

		for (ckey, wanted) in [
			(Some("alice"), &[0, 2][..]),
			(Some("bob"), &[3]),
			(None, &[1, 3]),
		] {
			assert_eq!(whole.feed(4, ckey), wanted, "{ckey:?}");
			assert_eq!(split.feed(4, ckey), wanted, "{ckey:?}");
		}
		assert_eq!(split.lines.len(), 4);
		assert_eq!(split.pictures, [
			Some(IconPicture {
				icon: 7,
				state: "a".to_owned(),
				dir: 4,
				frame: 2,
			}),
			None,
		]);
	}

	/// A picture whose icon failed (no icon pack yet) is told null; once a
	/// dropped pack makes `Icons` forget the failure, it is asked for again.
	#[test]
	fn a_failed_picture_is_asked_for_again_after_its_icon_is_forgotten() {
		let mut chat = Chat::default();
		let mut named = line(1);
		named.html = true;
		named.images = vec![("x".to_owned(), 0)];
		chat.extend(NewChat {
			lines: vec![named],
			global: vec![0],
			of: Vec::new(),
			pictures: vec![Some(IconPicture {
				icon: 7,
				state: String::new(),
				dir: 2,
				frame: 0,
			})],
		});
		let mut icons = Icons::start(|| {}, false);
		let failed = |calls: &[ToPanel]| {
			calls
				.iter()
				.filter(|call| matches!(call, ToPanel::Picture(0, None)))
				.count()
		};

		icons
			.slots
			.insert(7, IconSlot::Failed("no pack".to_owned()));
		assert_eq!(
			failed(&chat.update(1, None, "everyone", &[], &mut icons)),
			1
		);
		assert!(
			chat.holds(7),
			"a failed icon let go is asked for every tick"
		);
		assert_eq!(
			failed(&chat.update(1, None, "everyone", &[], &mut icons)),
			0
		);

		// what `Icons::pack` does to a failed slot
		icons.slots.remove(&7);
		assert_eq!(
			failed(&chat.update(1, None, "everyone", &[], &mut icons)),
			0
		);
		icons
			.slots
			.insert(7, IconSlot::Failed("still no pack".to_owned()));
		assert_eq!(
			failed(&chat.update(1, None, "everyone", &[], &mut icons)),
			1
		);
	}
}
