use crate::{compose::ParticleTexture, sheets::Sheet, types::FastMap};
use eframe::wgpu;
use std::sync::Arc;

/// Frames a texture outlives its last use: particles flicker between frames
/// that draw an icon and frames that do not, and remaking it each time costs an
/// upload.
const TTL: u64 = 180;

struct Texture {
	_sheet: Arc<Sheet>,
	texture: wgpu::Texture,
	bind: wgpu::BindGroup,
	last_used: u64,
}

pub struct Textures {
	/// Layers each icon's texture gets, as `Pool`'s surfaces have.
	layers: u32,
	cells: FastMap<(usize, usize, usize), Texture>,
	frame: u64,
}

impl Textures {
	pub fn new(layers: u32) -> Self {
		Self {
			layers,
			cells: FastMap::default(),
			frame: 0,
		}
	}

	pub fn prepare(
		&mut self,
		device: &wgpu::Device,
		encoder: &mut wgpu::CommandEncoder,
		uploads: &mut super::upload::Uploads,
		layout: &wgpu::BindGroupLayout,
		sampler: &wgpu::Sampler,
		cells: &[ParticleTexture],
	) {
		if cells.is_empty() && self.cells.is_empty() {
			return;
		}
		self.frame += 1;
		let now = self.frame;
		for cell in cells {
			self.cells
				.entry(cell.key())
				.and_modify(|t| t.last_used = now)
				.or_insert_with(|| {
					let image = &cell.sheet.cells(cell.state)[cell.cell];
					let size = wgpu::Extent3d {
						width: image.width(),
						height: image.height(),
						depth_or_array_layers: 1,
					};
					let texture = device.create_texture(&wgpu::TextureDescriptor {
						label: Some("particle icon"),
						size: wgpu::Extent3d {
							depth_or_array_layers: self.layers,
							..size
						},
						mip_level_count: 1,
						sample_count: 1,
						dimension: wgpu::TextureDimension::D2,
						format: super::FORMAT,
						usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
						view_formats: &[],
					});
					uploads.texture(
						encoder,
						wgpu::TexelCopyTextureInfo {
							texture: &texture,
							mip_level: 0,
							origin: wgpu::Origin3d::ZERO,
							aspect: wgpu::TextureAspect::All,
						},
						image.as_raw(),
						size,
						4,
					);
					let view = texture.create_view(&wgpu::TextureViewDescriptor {
						dimension: Some(wgpu::TextureViewDimension::D2Array),
						..Default::default()
					});
					Texture {
						_sheet: cell.sheet.clone(),
						bind: super::Gpu::bind1(device, layout, &view, sampler),
						texture,
						last_used: now,
					}
				});
		}
		// destroyed for the web's sake, as the pool's surfaces are
		self.cells.retain(|_, t| {
			let keep = now - t.last_used <= TTL;
			if !keep {
				t.texture.destroy();
			}
			keep
		});
	}

	pub fn bind(&self, cell: &ParticleTexture) -> &wgpu::BindGroup {
		&self.cells[&cell.key()].bind
	}
}
