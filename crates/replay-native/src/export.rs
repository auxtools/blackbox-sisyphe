//! Shared clip and timelapse export settings, frame scheduling, and progress
//! tracking for both the desktop and browser exporters.

use crate::{
	glide::SEEK_GLIDE_TICKS,
	goto::{self, Goto},
};
use parking_lot::Mutex;
use replay_view::{Rect, TickInfo};
use std::{
	ops::RangeInclusive,
	sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering},
};
use web_time::Instant;

/// The tiles to build a World of: `screen` tiles around `cam`, plus `margin`
/// on each side, inside a `map` of that many tiles.
pub fn rect_around(
	cam: (f32, f32),
	screen: (f32, f32),
	margin: u32,
	map: (u32, u32),
	z: u32,
) -> Rect {
	let clamp_x = |x: f32| (x.max(0.0) as u32).min(map.0.saturating_sub(1));
	let clamp_y = |y: f32| (y.max(0.0) as u32).min(map.1.saturating_sub(1));
	let margin = margin as f32;
	Rect {
		x0: clamp_x((cam.0 - screen.0 / 2.0).floor() - margin),
		y0: clamp_y((cam.1 - screen.1 / 2.0).floor() - margin),
		x1: clamp_x((cam.0 + screen.0 / 2.0).ceil() - 1.0 + margin),
		y1: clamp_y((cam.1 + screen.1 / 2.0).ceil() - 1.0 + margin),
		z,
	}
}

/// Biggest frame side an encoder gets. The whole map is about 8000 px a side,
/// which software and hardware H.264 encoders refuse or crawl through.
pub const MAX_SIDE: u32 = 4096;

/// Tiles built past each edge, as the window does: `client.pixel_*` and big
/// sprites reach past the screen.
pub const MARGIN: u32 = 4;

pub const FPS_CHOICES: [u32; 4] = [15, 24, 30, 60];
pub const SCALE_CHOICES: [f32; 3] = [0.5, 1.0, 2.0];
pub const SPEED_PRESETS: [(f64, &str); 6] = [
	(1.0, "1x"),
	(2.0, "2x"),
	(4.0, "4x"),
	(15.0, "15x"),
	(60.0, "60x"),
	(120.0, "120x"),
];

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Quality {
	#[default]
	High,
	Medium,
	Small,
}

impl Quality {
	pub const ALL: [Self; 3] = [Self::High, Self::Medium, Self::Small];

	pub fn label(self) -> &'static str {
		match self {
			Self::High => "high",
			Self::Medium => "medium",
			Self::Small => "small",
		}
	}

	/// libx264 constant rate factor for desktop `ffmpeg` runs.
	#[cfg(not(target_arch = "wasm32"))]
	pub fn crf(self) -> u32 {
		match self {
			Self::High => 18,
			Self::Medium => 23,
			Self::Small => 28,
		}
	}

	/// Target WebCodecs H.264 bitrate in bits per second, scaled to pixel rate.
	#[cfg(any(target_arch = "wasm32", test))]
	pub fn bitrate(self, width: u32, height: u32, fps: u32) -> u32 {
		let bpp = match self {
			Self::High => 0.28,
			Self::Medium => 0.14,
			Self::Small => 0.07,
		};
		let raw = f64::from(width) * f64::from(height) * f64::from(fps) * bpp;
		raw.round().clamp(500_000.0, 45_000_000.0) as u32
	}
}

#[derive(Clone, Debug, PartialEq)]
pub enum CameraMode {
	/// Follows `ckey`. `size: None` uses the player's own screen size in tiles
	/// (with HUD and sight); `Some((w, h))` overrides the tile area shown.
	Follow {
		ckey: String,
		size: Option<(u32, u32)>,
	},
	/// Watches a fixed spot on 0-based level `z`, showing `size` tiles across
	/// centered on `center`.
	Fixed {
		center: (f32, f32),
		size: (u32, u32),
		z: u32,
	},
}

impl CameraMode {
	/// Converts CLI `--rect` / `--z` / `--follow` arguments into a
	/// `CameraMode`.
	#[cfg(not(target_arch = "wasm32"))]
	pub fn from_cli(
		rect: Option<[u32; 4]>,
		z: u32,
		follow: Option<String>,
		map: (u32, u32),
	) -> Self {
		match follow {
			Some(ckey) => {
				let size = rect.map(|[x0, y0, x1, y1]| (x1 - x0 + 1, y1 - y0 + 1));
				Self::Follow { ckey, size }
			}
			None => {
				let [x0, y0, x1, y1] =
					rect.unwrap_or([0, 0, map.0.saturating_sub(1), map.1.saturating_sub(1)]);
				let size = ((x1 - x0 + 1).max(1), (y1 - y0 + 1).max(1));
				let center = ((x0 + x1 + 1) as f32 / 2.0, (y0 + y1 + 1) as f32 / 2.0);
				Self::Fixed { center, size, z }
			}
		}
	}

	pub fn follow_ckey(&self) -> Option<&str> {
		match self {
			Self::Follow { ckey, .. } => Some(ckey.as_str()),
			Self::Fixed { .. } => None,
		}
	}

	/// Returns `(screen_tiles, initial_center, z)` using `default_follow_tiles`
	/// when following a player without a custom tile override.
	pub fn resolve(
		&self,
		default_follow_tiles: (u32, u32),
		map: (u32, u32),
	) -> ((f32, f32), (f32, f32), u32) {
		match self {
			Self::Follow { size, .. } => {
				let (w, h) = size.unwrap_or(default_follow_tiles);
				let screen = (w.max(1) as f32, h.max(1) as f32);
				let center = (map.0 as f32 / 2.0, map.1 as f32 / 2.0);
				(screen, center, 0)
			}
			Self::Fixed { center, size, z } => {
				let screen = (size.0.max(1) as f32, size.1.max(1) as f32);
				(screen, *center, *z)
			}
		}
	}
}

#[derive(Clone, Debug)]
pub struct ExportConfig {
	pub from: usize,
	pub until: usize,
	/// Game seconds per second of output video.
	pub speed: f64,
	pub fps: u32,
	pub scale: f32,
	pub quality: Quality,
	pub camera: CameraMode,
	pub player_planes: bool,
	pub night_vision: bool,
	pub draw_text: bool,
	pub draw_particles: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Dimensions {
	/// Unscaled map view size in pixels.
	pub view_w: u32,
	pub view_h: u32,
	/// Scaled size before even-pixel padding.
	pub scaled_w: u32,
	pub scaled_h: u32,
	/// Final encoded video size, padded up to even dimensions for `yuv420p`.
	pub out_w: u32,
	pub out_h: u32,
}

pub fn dimensions(screen: (f32, f32), tile: f32, scale: f32) -> Result<Dimensions, String> {
	if tile <= 0.0 || scale <= 0.0 {
		return Err("tile size and scale have to be above 0".to_owned());
	}
	let view_w = (screen.0 * tile).round().max(1.0) as u32;
	let view_h = (screen.1 * tile).round().max(1.0) as u32;
	let scaled_w = (view_w as f32 * scale).round().max(2.0) as u32;
	let scaled_h = (view_h as f32 * scale).round().max(2.0) as u32;
	let out_w = scaled_w + (scaled_w & 1);
	let out_h = scaled_h + (scaled_h & 1);
	if view_w > MAX_SIDE || view_h > MAX_SIDE {
		return Err(format!(
			"a {view_w}x{view_h} px view is too big; show a smaller area, at most {MAX_SIDE} px a \
			 side"
		));
	}
	if out_w > MAX_SIDE || out_h > MAX_SIDE {
		return Err(format!(
			"a {out_w}x{out_h} px video frame at {scale}x scale is too big; pick a smaller scale \
			 or area (max {MAX_SIDE} px)"
		));
	}
	Ok(Dimensions {
		view_w,
		view_h,
		scaled_w,
		scaled_h,
		out_w,
		out_h,
	})
}

/// Exact frame-by-frame timing and tick stepping for an export run.
#[derive(Clone, Copy, Debug)]
pub struct FrameSchedule {
	pub from: usize,
	pub until: usize,
	pub start_ms: f64,
	pub step_ms: f64,
	pub fps: u32,
	pub frames: u64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct FrameStep {
	pub now_ms: f64,
	pub tick_index: usize,
	/// Ticks to seek and build so glides land where playback would put them,
	/// or `None` when the frame stays on `built`.
	pub build_ticks: Option<RangeInclusive<usize>>,
	pub timestamp_us: u64,
	pub duration_us: u64,
}

impl FrameSchedule {
	pub fn new(
		ticks: &[TickInfo],
		from: usize,
		until: usize,
		speed: f64,
		fps: u32,
	) -> Result<Self, String> {
		if ticks.is_empty() {
			return Err("the recording has no ticks".to_owned());
		}
		if speed <= 0.0 || fps == 0 {
			return Err("the speed and frame rate have to be above 0".to_owned());
		}
		if from >= ticks.len() || until >= ticks.len() {
			return Err("the chosen tick range is outside the recording".to_owned());
		}
		if until < from {
			return Err(format!(
				"it ends on tick {} before it starts on tick {}",
				ticks[until].seq, ticks[from].seq
			));
		}
		let start_ms = ticks[from].time_ms;
		let end_ms = ticks[until].time_ms;
		let step_ms = speed * 1000.0 / f64::from(fps);
		let frames = ((end_ms - start_ms) / step_ms).floor().max(0.0) as u64 + 1;
		Ok(Self {
			from,
			until,
			start_ms,
			step_ms,
			fps,
			frames,
		})
	}

	pub fn video_seconds(&self) -> f64 {
		self.frames as f64 / f64::from(self.fps)
	}

	pub fn step(&self, ticks: &[TickInfo], frame: u64, built: Option<usize>) -> FrameStep {
		let now_ms = self.start_ms + frame as f64 * self.step_ms;
		let tick_index = ticks
			.partition_point(|tick| tick.time_ms <= now_ms)
			.saturating_sub(1)
			.max(self.from)
			.min(self.until);
		let build_ticks = (built != Some(tick_index)).then(|| {
			let first = built
				.map_or(0, |at| at + 1)
				.max(tick_index.saturating_sub(SEEK_GLIDE_TICKS));
			first..=tick_index
		});
		let timestamp_us = (frame * 1_000_000) / u64::from(self.fps);
		let next_us = ((frame + 1) * 1_000_000) / u64::from(self.fps);
		FrameStep {
			now_ms,
			tick_index,
			build_ticks,
			timestamp_us,
			duration_us: next_us - timestamp_us,
		}
	}
}

/// Nearest-neighbor resize + bottom/right black pad into an RGBA buffer of
/// `dims.out_w x dims.out_h`. Reuses `dst` across frames.
pub fn scale_and_pad_rgba(src: &[u8], dims: Dimensions, dst: &mut Vec<u8>) {
	let out_len = (dims.out_w * dims.out_h * 4) as usize;
	if dims.view_w == dims.out_w
		&& dims.view_h == dims.out_h
		&& dims.scaled_w == dims.out_w
		&& dims.scaled_h == dims.out_h
	{
		dst.clear();
		dst.extend_from_slice(&src[..out_len]);
		return;
	}
	dst.resize(out_len, 0);
	// pad pixels default to opaque black so yuv420p edges don't bleed
	// green/grey
	for px in dst.as_chunks_mut::<4>().0 {
		*px = [0, 0, 0, 255];
	}
	let (vw, vh) = (dims.view_w as usize, dims.view_h as usize);
	let (sw, sh) = (dims.scaled_w as usize, dims.scaled_h as usize);
	let ow = dims.out_w as usize;
	for y in 0..sh {
		let sy = (y * vh / sh).min(vh - 1);
		let src_row = &src[sy * vw * 4..(sy + 1) * vw * 4];
		let dst_row = &mut dst[y * ow * 4..(y * ow + sw) * 4];
		if sw == vw {
			dst_row.copy_from_slice(src_row);
		} else {
			for x in 0..sw {
				let sx = (x * vw / sw).min(vw - 1);
				dst_row[x * 4..x * 4 + 4].copy_from_slice(&src_row[sx * 4..sx * 4 + 4]);
			}
		}
	}
}

/// Formats an offset from the recording's start in `M:SS` or `H:MM:SS`.
pub fn format_offset_ms(ms: f64) -> String {
	let total_s = (ms.max(0.0) / 1000.0).floor() as u64;
	let s = total_s % 60;
	let m = (total_s / 60) % 60;
	let h = total_s / 3600;
	if h > 0 {
		format!("{h}:{m:02}:{s:02}")
	} else {
		format!("{m}:{s:02}")
	}
}

/// Parses a time (`1:02:30`, `5:00`) or tick (`t1234`, `1234`) into an index in
/// `ticks`.
pub fn parse_range_point(text: &str, ticks: &[TickInfo]) -> Result<usize, String> {
	if ticks.is_empty() {
		return Err("the recording has no ticks".to_owned());
	}
	let clock0 = ticks[0].time_ms;
	let span = ticks[ticks.len() - 1].time_ms - clock0;
	match goto::parse(text)? {
		Goto::Ms(ms) if ms <= span + 0.5 => {
			let target = clock0 + ms;
			Ok(ticks
				.partition_point(|tick| tick.time_ms <= target)
				.saturating_sub(1))
		}
		Goto::Ms(_) => Err(format!("{} is past the end", text.trim())),
		Goto::Tick(seq) => {
			let idx = ticks.partition_point(|tick| tick.seq < seq);
			if idx < ticks.len() {
				Ok(idx)
			} else {
				Err(format!("tick {seq} is past the end"))
			}
		}
	}
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Stage {
	Opening = 0,
	Rendering = 1,
	Finalizing = 2,
}

impl Stage {
	fn from_u8(v: u8) -> Self {
		match v {
			0 => Self::Opening,
			2 => Self::Finalizing,
			_ => Self::Rendering,
		}
	}
}

/// Shared progress state between the UI and an active export run.
pub struct Progress {
	pub frames: AtomicU64,
	pub done: AtomicU64,
	pub fps: AtomicU64,
	/// Stop early and save the frames drawn so far.
	pub stop_and_save: AtomicBool,
	/// Abort and discard the output.
	pub cancel: AtomicBool,
	stage: AtomicU8,
	render_started: Mutex<Option<Instant>>,
}

impl Default for Progress {
	fn default() -> Self {
		Self {
			frames: AtomicU64::new(0),
			done: AtomicU64::new(0),
			fps: AtomicU64::new(30),
			stop_and_save: AtomicBool::new(false),
			cancel: AtomicBool::new(false),
			stage: AtomicU8::new(Stage::Opening as u8),
			render_started: Mutex::new(None),
		}
	}
}

impl Progress {
	pub fn begin_rendering(&self, total_frames: u64, fps: u32) {
		self.frames.store(total_frames, Ordering::Relaxed);
		self.fps.store(u64::from(fps.max(1)), Ordering::Relaxed);
		*self.render_started.lock() = Some(Instant::now());
		self.stage.store(Stage::Rendering as u8, Ordering::Relaxed);
	}

	pub fn begin_finalizing(&self) {
		self.stage.store(Stage::Finalizing as u8, Ordering::Relaxed);
	}

	pub fn should_stop(&self) -> bool {
		self.cancel.load(Ordering::Relaxed) || self.stop_and_save.load(Ordering::Relaxed)
	}

	pub fn is_cancelled(&self) -> bool {
		self.cancel.load(Ordering::Relaxed)
	}

	pub fn stage(&self) -> Stage {
		Stage::from_u8(self.stage.load(Ordering::Relaxed))
	}

	/// Human-readable status text and `[0.0, 1.0]` fraction for the progress
	/// bar.
	pub fn summary(&self) -> (f32, String) {
		let stage = self.stage();
		let total = self.frames.load(Ordering::Relaxed);
		let done = self.done.load(Ordering::Relaxed);
		match stage {
			Stage::Opening => (0.0, "opening".to_owned()),
			Stage::Finalizing => (1.0, format!("finalizing ({done} frames)...")),
			Stage::Rendering if total == 0 => (0.0, "preparing...".to_owned()),
			Stage::Rendering => {
				let frac = (done as f32 / total as f32).clamp(0.0, 1.0);
				let elapsed = self
					.render_started
					.lock()
					.map_or(0.0, |at| at.elapsed().as_secs_f64());
				if done > 2 && elapsed > 0.25 {
					let fps = self.fps.load(Ordering::Relaxed).max(1) as f64;
					let frames_per_sec = done as f64 / elapsed;
					let realtime_x = frames_per_sec / fps;
					let left_s =
						((total.saturating_sub(done)) as f64 / frames_per_sec).ceil() as u64;
					(
						frac,
						format!("{done} / {total} frames ({realtime_x:.1}x, ~{left_s}s left)"),
					)
				} else {
					(frac, format!("{done} / {total} frames"))
				}
			}
		}
	}
}

#[cfg(test)]
mod tests {
	use super::{
		Dimensions, FrameSchedule, Quality, dimensions, parse_range_point, scale_and_pad_rgba,
	};
	use replay_view::TickInfo;

	fn sample_ticks() -> Vec<TickInfo> {
		(0..=100)
			.map(|i| TickInfo {
				seq: 1000 + i,
				time_ms: 50_000.0 + f64::from(i) * 100.0,
				world_time: i as f32,
			})
			.collect()
	}

	#[test]
	fn schedule_counts_frames_and_glide_windows() {
		let ticks = sample_ticks();
		// 10 seconds of game time at 1x, 30 fps -> 301 frames (including t=0
		// and t=10s)
		let sched = FrameSchedule::new(&ticks, 0, 100, 1.0, 30).expect("valid schedule");
		assert_eq!(sched.frames, 301);

		let step0 = sched.step(&ticks, 0, None);
		assert_eq!(step0.tick_index, 0);
		assert_eq!(step0.build_ticks, Some(0..=0));
		assert_eq!(step0.timestamp_us, 0);

		// frame 1 is 33.3ms in, still on tick 0 -> no rebuild
		let step1 = sched.step(&ticks, 1, Some(0));
		assert_eq!(step1.tick_index, 0);
		assert_eq!(step1.build_ticks, None);

		// jumping straight to tick 50 builds at most SEEK_GLIDE_TICKS (4) prior
		// ticks
		let jump = sched.step(&ticks, 150, Some(0));
		assert_eq!(jump.tick_index, 50);
		assert_eq!(jump.build_ticks, Some(46..=50));
	}

	#[test]
	fn dimensions_pad_to_even_and_enforce_limit() {
		// 15x15 tiles at 32px = 480x480; 0.5x = 240x240
		assert_eq!(
			dimensions((15.0, 15.0), 32.0, 0.5).expect("fits"),
			Dimensions {
				view_w: 480,
				view_h: 480,
				scaled_w: 240,
				scaled_h: 240,
				out_w: 240,
				out_h: 240,
			}
		);
		// odd scaled dimension pads up to even
		let odd = dimensions((3.0, 3.0), 15.0, 1.0).expect("fits");
		assert_eq!((odd.view_w, odd.scaled_w, odd.out_w), (45, 45, 46));

		// > 4096 px rejected
		assert!(dimensions((100.0, 100.0), 32.0, 2.0).is_err());
	}

	#[test]
	fn scale_and_pad_preserves_pixels_and_pads_black() {
		// 2x1 red+blue -> 2x scale -> 4x2
		let src = vec![255, 0, 0, 255, 0, 0, 255, 255];
		let dims = Dimensions {
			view_w: 2,
			view_h: 1,
			scaled_w: 4,
			scaled_h: 2,
			out_w: 4,
			out_h: 2,
		};
		let mut dst = Vec::new();
		scale_and_pad_rgba(&src, dims, &mut dst);
		assert_eq!(dst.len(), 4 * 2 * 4);
		assert_eq!(&dst[0..8], &[255, 0, 0, 255, 255, 0, 0, 255]);
		assert_eq!(&dst[8..16], &[0, 0, 255, 255, 0, 0, 255, 255]);
	}

	#[test]
	fn range_points_parse_times_and_ticks() {
		let ticks = sample_ticks();
		assert_eq!(parse_range_point("0:05", &ticks), Ok(50));
		assert_eq!(parse_range_point("t1025", &ticks), Ok(25));
		assert!(parse_range_point("0:30", &ticks).is_err());
	}

	#[test]
	fn quality_bitrate_scales_reasonably() {
		let hd_high = Quality::High.bitrate(1920, 1080, 30);
		let hd_small = Quality::Small.bitrate(1920, 1080, 30);
		assert!(hd_high > hd_small);
		assert!((10_000_000..=45_000_000).contains(&hd_high));
	}
}
