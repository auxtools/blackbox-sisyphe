//! Pictures drawn with no window, for `--still` and the timelapse: the
//! recording opened whole, and a World drawn the way the window draws a frame,
//! then read back from the GPU.

use crate::{
	anim::Looker,
	cache, camera,
	compose::{self, Composed, Env},
	drawlist::{self, Entry},
	glide,
	gpu::{self, Gpu, atlas::Atlas},
	icons::{IconSlot, Icons},
	maptext::Maptext,
	particles::Systems,
	sight::Sight,
	world::World,
};
use eframe::wgpu;
use replay_format::FastSet;
use replay_view::Viewer;
use std::{fs, io::Cursor, path::Path, sync::Arc, time::Instant};

pub type Bytes = Cursor<Arc<[u8]>>;

/// What an open may do with the read-in cache.
#[derive(Clone, Copy)]
pub enum Cache {
	Off,
	/// Opens from it, and never saves one: the window's own cache writer may
	/// be writing that folder right now.
	Read,
	ReadAndSave,
}

/// The whole recording, read in or from the read-in cache.
pub fn open(file: &Path, cache: Cache) -> Result<Viewer<Bytes>, String> {
	let bytes: Arc<[u8]> = fs::read(file)
		.map_err(|err| format!("{}: {err}", file.display()))?
		.into();
	let started = Instant::now();
	let key = cache::key(&bytes);
	let cached = match cache {
		Cache::Off => None,
		Cache::Read | Cache::ReadAndSave => cache::open_whole(&key, Cursor::new(bytes.clone())),
	};
	if let Some(viewer) = cached {
		eprintln!(
			"opened from the read-in cache: {:.0} ms",
			started.elapsed().as_secs_f64() * 1e3
		);
		return Ok(viewer);
	}
	let viewer = Viewer::open(Cursor::new(bytes))?;
	eprintln!("read in: {:.0} ms", started.elapsed().as_secs_f64() * 1e3);
	if let Cache::ReadAndSave = cache {
		let resources = viewer
			.replay()
			.resources
			.iter()
			.map(|(&id, (kind, bytes))| (id, *kind, bytes.clone()))
			.collect();
		let saved = cache::Save::new(key, viewer.replay(), viewer.map_size(), resources, None)
			.and_then(|save| cache::write(&save));
		if let Err(err) = saved {
			eprintln!("the read-in cache was not saved: {err}");
		}
	}
	Ok(viewer)
}

pub use crate::export::rect_around;

/// One picture to draw.
pub struct Shot<'a> {
	pub world: &'a World,
	pub now: f64,
	/// The recording's first tick's time, the animation clock's origin.
	pub clock0: f64,
	pub tick_ms: f64,
	pub tile: f32,
	/// Tiles the picture shows.
	pub screen: (f32, f32),
	/// The camera's tile when it follows nobody, or the followed player is
	/// on no tile.
	pub camera: (f32, f32),
	pub follow: bool,
	pub night_vision: bool,
}

/// The largest piece drawn in one frame, map pixels a side. Every surface is
/// the frame's size, and how many a frame takes follows the World, not the
/// frame: round 19501's whole map took 104 at tick 60000, and in one frame
/// (8,160 px) that is far past a 10 GB card.
const PIECE: u32 = 2048;
/// Map pixels a piece draws past each of its edges and crops away, so a filter
/// that reads its neighbors (a plane's blur) sees what one big frame would.
const OVERLAP: u32 = 256;

pub struct Drawn {
	pub picture: image::RgbaImage,
	/// One per piece the picture was drawn in.
	pub composed: Vec<Composed>,
	/// The draw list's notes.
	pub notes: Vec<String>,
	/// The tile the camera ended up on.
	pub camera: (f32, f32),
}

/// The icon worker, the atlas and a GPU device made without a window, kept
/// from one picture to the next.
pub struct Drawer {
	pub icons: Icons,
	atlas: Atlas,
	maptext: Maptext,
	particles: Systems,
	device: wgpu::Device,
	queue: wgpu::Queue,
	gpu: Gpu,
	pub adapter: String,
	/// Icons drawn as failures whatever the worker made of them: the ones the
	/// browser leaves out.
	pub skipped: FastSet<u32>,
	/// False draws no maptext, as the page's `?maptext=0`.
	pub draw_text: bool,
	/// False leaves particles out.
	pub draw_particles: bool,
	/// Last single-piece frame drawn by `draw_frame`, moved in without cloning.
	last_frame: Option<(Composed, [f32; 4], (u32, u32))>,
}

impl Drawer {
	/// Hands the icon worker every resource `viewer` has not handed out yet,
	/// which for a viewer opened whole is all of them, and the icon pack beside
	/// `file` when it names one.
	pub fn new(viewer: &mut Viewer<Bytes>, file: &Path) -> Result<Self, String> {
		let mut icons = Icons::start(|| {}, false);
		icons.open(1);
		let replay = viewer.replay();
		if !replay.icon_pack.is_empty() {
			let pack = file.with_file_name(&replay.icon_pack);
			if !pack.is_file() {
				eprintln!(
					"this round's compiled icons are in {}, which is not there; they draw as \
					 failures",
					pack.display()
				);
			}
			icons.pack(crate::icons::PackAt::Path(pack));
			icons.stored(replay.stored.clone());
		}
		let mut maptext = Maptext::default();
		if let Some(game) = replay_view::game(&replay.codebase) {
			maptext.set_stylesheet(game.map_style);
		}
		let mut resources = Vec::new();
		for (id, kind, bytes) in viewer.take_new_resources() {
			if kind == replay_format::RESOURCE_FONT {
				maptext.add_font(&bytes);
			} else {
				resources.push((id, bytes));
			}
		}
		icons.resources(resources);
		icons.finished();
		let (device, queue, adapter) = gpu::headless()?;
		let gpu = Gpu::new(&device, &queue, Arc::default(), false);
		Ok(Self {
			icons,
			atlas: Atlas::default(),
			maptext,
			particles: Systems::default(),
			device,
			queue,
			gpu,
			adapter,
			skipped: FastSet::default(),
			draw_text: true,
			draw_particles: true,
			last_frame: None,
		})
	}

	/// Waits for every icon the picture needs, then draws it.
	pub fn draw(&mut self, shot: &Shot) -> Result<Drawn, String> {
		let Shot {
			world,
			now,
			tile,
			tick_ms,
			..
		} = *shot;
		self.particles.retain(|owner| world.has_particles(owner));
		let looker = Looker {
			now,
			clock0: shot.clock0,
		};
		let sight = Sight::new(world);
		let mut setup = camera::setup(world, tile);
		if shot.night_vision {
			setup.light_cutoff = crate::planecube::NIGHT_VISION_CUTOFF;
		}
		let (cx, cy, cam_glide) = match camera::follow(world, &self.icons.slots, now, tile, tick_ms)
			.filter(|_| shot.follow)
		{
			Some(followed) => followed,
			None => (shot.camera.0, shot.camera.1, None),
		};
		let view = camera::view_box(world, cx, cy, shot.screen, tile);
		let pinned = camera::screen_shift(world, cx, cy, tile);
		let offset = |e: &Entry| {
			if e.src.screen {
				// plane masters and relays carry the map, which stays put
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
		let piece = Piece {
			world,
			looker: &looker,
			sight: sight.as_ref(),
			setup: &setup,
			now,
			tile,
			offset: &offset,
		};
		let (w, h) = (view.w as u32, view.h as u32);
		if w <= PIECE && h <= PIECE {
			let (picture, composed, notes) = self.draw_piece(&piece, &view)?;
			return Ok(Drawn {
				picture,
				composed: vec![composed],
				notes,
				camera: (cx, cy),
			});
		}
		let mut picture = image::RgbaImage::new(w, h);
		let (mut pieces, mut notes) = (Vec::new(), Vec::new());
		// every piece's frame is one size, an edge piece moved inward rather
		// than cut short: a new size makes the surface pool start over, and the
		// old surfaces are not freed before the new ones are made
		let outer = |start: u32, whole: u32| {
			let size = (PIECE + 2 * OVERLAP).min(whole);
			let from = start.saturating_sub(OVERLAP).min(whole - size);
			(from, from + size)
		};
		for y0 in (0..h).step_by(PIECE as usize) {
			for x0 in (0..w).step_by(PIECE as usize) {
				let (x1, y1) = ((x0 + PIECE).min(w), (y0 + PIECE).min(h));
				let (px0, px1) = outer(x0, w);
				let (py0, py1) = outer(y0, h);
				let part = camera::ViewBox {
					x: view.x + px0 as f32,
					y: view.y + py0 as f32,
					w: (px1 - px0) as f32,
					h: (py1 - py0) as f32,
				};
				let (drawn, composed, part_notes) = self.draw_piece(&piece, &part)?;
				// rows run top-down and the view's y up: the piece's top row is
				// py1
				let inner = image::imageops::crop_imm(&drawn, x0 - px0, py1 - y1, x1 - x0, y1 - y0);
				image::imageops::replace(
					&mut picture,
					&inner.to_image(),
					i64::from(x0),
					i64::from(h - y1),
				);
				pieces.push(composed);
				for note in part_notes {
					if !notes.contains(&note) {
						notes.push(note);
					}
				}
			}
		}
		Ok(Drawn {
			picture,
			composed: pieces,
			notes,
			camera: (cx, cy),
		})
	}

	/// Waits for every icon the piece of the view needs, then draws it.
	fn draw_piece(
		&mut self,
		piece: &Piece,
		view: &camera::ViewBox,
	) -> Result<(image::RgbaImage, Composed, Vec<String>), String> {
		let Piece {
			world,
			looker,
			sight,
			setup,
			now,
			tile,
			offset,
		} = *piece;
		let (frame, shown) = compose::frame_of(view, tile);
		let empty_maptext = Maptext::default();
		let (composed, notes) = loop {
			self.icons.take();
			// `wait` below may have taken the icons a text was waiting on
			self.maptext.retry();
			for &id in &self.skipped {
				self.icons.slots.insert(
					id,
					IconSlot::Failed("left out, as the browser does".to_owned()),
				);
			}
			let mut list =
				drawlist::build(world, &self.icons.slots, looker, sight, setup, (tile, tile));
			if !self.draw_particles {
				for entry in &mut list.arena {
					entry.particles = None;
				}
			}
			self.icons.want(list.need.iter().copied());
			let maptext = if self.draw_text {
				self.maptext.prepare(&list, &self.icons.slots);
				&self.maptext
			} else {
				&empty_maptext
			};
			self.atlas.begin_frame();
			let composed = compose::walk(&list, Env {
				frame,
				view: shown,
				icons: &self.icons.slots,
				atlas: &mut self.atlas,
				world,
				maptext,
				particles: &mut self.particles,
				now,
				background: [0.0, 0.0, 0.0, 1.0],
				tile: (tile, tile),
				offset,
			});
			if list.need.is_empty() && composed.waiting == 0 {
				break (composed, list.notes);
			}
			self.icons.wait();
		};
		let uploads = std::mem::take(&mut self.atlas.uploads);
		let mut encoder = self
			.device
			.create_command_encoder(&wgpu::CommandEncoderDescriptor {
				label: Some("offscreen"),
			});
		self.gpu.run(
			&self.device,
			&self.queue,
			&mut encoder,
			&composed,
			frame,
			&uploads,
		);
		self.queue.submit([encoder.finish()]);
		let picture = self.gpu.read(
			&self.device,
			&self.queue,
			(shown[0] - frame.x0) as u32,
			(shown[1] - frame.y0) as u32,
			view.w as u32,
			view.h as u32,
		)?;
		Ok((picture, composed, notes))
	}

	/// Draws one video frame into `pixels` (reused across frames). Returns
	/// `(camera, unchanged)`; when `unchanged` is true and `pixels` already
	/// holds the previous frame, GPU execution and readback were skipped.
	/// Submits one video frame to the GPU without waiting for readback, so the
	/// caller can harvest the previous frame's `PendingRead` and compose the
	/// next frame while the GPU runs.
	pub fn submit_frame(&mut self, shot: &Shot) -> Result<((f32, f32), SubmittedFrame), String> {
		let Shot {
			world,
			now,
			tile,
			tick_ms,
			..
		} = *shot;
		let (cx, cy, cam_glide) = match camera::follow(world, &self.icons.slots, now, tile, tick_ms)
			.filter(|_| shot.follow)
		{
			Some(followed) => followed,
			None => (shot.camera.0, shot.camera.1, None),
		};
		let view = camera::view_box(world, cx, cy, shot.screen, tile);
		let (w, h) = (view.w as u32, view.h as u32);
		if w > PIECE || h > PIECE {
			self.last_frame = None;
			let drawn = self.draw(shot)?;
			return Ok((
				drawn.camera,
				SubmittedFrame::Immediate(drawn.picture.into_raw()),
			));
		}
		self.particles.retain(|owner| world.has_particles(owner));
		let looker = Looker {
			now,
			clock0: shot.clock0,
		};
		let sight = Sight::new(world);
		let mut setup = camera::setup(world, tile);
		if shot.night_vision {
			setup.light_cutoff = crate::planecube::NIGHT_VISION_CUTOFF;
		}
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
		let (frame, shown) = compose::frame_of(&view, tile);
		let empty_maptext = Maptext::default();
		let composed = loop {
			self.icons.take();
			self.maptext.retry();
			let mut list = drawlist::build(
				world,
				&self.icons.slots,
				&looker,
				sight.as_ref(),
				&setup,
				(tile, tile),
			);
			if !self.draw_particles {
				for entry in &mut list.arena {
					entry.particles = None;
				}
			}
			self.icons.want(list.need.iter().copied());
			let maptext = if self.draw_text {
				self.maptext.prepare(&list, &self.icons.slots);
				&self.maptext
			} else {
				&empty_maptext
			};
			self.atlas.begin_frame();
			let composed = compose::walk(&list, Env {
				frame,
				view: shown,
				icons: &self.icons.slots,
				atlas: &mut self.atlas,
				world,
				maptext,
				particles: &mut self.particles,
				now,
				background: [0.0, 0.0, 0.0, 1.0],
				tile: (tile, tile),
				offset: &offset,
			});
			if list.need.is_empty() && composed.waiting == 0 {
				break composed;
			}
			self.icons.wait();
		};
		let uploads = std::mem::take(&mut self.atlas.uploads);
		if uploads.is_empty()
			&& let Some((last, last_shown, last_size)) = &self.last_frame
			&& *last_size == (w, h)
			&& *last_shown == shown
			&& composed.same_picture(last)
		{
			return Ok(((cx, cy), SubmittedFrame::Unchanged));
		}
		let mut encoder = self
			.device
			.create_command_encoder(&wgpu::CommandEncoderDescriptor {
				label: Some("offscreen frame"),
			});
		self.gpu.run(
			&self.device,
			&self.queue,
			&mut encoder,
			&composed,
			frame,
			&uploads,
		);
		let (out, row) = self.gpu.encode_read(&self.device, &mut encoder, [
			(shown[0] - frame.x0) as u32,
			(shown[1] - frame.y0) as u32,
			w,
			h,
		])?;
		let sub = self.queue.submit([encoder.finish()]);
		let pending = gpu::PendingRead::start(out, row, w, h, sub);
		self.last_frame = Some((composed, shown, (w, h)));
		Ok(((cx, cy), SubmittedFrame::Pending(pending)))
	}

	pub fn finish_read(
		&self,
		pending: gpu::PendingRead,
		pixels: &mut Vec<u8>,
	) -> Result<(), String> {
		pending.finish_sync(&self.device, pixels)
	}
}

pub enum SubmittedFrame {
	Unchanged,
	Immediate(Vec<u8>),
	Pending(gpu::PendingRead),
}

/// What every piece of one picture shares.
#[derive(Clone, Copy)]
struct Piece<'a> {
	world: &'a World,
	looker: &'a Looker,
	sight: Option<&'a Sight>,
	setup: &'a drawlist::Setup,
	now: f64,
	tile: f32,
	offset: &'a dyn Fn(&Entry) -> Option<[f32; 2]>,
}
