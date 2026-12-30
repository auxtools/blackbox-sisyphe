//! The device side of filters: one fragment shader per kind of pass, each run
//! over a rectangle of a target surface with the surface it filters, maybe a
//! second image, and a block of numbers. From seeker's `passes.mjs`; the
//! shaders are in this folder. Every pass replaces what is under it, so no
//! pipeline blends.

use super::{
	FORMAT, buffer, sampler_entry, surfaces::Pool, table::Table, texture_entry, uniform_entry,
};
use crate::{compose::Frame, types::FastMap};
use bytemuck::{Pod, Zeroable};
use eframe::wgpu;
use std::borrow::Cow;

const COMMON: &str = include_str!("common.wgsl");
const TABLES: &str = include_str!("pass_tables.wgsl");
const TABLES_GL: &str = include_str!("pass_tables_gl.wgsl");

/// A fragment shader, by the pass it runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Shader {
	Mask,
	Color,
	BlurPrep,
	BlurConv,
	BlurFinal,
	BlurLine,
	Displace,
	Layer,
	Rays,
	Wave,
	Ripple,
	FxLine,
	Swap,
}

impl Shader {
	/// The file it lives in, as a name and its source, and its entry point.
	fn program(self) -> (&'static str, &'static str, &'static str) {
		const MASK: (&str, &str) = ("mask", include_str!("mask.wgsl"));
		const COLOR: (&str, &str) = ("color", include_str!("color.wgsl"));
		const BLUR: (&str, &str) = ("blur", include_str!("blur.wgsl"));
		const EFFECTS: (&str, &str) = ("effects", include_str!("effects.wgsl"));
		let ((name, source), entry) = match self {
			Self::Mask => (MASK, "fs_mask"),
			Self::Color => (COLOR, "fs_color"),
			Self::BlurPrep => (BLUR, "fs_blur_prep"),
			Self::BlurConv => (BLUR, "fs_blur_conv"),
			Self::BlurFinal => (BLUR, "fs_blur_final"),
			Self::BlurLine => (BLUR, "fs_blur_line"),
			Self::Displace => (EFFECTS, "fs_displace"),
			Self::Layer => (EFFECTS, "fs_layer"),
			Self::Rays => (EFFECTS, "fs_rays"),
			Self::Wave => (EFFECTS, "fs_wave"),
			Self::Ripple => (EFFECTS, "fs_ripple"),
			Self::FxLine => (EFFECTS, "fs_fx_line"),
			Self::Swap => (EFFECTS, "fs_swap"),
		};
		(name, source, entry)
	}
}

/// One pass, as `common.wgsl`'s `Pass`: the shader's numbers in slots it names
/// itself (each shader file says which it reads).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, Pod, Zeroable)]
pub struct PassParams {
	/// The quad: x0, y0, x1, y1, map pixels.
	pub rect: [f32; 4],
	/// The image being filtered: its box, map pixels.
	pub bx: [f32; 4],
	/// The second image's texels: x, y, w, h.
	pub img: [f32; 4],
	/// x: the second image is 0 nothing, 1 a surface, 2 an atlas layer; y: the
	/// layer. z and w are the shader's own.
	pub info: [i32; 4],
	pub ints: [i32; 4],
	pub v: [[f32; 4]; 16],
}

pub const NO_AUX: i32 = 0;
pub const AUX_SURFACE: i32 = 1;
pub const AUX_ATLAS: i32 = 2;

pub struct Passes {
	layout0: wgpu::BindGroupLayout,
	layout1: wgpu::BindGroupLayout,
	pipeline_layout: wgpu::PipelineLayout,
	frame: wgpu::Buffer,
	params: Table,
	taps: Table,
	linear_sampler: wgpu::Sampler,
	bind0: wgpu::BindGroup,
	webgl: bool,
	modules: FastMap<&'static str, wgpu::ShaderModule>,
	pipelines: FastMap<Shader, wgpu::RenderPipeline>,
	/// By the pool surface filtered and the one read beside it.
	binds: FastMap<(usize, Option<usize>), wgpu::BindGroup>,
	/// Stands in for a second image a pass does not read.
	none: wgpu::TextureView,
}

impl Passes {
	pub fn new(device: &wgpu::Device, webgl: bool, linear_sampler: wgpu::Sampler) -> Self {
		let vertex_fragment = wgpu::ShaderStages::VERTEX_FRAGMENT;
		// surfaces are arrays on WebGL2, as the sprite shader reads them
		let surface = if webgl {
			wgpu::TextureViewDimension::D2Array
		} else {
			wgpu::TextureViewDimension::D2
		};
		let layout0 = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
			label: Some("pass frame"),
			entries: &[
				uniform_entry(0, vertex_fragment),
				Table::layout_entry(1, webgl),
				Table::layout_entry(2, webgl),
				sampler_entry(3),
			],
		});
		let layout1 = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
			label: Some("pass textures"),
			entries: &[
				texture_entry(0, surface),
				texture_entry(1, surface),
				texture_entry(2, wgpu::TextureViewDimension::D2Array),
			],
		});
		let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
			label: Some("pass"),
			bind_group_layouts: &[Some(&layout0), Some(&layout1)],
			immediate_size: 0,
		});
		let frame = buffer(device, "pass frame", 16, wgpu::BufferUsages::UNIFORM);
		let params = Table::new(device, "passes", size_of::<PassParams>() as u64 * 16, webgl);
		let taps = Table::new(device, "taps", 1024, webgl);
		let bind0 = Self::bind0(device, &layout0, &frame, &params, &taps, &linear_sampler);
		let none = device
			.create_texture(&wgpu::TextureDescriptor {
				label: Some("no second image"),
				size: wgpu::Extent3d {
					width: 1,
					height: 1,
					depth_or_array_layers: if webgl { 2 } else { 1 },
				},
				mip_level_count: 1,
				sample_count: 1,
				dimension: wgpu::TextureDimension::D2,
				format: FORMAT,
				usage: wgpu::TextureUsages::TEXTURE_BINDING,
				view_formats: &[],
			})
			.create_view(&wgpu::TextureViewDescriptor::default());
		Self {
			layout0,
			layout1,
			pipeline_layout,
			frame,
			params,
			taps,
			linear_sampler,
			bind0,
			webgl,
			modules: FastMap::default(),
			pipelines: FastMap::default(),
			binds: FastMap::default(),
			none,
		}
	}

	fn bind0(
		device: &wgpu::Device,
		layout: &wgpu::BindGroupLayout,
		frame: &wgpu::Buffer,
		params: &Table,
		taps: &Table,
		linear_sampler: &wgpu::Sampler,
	) -> wgpu::BindGroup {
		device.create_bind_group(&wgpu::BindGroupDescriptor {
			label: Some("pass frame"),
			layout,
			entries: &[
				wgpu::BindGroupEntry {
					binding: 0,
					resource: frame.as_entire_binding(),
				},
				wgpu::BindGroupEntry {
					binding: 1,
					resource: params.resource(),
				},
				wgpu::BindGroupEntry {
					binding: 2,
					resource: taps.resource(),
				},
				wgpu::BindGroupEntry {
					binding: 3,
					resource: wgpu::BindingResource::Sampler(linear_sampler),
				},
			],
		})
	}

	/// Writes the frame's passes and kernel taps.
	pub fn upload(
		&mut self,
		device: &wgpu::Device,
		encoder: &mut wgpu::CommandEncoder,
		uploads: &mut super::upload::Uploads,
		frame: Frame,
		passes: &[PassParams],
		taps: &[f32],
	) {
		let frame = [frame.x0, frame.y0, frame.w as f32, frame.h as f32];
		uploads.buffer(encoder, &self.frame, bytemuck::bytes_of(&frame));
		let params: &[u8] = bytemuck::cast_slice(passes);
		let taps: &[u8] = bytemuck::cast_slice(taps);
		let grown_params = self.params.write(device, encoder, uploads, params);
		let grown_taps = self.taps.write(device, encoder, uploads, taps);
		if grown_params || grown_taps {
			self.bind0 = Self::bind0(
				device,
				&self.layout0,
				&self.frame,
				&self.params,
				&self.taps,
				&self.linear_sampler,
			);
		}
	}

	/// The surfaces were made again, so the bind groups naming them are stale.
	pub fn forget_surfaces(&mut self) {
		self.binds.clear();
	}

	/// Makes what a pass of `shader` over pool surface `src`, reading surface
	/// `aux` beside it, needs.
	pub fn ensure(
		&mut self,
		device: &wgpu::Device,
		atlas: &wgpu::TextureView,
		pool: &Pool,
		shader: Shader,
		src: usize,
		aux: Option<usize>,
	) {
		if !self.pipelines.contains_key(&shader) {
			let (name, source, entry) = shader.program();
			let tables = if self.webgl { TABLES_GL } else { TABLES };
			let module = self.modules.entry(name).or_insert_with(|| {
				device.create_shader_module(wgpu::ShaderModuleDescriptor {
					label: Some(name),
					source: wgpu::ShaderSource::Wgsl(Cow::Owned(format!(
						"{tables}\n{COMMON}\n{source}"
					))),
				})
			});
			let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
				label: Some(entry),
				layout: Some(&self.pipeline_layout),
				vertex: wgpu::VertexState {
					module,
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
					module,
					entry_point: Some(entry),
					compilation_options: wgpu::PipelineCompilationOptions::default(),
					targets: &[Some(wgpu::ColorTargetState {
						format: FORMAT,
						blend: None,
						write_mask: wgpu::ColorWrites::ALL,
					})],
				}),
				multiview_mask: None,
				cache: None,
			});
			self.pipelines.insert(shader, pipeline);
		}
		let surface = |index| {
			if self.webgl {
				pool.sampled(index)
			} else {
				pool.view(index)
			}
		};
		self.binds.entry((src, aux)).or_insert_with(|| {
			device.create_bind_group(&wgpu::BindGroupDescriptor {
				label: Some("pass textures"),
				layout: &self.layout1,
				entries: &[
					wgpu::BindGroupEntry {
						binding: 0,
						resource: wgpu::BindingResource::TextureView(surface(src)),
					},
					wgpu::BindGroupEntry {
						binding: 1,
						resource: wgpu::BindingResource::TextureView(
							aux.map_or(&self.none, surface),
						),
					},
					wgpu::BindGroupEntry {
						binding: 2,
						resource: wgpu::BindingResource::TextureView(atlas),
					},
				],
			})
		});
	}

	/// Draws pass `index` into `pass`, which targets the surface it filters
	/// into; `ensure` has made what it uses.
	pub fn draw(
		&self,
		pass: &mut wgpu::RenderPass<'_>,
		shader: Shader,
		src: usize,
		aux: Option<usize>,
		instances: std::ops::Range<u32>,
	) {
		pass.set_pipeline(&self.pipelines[&shader]);
		pass.set_bind_group(0, &self.bind0, &[]);
		pass.set_bind_group(1, &self.binds[&(src, aux)], &[]);
		pass.draw(0..4, instances);
	}
}
