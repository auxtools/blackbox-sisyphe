//! `--profile`: the phases `tools/replay-viewer/profile.py` times, run in the
//! window with vsync off. Open, a seek to the middle, 20 s at 1x, 20 s at 8x,
//! then a pass over 20 ticks spread across the round and every level, twice,
//! to see whether memory levels off. Prints what each cost.

use crate::{
	app::Player,
	camera::Camera,
	stats::{Stats, process_memory},
};
use replay_view::TickInfo;
use std::time::Duration;
use web_time::Instant;

const PLAY: Duration = Duration::from_secs(20);
const MEMORY_TICKS: usize = 20;

enum Phase {
	Open,
	Seek {
		index: usize,
		started: Instant,
		world_ms: Option<f64>,
	},
	Play {
		speed: f32,
		until: Instant,
	},
	Memory {
		pass: usize,
		step: usize,
		started: Instant,
	},
	Done,
}

pub struct Profile {
	phase: Phase,
	started: Instant,
	lines: Vec<String>,
	arrived: Option<usize>,
	ready: bool,
	memory: Vec<String>,
}

impl Default for Profile {
	fn default() -> Self {
		Self {
			phase: Phase::Open,
			started: Instant::now(),
			lines: Vec::new(),
			arrived: None,
			ready: false,
			memory: Vec::new(),
		}
	}
}

fn line(stats: &Stats, name: &str) -> String {
	stats.get(name).map_or_else(
		|| format!("{name}: none"),
		|series| {
			format!(
				"{name}: n {} p50 {:.2} p95 {:.2} ms",
				series.count,
				series.quantile(0.5),
				series.quantile(0.95)
			)
		},
	)
}

impl Profile {
	pub fn read_in(&mut self, ms: f64) {
		self.lines.push(format!("open: read in {ms:.0} ms"));
	}

	pub fn world_arrived(&mut self, index: usize) {
		self.arrived = Some(index);
	}

	pub fn picture(&mut self, ready: bool) {
		self.ready = ready;
	}

	pub fn finished(&self) -> bool {
		matches!(self.phase, Phase::Done)
	}

	/// Moves the run on: what the clock and camera do next.
	#[allow(clippy::too_many_arguments)]
	pub fn drive(
		&mut self,
		player: &mut Player,
		cam: &mut Camera,
		ticks: &[TickInfo],
		first_ckey: Option<&String>,
		done: bool,
		stats: &mut Stats,
		levels: u32,
	) {
		let now = Instant::now();
		match &mut self.phase {
			Phase::Open => {
				if !done || ticks.is_empty() {
					return;
				}
				// right after opening, while the icon thread is still busy with
				// the first view, to the middle of the round's time, as
				// profile.py drags the page's slider
				let (first, last) = (ticks[0].time_ms, ticks[ticks.len() - 1].time_ms);
				player.ms = first + (last - first) / 2.0;
				let index = ticks.partition_point(|tick| tick.time_ms <= player.ms) - 1;
				// following the first player in the file, as the page does
				if cam.follow.is_none() {
					cam.follow = first_ckey.cloned();
				}
				player.playing = false;
				self.arrived = None;
				self.ready = false;
				self.phase = Phase::Seek {
					index,
					started: now,
					world_ms: None,
				};
			}
			Phase::Seek {
				index,
				started,
				world_ms,
			} => {
				if world_ms.is_none() && self.arrived == Some(*index) {
					*world_ms = Some(started.elapsed().as_secs_f64() * 1e3);
				}
				// a picture that never gets ready is a finding, not a reason to
				// hang
				let gave_up = started.elapsed() > Duration::from_secs(60);
				if gave_up || (world_ms.is_some() && self.ready) {
					let picture = if gave_up {
						"NOT READY after 60 s".to_owned()
					} else {
						format!(
							"picture ready in {:.0} ms",
							started.elapsed().as_secs_f64() * 1e3
						)
					};
					self.lines.push(format!(
						"seek to the middle: World in {:?} ms, {picture}, following {:?} at \
						 {:.1},{:.1} level {}",
						world_ms.map(f64::round),
						cam.follow,
						cam.x,
						cam.y,
						cam.z
					));
					stats.clear();
					player.playing = true;
					player.speed = 1.0;
					self.phase = Phase::Play {
						speed: 1.0,
						until: now + PLAY,
					};
				}
			}
			Phase::Play { speed, until } => {
				if now < *until {
					return;
				}
				self.lines
					.push(format!("{speed}x for {} s:", PLAY.as_secs()));
				for name in ["frame", "draw list", "compose", "gpu", "world", "seek"] {
					self.lines.push(format!("  {}", line(stats, name)));
				}
				for (name, value) in &stats.counts {
					self.lines.push(format!("  {name}: {value:.0}"));
				}
				// how each stage grows: its p50 by what drives it
				let p50 = |name: &str| stats.get(name).map_or(0.0, |series| series.quantile(0.5));
				let count = |name: &str| stats.counts.get(name).copied().unwrap_or(0.0).max(1.0);
				self.lines.push(format!(
					"  scaling: World {:.2} us per 1000 atoms in State, draw list {:.2} us per \
					 entry, compose {:.2} us per sprite",
					p50("world") * 1e6 / count("state atoms"),
					p50("draw list") * 1e3 / count("entries"),
					p50("compose") * 1e3 / count("sprites"),
				));
				stats.clear();
				if *speed < 8.0 {
					player.speed = 8.0;
					self.phase = Phase::Play {
						speed: 8.0,
						until: now + PLAY,
					};
				} else {
					player.playing = false;
					player.speed = 1.0;
					cam.follow = None;
					self.ready = false;
					self.phase = Phase::Memory {
						pass: 0,
						step: 0,
						started: now,
					};
					Self::memory_step(player, cam, ticks, 0, levels);
				}
			}
			Phase::Memory {
				pass,
				step,
				started,
			} => {
				// each step waits for its picture, or gives up after 10 s
				if !self.ready && started.elapsed() < Duration::from_secs(10) {
					return;
				}
				*step += 1;
				*started = now;
				self.ready = false;
				if *step == MEMORY_TICKS {
					let memory = process_memory().map_or_else(
						|| "unknown".to_owned(),
						|m| format!("{:.0} MiB", m as f64 / 1048576.0),
					);
					let atlas = stats
						.counts
						.get("atlas layers")
						.copied()
						.unwrap_or_default();
					self.memory.push(format!(
						"memory after pass {}: process {memory}, atlas layers {atlas:.0}",
						*pass + 1
					));
					*pass += 1;
					*step = 0;
					if *pass == 2 {
						self.phase = Phase::Done;
						return;
					}
				}
				Self::memory_step(player, cam, ticks, *step, levels);
			}
			Phase::Done => {}
		}
	}

	fn memory_step(
		player: &mut Player,
		cam: &mut Camera,
		ticks: &[TickInfo],
		step: usize,
		levels: u32,
	) {
		player.ms = ticks[step * (ticks.len() - 1) / (MEMORY_TICKS - 1)].time_ms;
		cam.z = step as u32 % levels.max(1);
	}

	pub fn report(&self) {
		println!(
			"== replay-native --profile, {:.0} s",
			self.started.elapsed().as_secs_f64()
		);
		for line in self.lines.iter().chain(&self.memory) {
			println!("{line}");
		}
	}
}
