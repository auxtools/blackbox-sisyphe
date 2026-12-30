//! Where the time goes, the browser's `stats.mjs`: each stage's last few
//! hundred timings, for the stats panel and `--profile`.

use std::collections::{BTreeMap, VecDeque};

const KEPT: usize = 600;

#[derive(Default)]
pub struct Series {
	samples: VecDeque<f64>,
	pub count: u64,
}

impl Series {
	pub fn add(&mut self, value: f64) {
		if self.samples.len() == KEPT {
			self.samples.pop_front();
		}
		self.samples.push_back(value);
		self.count += 1;
	}

	pub fn last(&self) -> f64 {
		self.samples.back().copied().unwrap_or(0.0)
	}

	/// The `q` quantile (0..1) of what is kept.
	pub fn quantile(&self, q: f64) -> f64 {
		if self.samples.is_empty() {
			return 0.0;
		}
		let mut sorted: Vec<f64> = self.samples.iter().copied().collect();
		sorted.sort_by(f64::total_cmp);
		sorted[((sorted.len() - 1) as f64 * q).round() as usize]
	}

	pub fn clear(&mut self) {
		self.samples.clear();
		self.count = 0;
	}
}

/// Timings by name, and the last frame's counts.
#[derive(Default)]
pub struct Stats {
	pub series: BTreeMap<&'static str, Series>,
	pub counts: BTreeMap<&'static str, f64>,
}

impl Stats {
	pub fn time(&mut self, name: &'static str, ms: f64) {
		self.series.entry(name).or_default().add(ms);
	}

	pub fn count(&mut self, name: &'static str, value: f64) {
		self.counts.insert(name, value);
	}

	pub fn get(&self, name: &str) -> Option<&Series> {
		self.series.get(name)
	}

	pub fn clear(&mut self) {
		for series in self.series.values_mut() {
			series.clear();
		}
	}
}

/// The process's memory in use, bytes: its private working set on Windows,
/// and this page's own WebAssembly memory in a browser (each worker has its
/// own besides).
pub fn process_memory() -> Option<u64> {
	cfg_select! {
		windows => windows_memory(),
		target_arch = "wasm32" => Some(core::arch::wasm32::memory_size::<0>() as u64 * 65536),
		_ => None,
	}
}

#[cfg(windows)]
fn windows_memory() -> Option<u64> {
	// PROCESS_MEMORY_COUNTERS_EX, from psapi.h; K32GetProcessMemoryInfo is in
	// kernel32 since Windows 7, so nothing more needs linking
	#[repr(C)]
	struct Counters {
		cb: u32,
		page_fault_count: u32,
		peak_working_set_size: usize,
		working_set_size: usize,
		quota_peak_paged_pool_usage: usize,
		quota_paged_pool_usage: usize,
		quota_peak_non_paged_pool_usage: usize,
		quota_non_paged_pool_usage: usize,
		pagefile_usage: usize,
		peak_pagefile_usage: usize,
		private_usage: usize,
	}
	unsafe extern "system" {
		fn GetCurrentProcess() -> isize;
		fn K32GetProcessMemoryInfo(process: isize, counters: *mut Counters, cb: u32) -> i32;
	}
	let mut counters = Counters {
		cb: size_of::<Counters>() as u32,
		page_fault_count: 0,
		peak_working_set_size: 0,
		working_set_size: 0,
		quota_peak_paged_pool_usage: 0,
		quota_paged_pool_usage: 0,
		quota_peak_non_paged_pool_usage: 0,
		quota_non_paged_pool_usage: 0,
		pagefile_usage: 0,
		peak_pagefile_usage: 0,
		private_usage: 0,
	};
	// SAFETY: the struct is the size it says, and the handle is the pseudo
	// handle for this process, which needs no closing
	let ok =
		unsafe { K32GetProcessMemoryInfo(GetCurrentProcess(), &raw mut counters, counters.cb) };
	(ok != 0).then_some(counters.private_usage as u64)
}
