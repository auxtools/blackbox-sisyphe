//! The DM-facing controls. `replay_recorder.dm` wraps these.

use crate::{
	anon, arg, arg_bytes, atom_notes, byond_return, chat_images, empty_return, install,
	pack_worker,
	recording::{self, CURRENT, EVENTS, LAST, StopReason},
	releases, symbols,
};
use replay_format::{AtomKind, ClientEvent, NO_MOB, Record, chat_images::has_img, pack};
use std::{
	ffi::{c_char, c_int},
	path::PathBuf,
	sync::atomic::Ordering,
};

const DEFAULT_BUDGET_MIB: usize = 64;

unsafe extern "C" {
	fn replay_recorder_thread_id() -> u32;
}

/// `world.icon_size` as the shim writes it: "32", or "32x64". Empty when an
/// older shim did not pass it.
fn parse_icon_size(text: &str) -> Option<[u16; 2]> {
	let (width, height) = text.split_once('x').unwrap_or((text, text));
	Some([width.parse().ok()?, height.parse().ok()?])
}

fn start(
	path: String,
	codebase: String,
	budget_mib: String,
	ckey_key: String,
	map_format: String,
	icon_size: String,
	icon_pack: String,
) -> Result<(), String> {
	let budget_mib = match budget_mib.as_str() {
		"" => DEFAULT_BUDGET_MIB,
		text => text
			.parse::<usize>()
			.ok()
			.filter(|&mib| mib > 0)
			.ok_or_else(|| format!("budget {text:?} is not a positive number of MiB"))?,
	};
	if path.is_empty() {
		return Err("no path given".to_owned());
	}
	let icon_pack = match icon_pack.as_str() {
		"" => None,
		name => {
			pack::check_name(name)?;
			Some(name.to_owned())
		}
	};
	symbols::init()?;
	install::install()?;
	let atom_scan = atom_notes::Mode::from_env()?;
	#[cfg(unix)]
	if atom_scan != atom_notes::Mode::Sweep {
		install::install_atom_notes()?;
	}
	recording::start(
		PathBuf::from(path),
		codebase,
		ckey_key,
		budget_mib.saturating_mul(1024 * 1024),
		unsafe { replay_recorder_thread_id() },
		map_format.parse().ok(),
		parse_icon_size(&icon_size),
		atom_scan,
		icon_pack,
	)
}

// call_ext(dll, "replay_recorder_start")(path, codebase, budget_mib, ckey_key,
// map_format, icon_size, icon_pack) Starts recording into `path`, which must
// not exist yet. The first tick writes the whole map. `codebase` names the game
// for the file's header (may be empty). `budget_mib` (default 64) is how much
// may wait for the writer thread before the recording ends itself. A non-empty
// `ckey_key` writes an alias in place of each ckey, which the viewer shows as
// the ckey again once it is given the same key. `map_format` and `icon_size`
// are the world's, for the header; the viewer sorts by them. A non-empty
// `icon_pack` names a file beside `path` that holds the world's compiled icons
// for every round naming it. Returns "" or why it failed.
#[unsafe(no_mangle)]
pub extern "C" fn replay_recorder_start(argc: c_int, argv: *const *const c_char) -> *const c_char {
	let result = start(
		arg(argc, argv, 0),
		arg(argc, argv, 1),
		arg(argc, argv, 2),
		arg(argc, argv, 3),
		arg(argc, argv, 4),
		arg(argc, argv, 5),
		arg(argc, argv, 6),
	);
	byond_return(result.err().unwrap_or_default())
}

// call_ext(dll, "replay_recorder_stop")()
// Finishes the file and blocks until it is written. Call it from /world/Del,
// which also runs on world.Reboot(): a reboot frees every id without telling
// the hooks, so a recording that runs on past one is wrong from then on.
// Returns "" or why it failed.
#[unsafe(no_mangle)]
pub extern "C" fn replay_recorder_stop(_argc: c_int, _argv: *const *const c_char) -> *const c_char {
	byond_return(
		recording::stop(StopReason::Stopped)
			.err()
			.unwrap_or_default(),
	)
}

// call_ext(dll, "replay_recorder_mark")(text)
// Puts `text` into the next tick's records. Does nothing while not recording.
#[unsafe(no_mangle)]
pub extern "C" fn replay_recorder_mark(argc: c_int, argv: *const *const c_char) -> *const c_char {
	if CURRENT.0.borrow().is_some() {
		Record::encode_marker(arg_bytes(argc, argv, 0), &mut EVENTS.0.borrow_mut().queued);
	}
	empty_return()
}

// call_ext(dll, "replay_recorder_chat")(recipients, type, text, html, global)
// Puts one chat message into the next tick's records. `recipients` is the
// ckeys it reached joined by "," (a ckey cannot hold one), `global` is "1"
// when the message belongs in the feed everyone reads. Every <img> in `html`
// that shows an obj, a mob, an icon file or a registered asset has its picture
// written now, as it is at this moment. Does nothing while not recording.
#[unsafe(no_mangle)]
pub extern "C" fn replay_recorder_chat(argc: c_int, argv: *const *const c_char) -> *const c_char {
	let mut current = CURRENT.0.borrow_mut();
	if let Some(recording) = current.as_mut() {
		let recipients = arg_bytes(argc, argv, 0);
		let message_type = arg_bytes(argc, argv, 1);
		let text = arg_bytes(argc, argv, 2);
		let html = arg_bytes(argc, argv, 3);
		let global = arg_bytes(argc, argv, 4) == b"1";
		if !has_img(html) {
			let mut events = EVENTS.0.borrow_mut();
			anon::with_csv_aliases(recipients, &mut events.queued, |aliases, out| {
				Record::encode_chat(
					global,
					aliases.iter().copied(),
					message_type,
					text,
					html,
					&[],
					out,
				);
			});
			return empty_return();
		}
		// everything BYOND freed since the last tick comes first, or a picture
		// could name an id that now means something else
		let mut chat_bytes = Vec::new();
		releases::write(
			&mut EVENTS.0.borrow_mut().releases,
			&mut recording.written,
			&mut recording.freed,
			&mut chat_bytes,
		);
		let images = unsafe { chat_images::resolve(html, &mut recording.written, &mut chat_bytes) };
		// not borrowed across resolve: a release hook BYOND runs inside it
		// queues into EVENTS
		let mut events = EVENTS.0.borrow_mut();
		anon::with_csv_aliases(recipients, &mut chat_bytes, |aliases, out| {
			Record::encode_chat(
				global,
				aliases.iter().copied(),
				message_type,
				text,
				html,
				&images,
				out,
			);
		});
		events.queued.append(&mut chat_bytes);
	}
	empty_return()
}

// call_ext(dll, "replay_recorder_asset")(url, resource_ref)
// Says which resource a browser asset's URL is, so a chat <img> with that URL
// as its src gets a picture. `resource_ref` is "\ref[resource]"; anything that
// is not a resource ref (a file() on disk, which tgui's scripts are) is
// ignored. Kept whether or not anything records. Returns "".
#[unsafe(no_mangle)]
pub extern "C" fn replay_recorder_asset(argc: c_int, argv: *const *const c_char) -> *const c_char {
	if let Some(resource) = resource_id_bytes(arg_bytes(argc, argv, 1)) {
		chat_images::ASSETS
			.0
			.borrow_mut()
			.insert(arg_bytes(argc, argv, 0).to_vec(), resource);
	}
	empty_return()
}

/// `"\ref[icon]"` is `[0xc000427]`: tag 0x0C, the resource id under it.
fn resource_id_bytes(text: &[u8]) -> Option<u32> {
	let hex = text.strip_prefix(b"[0x")?.strip_suffix(b"]")?;
	let value = u32::from_str_radix(str::from_utf8(hex).ok()?, 16).ok()?;
	(value >> 24 == 0x0C).then_some(value & 0x00FF_FFFF)
}

fn client(event: &[u8], ckey: &[u8], mob_ref: &[u8]) -> Result<(), String> {
	let event = match event {
		b"login" => ClientEvent::Login,
		b"logout" => ClientEvent::Logout,
		b"mob" => ClientEvent::Mob,
		other => {
			return Err(format!(
				"unknown client event {:?}",
				String::from_utf8_lossy(other)
			));
		}
	};
	let mob_slot = match mob_ref {
		b"" => NO_MOB,
		text => mob_slot_bytes(text)
			.ok_or_else(|| format!("{:?} is not a mob ref", String::from_utf8_lossy(text)))?,
	};
	let mut events = EVENTS.0.borrow_mut();
	anon::with_alias(ckey, &mut events.queued, |resolved, out| {
		Record::encode_client(event, resolved, mob_slot, out);
	});
	Ok(())
}

/// `"\ref[mob]"` is `[0x3000012]`: the Value tag in the top byte, the mob
/// table slot under it.
fn mob_slot_bytes(text: &[u8]) -> Option<u32> {
	let hex = text.strip_prefix(b"[0x")?.strip_suffix(b"]")?;
	let value = u32::from_str_radix(str::from_utf8(hex).ok()?, 16).ok()?;
	(value >> 24 == AtomKind::Mob as u32).then_some(value & 0x00FF_FFFF)
}

fn mob_name(mob_ref: &[u8], name: &[u8]) -> Result<(), String> {
	let slot = mob_slot_bytes(mob_ref)
		.ok_or_else(|| format!("{:?} is not a mob ref", String::from_utf8_lossy(mob_ref)))?;
	let mut events = EVENTS.0.borrow_mut();
	let frees_before = events.freed_atoms.len();
	events.mob_names.push((slot, name.to_vec(), frees_before));
	Ok(())
}

// call_ext(dll, "replay_recorder_mob_name")(mob_ref, name)
// Gives the mob (a "\ref[mob]") a name for a viewer to show instead of the
// name it looks like in the game. An empty `name` takes it back. Does nothing
// while not recording. Returns "" or why it failed.
#[unsafe(no_mangle)]
pub extern "C" fn replay_recorder_mob_name(
	argc: c_int,
	argv: *const *const c_char,
) -> *const c_char {
	if CURRENT.0.borrow().is_none() {
		return empty_return();
	}
	let result = mob_name(arg_bytes(argc, argv, 0), arg_bytes(argc, argv, 1));
	byond_return(result.err().unwrap_or_default())
}

// call_ext(dll, "replay_recorder_client")(event, ckey, mob_ref)
// Puts a client event into the next tick's records: `event` is "login",
// "logout" or "mob" (the client now controls `mob_ref`, a "\ref[mob]"). Does
// nothing while not recording. Returns "" or why it failed.
#[unsafe(no_mangle)]
pub extern "C" fn replay_recorder_client(argc: c_int, argv: *const *const c_char) -> *const c_char {
	if CURRENT.0.borrow().is_none() {
		return empty_return();
	}
	let result = client(
		arg_bytes(argc, argv, 0),
		arg_bytes(argc, argv, 1),
		arg_bytes(argc, argv, 2),
	);
	byond_return(result.err().unwrap_or_default())
}

// call_ext(dll, "replay_recorder_status")()
// JSON: state ("idle", "recording", "stopped"), path, ticks, last_tick_ns,
// max_tick_ns, queued_bytes, off_thread_releases, off_thread_ticks,
// bad_flicks, bad_animate_targets, atom_hook_ticks, atom_sweep_ticks,
// atoms_skipped, stop_reason, error, icons_stored, icons_inline, pack_error.
// atom_hook_ticks counts the ticks that read only the obj and mob slots the
// atom notes named, atom_sweep_ticks the ones that read every slot, and
// atoms_skipped the Atom records left out because only BYOND's change counter
// moved. icons_stored counts the
// compiled icons the round holds as a pointer into the icon pack and
// icons_inline the ones it holds itself (both stay 0 with no pack named);
// pack_error is the first thing that went wrong with the pack, which leaves the
// icons inline.
#[unsafe(no_mangle)]
pub extern "C" fn replay_recorder_status(
	_argc: c_int,
	_argv: *const *const c_char,
) -> *const c_char {
	let atom_hook_ticks = atom_notes::HOOK_TICKS.load(Ordering::Relaxed);
	let atom_sweep_ticks = atom_notes::SWEEP_TICKS.load(Ordering::Relaxed);
	let atoms_skipped = recording::ATOMS_SKIPPED.load(Ordering::Relaxed);
	let off_thread = recording::OFF_THREAD_COUNT.load(Ordering::Relaxed);
	let off_thread_ticks = recording::OFF_THREAD_TICKS.load(Ordering::Relaxed);
	let bad_flicks = recording::BAD_FLICKS.load(Ordering::Relaxed);
	let bad_animate_targets = recording::BAD_ANIMATE_TARGETS.load(Ordering::Relaxed);
	let icons_stored = pack_worker::STORED.load(Ordering::Relaxed);
	let icons_inline = pack_worker::INLINE.load(Ordering::Relaxed);
	let pack_error = pack_worker::error();
	let status = match (&*CURRENT.0.borrow(), &*LAST.0.borrow()) {
		(Some(recording), _) => serde_json::json!({
			"state": "recording",
			"path": recording.path.display().to_string(),
			"ticks": recording.seq,
			"last_tick_ns": recording.last_cost_ns,
			"max_tick_ns": recording.max_cost_ns,
			"queued_bytes": recording.writer.queued_bytes(),
			"off_thread_releases": off_thread,
			"off_thread_ticks": off_thread_ticks,
			"bad_flicks": bad_flicks,
			"bad_animate_targets": bad_animate_targets,
			"atom_hook_ticks": atom_hook_ticks,
			"atom_sweep_ticks": atom_sweep_ticks,
			"atoms_skipped": atoms_skipped,
			"icons_stored": icons_stored,
			"icons_inline": icons_inline,
			"pack_error": pack_error,
		}),
		(None, Some(last)) => serde_json::json!({
			"state": "stopped",
			"path": last.path.display().to_string(),
			"ticks": last.ticks,
			"off_thread_releases": off_thread,
			"off_thread_ticks": off_thread_ticks,
			"bad_flicks": bad_flicks,
			"bad_animate_targets": bad_animate_targets,
			"atom_hook_ticks": atom_hook_ticks,
			"atom_sweep_ticks": atom_sweep_ticks,
			"atoms_skipped": atoms_skipped,
			"stop_reason": last.reason,
			"error": last.error,
			"icons_stored": icons_stored,
			"icons_inline": icons_inline,
			"pack_error": pack_error,
		}),
		(None, None) => serde_json::json!({ "state": "idle" }),
	};
	byond_return(status.to_string())
}
