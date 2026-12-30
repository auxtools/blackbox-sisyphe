//! The device side: runs the compositor's ops. It holds no BYOND rules and
//! knows nothing about egui; the window wraps it in a paint callback, and
//! `--still` drives it with a device made without a window.
//!
//! Every texture is `Rgba8Unorm`, never an sRGB format: BYOND blends the raw
//! color values. Surfaces hold premultiplied color, one texel a map pixel,
//! rows top-down as wgpu has them.

pub mod atlas;
mod particles;
pub mod passes;
mod surfaces;
mod table;
mod upload;

use self::{
	atlas::{LAYER_SIZE, LAYERS, Upload},
	surfaces::Pool,
	table::Table,
};
use crate::{
	compose::{Blend, Composed, Frame, Op, Source},
	types::FastMap,
};
use bytemuck::{Pod, Zeroable};
use eframe::wgpu;
use parking_lot::Mutex;
use std::{
	borrow::Cow,
	num::NonZeroU64,
	sync::{
		Arc,
		atomic::{AtomicBool, Ordering},
	},
};

pub mod flags {
	pub const PM: u32 = 64;
	pub const STRAIGHT: u32 = 256;
	pub const LINEAR: u32 = 512;
	pub const UNPM: u32 = 1024;
	pub const FILL: u32 = 2048;
	pub const SURFACE: u32 = 4096;
	pub const CLEAR: u32 = 8192;
	pub const ANISOTROPIC: u32 = 16384;
}

pub const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;

/// One instance, as `sprite.wgsl`'s `Sprite`: 64 bytes, `rect` at 32.
#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub struct Sprite {
	pub origin: [f32; 2],
	pub axis_a: [f32; 2],
	pub axis_b: [f32; 2],
	pub layer: u32,
	pub flags: u32,
	pub rect: [f32; 4],
	pub step: u32,
	pub pad: [u32; 3],
	pub warp: [f32; 2],
	pub warp_pad: [f32; 2],
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct View {
	origin: [f32; 2],
	scale: [f32; 2],
}

/// `blit.wgsl`'s `Blit`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub struct BlitParams {
	pub origin: [f32; 2],
	pub size: [f32; 2],
	pub height: f32,
	pub srgb: u32,
	pub pad: [u32; 2],
}

pub struct Output {
	texture: wgpu::Texture,
	pub view: wgpu::TextureView,
}

pub struct Gpu {
	pipelines: FastMap<Blend, wgpu::RenderPipeline>,
	layout0: wgpu::BindGroupLayout,
	layout1: wgpu::BindGroupLayout,
	view: wgpu::Buffer,
	sprites: Table,
	steps: Table,
	bind0: wgpu::BindGroup,
	atlas: wgpu::Texture,
	atlas_view: wgpu::TextureView,
	/// The atlas with each pool surface as the second texture, and the atlas
	/// alone; made again when the pool is.
	bind1: Vec<wgpu::BindGroup>,
	bind1_atlas: wgpu::BindGroup,
	sampler: wgpu::Sampler,
	linear_sampler: wgpu::Sampler,
	particles: particles::Textures,
	pool: Pool,
	passes: passes::Passes,
	out: Option<Arc<Output>>,
	outputs: Vec<Arc<Output>>,
	uploads: upload::Uploads,
	readback: [Option<(u64, wgpu::Buffer)>; 2],
	readback_slot: usize,
	/// The frame drawn last, for the blit.
	pub last: Option<(Frame, usize)>,
	timer: Option<Timer>,
}

/// The GPU's time for a frame's passes, read back a few frames later so
/// nothing waits on it. Only where the adapter has timestamp queries.
struct Timer {
	queries: wgpu::QuerySet,
	resolved: wgpu::Buffer,
	readback: wgpu::Buffer,
	stage: TimerStage,
	mapped: Arc<AtomicBool>,
	period_ns: f64,
	/// The last time measured, ms.
	out: Arc<Mutex<Option<f64>>>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum TimerStage {
	Idle,
	Mapping,
}

impl Timer {
	fn new(
		device: &wgpu::Device,
		queue: &wgpu::Queue,
		out: Arc<Mutex<Option<f64>>>,
	) -> Option<Self> {
		if !device.features().contains(wgpu::Features::TIMESTAMP_QUERY) {
			return None;
		}
		Some(Self {
			queries: device.create_query_set(&wgpu::QuerySetDescriptor {
				label: Some("frame time"),
				ty: wgpu::QueryType::Timestamp,
				count: 2,
			}),
			resolved: device.create_buffer(&wgpu::BufferDescriptor {
				label: Some("frame time"),
				size: 16,
				usage: wgpu::BufferUsages::QUERY_RESOLVE | wgpu::BufferUsages::COPY_SRC,
				mapped_at_creation: false,
			}),
			readback: device.create_buffer(&wgpu::BufferDescriptor {
				label: Some("frame time"),
				size: 16,
				usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
				mapped_at_creation: false,
			}),
			stage: TimerStage::Idle,
			mapped: Arc::new(AtomicBool::new(false)),
			period_ns: f64::from(queue.get_timestamp_period()),
			out,
		})
	}

	/// Moves the last measurement on a step. Returns whether this frame may
	/// write timestamps.
	fn advance(&mut self, device: &wgpu::Device) -> bool {
		match self.stage {
			TimerStage::Idle => true,
			TimerStage::Mapping => {
				let _ = device.poll(wgpu::PollType::Poll);
				if !self.mapped.swap(false, Ordering::Acquire) {
					return false;
				}
				if let Ok(data) = self.readback.slice(..).get_mapped_range() {
					let times: &[u64] = bytemuck::cast_slice(&data);
					let ms = times[1].saturating_sub(times[0]) as f64 * self.period_ns / 1e6;
					*self.out.lock() = Some(ms);
				}
				self.readback.unmap();
				self.stage = TimerStage::Idle;
				true
			}
		}
	}
}

pub struct Blitter {
	pipeline: wgpu::RenderPipeline,
	layout: wgpu::BindGroupLayout,
	params: wgpu::Buffer,
	bind: Option<(wgpu::TextureView, wgpu::BindGroup)>,
}

fn texture_entry(
	binding: u32,
	dimension: wgpu::TextureViewDimension,
) -> wgpu::BindGroupLayoutEntry {
	wgpu::BindGroupLayoutEntry {
		binding,
		visibility: wgpu::ShaderStages::FRAGMENT,
		ty: wgpu::BindingType::Texture {
			sample_type: wgpu::TextureSampleType::Float { filterable: true },
			view_dimension: dimension,
			multisampled: false,
		},
		count: None,
	}
}

fn sampler_entry(binding: u32) -> wgpu::BindGroupLayoutEntry {
	wgpu::BindGroupLayoutEntry {
		binding,
		visibility: wgpu::ShaderStages::FRAGMENT,
		ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
		count: None,
	}
}

fn uniform_entry(binding: u32, visibility: wgpu::ShaderStages) -> wgpu::BindGroupLayoutEntry {
	wgpu::BindGroupLayoutEntry {
		binding,
		visibility,
		ty: wgpu::BindingType::Buffer {
			ty: wgpu::BufferBindingType::Uniform,
			has_dynamic_offset: false,
			min_binding_size: None,
		},
		count: None,
	}
}

/// The six blend modes on premultiplied color, as seeker's `gl.mjs` sets
/// them, color and alpha apart.
fn blend_state(blend: Blend) -> Option<wgpu::BlendState> {
	use wgpu::{BlendComponent as C, BlendFactor as F, BlendOperation as O};
	let c = |src_factor, dst_factor, operation| C {
		src_factor,
		dst_factor,
		operation,
	};
	let keep_alpha = c(F::Zero, F::One, O::Add);
	match blend {
		Blend::Default => Some(wgpu::BlendState {
			color: c(F::One, F::OneMinusSrcAlpha, O::Add),
			alpha: c(F::One, F::OneMinusSrcAlpha, O::Add),
		}),
		Blend::Add => Some(wgpu::BlendState {
			color: c(F::One, F::One, O::Add),
			alpha: c(F::OneMinusDstAlpha, F::One, O::Add),
		}),
		Blend::Subtract => Some(wgpu::BlendState {
			color: c(F::One, F::One, O::ReverseSubtract),
			alpha: keep_alpha,
		}),
		Blend::Multiply => Some(wgpu::BlendState {
			color: c(F::Dst, F::OneMinusSrcAlpha, O::Add),
			alpha: keep_alpha,
		}),
		Blend::InsetOverlay => Some(wgpu::BlendState {
			color: c(F::One, F::OneMinusSrcAlpha, O::Add),
			alpha: keep_alpha,
		}),
		Blend::Replace => None,
	}
}

fn buffer(
	device: &wgpu::Device,
	label: &str,
	size: u64,
	usage: wgpu::BufferUsages,
) -> wgpu::Buffer {
	device.create_buffer(&wgpu::BufferDescriptor {
		label: Some(label),
		size,
		usage: usage | wgpu::BufferUsages::COPY_DST,
		mapped_at_creation: false,
	})
}

impl Gpu {
	/// `target`: the window's framebuffer format, for the blit; None draws no
	/// window. `gpu_ms` gets each measured frame's GPU time, where the device
	/// can measure it.
	pub fn new(
		device: &wgpu::Device,
		queue: &wgpu::Queue,
		gpu_ms: Arc<Mutex<Option<f64>>>,
		webgl: bool,
	) -> Self {
		let tables = if webgl {
			include_str!("sprite_tables_gl.wgsl")
		} else {
			include_str!("sprite_tables.wgsl")
		};
		// any OpenGL device, the desktop's too, not only WebGL2
		let linear = if device.adapter_info().backend == wgpu::Backend::Gl {
			include_str!("sprite_linear_gl.wgsl")
		} else {
			include_str!("sprite_linear.wgsl")
		};
		let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
			label: Some("sprite"),
			source: wgpu::ShaderSource::Wgsl(Cow::Owned(format!(
				"{tables}\n{linear}\n{}",
				include_str!("sprite.wgsl")
			))),
		});
		let layout0 = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
			label: Some("sprite frame"),
			entries: &[
				uniform_entry(0, wgpu::ShaderStages::VERTEX),
				Table::layout_entry(1, webgl),
				Table::layout_entry(2, webgl),
				// unused on OpenGL: see sprite_linear_gl.wgsl
				sampler_entry(3),
			],
		});
		let layout1 = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
			label: Some("sprite textures"),
			entries: &[
				texture_entry(0, wgpu::TextureViewDimension::D2Array),
				sampler_entry(2),
			],
		});
		let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
			label: Some("sprite"),
			bind_group_layouts: &[Some(&layout0), Some(&layout1)],
			immediate_size: 0,
		});
		let pipelines = [
			Blend::Default,
			Blend::Add,
			Blend::Subtract,
			Blend::Multiply,
			Blend::InsetOverlay,
			Blend::Replace,
		]
		.into_iter()
		.map(|blend| {
			let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
				label: Some("sprite"),
				layout: Some(&pipeline_layout),
				vertex: wgpu::VertexState {
					module: &shader,
					entry_point: Some("vs"),
					compilation_options: wgpu::PipelineCompilationOptions::default(),
					buffers: &[],
				},
				primitive: wgpu::PrimitiveState {
					topology: wgpu::PrimitiveTopology::TriangleStrip,
					..wgpu::PrimitiveState::default()
				},
				depth_stencil: None,
				multisample: wgpu::MultisampleState::default(),
				fragment: Some(wgpu::FragmentState {
					module: &shader,
					entry_point: Some("fs"),
					compilation_options: wgpu::PipelineCompilationOptions::default(),
					targets: &[Some(wgpu::ColorTargetState {
						format: FORMAT,
						blend: blend_state(blend),
						write_mask: wgpu::ColorWrites::ALL,
					})],
				}),
				multiview_mask: None,
				cache: None,
			});
			(blend, pipeline)
		})
		.collect();
		let view = buffer(device, "view", 16, wgpu::BufferUsages::UNIFORM);
		let sprites = Table::new(device, "sprites", 64 * 1024, webgl);
		let steps = Table::new(device, "steps", 80 * 256, webgl);
		// the shaders' linear reads: clamped, so a read past a texture's edge
		// repeats its edge texel, and the shader weighs that against the
		// draw's own rectangle
		let linear_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
			label: Some("linear"),
			address_mode_u: wgpu::AddressMode::ClampToEdge,
			address_mode_v: wgpu::AddressMode::ClampToEdge,
			address_mode_w: wgpu::AddressMode::ClampToEdge,
			mag_filter: wgpu::FilterMode::Linear,
			min_filter: wgpu::FilterMode::Linear,
			mipmap_filter: wgpu::MipmapFilterMode::Nearest,
			..Default::default()
		});
		let bind0 = Self::bind0(device, &layout0, &view, &sprites, &steps, &linear_sampler);
		// wgpu's GL backend makes a one-layer texture a flat one, which the
		// sprite shader's array bindings cannot read
		let layers = if webgl { 2 } else { 1 };
		let atlas = device.create_texture(&wgpu::TextureDescriptor {
			label: Some("atlas"),
			size: wgpu::Extent3d {
				width: LAYER_SIZE,
				height: LAYER_SIZE,
				depth_or_array_layers: LAYERS,
			},
			mip_level_count: 1,
			sample_count: 1,
			dimension: wgpu::TextureDimension::D2,
			format: FORMAT,
			usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
			view_formats: &[],
		});
		let atlas_view = atlas.create_view(&wgpu::TextureViewDescriptor {
			dimension: Some(wgpu::TextureViewDimension::D2Array),
			..wgpu::TextureViewDescriptor::default()
		});
		let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
			label: Some("particle anisotropic"),
			address_mode_u: wgpu::AddressMode::ClampToEdge,
			address_mode_v: wgpu::AddressMode::ClampToEdge,
			mag_filter: wgpu::FilterMode::Linear,
			min_filter: wgpu::FilterMode::Linear,
			mipmap_filter: wgpu::MipmapFilterMode::Linear,
			anisotropy_clamp: 16,
			..Default::default()
		});
		let bind1_atlas = Self::bind1(device, &layout1, &atlas_view, &sampler);
		Self {
			pipelines,
			layout0,
			layout1,
			view,
			sprites,
			steps,
			bind0,
			atlas,
			atlas_view,
			bind1: Vec::new(),
			bind1_atlas,
			sampler,
			passes: passes::Passes::new(device, webgl, linear_sampler.clone()),
			linear_sampler,
			particles: particles::Textures::new(layers),
			pool: Pool::new(layers),
			out: None,
			outputs: Vec::new(),
			uploads: upload::Uploads::new(device),
			readback: [None, None],
			readback_slot: 0,
			last: None,
			timer: Timer::new(device, queue, gpu_ms),
		}
	}

	fn bind0(
		device: &wgpu::Device,
		layout: &wgpu::BindGroupLayout,
		view: &wgpu::Buffer,
		sprites: &Table,
		steps: &Table,
		linear_sampler: &wgpu::Sampler,
	) -> wgpu::BindGroup {
		device.create_bind_group(&wgpu::BindGroupDescriptor {
			label: Some("sprite frame"),
			layout,
			entries: &[
				wgpu::BindGroupEntry {
					binding: 0,
					resource: view.as_entire_binding(),
				},
				wgpu::BindGroupEntry {
					binding: 1,
					resource: sprites.resource(),
				},
				wgpu::BindGroupEntry {
					binding: 2,
					resource: steps.resource(),
				},
				wgpu::BindGroupEntry {
					binding: 3,
					resource: wgpu::BindingResource::Sampler(linear_sampler),
				},
			],
		})
	}

	fn bind1(
		device: &wgpu::Device,
		layout: &wgpu::BindGroupLayout,
		source: &wgpu::TextureView,
		sampler: &wgpu::Sampler,
	) -> wgpu::BindGroup {
		device.create_bind_group(&wgpu::BindGroupDescriptor {
			label: Some("sprite textures"),
			layout,
			entries: &[
				wgpu::BindGroupEntry {
					binding: 0,
					resource: wgpu::BindingResource::TextureView(source),
				},
				wgpu::BindGroupEntry {
					binding: 2,
					resource: wgpu::BindingResource::Sampler(sampler),
				},
			],
		})
	}

	/// Copies each state placed this frame into its atlas layer.
	fn upload(&mut self, encoder: &mut wgpu::CommandEncoder, uploads: &[Upload]) {
		for upload in uploads {
			let (w, h) = (upload.sheet.width, upload.sheet.height);
			for (k, cell) in upload.sheet.cells(upload.state).iter().enumerate() {
				let k = k as u32;
				let (x, y) = (
					upload.x + k % upload.cols * w,
					upload.y + k / upload.cols * h,
				);
				// a cell the decoder made at another size draws nothing rather
				// than overrunning its neighbours
				if cell.width() != w || cell.height() != h {
					continue;
				}
				self.uploads.texture(
					encoder,
					wgpu::TexelCopyTextureInfo {
						texture: &self.atlas,
						mip_level: 0,
						origin: wgpu::Origin3d {
							x,
							y,
							z: upload.layer,
						},
						aspect: wgpu::TextureAspect::All,
					},
					cell.as_raw(),
					wgpu::Extent3d {
						width: w,
						height: h,
						depth_or_array_layers: 1,
					},
					4,
				);
			}
		}
	}

	/// Encodes the frame's passes. The root surface then holds the picture.
	pub fn run(
		&mut self,
		device: &wgpu::Device,
		_queue: &wgpu::Queue,
		encoder: &mut wgpu::CommandEncoder,
		composed: &Composed,
		frame: Frame,
		uploads: &[Upload],
	) {
		self.upload(encoder, uploads);
		self.particles.prepare(
			device,
			encoder,
			&mut self.uploads,
			&self.layout1,
			&self.sampler,
			&composed.particle_textures,
		);
		if self.pool.fit(device, frame.w, frame.h, composed.surfaces) {
			self.bind1 = self
				.pool
				.views()
				.map(|surface| Self::bind1(device, &self.layout1, surface, &self.sampler))
				.collect();
			self.passes.forget_surfaces();
		}
		self.passes.upload(
			device,
			encoder,
			&mut self.uploads,
			frame,
			&composed.passes,
			&composed.taps,
		);
		for op in &composed.ops {
			if let Op::Pass {
				shader, src, aux, ..
			} = op
			{
				self.passes
					.ensure(device, &self.atlas_view, &self.pool, *shader, *src, *aux);
			}
		}
		let sprites: &[u8] = bytemuck::cast_slice(&composed.sprites);
		let steps: &[u8] = bytemuck::cast_slice(&composed.steps);
		let grown_sprites = self
			.sprites
			.write(device, encoder, &mut self.uploads, sprites);
		let grown_steps = self.steps.write(device, encoder, &mut self.uploads, steps);
		if grown_sprites || grown_steps {
			self.bind0 = Self::bind0(
				device,
				&self.layout0,
				&self.view,
				&self.sprites,
				&self.steps,
				&self.linear_sampler,
			);
		}
		let view = View {
			origin: [frame.x0, frame.y0],
			scale: [2.0 / frame.w as f32, 2.0 / frame.h as f32],
		};
		self.uploads
			.buffer(encoder, &self.view, bytemuck::bytes_of(&view));

		// consecutive ops on one target share a pass; a clear starts one
		let mut passes = Vec::new();
		let mut at = 0;
		while at < composed.ops.len() {
			let target = match &composed.ops[at] {
				Op::Clear { target, .. } | Op::Run { target, .. } | Op::Pass { target, .. } => {
					*target
				}
			};
			let mut end = at + 1;
			while let Some(Op::Run { target: t, .. } | Op::Pass { target: t, .. }) =
				composed.ops.get(end)
				&& *t == target
			{
				end += 1;
			}
			passes.push((at, end));
			at = end;
		}
		let timed = match &mut self.timer {
			Some(timer) => timer.advance(device),
			None => false,
		};
		for (index, &(at, end)) in passes.iter().enumerate() {
			let (target, clear) = match &composed.ops[at] {
				Op::Clear { target, rgba } => (*target, Some(*rgba)),
				Op::Run { target, .. } | Op::Pass { target, .. } => (*target, None),
			};
			// the first pass's start and the last one's end; a pass between
			// carries none
			let (first, last) = (index == 0, index == passes.len() - 1);
			let timestamp_writes = self
				.timer
				.as_ref()
				.filter(|_| timed && (first || last))
				.map(|timer| wgpu::RenderPassTimestampWrites {
					query_set: &timer.queries,
					beginning_of_pass_write_index: first.then_some(0),
					end_of_pass_write_index: last.then_some(1),
				});
			let load = match clear {
				Some([r, g, b, a]) => wgpu::LoadOp::Clear(wgpu::Color {
					r: f64::from(r),
					g: f64::from(g),
					b: f64::from(b),
					a: f64::from(a),
				}),
				None => wgpu::LoadOp::Load,
			};
			let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
				label: Some("surface"),
				color_attachments: &[Some(wgpu::RenderPassColorAttachment {
					view: self.pool.view(target),
					depth_slice: None,
					resolve_target: None,
					ops: wgpu::Operations {
						load,
						store: wgpu::StoreOp::Store,
					},
				})],
				depth_stencil_attachment: None,
				timestamp_writes,
				occlusion_query_set: None,
				multiview_mask: None,
			});
			self.draw_ops(
				&mut pass,
				&composed.ops[at..end],
				&composed.particle_textures,
			);
		}
		if timed
			&& !passes.is_empty()
			&& let Some(timer) = &mut self.timer
		{
			encoder.resolve_query_set(&timer.queries, 0..2, &timer.resolved, 0);
			encoder.copy_buffer_to_buffer(&timer.resolved, 0, &timer.readback, 0, 16);
			let mapped = timer.mapped.clone();
			encoder.map_buffer_on_submit(&timer.readback, wgpu::MapMode::Read, .., move |result| {
				mapped.store(result.is_ok(), Ordering::Release);
			});
			timer.stage = TimerStage::Mapping;
		}
		self.last = Some((frame, composed.root));
		self.copy_out(device, encoder, frame, composed.root);
		self.uploads.finish(encoder);
	}

	fn draw_ops(
		&self,
		pass: &mut wgpu::RenderPass<'_>,
		ops: &[Op],
		textures: &[crate::compose::ParticleTexture],
	) {
		let mut bound: Option<(Blend, Source)> = None;
		let mut ops = ops.iter().peekable();
		while let Some(op) = ops.next() {
			match op {
				Op::Clear { .. } => {}
				Op::Run {
					blend,
					source,
					from,
					n,
					..
				} => {
					if bound.is_none_or(|(b, _)| b != *blend) {
						pass.set_pipeline(&self.pipelines[blend]);
					}
					if bound.is_none() {
						pass.set_bind_group(0, Some(&self.bind0), &[]);
					}
					if bound.is_none_or(|(_, s)| s != *source) {
						let bind = match source {
							Source::Atlas => &self.bind1_atlas,
							Source::Particle(index) => self.particles.bind(&textures[*index]),
							Source::Surface(s) => &self.bind1[*s],
						};
						pass.set_bind_group(1, Some(bind), &[]);
					}
					bound = Some((*blend, *source));
					pass.draw(0..4, *from..*from + *n);
				}
				Op::Pass {
					shader,
					src,
					aux,
					index,
					..
				} => {
					let mut last = *index;
					while let Some(Op::Pass {
						shader: s,
						src: f,
						aux: x,
						index: i,
						..
					}) = ops.peek()
						&& (s, f, x, *i) == (shader, src, aux, last + 1)
					{
						last += 1;
						ops.next();
					}
					self.passes
						.draw(pass, *shader, *src, *aux, *index..last + 1);
					bound = None;
				}
			}
		}
	}

	fn copy_out(
		&mut self,
		device: &wgpu::Device,
		encoder: &mut wgpu::CommandEncoder,
		frame: Frame,
		root: usize,
	) {
		let size = wgpu::Extent3d {
			width: frame.w.max(1),
			height: frame.h.max(1),
			depth_or_array_layers: 1,
		};
		self.out = None;
		// destroyed for the web's sake, as the pool's surfaces are
		self.outputs.retain(|out| {
			let keep = out.texture.size() == size || Arc::strong_count(out) > 1;
			if !keep {
				out.texture.destroy();
			}
			keep
		});
		let available = self
			.outputs
			.iter()
			.find(|out| out.texture.size() == size && Arc::strong_count(out) == 1)
			.cloned();
		self.out = Some(available.unwrap_or_else(|| {
			let texture = device.create_texture(&wgpu::TextureDescriptor {
				label: Some("map out"),
				size,
				mip_level_count: 1,
				sample_count: 1,
				dimension: wgpu::TextureDimension::D2,
				format: FORMAT,
				usage: wgpu::TextureUsages::TEXTURE_BINDING
					| wgpu::TextureUsages::COPY_DST
					| wgpu::TextureUsages::COPY_SRC,
				view_formats: &[],
			});
			let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
			let out = Arc::new(Output { texture, view });
			self.outputs.push(out.clone());
			out
		}));
		let out = self.out.as_ref().expect("made above").clone();
		encoder.copy_texture_to_texture(
			self.pool.texture(root).as_image_copy(),
			out.texture.as_image_copy(),
			size,
		);
		encoder.on_submitted_work_done(move || drop(out));
	}

	pub fn output(&self) -> Option<Arc<Output>> {
		self.out.clone()
	}

	/// Appends a copy of rows `[y0, y0 + h)` up from the last frame's root
	/// surface bottom and columns `[x0, x0 + w)` onto `encoder` using one of
	/// two alternating `MAP_READ` staging buffers so frame `N` can submit while
	/// frame `N - 1` is still mapped.
	pub fn encode_read(
		&mut self,
		device: &wgpu::Device,
		encoder: &mut wgpu::CommandEncoder,
		[x0, y0, w, h]: [u32; 4],
	) -> Result<(wgpu::Buffer, u32), String> {
		let (frame, root) = self.last.ok_or("nothing drawn yet")?;
		if x0 + w > frame.w || y0 + h > frame.h {
			return Err(format!(
				"{w}x{h} at {x0},{y0} is outside the {}x{} frame",
				frame.w, frame.h
			));
		}
		let row = (4 * w).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
		let needed = u64::from(row * h);
		let slot = self.readback_slot;
		self.readback_slot ^= 1;
		let reuse = self.readback[slot]
			.as_ref()
			.is_some_and(|(cap, _)| *cap >= needed);
		if !reuse {
			if let Some((_, old)) = self.readback[slot].take() {
				old.destroy();
			}
			let buf = buffer(device, "read", needed, wgpu::BufferUsages::MAP_READ);
			self.readback[slot] = Some((needed, buf));
		}
		let (_, out) = self.readback[slot].as_ref().expect("allocated above");
		let out = out.clone();
		encoder.copy_texture_to_buffer(
			wgpu::TexelCopyTextureInfo {
				texture: self.pool.texture(root),
				mip_level: 0,
				origin: wgpu::Origin3d {
					x: x0,
					y: frame.h - y0 - h,
					z: 0,
				},
				aspect: wgpu::TextureAspect::All,
			},
			wgpu::TexelCopyBufferInfo {
				buffer: &out,
				layout: wgpu::TexelCopyBufferLayout {
					offset: 0,
					bytes_per_row: Some(row),
					rows_per_image: Some(h),
				},
			},
			wgpu::Extent3d {
				width: w,
				height: h,
				depth_or_array_layers: 1,
			},
		);
		Ok((out, row))
	}

	/// The last frame's root surface, rows `[y0, y0 + h)` up from its bottom
	/// and columns `[x0, x0 + w)`, as an image the right way up.
	#[cfg(not(target_arch = "wasm32"))]
	pub fn read(
		&mut self,
		device: &wgpu::Device,
		queue: &wgpu::Queue,
		x0: u32,
		y0: u32,
		w: u32,
		h: u32,
	) -> Result<image::RgbaImage, String> {
		let mut pixels = Vec::new();
		self.read_into(device, queue, [x0, y0, w, h], &mut pixels)?;
		image::RgbaImage::from_raw(w, h, pixels).ok_or_else(|| "a short read".to_owned())
	}

	#[cfg(not(target_arch = "wasm32"))]
	pub fn read_into(
		&mut self,
		device: &wgpu::Device,
		queue: &wgpu::Queue,
		[x0, y0, w, h]: [u32; 4],
		pixels: &mut Vec<u8>,
	) -> Result<(), String> {
		let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
			label: Some("read"),
		});
		let (out, row) = self.encode_read(device, &mut encoder, [x0, y0, w, h])?;
		let sub = queue.submit([encoder.finish()]);
		PendingRead::start(out, row, w, h, sub).finish_sync(device, pixels)
	}
}

type MapState = (
	Option<Result<(), wgpu::BufferAsyncError>>,
	Option<std::task::Waker>,
);

/// An in-flight `MAP_READ` kicked off immediately after `queue.submit`, so the
/// GPU runs and maps frame `N` while the CPU composes frame `N + 1`.
pub struct PendingRead {
	out: wgpu::Buffer,
	row: u32,
	w: u32,
	h: u32,
	#[cfg_attr(target_arch = "wasm32", allow(dead_code))]
	submission: wgpu::SubmissionIndex,
	state: Arc<Mutex<MapState>>,
}

impl PendingRead {
	pub fn start(
		out: wgpu::Buffer,
		row: u32,
		w: u32,
		h: u32,
		submission: wgpu::SubmissionIndex,
	) -> Self {
		let needed = u64::from(row * h);
		let state: Arc<Mutex<MapState>> = Arc::new(Mutex::new((None, None)));
		let cb_state = state.clone();
		out.slice(..needed)
			.map_async(wgpu::MapMode::Read, move |res| {
				let mut guard = cb_state.lock();
				guard.0 = Some(res);
				if let Some(waker) = guard.1.take() {
					waker.wake();
				}
			});
		Self {
			out,
			row,
			w,
			h,
			submission,
			state,
		}
	}

	#[cfg(not(target_arch = "wasm32"))]
	pub fn finish_sync(self, device: &wgpu::Device, pixels: &mut Vec<u8>) -> Result<(), String> {
		if self.state.lock().0.is_none() {
			device
				.poll(wgpu::PollType::Wait {
					submission_index: Some(self.submission.clone()),
					timeout: None,
				})
				.map_err(|err| err.to_string())?;
		}
		if let Some(res) = self.state.lock().0.take() {
			res.map_err(|err| err.to_string())?;
		}
		self.copy_and_unmap(pixels)
	}

	#[cfg(target_arch = "wasm32")]
	pub async fn finish_async(
		self,
		device: &wgpu::Device,
		pixels: &mut Vec<u8>,
	) -> Result<(), String> {
		std::future::poll_fn(|cx| {
			let _ = device.poll(wgpu::PollType::Poll);
			let mut guard = self.state.lock();
			if let Some(res) = guard.0.take() {
				std::task::Poll::Ready(res)
			} else {
				guard.1 = Some(cx.waker().clone());
				std::task::Poll::Pending
			}
		})
		.await
		.map_err(|err| err.to_string())?;
		self.copy_and_unmap(pixels)
	}

	fn copy_and_unmap(self, pixels: &mut Vec<u8>) -> Result<(), String> {
		let needed = u64::from(self.row * self.h);
		let slice = self.out.slice(..needed);
		let data = slice.get_mapped_range().map_err(|err| err.to_string())?;
		pixels.clear();
		pixels.reserve((4 * self.w * self.h) as usize);
		for y in 0..self.h {
			let start = (y * self.row) as usize;
			pixels.extend_from_slice(&data[start..start + (4 * self.w) as usize]);
		}
		drop(data);
		self.out.unmap();
		Ok(())
	}
}

/// Whether this is the browser's WebGL2 fallback, which needs `Gpu` to keep
/// its tables in textures. A desktop OpenGL adapter is not, and keeps what it
/// always had.
pub fn is_webgl(adapter: &wgpu::Adapter) -> bool {
	cfg!(target_arch = "wasm32") && adapter.get_info().backend == wgpu::Backend::Gl
}

/// What the device is asked for: the adapter's whole texture size, since a
/// frame is the view in map pixels and a still of a whole map is over 8192
/// across, and timestamp queries where it has them, for the stats panel.
pub fn device_descriptor(adapter: &wgpu::Adapter) -> wgpu::DeviceDescriptor<'static> {
	let limits = adapter.limits();
	wgpu::DeviceDescriptor {
		label: Some("replay-native"),
		required_features: adapter.features() & wgpu::Features::TIMESTAMP_QUERY,
		required_limits: wgpu::Limits {
			max_texture_dimension_2d: limits.max_texture_dimension_2d,
			..if is_webgl(adapter) {
				wgpu::Limits::downlevel_webgl2_defaults()
			} else {
				wgpu::Limits::default()
			}
		},
		..wgpu::DeviceDescriptor::default()
	}
}

/// A device with no window, for `--still`. Returns the adapter's name too.
#[cfg(not(target_arch = "wasm32"))]
pub fn headless() -> Result<(wgpu::Device, wgpu::Queue, String), String> {
	let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
	let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
		power_preference: wgpu::PowerPreference::HighPerformance,
		force_fallback_adapter: false,
		compatible_surface: None,
		apply_limit_buckets: false,
	}))
	.map_err(|err| format!("no GPU adapter: {err}"))?;
	let (device, queue) = pollster::block_on(adapter.request_device(&device_descriptor(&adapter)))
		.map_err(|err| format!("no GPU device: {err}"))?;
	Ok((device, queue, adapter.get_info().name))
}

impl Blitter {
	pub fn new(device: &wgpu::Device, format: wgpu::TextureFormat) -> Self {
		let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
			label: Some("blit"),
			source: wgpu::ShaderSource::Wgsl(Cow::Borrowed(include_str!("blit.wgsl"))),
		});
		let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
			label: Some("blit"),
			entries: &[
				uniform_entry(0, wgpu::ShaderStages::FRAGMENT),
				texture_entry(1, wgpu::TextureViewDimension::D2),
			],
		});
		let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
			label: Some("blit"),
			bind_group_layouts: &[Some(&layout)],
			immediate_size: 0,
		});
		let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
			label: Some("blit"),
			layout: Some(&pipeline_layout),
			vertex: wgpu::VertexState {
				module: &shader,
				entry_point: Some("vs"),
				compilation_options: wgpu::PipelineCompilationOptions::default(),
				buffers: &[],
			},
			primitive: wgpu::PrimitiveState {
				topology: wgpu::PrimitiveTopology::TriangleStrip,
				..wgpu::PrimitiveState::default()
			},
			depth_stencil: None,
			multisample: wgpu::MultisampleState::default(),
			fragment: Some(wgpu::FragmentState {
				module: &shader,
				entry_point: Some("fs"),
				compilation_options: wgpu::PipelineCompilationOptions::default(),
				targets: &[Some(wgpu::ColorTargetState {
					format,
					blend: None,
					write_mask: wgpu::ColorWrites::ALL,
				})],
			}),
			multiview_mask: None,
			cache: None,
		});
		let params = buffer(
			device,
			"blit",
			NonZeroU64::new(size_of::<BlitParams>() as u64)
				.expect("not empty")
				.get(),
			wgpu::BufferUsages::UNIFORM,
		);
		Self {
			pipeline,
			layout,
			params,
			bind: None,
		}
	}

	/// Readies the blit of the last frame's root surface.
	pub fn prepare(
		&mut self,
		device: &wgpu::Device,
		queue: &wgpu::Queue,
		params: &BlitParams,
		view: &wgpu::TextureView,
	) {
		queue.write_buffer(&self.params, 0, bytemuck::bytes_of(params));
		if self.bind.as_ref().is_some_and(|(was, _)| was == view) {
			return;
		}
		let bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
			label: Some("blit"),
			layout: &self.layout,
			entries: &[
				wgpu::BindGroupEntry {
					binding: 0,
					resource: self.params.as_entire_binding(),
				},
				wgpu::BindGroupEntry {
					binding: 1,
					resource: wgpu::BindingResource::TextureView(view),
				},
			],
		});
		self.bind = Some((view.clone(), bind));
	}

	/// Draws the last frame into the window's pass, whose viewport is the map.
	pub fn paint(&self, pass: &mut wgpu::RenderPass<'static>) {
		let Some((_, bind)) = &self.bind else { return };
		pass.set_pipeline(&self.pipeline);
		pass.set_bind_group(0, bind, &[]);
		pass.draw(0..4, 0..1);
	}
}
