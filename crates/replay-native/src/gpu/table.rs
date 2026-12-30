//! An array the shaders index by number: a storage buffer, or on WebGL2, which
//! has none, a texture holding the same bytes four 32-bit words a texel. The
//! shaders read either through `sprite_at`, `step_at`, `pass_at` and `tap_at`
//! (`sprite_tables.wgsl`, `pass_tables.wgsl` and their `_gl` twins).

use super::{buffer, upload::Uploads};
use eframe::wgpu;

/// Texels a row. The `_gl` tables files split a texel number with the same ten
/// bits, so change both together.
const WIDTH: u32 = 1024;
const TEXEL_BYTES: u32 = 16;
const ROW_BYTES: usize = (WIDTH * TEXEL_BYTES) as usize;

pub struct Table {
	label: &'static str,
	store: Store,
}

enum Store {
	Buffer(wgpu::Buffer),
	Texture {
		texture: wgpu::Texture,
		view: wgpu::TextureView,
		rows: u32,
		/// The bytes padded out to whole rows, since a texture copy takes
		/// nothing less.
		padded: Vec<u8>,
	},
}

fn texture_of(device: &wgpu::Device, label: &str, rows: u32) -> (wgpu::Texture, wgpu::TextureView) {
	let texture = device.create_texture(&wgpu::TextureDescriptor {
		label: Some(label),
		size: wgpu::Extent3d {
			width: WIDTH,
			height: rows,
			depth_or_array_layers: 1,
		},
		mip_level_count: 1,
		sample_count: 1,
		dimension: wgpu::TextureDimension::D2,
		format: wgpu::TextureFormat::Rgba32Uint,
		usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
		view_formats: &[],
	});
	let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
	(texture, view)
}

impl Table {
	/// Room for `bytes` to start with; `write` grows it.
	pub fn new(device: &wgpu::Device, label: &'static str, bytes: u64, webgl: bool) -> Self {
		let store = if webgl {
			let rows = (bytes as usize).div_ceil(ROW_BYTES).next_power_of_two() as u32;
			let (texture, view) = texture_of(device, label, rows);
			Store::Texture {
				texture,
				view,
				rows,
				padded: Vec::new(),
			}
		} else {
			Store::Buffer(buffer(device, label, bytes, wgpu::BufferUsages::STORAGE))
		};
		Self { label, store }
	}

	pub fn layout_entry(binding: u32, webgl: bool) -> wgpu::BindGroupLayoutEntry {
		let ty = if webgl {
			wgpu::BindingType::Texture {
				sample_type: wgpu::TextureSampleType::Uint,
				view_dimension: wgpu::TextureViewDimension::D2,
				multisampled: false,
			}
		} else {
			wgpu::BindingType::Buffer {
				ty: wgpu::BufferBindingType::Storage { read_only: true },
				has_dynamic_offset: false,
				min_binding_size: None,
			}
		};
		wgpu::BindGroupLayoutEntry {
			binding,
			// both vertex shaders index their tables
			visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
			ty,
			count: None,
		}
	}

	pub fn resource(&self) -> wgpu::BindingResource<'_> {
		match &self.store {
			Store::Buffer(buffer) => buffer.as_entire_binding(),
			Store::Texture { view, .. } => wgpu::BindingResource::TextureView(view),
		}
	}

	/// Replaces the contents with `bytes`. Returns whether the table was made
	/// again, so a bind group naming it is stale.
	pub fn write(
		&mut self,
		device: &wgpu::Device,
		encoder: &mut wgpu::CommandEncoder,
		uploads: &mut Uploads,
		bytes: &[u8],
	) -> bool {
		let Self { label, store } = self;
		match store {
			Store::Buffer(buf) => {
				let grown = bytes.len() as u64 > buf.size();
				if grown {
					// destroyed for the web's sake, as the pool's surfaces are
					std::mem::replace(
						buf,
						buffer(
							device,
							label,
							(bytes.len() as u64).next_power_of_two(),
							wgpu::BufferUsages::STORAGE,
						),
					)
					.destroy();
				}
				uploads.buffer(encoder, buf, bytes);
				grown
			}
			Store::Texture {
				texture,
				view,
				rows,
				padded,
			} => {
				let needed = bytes.len().div_ceil(ROW_BYTES) as u32;
				let grown = needed > *rows;
				if grown {
					*rows = needed.next_power_of_two();
					let (new_texture, new_view) = texture_of(device, label, *rows);
					*view = new_view;
					std::mem::replace(texture, new_texture).destroy();
				}
				if needed > 0 {
					padded.clear();
					padded.extend_from_slice(bytes);
					padded.resize(needed as usize * ROW_BYTES, 0);
					uploads.texture(
						encoder,
						wgpu::TexelCopyTextureInfo {
							texture,
							mip_level: 0,
							origin: wgpu::Origin3d::ZERO,
							aspect: wgpu::TextureAspect::All,
						},
						padded,
						wgpu::Extent3d {
							width: WIDTH,
							height: needed,
							depth_or_array_layers: 1,
						},
						TEXEL_BYTES,
					);
				}
				grown
			}
		}
	}
}
