//! Desktop clip and timelapse video export: draws frames with no window as
//! `--still` draws its picture, piped raw into `ffmpeg`. `--timelapse` runs it
//! from the command line; the window's export panel runs it on a thread with a
//! second copy of a local file so playback carries on meanwhile.

use crate::{
	TickPick,
	export::{self, CameraMode, Dimensions, FrameSchedule, MARGIN, Progress, Quality},
	glide,
	offscreen::{self, Cache, Drawer, Shot, SubmittedFrame},
	world::{self, Looks, Request, World},
};
use std::{
	fs,
	io::{Read, Write},
	path::{Path, PathBuf},
	process::{Child, Command, Stdio},
	sync::{
		atomic::Ordering,
		mpsc::{self, Receiver, SyncSender},
	},
	thread::{self, JoinHandle},
	time::Instant,
};

/// Decoded icons held before the ones the frame did not use go.
const ICON_BUDGET: usize = 1 << 30;

pub struct Timelapse {
	pub file: PathBuf,
	pub out: PathBuf,
	pub from: TickPick,
	pub until: TickPick,
	/// Game seconds a second of video.
	pub speed: f64,
	pub fps: u32,
	pub scale: f32,
	pub quality: Quality,
	pub camera: Option<CameraMode>,
	/// Used by the CLI when `camera` is not pre-built.
	pub rect: Option<[u32; 4]>,
	pub z: u32,
	pub follow: Option<String>,
	pub player_planes: bool,
	pub night_vision: bool,
	pub draw_text: bool,
	pub draw_particles: bool,
	/// The icon size for a file whose header does not say (before v4).
	pub tile: f32,
	pub cache: Cache,
}

fn harvest_submitted(
	drawer: &Drawer,
	submitted: SubmittedFrame,
	dims: Dimensions,
	raw_rgba: &mut Vec<u8>,
	out_rgba: &mut Vec<u8>,
	ffmpeg: &mut Ffmpeg,
) -> Result<(), String> {
	match submitted {
		SubmittedFrame::Unchanged => {}
		SubmittedFrame::Immediate(bytes) => {
			*raw_rgba = bytes;
			export::scale_and_pad_rgba(raw_rgba, dims, out_rgba);
		}
		SubmittedFrame::Pending(pending) => {
			drawer.finish_read(pending, raw_rgba)?;
			export::scale_and_pad_rgba(raw_rgba, dims, out_rgba);
		}
	}
	ffmpeg.write(out_rgba)
}

/// Draws the video. Returns a line saying what it made.
pub fn run(lapse: &Timelapse, progress: &Progress) -> Result<String, String> {
	let mut viewer = offscreen::open(&lapse.file, lapse.cache)?;
	let ticks = viewer.replay().ticks.clone();
	let (first, last) = (lapse.from.index(&ticks)?, lapse.until.index(&ticks)?);
	let schedule = FrameSchedule::new(&ticks, first, last, lapse.speed, lapse.fps)?;
	let clock0 = ticks[0].time_ms;
	let tick_ms = viewer.replay().tick_ms();
	let tile = world::tile_size(viewer.replay().icon_size, lapse.tile)?;
	viewer.seek(ticks[first].seq)?;
	let (maxx, maxy, _) = viewer.state().map_size;
	let map = (u32::from(maxx), u32::from(maxy));
	let camera = lapse
		.camera
		.clone()
		.unwrap_or_else(|| CameraMode::from_cli(lapse.rect, lapse.z, lapse.follow.clone(), map));
	let default_follow = (map.0.clamp(1, 15), map.1.clamp(1, 15));
	let (screen, mut cam, z) = camera.resolve(default_follow, map);
	let follow = camera.follow_ckey().map(str::to_owned);
	let dims = export::dimensions(screen, tile, lapse.scale)?;

	let mut drawer = Drawer::new(&mut viewer, &lapse.file)?;
	drawer.draw_text = lapse.draw_text;
	drawer.draw_particles = lapse.draw_particles;

	progress.begin_rendering(schedule.frames, lapse.fps);
	let mut ffmpeg = Ffmpeg::start(
		&lapse.out,
		dims.out_w,
		dims.out_h,
		lapse.fps,
		lapse.quality.crf(),
	)?;

	// Build Worlds on a producer thread so `viewer.seek` + `world::build` run
	// in parallel with `Drawer` (compose + GPU) and `ffmpeg` encoding.
	let (world_tx, world_rx) = mpsc::sync_channel::<Result<(usize, World), String>>(8);
	let prod_ticks = ticks.clone();
	let prod_follow = follow.clone();
	let prod_planes = lapse.player_planes;
	let prod_rect = crate::live_export::request_rect(cam, screen, MARGIN, map, z, follow.is_some());
	let prod_cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
	let prod_stop = prod_cancel.clone();
	let producer = thread::Builder::new()
		.name("export worlds".to_owned())
		.spawn(move || {
			let mut looks = Looks::default();
			let mut planned: Option<usize> = None;
			for frame in 0..schedule.frames {
				if prod_stop.load(Ordering::Relaxed) {
					return;
				}
				let step = schedule.step(&prod_ticks, frame, planned);
				let Some(range) = step.build_ticks else {
					continue;
				};
				planned = Some(step.tick_index);
				for at in range {
					if prod_stop.load(Ordering::Relaxed) {
						return;
					}
					let tick = &prod_ticks[at];
					if let Err(err) = viewer.seek(tick.seq) {
						let _ = world_tx.send(Err(err));
						return;
					}
					let request = Request {
						tick: tick.seq,
						rect: prod_rect,
						follow: prod_follow.clone(),
						player_planes: prod_planes,
					};
					let next = world::build(
						viewer.state(),
						viewer.replay(),
						viewer.players(),
						&request,
						&mut looks,
					);
					if world_tx.send(Ok((at, next))).is_err() {
						return;
					}
				}
			}
		})
		.expect("the export worlds thread starts");

	let mut shown: Option<(usize, World)> = None;
	let mut raw_rgba = Vec::new();
	let mut out_rgba = Vec::new();
	let mut in_flight: Option<SubmittedFrame> = None;
	let mut written = 0u64;
	let mut said = Instant::now();

	let drawn = (|| {
		for frame in 0..schedule.frames {
			if progress.should_stop() {
				break;
			}
			let built = shown.as_ref().map(|(at, _)| *at);
			let step = schedule.step(&ticks, frame, built);
			if let Some(range) = step.build_ticks {
				for expected in range {
					let (at, mut next) = world_rx
						.recv()
						.map_err(|_| "world producer stopped early".to_owned())??;
					debug_assert_eq!(at, expected);
					if let Some((before, prev)) = &shown
						&& before + 1 == at
						&& prev.rect.z == next.rect.z
					{
						glide::carry(prev, &mut next, ticks[at].time_ms, tile, tick_ms);
					}
					shown = Some((at, next));
				}
			}
			let (_, world) = shown.as_ref().expect("built above");
			// Submit frame `N` to the GPU before harvesting frame `N - 1`, so
			// the GPU stays 100% busy while the CPU copies and pipes `N - 1`.
			let (next_cam, submitted) = drawer.submit_frame(&Shot {
				world,
				now: step.now_ms,
				clock0,
				tick_ms,
				tile,
				screen,
				camera: cam,
				follow: follow.is_some(),
				night_vision: lapse.night_vision,
			})?;
			cam = next_cam;

			if let Some(prev) = in_flight.take() {
				harvest_submitted(
					&drawer,
					prev,
					dims,
					&mut raw_rgba,
					&mut out_rgba,
					&mut ffmpeg,
				)?;
				written += 1;
				progress.done.store(written, Ordering::Relaxed);
				if said.elapsed().as_secs() >= 5 {
					eprintln!("export: frame {written} of {}", schedule.frames);
					said = Instant::now();
				}
			}
			in_flight = Some(submitted);

			if drawer.icons.bytes() > ICON_BUDGET {
				drawer.icons.keep(|id| world.icons.contains(&id));
			}
		}
		if !progress.is_cancelled()
			&& let Some(last_sub) = in_flight.take()
		{
			harvest_submitted(
				&drawer,
				last_sub,
				dims,
				&mut raw_rgba,
				&mut out_rgba,
				&mut ffmpeg,
			)?;
			written += 1;
			progress.done.store(written, Ordering::Relaxed);
		}
		Ok::<_, String>(())
	})();

	prod_cancel.store(true, Ordering::Relaxed);
	drop(world_rx);
	let _ = producer.join();
	progress.begin_finalizing();
	if progress.is_cancelled() {
		ffmpeg.abort(&lapse.out);
		return Ok("cancelled".to_owned());
	}
	// ffmpeg's own complaint says more than the broken pipe a write got
	ffmpeg.finish()?;
	drawn?;
	let seconds = written as f64 / f64::from(lapse.fps);
	let out = lapse.out.display();
	Ok(if written < schedule.frames {
		format!(
			"saved {written} of {} frames; {seconds:.1} s of video in {out}",
			schedule.frames
		)
	} else {
		format!("{written} frames, {seconds:.1} s of video, in {out}")
	})
}

/// Pipes raw RGBA frames into `ffmpeg` through a bounded background writer
/// thread with buffer recycling so `libx264` runs in parallel with rendering.
pub(crate) struct Ffmpeg {
	child: Child,
	tx: Option<SyncSender<Vec<u8>>>,
	recycle_rx: Receiver<Vec<u8>>,
	writer: Option<JoinHandle<Result<(), String>>>,
	/// Read on a thread of its own: a full pipe nobody reads stalls ffmpeg.
	stderr: Option<JoinHandle<String>>,
}

impl Ffmpeg {
	pub(crate) fn start(out: &Path, w: u32, h: u32, fps: u32, crf: u32) -> Result<Self, String> {
		let mut command = Command::new("ffmpeg");
		command
			.args(["-hide_banner", "-loglevel", "error", "-y"])
			.args(["-f", "rawvideo", "-pix_fmt", "rgba"])
			.args(["-s", &format!("{w}x{h}"), "-framerate", &fps.to_string()])
			.args(["-i", "-"])
			.args([
				"-c:v",
				"libx264",
				"-preset",
				"veryfast",
				"-crf",
				&crf.to_string(),
				"-pix_fmt",
				"yuv420p",
			])
			.args(["-movflags", "+faststart"])
			.arg(out)
			.stdin(Stdio::piped())
			.stdout(Stdio::null())
			.stderr(Stdio::piped());
		// the no-console build would open a console window for it otherwise
		#[cfg(windows)]
		{
			use std::os::windows::process::CommandExt;
			const CREATE_NO_WINDOW: u32 = 0x0800_0000;
			command.creation_flags(CREATE_NO_WINDOW);
		}
		let mut child = command.spawn().map_err(|err| {
			format!("ffmpeg did not start ({err}); desktop video export needs ffmpeg on PATH")
		})?;
		let mut stdin = child.stdin.take().expect("stdin is piped");
		let mut stderr = child.stderr.take().expect("stderr is piped");
		let (tx, rx) = mpsc::sync_channel::<Vec<u8>>(4);
		let (recycle_tx, recycle_rx) = mpsc::sync_channel::<Vec<u8>>(6);
		let writer = thread::Builder::new()
			.name("ffmpeg stdin".to_owned())
			.spawn(move || {
				while let Ok(buf) = rx.recv() {
					stdin
						.write_all(&buf)
						.map_err(|err| format!("writing to ffmpeg: {err}"))?;
					let _ = recycle_tx.try_send(buf);
				}
				drop(stdin);
				Ok(())
			})
			.expect("the ffmpeg stdin thread starts");
		let stderr = thread::Builder::new()
			.name("ffmpeg stderr".to_owned())
			.spawn(move || {
				let mut text = String::new();
				let _ = stderr.read_to_string(&mut text);
				text
			})
			.expect("the ffmpeg stderr thread starts");
		Ok(Self {
			child,
			tx: Some(tx),
			recycle_rx,
			writer: Some(writer),
			stderr: Some(stderr),
		})
	}

	pub(crate) fn write(&mut self, frame: &[u8]) -> Result<(), String> {
		let mut buf = self
			.recycle_rx
			.try_recv()
			.unwrap_or_else(|_| Vec::with_capacity(frame.len()));
		buf.clear();
		buf.extend_from_slice(frame);
		self.tx
			.as_ref()
			.expect("open until finish")
			.send(buf)
			.map_err(|_| "ffmpeg closed its input pipe early".to_owned())
	}

	pub(crate) fn abort(mut self, out: &Path) {
		drop(self.tx.take());
		let _ = self.child.kill();
		let _ = self.child.wait();
		if let Some(writer) = self.writer.take() {
			let _ = writer.join();
		}
		if let Some(stderr) = self.stderr.take() {
			let _ = stderr.join();
		}
		let _ = fs::remove_file(out);
	}

	/// Closes its input, which makes it finish the file, and waits for it.
	pub(crate) fn finish(mut self) -> Result<(), String> {
		drop(self.tx.take());
		let write_res = self
			.writer
			.take()
			.expect("taken only here")
			.join()
			.unwrap_or_else(|_| Err("ffmpeg writer panicked".to_owned()));
		let status = self.child.wait().map_err(|err| format!("ffmpeg: {err}"))?;
		let said = self
			.stderr
			.take()
			.expect("taken only here")
			.join()
			.unwrap_or_default();
		if !status.success() {
			return Err(format!("ffmpeg failed ({status}): {}", said.trim()));
		}
		write_res
	}
}
