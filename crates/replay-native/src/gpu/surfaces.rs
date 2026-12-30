//! The surface pool: frame-sized textures the compositor's ops draw into and
//! read from. Every one is cleared whole each time a frame takes it, so
//! nothing an earlier frame drew shows through.

use super::FORMAT;
use eframe::wgpu;

pub struct Pool {
	size: (u32, u32),
	/// Layers a surface has; only the first is drawn.
	layers: u32,
	surfaces: Vec<(wgpu::Texture, wgpu::TextureView, wgpu::TextureView)>,
}

impl Pool {
	pub fn new(layers: u32) -> Self {
		Self {
			size: (0, 0),
			layers,
			surfaces: Vec::new(),
		}
	}

	/// Makes the pool `w` x `h` with at least `count` surfaces. Returns whether
	/// it made any, so views taken from it before are stale.
	pub fn fit(&mut self, device: &wgpu::Device, w: u32, h: u32, count: usize) -> bool {
		let mut changed = false;
		if self.size != (w, h) {
			// on the web a dropped texture lives until the page's garbage
			// collector gets to it, and a zoom makes a pool a frame. The work
			// that used these is submitted, which destroy waits for
			for (texture, ..) in self.surfaces.drain(..) {
				texture.destroy();
			}
			self.size = (w, h);
			changed = true;
		}
		while self.surfaces.len() < count {
			let texture = device.create_texture(&wgpu::TextureDescriptor {
				label: Some("surface"),
				size: wgpu::Extent3d {
					width: w.max(1),
					height: h.max(1),
					depth_or_array_layers: self.layers,
				},
				mip_level_count: 1,
				sample_count: 1,
				dimension: wgpu::TextureDimension::D2,
				format: FORMAT,
				usage: wgpu::TextureUsages::RENDER_ATTACHMENT
					| wgpu::TextureUsages::TEXTURE_BINDING
					| wgpu::TextureUsages::COPY_SRC,
				view_formats: &[],
			});
			let view = texture.create_view(&wgpu::TextureViewDescriptor {
				dimension: Some(wgpu::TextureViewDimension::D2),
				array_layer_count: Some(1),
				..Default::default()
			});
			let sampled = texture.create_view(&wgpu::TextureViewDescriptor {
				dimension: Some(wgpu::TextureViewDimension::D2Array),
				..Default::default()
			});
			self.surfaces.push((texture, view, sampled));
			changed = true;
		}
		changed
	}

	pub fn view(&self, index: usize) -> &wgpu::TextureView {
		&self.surfaces[index].1
	}

	/// The surface as an array, which is how the pass shaders read one on
	/// WebGL2.
	pub fn sampled(&self, index: usize) -> &wgpu::TextureView {
		&self.surfaces[index].2
	}

	pub fn texture(&self, index: usize) -> &wgpu::Texture {
		&self.surfaces[index].0
	}

	pub fn views(&self) -> impl Iterator<Item = &wgpu::TextureView> {
		self.surfaces.iter().map(|(_, _, sampled)| sampled)
	}
}
