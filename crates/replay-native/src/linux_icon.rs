// SPDX-License-Identifier: MPL-2.0
//! winit 0.30 ignores the window icon on Wayland. Send it on the existing
//! connection before the first frame. Older compositors use the desktop entry.

use eframe::egui::{Color32, IconData};
use rustix::fs::{MemfdFlags, memfd_create};
use std::{fs::File, io::Write, os::fd::AsFd};
use wayland_client::{
	Connection, Dispatch, Proxy, QueueHandle,
	backend::{Backend, ObjectId},
	delegate_noop,
	protocol::{
		wl_buffer::WlBuffer,
		wl_registry,
		wl_shm::{Format, WlShm},
		wl_shm_pool::WlShmPool,
	},
};
use wayland_protocols::xdg::{
	shell::client::xdg_toplevel::XdgToplevel,
	toplevel_icon::v1::client::{
		xdg_toplevel_icon_manager_v1::XdgToplevelIconManagerV1 as Manager,
		xdg_toplevel_icon_v1::XdgToplevelIconV1 as Icon,
	},
};
use winit::{
	platform::wayland::WindowExtWayland,
	raw_window_handle::{HasDisplayHandle, RawDisplayHandle},
	window::Window,
};

#[derive(Default)]
struct Globals {
	manager: Option<Manager>,
	shm: Option<WlShm>,
}

impl Dispatch<wl_registry::WlRegistry, ()> for Globals {
	fn event(
		state: &mut Self,
		registry: &wl_registry::WlRegistry,
		event: wl_registry::Event,
		_: &(),
		_: &Connection,
		q: &QueueHandle<Self>,
	) {
		if let wl_registry::Event::Global {
			name, interface, ..
		} = event
		{
			if interface == Manager::interface().name {
				state.manager = Some(registry.bind(name, 1, q, ()));
			} else if interface == WlShm::interface().name {
				state.shm = Some(registry.bind(name, 1, q, ()));
			}
		}
	}
}

delegate_noop!(Globals: ignore Manager);
delegate_noop!(Globals: ignore WlShm);
delegate_noop!(Globals: Icon);
delegate_noop!(Globals: WlShmPool);
delegate_noop!(Globals: ignore WlBuffer);

pub fn set(window: &Window, image: &IconData) {
	let (Some(ptr), Ok(display)) = (window.xdg_toplevel(), window.display_handle()) else {
		return;
	};
	let RawDisplayHandle::Wayland(display) = display.as_raw() else {
		return;
	};
	// SAFETY: winit owns both objects on this display. The borrowed window
	// outlives the temporary connection and every proxy created through it.
	let (backend, id) = unsafe {
		(
			Backend::from_foreign_display(display.display.as_ptr().cast()),
			ObjectId::from_ptr(XdgToplevel::interface(), ptr.as_ptr().cast()),
		)
	};
	let conn = Connection::from_backend(backend);
	let Ok(toplevel) = id.and_then(|id| XdgToplevel::from_id(&conn, id)) else {
		return;
	};
	let mut queue = conn.new_event_queue();
	let q = queue.handle();
	let mut globals = Globals::default();
	conn.display().get_registry(&q, ());
	if queue.roundtrip(&mut globals).is_err() {
		return;
	}
	let Globals {
		manager: Some(manager),
		shm: Some(shm),
	} = globals
	else {
		return;
	};
	let icon = manager.create_icon(&q, ());
	icon.set_name("replay-native".into());
	let buffer = buffer(&shm, &q, image).inspect_err(|err| {
		eprintln!("Could not send the window icon to Wayland. Using the icon name instead. {err}");
	});
	if let Ok(buffer) = &buffer {
		icon.add_buffer(buffer, 1);
	}
	manager.set_icon(&toplevel, Some(&icon));
	icon.destroy();
	if let Ok(buffer) = buffer {
		buffer.destroy();
	}
	manager.destroy();
}

fn buffer(shm: &WlShm, q: &QueueHandle<Globals>, image: &IconData) -> std::io::Result<WlBuffer> {
	// wl_shm requires a square image with premultiplied, native-endian ARGB.
	if image.width != image.height {
		return Err(std::io::Error::other("The window icon must be square"));
	}
	let mut bytes = image.rgba.clone();
	for pixel in bytes.as_chunks_mut::<4>().0 {
		let [r, g, b, a] =
			Color32::from_rgba_unmultiplied(pixel[0], pixel[1], pixel[2], pixel[3]).to_array();
		pixel.copy_from_slice(&u32::from_be_bytes([a, r, g, b]).to_ne_bytes());
	}
	let mut file = File::from(memfd_create(c"replay-native", MemfdFlags::CLOEXEC)?);
	file.write_all(&bytes)?;
	let pool = shm.create_pool(file.as_fd(), bytes.len() as i32, q, ());
	let side = image.width as i32;
	let buffer = pool.create_buffer(0, side, side, side * 4, Format::Argb8888, q, ());
	pool.destroy();
	Ok(buffer)
}
