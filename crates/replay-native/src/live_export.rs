//! In-app clip and timelapse export using the already-open `Source` and `Icons`
//! workers plus the window's `Gpu`.
//!
//! Used in the browser (where re-reading a 400 MB `.replay` in a second worker
//! would take 30-70 s and double WASM memory) and on the desktop when the open
//! recording came from a URL rather than a file on disk.

use crate::{
	anim::Looker,
	camera,
	compose::{self, Composed, Env},
	drawlist::{self, Entry},
	export::{self, ExportConfig, FrameSchedule, MARGIN, Progress},
	glide,
	gpu::{BlitParams, Gpu, PendingRead, atlas::Atlas},
	icons::Icons,
	maptext::Maptext,
	particles::Systems,
	sight::Sight,
	source::{FromSource, Source, Want},
	world::World,
};
use eframe::{egui::mutex::RwLock, egui_wgpu, wgpu};
use parking_lot::Mutex;
use replay_view::{Rect, TickInfo};
use std::{
	collections::VecDeque,
	sync::{Arc, atomic::Ordering, mpsc},
	time::Duration,
};
#[cfg(target_arch = "wasm32")]
use web_time::Instant;

/// How many distinct ticks one `Want` batch asks the replay worker for.
/// Keeping it around 16 amortizes worker postMessage round-trips while keeping
/// queued `World` memory under ~1-2 MiB.
const BATCH_TICKS: usize = 16;

/// Wakes a waiting live-export loop the moment `Source` or `Icons` delivers a
/// message, without polling timers.
#[derive(Default)]
pub struct Signal {
	#[cfg(target_arch = "wasm32")]
	waker: Mutex<Option<std::task::Waker>>,
	#[cfg(not(target_arch = "wasm32"))]
	parked: (Mutex<u64>, parking_lot::Condvar),
}

impl Signal {
	pub fn notify(&self) {
		#[cfg(target_arch = "wasm32")]
		if let Some(waker) = self.waker.lock().take() {
			waker.wake();
		}
		#[cfg(not(target_arch = "wasm32"))]
		{
			*self.parked.0.lock() += 1;
			self.parked.1.notify_all();
		}
	}
}

/// Viewer state temporarily lent to the export runner while playback is paused,
/// and handed back when the export finishes or is cancelled.
pub struct BorrowedViewer {
	pub source: Source,
	pub icons: Icons,
	pub atlas: Atlas,
	pub maptext: Maptext,
	pub particles: Systems,
	pub next_id: u64,
}

pub struct LiveOutcome {
	pub borrowed: BorrowedViewer,
	pub notes: Vec<String>,
	pub result: Result<String, String>,
}

/// Latest rendered export frame's blit parameters and `(view_w, view_h)` so the
/// main window can display a live preview while exporting.
pub type SharedPreview = Arc<Mutex<Option<(BlitParams, (f32, f32))>>>;

pub struct LiveParams {
	pub config: ExportConfig,
	pub ticks: Arc<[TickInfo]>,
	pub tick_ms: f64,
	pub tile: f32,
	pub map: (u32, u32),
	pub default_follow_tiles: (u32, u32),
	pub srgb: bool,
	pub device: wgpu::Device,
	pub queue: wgpu::Queue,
	pub renderer: Arc<RwLock<egui_wgpu::Renderer>>,
	pub progress: Arc<Progress>,
	pub preview: SharedPreview,
	pub signal: Arc<Signal>,
	pub wake_ui: Arc<dyn Fn() + Send + Sync>,
}

/// Builds the `Rect` sent to `Source`. When following a player, `world::build`
/// centers the rectangle's `(width, height)` on the player's eye tile every
/// tick, so we preserve the full `(screen + 2 * margin)` span even if `cam`
/// starts near `(0, 0)`.
pub(crate) fn request_rect(
	cam: (f32, f32),
	screen: (f32, f32),
	margin: u32,
	map: (u32, u32),
	z: u32,
	keep_span: bool,
) -> Rect {
	if !keep_span {
		return export::rect_around(cam, screen, margin, map, z);
	}
	let span_w = (screen.0.ceil() as u32 + 2 * margin)
		.max(1)
		.min(map.0.max(1));
	let span_h = (screen.1.ceil() as u32 + 2 * margin)
		.max(1)
		.min(map.1.max(1));
	let max_x0 = map.0.saturating_sub(span_w);
	let max_y0 = map.1.saturating_sub(span_h);
	let x0 = ((cam.0 - span_w as f32 / 2.0).floor().max(0.0) as u32).min(max_x0);
	let y0 = ((cam.1 - span_h as f32 / 2.0).floor().max(0.0) as u32).min(max_y0);
	Rect {
		x0,
		y0,
		x1: x0 + span_w - 1,
		y1: y0 + span_h - 1,
		z,
	}
}

/// Collects up to `BATCH_TICKS` distinct tick indices needed by `schedule`
/// starting at `start_frame`, assuming `last_planned` was already planned.
/// Returns `(next_frame_after_batch, tick_indices, new_last_planned)`.
fn plan_tick_batch(
	schedule: &FrameSchedule,
	ticks: &[TickInfo],
	mut frame: u64,
	mut planned: Option<usize>,
) -> (u64, Vec<usize>, Option<usize>) {
	let mut indices = Vec::with_capacity(BATCH_TICKS);
	while frame < schedule.frames && indices.len() < BATCH_TICKS {
		let step = schedule.step(ticks, frame, planned);
		if let Some(range) = step.build_ticks {
			let count = range.end() - range.start() + 1;
			if !indices.is_empty() && indices.len() + count > BATCH_TICKS {
				break;
			}
			for idx in range {
				if indices.last().copied() != Some(idx) {
					indices.push(idx);
				}
			}
			planned = Some(step.tick_index);
		}
		frame += 1;
	}
	(frame, indices, planned)
}

/// Drains non-`Worlds` messages from `Source`, forwarding any late resources or
/// notes and returning incoming `Worlds` matching `expected_id`.
fn poll_source(
	borrowed: &mut BorrowedViewer,
	notes: &mut Vec<String>,
	expected_id: Option<u64>,
) -> Result<Option<Vec<World>>, String> {
	let mut matched = None;
	for msg in borrowed.source.take() {
		match msg {
			FromSource::Worlds { id, worlds, .. } => {
				if expected_id == Some(id) {
					matched = Some(worlds);
				}
			}
			FromSource::Progress {
				resources,
				fonts,
				stored,
				done,
				warnings,
				..
			} => {
				for (_, bytes) in fonts {
					borrowed.maptext.add_font(&bytes);
				}
				borrowed.icons.stored(stored);
				borrowed.icons.resources(resources);
				for w in warnings {
					eprintln!("{w}");
				}
				if done {
					borrowed.icons.finished();
				}
			}
			FromSource::Note(note) => {
				eprintln!("{note}");
				notes.push(note);
			}
			FromSource::Failed(err) => return Err(err),
			FromSource::Downloading(_) | FromSource::AuthRequired => {}
		}
	}
	Ok(matched)
}

struct WorldQueue {
	ready: VecDeque<(usize, World)>,
	/// `(request_id, requested_tick_indices)` currently in flight on `Source`.
	in_flight: Option<(u64, Vec<usize>)>,
	/// Next frame index in `schedule` not yet covered by `ready` or
	/// `in_flight`.
	plan_cursor: u64,
	/// Last tick index already planned into `ready` or `in_flight`.
	planned_tick: Option<usize>,
}

impl WorldQueue {
	fn new() -> Self {
		Self {
			ready: VecDeque::new(),
			in_flight: None,
			plan_cursor: 0,
			planned_tick: None,
		}
	}

	fn maybe_prefetch(
		&mut self,
		borrowed: &mut BorrowedViewer,
		schedule: &FrameSchedule,
		ticks: &[TickInfo],
		rect: Rect,
		follow: &Option<String>,
		player_planes: bool,
	) {
		if self.in_flight.is_some()
			|| self.ready.len() >= BATCH_TICKS
			|| self.plan_cursor >= schedule.frames
		{
			return;
		}
		let (next_cursor, batch, next_planned) =
			plan_tick_batch(schedule, ticks, self.plan_cursor, self.planned_tick);
		self.plan_cursor = next_cursor;
		self.planned_tick = next_planned;
		if batch.is_empty() {
			return;
		}
		borrowed.next_id += 1;
		let id = borrowed.next_id;
		let seqs = batch.iter().map(|&idx| ticks[idx].seq).collect();
		borrowed.source.want(Want {
			id,
			ticks: seqs,
			rect,
			follow: follow.clone(),
			player_planes,
		});
		self.in_flight = Some((id, batch));
	}

	fn ingest_batch(
		&mut self,
		current: &Option<(usize, World)>,
		indices: Vec<usize>,
		worlds: Vec<World>,
		ticks: &[TickInfo],
		tile: f32,
		tick_ms: f64,
	) {
		for (idx, mut next) in indices.into_iter().zip(worlds) {
			let prev = self.ready.back().or(current.as_ref());
			if let Some((prev_idx, prev)) = prev
				&& prev_idx + 1 == idx
				&& prev.rect.z == next.rect.z
			{
				glide::carry(prev, &mut next, ticks[idx].time_ms, tile, tick_ms);
			}
			self.ready.push_back((idx, next));
		}
	}

	fn advance_to(&mut self, target_idx: usize, current: &mut Option<(usize, World)>) -> bool {
		if current.as_ref().is_some_and(|(at, _)| *at == target_idx) {
			return true;
		}
		while let Some((idx, world)) = self.ready.pop_front() {
			*current = Some((idx, world));
			if idx == target_idx {
				return true;
			}
		}
		false
	}
}

struct ComposedFrame {
	composed: Composed,
	gpu_frame: compose::Frame,
	shown: [f32; 4],
	view: camera::ViewBox,
	cam: (f32, f32),
}

/// Composes one frame from `world` at `now`, returning `None` while icons are
/// still decoding in the icon worker.
#[expect(
	clippy::too_many_arguments,
	reason = "internal render helper borrowing split fields"
)]
fn try_compose_frame(
	borrowed: &mut BorrowedViewer,
	empty_maptext: &Maptext,
	world: &World,
	now: f64,
	clock0: f64,
	tick_ms: f64,
	tile: f32,
	screen: (f32, f32),
	cam: (f32, f32),
	follow: bool,
	night_vision: bool,
	draw_text: bool,
	draw_particles: bool,
) -> Option<ComposedFrame> {
	if borrowed.icons.take() {
		borrowed.maptext.retry();
	}
	borrowed
		.particles
		.retain(|owner| world.has_particles(owner));
	let looker = Looker { now, clock0 };
	let sight = Sight::new(world);
	let mut setup = camera::setup(world, tile);
	if night_vision {
		setup.light_cutoff = crate::planecube::NIGHT_VISION_CUTOFF;
	}
	let (cx, cy, cam_glide) =
		match camera::follow(world, &borrowed.icons.slots, now, tile, tick_ms).filter(|_| follow) {
			Some(followed) => followed,
			None => (cam.0, cam.1, None),
		};
	let view = camera::view_box(world, cx, cy, screen, tile);
	let (frame, shown) = compose::frame_of(&view, tile);
	let pinned = camera::screen_shift(world, cx, cy, tile);
	let offset = |e: &Entry| {
		if e.src.screen {
			let carries_map = e.pm || e.rs.is_some();
			return if carries_map {
				cam_glide
			} else {
				pinned.or(cam_glide)
			};
		}
		let (kind, id) = e.src.mover?;
		glide::offset(world, world.get(kind, id)?, now, tile, tick_ms)
	};
	let mut list = drawlist::build(
		world,
		&borrowed.icons.slots,
		&looker,
		sight.as_ref(),
		&setup,
		(tile, tile),
	);
	if !draw_particles {
		for entry in &mut list.arena {
			entry.particles = None;
		}
	}
	borrowed.icons.want(list.need.iter().copied());
	let maptext = if draw_text {
		borrowed.maptext.prepare(&list, &borrowed.icons.slots);
		&borrowed.maptext
	} else {
		empty_maptext
	};
	borrowed.atlas.begin_frame();
	let composed = compose::walk(&list, Env {
		frame,
		view: shown,
		icons: &borrowed.icons.slots,
		atlas: &mut borrowed.atlas,
		world,
		maptext,
		particles: &mut borrowed.particles,
		now,
		background: [0.0, 0.0, 0.0, 1.0],
		tile: (tile, tile),
		offset: &offset,
	});
	if !list.need.is_empty() || composed.waiting > 0 {
		// Drop speculative uploads from this incomplete pass? No: atlas already
		// recorded their slots, so keep `atlas.uploads` queued for the retry!
		return None;
	}
	Some(ComposedFrame {
		composed,
		gpu_frame: frame,
		shown,
		view,
		cam: (cx, cy),
	})
}

#[cfg(target_arch = "wasm32")]
async fn wait_until<T>(signal: &Signal, mut check: impl FnMut() -> Option<T>) -> T {
	std::future::poll_fn(|cx| {
		if let Some(val) = check() {
			return std::task::Poll::Ready(val);
		}
		*signal.waker.lock() = Some(cx.waker().clone());
		if let Some(val) = check() {
			*signal.waker.lock() = None;
			return std::task::Poll::Ready(val);
		}
		std::task::Poll::Pending
	})
	.await
}

/// Launches the browser WebGPU + WebCodecs faster-than-realtime export task.
#[cfg(target_arch = "wasm32")]
pub fn spawn_wasm(
	mut borrowed: BorrowedViewer,
	params: LiveParams,
	suggested_name: String,
) -> mpsc::Receiver<LiveOutcome> {
	let (tx, rx) = mpsc::channel();
	wasm_bindgen_futures::spawn_local(async move {
		let mut notes = Vec::new();
		let wake_ui = params.wake_ui.clone();
		let preview = params.preview.clone();
		let result = run_wasm(&mut borrowed, params, &suggested_name, &mut notes).await;
		*preview.lock() = None;
		let _ = tx.send(LiveOutcome {
			borrowed,
			notes,
			result,
		});
		wake_ui();
	});
	rx
}

#[cfg(target_arch = "wasm32")]
async fn run_wasm(
	borrowed: &mut BorrowedViewer,
	params: LiveParams,
	suggested_name: &str,
	notes: &mut Vec<String>,
) -> Result<String, String> {
	use crate::web::export::{WebEncoder, webcodecs_supported, yield_to_browser};

	if !webcodecs_supported() {
		return Err("this browser does not support WebCodecs VideoEncoder".to_owned());
	}
	let schedule = FrameSchedule::new(
		&params.ticks,
		params.config.from,
		params.config.until,
		params.config.speed,
		params.config.fps,
	)?;
	let (screen, mut cam, z) = params
		.config
		.camera
		.resolve(params.default_follow_tiles, params.map);
	let dims = export::dimensions(screen, params.tile, params.config.scale)?;

	let bitrate = params
		.config
		.quality
		.bitrate(dims.out_w, dims.out_h, params.config.fps);
	let mut encoder = WebEncoder::new(dims.out_w, dims.out_h, params.config.fps, bitrate).await?;
	params
		.progress
		.begin_rendering(schedule.frames, params.config.fps);
	(params.wake_ui)();

	let follow = params.config.camera.follow_ckey().map(str::to_owned);
	let clock0 = params.ticks[0].time_ms;
	let empty_maptext = Maptext::default();
	let mut queue = WorldQueue::new();
	let mut current: Option<(usize, World)> = None;
	let mut last_drawn: Option<(Composed, [f32; 4], (u32, u32))> = None;
	let mut in_flight: Option<(Option<PendingRead>, u64, u64)> = None;
	let mut raw_rgba = Vec::new();
	let mut out_rgba = Vec::new();
	let mut written = 0u64;
	let mut last_ui_yield = Instant::now();
	let keyframe_interval = u64::from(params.config.fps.max(1)) * 2;

	for frame_idx in 0..schedule.frames {
		if params.progress.should_stop() {
			break;
		}
		let built = current.as_ref().map(|(at, _)| *at);
		let step = schedule.step(&params.ticks, frame_idx, built);

		let rect = request_rect(cam, screen, MARGIN, params.map, z, follow.is_some());
		queue.maybe_prefetch(
			borrowed,
			&schedule,
			&params.ticks,
			rect,
			&follow,
			params.config.player_planes,
		);

		while !queue.advance_to(step.tick_index, &mut current) {
			if params.progress.should_stop() {
				break;
			}
			if queue.in_flight.is_none() {
				queue.maybe_prefetch(
					borrowed,
					&schedule,
					&params.ticks,
					rect,
					&follow,
					params.config.player_planes,
				);
			}
			let (want_id, indices) = queue
				.in_flight
				.take()
				.ok_or_else(|| "replay worker stopped answering tick requests".to_owned())?;
			let worlds = wait_until(&params.signal, || {
				if params.progress.should_stop() {
					return Some(Ok(Vec::new()));
				}
				match poll_source(borrowed, notes, Some(want_id)) {
					Ok(Some(worlds)) => Some(Ok(worlds)),
					Ok(None) => None,
					Err(err) => Some(Err(err)),
				}
			})
			.await?;
			if params.progress.should_stop() {
				break;
			}
			queue.ingest_batch(
				&current,
				indices,
				worlds,
				&params.ticks,
				params.tile,
				params.tick_ms,
			);
		}
		if params.progress.should_stop() {
			break;
		}
		// Keep the replay worker busy on the next batch while we render &
		// encode!
		queue.maybe_prefetch(
			borrowed,
			&schedule,
			&params.ticks,
			rect,
			&follow,
			params.config.player_planes,
		);

		let (_, world) = current.as_ref().expect("advanced to step.tick_index");
		let Some(ComposedFrame {
			composed,
			gpu_frame,
			shown,
			view,
			cam: next_cam,
		}) = wait_until(&params.signal, || {
			if params.progress.should_stop() {
				return Some(None);
			}
			try_compose_frame(
				borrowed,
				&empty_maptext,
				world,
				step.now_ms,
				clock0,
				params.tick_ms,
				params.tile,
				screen,
				cam,
				follow.is_some(),
				params.config.night_vision,
				params.config.draw_text,
				params.config.draw_particles,
			)
			.map(Some)
		})
		.await
		else {
			break;
		};
		if params.progress.should_stop() {
			break;
		}
		cam = next_cam;

		let (w, h) = (view.w as u32, view.h as u32);
		let uploads = std::mem::take(&mut borrowed.atlas.uploads);
		let unchanged = uploads.is_empty()
			&& last_drawn
				.as_ref()
				.is_some_and(|(prev, prev_shown, prev_size)| {
					*prev_size == (w, h) && *prev_shown == shown && composed.same_picture(prev)
				});

		let next_pending = if unchanged {
			None
		} else {
			let pending = {
				let mut renderer = params.renderer.write();
				let gpu = renderer
					.callback_resources
					.get_mut::<Gpu>()
					.ok_or("wgpu renderer missing Gpu resource")?;
				let mut cmd =
					params
						.device
						.create_command_encoder(&wgpu::CommandEncoderDescriptor {
							label: Some("export"),
						});
				gpu.run(
					&params.device,
					&params.queue,
					&mut cmd,
					&composed,
					gpu_frame,
					&uploads,
				);
				let (out, row) = gpu.encode_read(&params.device, &mut cmd, [
					(shown[0] - gpu_frame.x0) as u32,
					(shown[1] - gpu_frame.y0) as u32,
					w,
					h,
				])?;
				let sub = params.queue.submit([cmd.finish()]);
				*params.preview.lock() = Some((
					BlitParams {
						origin: [shown[0] - gpu_frame.x0, shown[1] - gpu_frame.y0],
						size: [view.w, view.h],
						height: gpu_frame.h as f32,
						srgb: u32::from(params.srgb),
						pad: [0; 2],
					},
					(view.w, view.h),
				));
				PendingRead::start(out, row, w, h, sub)
			};
			last_drawn = Some((composed, shown, (w, h)));
			Some(pending)
		};

		if let Some((prev_pending, prev_ts, prev_dur)) = in_flight.take() {
			if let Some(pending) = prev_pending {
				pending.finish_async(&params.device, &mut raw_rgba).await?;
				export::scale_and_pad_rgba(&raw_rgba, dims, &mut out_rgba);
			}
			let is_key = written.is_multiple_of(keyframe_interval);
			encoder.encode(&out_rgba, prev_ts, prev_dur, is_key).await?;
			written += 1;
			params.progress.done.store(written, Ordering::Relaxed);
		}
		in_flight = Some((next_pending, step.timestamp_us, step.duration_us));

		if last_ui_yield.elapsed() >= Duration::from_millis(80) {
			(params.wake_ui)();
			yield_to_browser().await;
			last_ui_yield = Instant::now();
		}
	}

	if !params.progress.is_cancelled()
		&& let Some((last_pending, last_ts, last_dur)) = in_flight.take()
	{
		if let Some(pending) = last_pending {
			pending.finish_async(&params.device, &mut raw_rgba).await?;
			export::scale_and_pad_rgba(&raw_rgba, dims, &mut out_rgba);
		}
		let is_key = written.is_multiple_of(keyframe_interval);
		encoder.encode(&out_rgba, last_ts, last_dur, is_key).await?;
		written += 1;
		params.progress.done.store(written, Ordering::Relaxed);
	}

	if params.progress.is_cancelled() || written == 0 {
		encoder.abort();
		return Ok("cancelled".to_owned());
	}

	params.progress.begin_finalizing();
	(params.wake_ui)();
	yield_to_browser().await;

	let saved_name = encoder.finish_and_save(suggested_name).await?;
	let seconds = written as f64 / f64::from(params.config.fps);
	Ok(if written < schedule.frames {
		format!(
			"saved {written} of {} frames ({seconds:.1} s) to {saved_name}",
			schedule.frames
		)
	} else {
		format!("exported {written} frames ({seconds:.1} s) to {saved_name}")
	})
}

#[cfg(not(target_arch = "wasm32"))]
fn block_until<T>(signal: &Signal, mut check: impl FnMut() -> Option<T>) -> T {
	loop {
		let seen = *signal.parked.0.lock();
		if let Some(val) = check() {
			return val;
		}
		let mut guard = signal.parked.0.lock();
		if *guard == seen {
			signal
				.parked
				.1
				.wait_for(&mut guard, Duration::from_millis(20));
		}
	}
}

/// Launches a desktop background-thread export for a URL recording (which has
/// no local `.replay` path on disk for `timelapse::run` to open separately).
#[cfg(not(target_arch = "wasm32"))]
pub fn spawn_desktop_url(
	mut borrowed: BorrowedViewer,
	params: LiveParams,
	out_path: std::path::PathBuf,
) -> mpsc::Receiver<LiveOutcome> {
	let (tx, rx) = mpsc::channel();
	std::thread::Builder::new()
		.name("url export".to_owned())
		.spawn(move || {
			let mut notes = Vec::new();
			let wake_ui = params.wake_ui.clone();
			let preview = params.preview.clone();
			let result = run_desktop_url(&mut borrowed, params, &out_path, &mut notes);
			*preview.lock() = None;
			let _ = tx.send(LiveOutcome {
				borrowed,
				notes,
				result,
			});
			wake_ui();
		})
		.expect("the url export thread starts");
	rx
}

#[cfg(not(target_arch = "wasm32"))]
fn run_desktop_url(
	borrowed: &mut BorrowedViewer,
	params: LiveParams,
	out_path: &std::path::Path,
	notes: &mut Vec<String>,
) -> Result<String, String> {
	use crate::timelapse::Ffmpeg;

	let schedule = FrameSchedule::new(
		&params.ticks,
		params.config.from,
		params.config.until,
		params.config.speed,
		params.config.fps,
	)?;
	let (screen, mut cam, z) = params
		.config
		.camera
		.resolve(params.default_follow_tiles, params.map);
	let dims = export::dimensions(screen, params.tile, params.config.scale)?;
	let mut ffmpeg = Ffmpeg::start(
		out_path,
		dims.out_w,
		dims.out_h,
		params.config.fps,
		params.config.quality.crf(),
	)?;
	params
		.progress
		.begin_rendering(schedule.frames, params.config.fps);
	(params.wake_ui)();

	let follow = params.config.camera.follow_ckey().map(str::to_owned);
	let clock0 = params.ticks[0].time_ms;
	let empty_maptext = Maptext::default();
	let mut queue = WorldQueue::new();
	let mut current: Option<(usize, World)> = None;
	let mut last_drawn: Option<(Composed, [f32; 4], (u32, u32))> = None;
	let mut in_flight: Option<Option<PendingRead>> = None;
	let mut raw_rgba = Vec::new();
	let mut out_rgba = Vec::new();
	let mut written = 0u64;

	let drawn = (|| {
		for frame_idx in 0..schedule.frames {
			if params.progress.should_stop() {
				break;
			}
			let built = current.as_ref().map(|(at, _)| *at);
			let step = schedule.step(&params.ticks, frame_idx, built);
			let rect = request_rect(cam, screen, MARGIN, params.map, z, follow.is_some());
			queue.maybe_prefetch(
				borrowed,
				&schedule,
				&params.ticks,
				rect,
				&follow,
				params.config.player_planes,
			);
			while !queue.advance_to(step.tick_index, &mut current) {
				if params.progress.should_stop() {
					break;
				}
				if queue.in_flight.is_none() {
					queue.maybe_prefetch(
						borrowed,
						&schedule,
						&params.ticks,
						rect,
						&follow,
						params.config.player_planes,
					);
				}
				let (want_id, indices) = queue
					.in_flight
					.take()
					.ok_or_else(|| "replay worker stopped answering tick requests".to_owned())?;
				let worlds = block_until(&params.signal, || {
					if params.progress.should_stop() {
						return Some(Ok(Vec::new()));
					}
					match poll_source(borrowed, notes, Some(want_id)) {
						Ok(Some(worlds)) => Some(Ok(worlds)),
						Ok(None) => None,
						Err(err) => Some(Err(err)),
					}
				})?;
				if params.progress.should_stop() {
					break;
				}
				queue.ingest_batch(
					&current,
					indices,
					worlds,
					&params.ticks,
					params.tile,
					params.tick_ms,
				);
			}
			if params.progress.should_stop() {
				break;
			}
			queue.maybe_prefetch(
				borrowed,
				&schedule,
				&params.ticks,
				rect,
				&follow,
				params.config.player_planes,
			);

			let (_, world) = current.as_ref().expect("advanced to step.tick_index");
			let Some(ComposedFrame {
				composed,
				gpu_frame,
				shown,
				view,
				cam: next_cam,
			}) = block_until(&params.signal, || {
				if params.progress.should_stop() {
					return Some(None);
				}
				try_compose_frame(
					borrowed,
					&empty_maptext,
					world,
					step.now_ms,
					clock0,
					params.tick_ms,
					params.tile,
					screen,
					cam,
					follow.is_some(),
					params.config.night_vision,
					params.config.draw_text,
					params.config.draw_particles,
				)
				.map(Some)
			})
			else {
				break;
			};
			cam = next_cam;

			let (w, h) = (view.w as u32, view.h as u32);
			let uploads = std::mem::take(&mut borrowed.atlas.uploads);
			let unchanged = uploads.is_empty()
				&& last_drawn
					.as_ref()
					.is_some_and(|(prev, prev_shown, prev_size)| {
						*prev_size == (w, h) && *prev_shown == shown && composed.same_picture(prev)
					});
			let next_pending = if unchanged {
				None
			} else {
				let pending = {
					let mut renderer = params.renderer.write();
					let gpu = renderer
						.callback_resources
						.get_mut::<Gpu>()
						.ok_or("wgpu renderer missing Gpu resource")?;
					let mut cmd =
						params
							.device
							.create_command_encoder(&wgpu::CommandEncoderDescriptor {
								label: Some("url export"),
							});
					gpu.run(
						&params.device,
						&params.queue,
						&mut cmd,
						&composed,
						gpu_frame,
						&uploads,
					);
					let (out, row) = gpu.encode_read(&params.device, &mut cmd, [
						(shown[0] - gpu_frame.x0) as u32,
						(shown[1] - gpu_frame.y0) as u32,
						w,
						h,
					])?;
					let sub = params.queue.submit([cmd.finish()]);
					*params.preview.lock() = Some((
						BlitParams {
							origin: [shown[0] - gpu_frame.x0, shown[1] - gpu_frame.y0],
							size: [view.w, view.h],
							height: gpu_frame.h as f32,
							srgb: u32::from(params.srgb),
							pad: [0; 2],
						},
						(view.w, view.h),
					));
					PendingRead::start(out, row, w, h, sub)
				};
				last_drawn = Some((composed, shown, (w, h)));
				Some(pending)
			};

			if let Some(prev_pending) = in_flight.take() {
				if let Some(pending) = prev_pending {
					pending.finish_sync(&params.device, &mut raw_rgba)?;
					export::scale_and_pad_rgba(&raw_rgba, dims, &mut out_rgba);
				}
				ffmpeg.write(&out_rgba)?;
				written += 1;
				params.progress.done.store(written, Ordering::Relaxed);
			}
			in_flight = Some(next_pending);
		}
		if !params.progress.is_cancelled()
			&& let Some(last_pending) = in_flight.take()
		{
			if let Some(pending) = last_pending {
				pending.finish_sync(&params.device, &mut raw_rgba)?;
				export::scale_and_pad_rgba(&raw_rgba, dims, &mut out_rgba);
			}
			ffmpeg.write(&out_rgba)?;
			written += 1;
			params.progress.done.store(written, Ordering::Relaxed);
		}
		Ok::<_, String>(())
	})();

	params.progress.begin_finalizing();
	(params.wake_ui)();
	if params.progress.is_cancelled() || written == 0 {
		ffmpeg.abort(out_path);
		return Ok("cancelled".to_owned());
	}
	ffmpeg.finish()?;
	drawn?;
	let seconds = written as f64 / f64::from(params.config.fps);
	let out = out_path.display();
	Ok(if written < schedule.frames {
		format!(
			"saved {written} of {} frames; {seconds:.1} s of video in {out}",
			schedule.frames
		)
	} else {
		format!("{written} frames, {seconds:.1} s of video, in {out}")
	})
}
