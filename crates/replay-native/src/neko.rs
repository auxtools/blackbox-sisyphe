//! Oneko cursor-chasing cat easter egg, based on crgimenes/neko
//! (BSD-2-Clause, see `assets/NEKO_LICENSE.txt`). Spawns when observing ckey
//! `absolucy`, or a mob named `Shion Rosenthal` or `Muffin Rosenthal`, and
//! stays until another replay is opened or the app restarts.

use crate::world::ClientInfo;
use eframe::egui::{
	self, Color32, ColorImage, Id, LayerId, Order, Pos2, Rect, TextureHandle, TextureOptions,
};

const SHEET_PNG: &[u8] = include_bytes!("../assets/neko.png");
const SPRITE_SIZE: f32 = 32.0;
const SHEET_COLS: f32 = 8.0;
const SHEET_ROWS: f32 = 4.0;

/// Fixed simulation step: 50 Hz, matching crgimenes/neko.
const TICK_MS: f64 = 20.0;
/// Caps a long frame or tab switch so the cat never teleports.
const MAX_DT_MS: f64 = 100.0;
/// Pixels moved per 20 ms tick (100 px/s, matching both oneko.js and neko).
const SPEED: f32 = 2.0;
const ARRIVAL_DIST: f32 = 32.0;
const DIRECTION_SECTOR: f32 = 45.0;
const DIRECTION_HALF_SECTOR: f32 = 22.5;
/// Small overlap around sector boundaries so diagonal movement does not
/// flicker.
const DIRECTION_HYSTERESIS: f32 = 3.0;

const ALERT_TICKS: u16 = 18;
const SIT_TICKS: u16 = 50;
const SCRATCH_TICKS: u16 = 48;
const WASH_TICKS: u16 = 48;
const YAWN_TICKS: u16 = 64;

const TRIGGER_CKEY: &str = "absolucy";
const TRIGGER_MOBS: [&str; 2] = ["Shion Rosenthal", "Muffin Rosenthal"];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Direction {
	Right = 0,
	DownRight = 1,
	Down = 2,
	DownLeft = 3,
	Left = 4,
	UpLeft = 5,
	Up = 6,
	UpRight = 7,
}

impl Direction {
	const ALL: [Self; 8] = [
		Self::Right,
		Self::DownRight,
		Self::Down,
		Self::DownLeft,
		Self::Left,
		Self::UpLeft,
		Self::Up,
		Self::UpRight,
	];

	/// Two alternating `(col, row)` cells on the 8x4 oneko sprite sheet.
	fn cells(self) -> [(u8, u8); 2] {
		match self {
			Self::Right => [(3, 0), (3, 1)],
			Self::DownRight => [(5, 1), (5, 2)],
			Self::Down => [(6, 3), (7, 2)],
			Self::DownLeft => [(5, 3), (6, 1)],
			Self::Left => [(4, 2), (4, 3)],
			Self::UpLeft => [(1, 0), (1, 1)],
			Self::Up => [(1, 2), (1, 3)],
			Self::UpRight => [(0, 2), (0, 3)],
		}
	}

	fn center_angle(self) -> f32 {
		(self as u8) as f32 * DIRECTION_SECTOR
	}

	fn from_angle(angle: f32, prev: Option<Self>) -> Self {
		if let Some(prev) = prev {
			let diff = (angle - prev.center_angle()).abs();
			if diff.min(360.0 - diff) <= DIRECTION_HALF_SECTOR + DIRECTION_HYSTERESIS {
				return prev;
			}
		}
		let index = ((angle + DIRECTION_HALF_SECTOR) / DIRECTION_SECTOR).floor() as usize % 8;
		Self::ALL[index]
	}
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
	Alert { ticks: u16 },
	Run { dir: Direction, ticks: u16 },
	Sit { ticks: u16 },
	Scratch { ticks: u16 },
	Wash { ticks: u16 },
	Yawn { ticks: u16 },
	Sleep { ticks: u16 },
}

impl Phase {
	fn cell(self) -> (u8, u8) {
		match self {
			Self::Alert { .. } => (7, 3),
			Self::Run { dir, ticks } => dir.cells()[(ticks as usize / 8) % 2],
			Self::Sit { .. } => (3, 2),
			Self::Scratch { ticks } => [(5, 0), (6, 0)][(ticks as usize / 8) % 2],
			Self::Wash { ticks } => [(7, 0), (3, 2)][(ticks as usize / 12) % 2],
			Self::Yawn { ticks } => [(3, 3), (3, 2)][(ticks as usize / 32) % 2],
			Self::Sleep { ticks } => [(2, 0), (2, 1)][(ticks as usize / 32) % 2],
		}
	}
}

struct Cat {
	pos: Pos2,
	phase: Phase,
	accum_ms: f64,
}

impl Cat {
	fn spawn(pos: Pos2) -> Self {
		Self {
			pos,
			phase: Phase::Alert { ticks: 0 },
			accum_ms: 0.0,
		}
	}

	fn step(&mut self, target: Pos2, bounds: Rect) {
		let dx = target.x - self.pos.x;
		let dy = target.y - self.pos.y;
		let dist = dx.hypot(dy);
		if dist < ARRIVAL_DIST {
			self.phase = match self.phase {
				Phase::Alert { .. } | Phase::Run { .. } => Phase::Sit { ticks: 0 },
				Phase::Sit { ticks } if ticks + 1 >= SIT_TICKS => Phase::Scratch { ticks: 0 },
				Phase::Sit { ticks } => Phase::Sit { ticks: ticks + 1 },
				Phase::Scratch { ticks } if ticks + 1 >= SCRATCH_TICKS => Phase::Wash { ticks: 0 },
				Phase::Scratch { ticks } => Phase::Scratch { ticks: ticks + 1 },
				Phase::Wash { ticks } if ticks + 1 >= WASH_TICKS => Phase::Yawn { ticks: 0 },
				Phase::Wash { ticks } => Phase::Wash { ticks: ticks + 1 },
				Phase::Yawn { ticks } if ticks + 1 >= YAWN_TICKS => Phase::Sleep { ticks: 0 },
				Phase::Yawn { ticks } => Phase::Yawn { ticks: ticks + 1 },
				Phase::Sleep { ticks } => Phase::Sleep {
					ticks: (ticks + 1) % 64,
				},
			};
			self.pos = clamp_to_bounds(self.pos, bounds);
			return;
		}
		match self.phase {
			Phase::Sit { .. }
			| Phase::Scratch { .. }
			| Phase::Wash { .. }
			| Phase::Yawn { .. }
			| Phase::Sleep { .. } => {
				self.phase = Phase::Alert { ticks: 0 };
			}
			Phase::Alert { ticks } if ticks + 1 >= ALERT_TICKS => {
				let angle = dy.atan2(dx).to_degrees().rem_euclid(360.0);
				self.phase = Phase::Run {
					dir: Direction::from_angle(angle, None),
					ticks: 0,
				};
			}
			Phase::Alert { ticks } => {
				self.phase = Phase::Alert { ticks: ticks + 1 };
			}
			Phase::Run { dir, ticks } => {
				let angle = dy.atan2(dx).to_degrees().rem_euclid(360.0);
				let dir = Direction::from_angle(angle, Some(dir));
				let step = SPEED.min(dist);
				self.pos.x += dx / dist * step;
				self.pos.y += dy / dist * step;
				self.phase = Phase::Run {
					dir,
					ticks: (ticks + 1) % 16,
				};
			}
		}
		self.pos = clamp_to_bounds(self.pos, bounds);
	}
}

fn clamp_to_bounds(pos: Pos2, bounds: Rect) -> Pos2 {
	let half = SPRITE_SIZE * 0.5;
	let min_x = bounds.min.x + half;
	let max_x = bounds.max.x - half;
	let min_y = bounds.min.y + half;
	let max_y = bounds.max.y - half;
	let x = if min_x <= max_x {
		pos.x.clamp(min_x, max_x)
	} else {
		bounds.center().x
	};
	let y = if min_y <= max_y {
		pos.y.clamp(min_y, max_y)
	} else {
		bounds.center().y
	};
	Pos2::new(x, y)
}

fn is_trigger_mob(name: &str) -> bool {
	let trimmed = name.trim();
	TRIGGER_MOBS
		.iter()
		.any(|target| trimmed.eq_ignore_ascii_case(target))
}

/// Returns true if observing `client` (displayed under `shown_ckey` after
/// alias unlock) should summon the cat.
pub fn should_spawn(client: &ClientInfo, shown_ckey: &str) -> bool {
	client.ckey.eq_ignore_ascii_case(TRIGGER_CKEY)
		|| shown_ckey.eq_ignore_ascii_case(TRIGGER_CKEY)
		|| client.name.as_deref().is_some_and(is_trigger_mob)
		|| client.game_name.as_deref().is_some_and(is_trigger_mob)
}

fn decode_sheet() -> ColorImage {
	let rgba = image::load_from_memory_with_format(SHEET_PNG, image::ImageFormat::Png)
		.expect("embedded neko sprite sheet is a valid PNG")
		.into_rgba8();
	let size = [rgba.width() as usize, rgba.height() as usize];
	ColorImage::from_rgba_unmultiplied(size, rgba.as_raw())
}

#[derive(Default)]
pub struct Neko {
	cat: Option<Cat>,
	texture: Option<TextureHandle>,
}

impl Neko {
	pub fn is_active(&self) -> bool {
		self.cat.is_some()
	}

	/// Dismisses the cat when switching to another replay.
	pub fn reset(&mut self) {
		self.cat = None;
	}

	/// Summons the cat if it is not already out and `client` matches a trigger.
	pub fn check_trigger(&mut self, client: &ClientInfo, shown_ckey: &str, bounds: Rect) {
		if self.cat.is_none() && should_spawn(client, shown_ckey) {
			self.cat = Some(Cat::spawn(clamp_to_bounds(bounds.center(), bounds)));
		}
	}

	pub fn update(&mut self, dt_ms: f64, pointer: Option<Pos2>, bounds: Rect) {
		let Some(cat) = &mut self.cat else {
			return;
		};
		cat.accum_ms += dt_ms.clamp(0.0, MAX_DT_MS);
		while cat.accum_ms >= TICK_MS {
			cat.accum_ms -= TICK_MS;
			let target = pointer.unwrap_or(cat.pos);
			cat.step(target, bounds);
		}
	}

	pub fn draw(&mut self, ctx: &egui::Context) {
		let Some(cat) = &self.cat else {
			return;
		};
		let texture = self.texture.get_or_insert_with(|| {
			ctx.load_texture("oneko", decode_sheet(), TextureOptions::NEAREST)
		});
		let (col, row) = cat.phase.cell();
		let uv = Rect::from_min_max(
			Pos2::new(col as f32 / SHEET_COLS, row as f32 / SHEET_ROWS),
			Pos2::new((col + 1) as f32 / SHEET_COLS, (row + 1) as f32 / SHEET_ROWS),
		);
		let rect = Rect::from_center_size(cat.pos.round(), egui::vec2(SPRITE_SIZE, SPRITE_SIZE));
		// Tooltip order floats over panels and modals without ever stealing
		// clicks.
		let painter = ctx.layer_painter(LayerId::new(Order::Tooltip, Id::unique("oneko")));
		painter.image(texture.id(), rect, uv, Color32::WHITE);
	}
}

#[cfg(test)]
mod tests {
	use super::{
		ALERT_TICKS, Cat, Direction, Neko, Phase, SCRATCH_TICKS, SHEET_COLS, SHEET_ROWS, SIT_TICKS,
		SPRITE_SIZE, TICK_MS, WASH_TICKS, YAWN_TICKS, decode_sheet, should_spawn,
	};
	use crate::world::ClientInfo;
	use eframe::egui::{Pos2, Rect};

	fn client(ckey: &str, name: Option<&str>, game_name: Option<&str>) -> ClientInfo {
		ClientInfo {
			ckey: ckey.to_owned(),
			online: true,
			mob: Some(1),
			name: name.map(str::to_owned),
			game_name: game_name.map(str::to_owned),
			tile: None,
		}
	}

	#[test]
	fn trigger_matches_ckey_alias_and_mob_names() {
		assert!(should_spawn(&client("absolucy", None, None), "absolucy"));
		assert!(should_spawn(&client("AbsoLucy", None, None), "AbsoLucy"));
		assert!(should_spawn(&client("anon7", None, None), "absolucy"));
		assert!(should_spawn(
			&client("anon3", Some("Shion Rosenthal"), None),
			"anon3"
		));
		assert!(should_spawn(
			&client("anon4", Some("Muffin Rosenthal"), None),
			"anon4"
		));
		assert!(should_spawn(
			&client("anon5", Some("Some Disguise"), Some("Shion Rosenthal")),
			"anon5"
		));
		assert!(should_spawn(
			&client("anon6", Some("  muffin rosenthal "), None),
			"anon6"
		));

		assert!(!should_spawn(
			&client("someoneelse", Some("John Doe"), None),
			"someoneelse"
		));
		assert!(!should_spawn(
			&client("absolucy2", Some("Shion"), None),
			"absolucy2"
		));
	}

	#[test]
	fn cat_alerts_chases_idles_sleeps_and_wakes() {
		let bounds = Rect::from_min_max(Pos2::ZERO, Pos2::new(800.0, 600.0));
		let mut cat = Cat::spawn(Pos2::new(100.0, 100.0));
		let target = Pos2::new(200.0, 100.0);

		for _ in 0..ALERT_TICKS {
			cat.step(target, bounds);
		}
		assert!(matches!(cat.phase, Phase::Run {
			dir: Direction::Right,
			..
		}));

		// Run right until it catches the cursor.
		for _ in 0..60 {
			cat.step(target, bounds);
		}
		assert!(matches!(cat.phase, Phase::Sit { .. }));
		assert!((target.x - cat.pos.x).abs() < 32.0);

		// Wait out the full idle progression into sleep.
		let idle_total = SIT_TICKS + SCRATCH_TICKS + WASH_TICKS + YAWN_TICKS;
		for _ in 0..idle_total {
			cat.step(target, bounds);
		}
		assert!(matches!(cat.phase, Phase::Sleep { .. }));

		// Moving the cursor away wakes it with an alert beat first.
		cat.step(Pos2::new(600.0, 500.0), bounds);
		assert_eq!(cat.phase, Phase::Alert { ticks: 0 });
	}

	#[test]
	fn direction_hysteresis_keeps_previous_near_boundary() {
		// 22.5 deg is the boundary between Right (0) and DownRight (45).
		// At 24 deg, hysteresis keeps Right if we were already moving Right.
		assert_eq!(
			Direction::from_angle(24.0, Some(Direction::Right)),
			Direction::Right
		);
		assert_eq!(Direction::from_angle(24.0, None), Direction::DownRight);
		assert_eq!(
			Direction::from_angle(27.0, Some(Direction::Right)),
			Direction::DownRight
		);
	}

	#[test]
	fn neko_persists_until_reset() {
		let bounds = Rect::from_min_max(Pos2::ZERO, Pos2::new(640.0, 480.0));
		let mut neko = Neko::default();
		assert!(!neko.is_active());

		neko.check_trigger(&client("other", Some("Jane"), None), "other", bounds);
		assert!(!neko.is_active());

		neko.check_trigger(
			&client("anon1", Some("Shion Rosenthal"), None),
			"anon1",
			bounds,
		);
		assert!(neko.is_active());

		neko.update(TICK_MS * 3.0, Some(Pos2::new(50.0, 50.0)), bounds);
		assert!(neko.is_active());

		neko.reset();
		assert!(!neko.is_active());
	}

	#[test]
	fn sprite_sheet_has_pixels_in_every_mapped_cell() {
		let img = decode_sheet();
		assert_eq!(img.size, [
			(SHEET_COLS * SPRITE_SIZE) as usize,
			(SHEET_ROWS * SPRITE_SIZE) as usize,
		]);
		let mut cells = vec![
			Phase::Alert { ticks: 0 }.cell(),
			Phase::Sit { ticks: 0 }.cell(),
			Phase::Scratch { ticks: 0 }.cell(),
			Phase::Scratch { ticks: 8 }.cell(),
			Phase::Wash { ticks: 0 }.cell(),
			Phase::Wash { ticks: 12 }.cell(),
			Phase::Yawn { ticks: 0 }.cell(),
			Phase::Yawn { ticks: 32 }.cell(),
			Phase::Sleep { ticks: 0 }.cell(),
			Phase::Sleep { ticks: 32 }.cell(),
		];
		for dir in Direction::ALL {
			cells.extend(dir.cells());
		}
		for (col, row) in cells {
			let x0 = col as usize * SPRITE_SIZE as usize;
			let y0 = row as usize * SPRITE_SIZE as usize;
			let mut opaque = 0;
			for y in y0..y0 + SPRITE_SIZE as usize {
				for x in x0..x0 + SPRITE_SIZE as usize {
					if img.pixels[y * img.size[0] + x].a() > 0 {
						opaque += 1;
					}
				}
			}
			assert!(opaque > 0, "cell ({col}, {row}) is blank");
		}
	}
}
