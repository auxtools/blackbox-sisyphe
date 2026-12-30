//! ISO BMFF (`.mp4`) header muxing for H.264 (`avc1`) video chunks emitted by
//! WebCodecs `VideoEncoder`, backed by `shiguredo_mp4`.
//!
//! Builds a contiguous `+faststart` prefix (`ftyp`, `moov`, `free`, and the
//! `mdat` box header) from sample metadata alone so the browser can assemble
//! `new Blob([header, ...chunks])` without copying encoded video payloads into
//! WASM linear memory.

use shiguredo_mp4::{
	Decode, TrackKind, Uint,
	bitstream::h264,
	boxes::{Avc1Box, AvccBox, SampleEntry, VisualSampleEntryFields},
	mux::{Mp4FileMuxer, Mp4FileMuxerOptions, Sample as MuxSample, estimate_maximum_moov_box_size},
};
use std::num::NonZeroU32;

const TIMESCALE: NonZeroU32 = NonZeroU32::new(90_000).unwrap();

#[derive(Clone, Copy, Debug)]
pub struct SampleMeta {
	pub byte_len: u32,
	pub timestamp_us: i64,
	pub duration_us: u64,
	pub is_key: bool,
}

#[derive(Clone, Debug)]
pub struct TrackConfig {
	pub width: u16,
	pub height: u16,
	pub fps: u32,
	/// Raw `AVCDecoderConfigurationRecord` bytes from WebCodecs
	/// `decoderConfig.description` (without the 8-byte `avcC` box header).
	pub avcc: Vec<u8>,
}

/// Builds `ftyp` + `moov` (`+faststart`) + `free` + the `mdat` box header
/// directly preceding the concatenated sample payloads.
pub fn mux_header(config: &TrackConfig, metas: &[SampleMeta]) -> Result<Vec<u8>, String> {
	if metas.is_empty() {
		return Err("no video frames were encoded".to_owned());
	}
	if config.width == 0 || config.height == 0 {
		return Err("video dimensions have to be above 0".to_owned());
	}

	let sample_entry = SampleEntry::Avc1(decode_avc1_box(config)?);
	let timings = compute_timings(config.fps, metas);

	let initial_reserve = estimate_maximum_moov_box_size(&[metas.len()])
		.saturating_add(config.avcc.len())
		.saturating_add(256);

	match try_build_header(&sample_entry, metas, &timings, initial_reserve)? {
		Ok(header) => Ok(header),
		Err(needed_moov) => {
			match try_build_header(
				&sample_entry,
				metas,
				&timings,
				needed_moov.saturating_add(64),
			)? {
				Ok(header) => Ok(header),
				Err(_) => {
					Err("failed to reserve enough header space for faststart moov".to_owned())
				}
			}
		}
	}
}

fn decode_avc1_box(config: &TrackConfig) -> Result<Avc1Box, String> {
	if config.avcc.len() < 7 {
		return Err("the H.264 encoder did not provide a valid avcC header".to_owned());
	}
	// WebCodecs `decoderConfig.description` omits the outer 8-byte `avcC` box
	// header that `AvccBox::decode` expects.
	let box_len = u32::try_from(8usize.saturating_add(config.avcc.len()))
		.map_err(|_| "avcC header is too large".to_owned())?;
	let mut framed = Vec::with_capacity(8 + config.avcc.len());
	framed.extend_from_slice(&box_len.to_be_bytes());
	framed.extend_from_slice(b"avcC");
	framed.extend_from_slice(&config.avcc);

	let (mut avcc_box, _) = AvccBox::decode(&framed)
		.map_err(|e| format!("the H.264 encoder provided an invalid avcC header: {e}"))?;

	// Some WebCodecs implementations (and our Annex-B JS fallback) omit the
	// trailing 4-byte High-profile chroma/bit-depth trailer. `AvccBox::decode`
	// accepts that by leaving those fields `None`, whereas `AvccBox::encode`
	// requires them to be `Some` for any profile outside 66 / 77 / 88.
	if !matches!(avcc_box.avc_profile_indication, 66 | 77 | 88)
		&& (avcc_box.chroma_format.is_none()
			|| avcc_box.bit_depth_luma_minus8.is_none()
			|| avcc_box.bit_depth_chroma_minus8.is_none())
	{
		let (chroma, luma_depth, chroma_depth) = avcc_box
			.sps_list
			.first()
			.and_then(|sps| h264::parse_sps(sps).ok())
			.map_or((1, 0, 0), |sps| {
				(
					sps.chroma_format_idc,
					sps.bit_depth_luma_minus8,
					sps.bit_depth_chroma_minus8,
				)
			});
		avcc_box.chroma_format.get_or_insert(Uint::new(chroma));
		avcc_box
			.bit_depth_luma_minus8
			.get_or_insert(Uint::new(luma_depth));
		avcc_box
			.bit_depth_chroma_minus8
			.get_or_insert(Uint::new(chroma_depth));
	}

	Ok(Avc1Box {
		visual: VisualSampleEntryFields {
			data_reference_index: VisualSampleEntryFields::DEFAULT_DATA_REFERENCE_INDEX,
			width: config.width,
			height: config.height,
			horizresolution: VisualSampleEntryFields::DEFAULT_HORIZRESOLUTION,
			vertresolution: VisualSampleEntryFields::DEFAULT_VERTRESOLUTION,
			frame_count: VisualSampleEntryFields::DEFAULT_FRAME_COUNT,
			compressorname: VisualSampleEntryFields::NULL_COMPRESSORNAME,
			depth: VisualSampleEntryFields::DEFAULT_DEPTH,
		},
		avcc_box,
		unknown_boxes: Vec::new(),
	})
}

fn compute_timings(fps: u32, metas: &[SampleMeta]) -> Vec<(u32, Option<i64>)> {
	let scale = TIMESCALE.get();
	let default_delta = (u64::from(scale) / u64::from(fps.max(1))).max(1) as u32;
	let first_pts_us = metas[0].timestamp_us;
	let mut cur_dts: i64 = 0;
	let mut raw = Vec::with_capacity(metas.len());
	let mut any_ctts = false;

	for meta in metas {
		let dts = cur_dts;
		let rel_us = meta.timestamp_us - first_pts_us;
		let pts = ((i128::from(rel_us) * i128::from(scale) + 500_000) / 1_000_000) as i64;
		let delta = if meta.duration_us > 0 {
			((u128::from(meta.duration_us) * u128::from(scale) + 500_000) / 1_000_000).max(1) as u32
		} else {
			default_delta
		};
		if pts != dts {
			any_ctts = true;
		}
		raw.push((delta, pts - dts));
		cur_dts += i64::from(delta);
	}

	raw.into_iter()
		.map(|(delta, offset)| (delta, any_ctts.then_some(offset)))
		.collect()
}

fn try_build_header(
	sample_entry: &SampleEntry,
	metas: &[SampleMeta],
	timings: &[(u32, Option<i64>)],
	reserved_moov_box_size: usize,
) -> Result<Result<Vec<u8>, usize>, String> {
	let mut muxer = Mp4FileMuxer::with_options(Mp4FileMuxerOptions {
		reserved_moov_box_size,
		..Mp4FileMuxerOptions::default()
	})
	.map_err(|e| e.to_string())?;

	let mut offset = muxer.initial_boxes_bytes().len() as u64;
	for (idx, (meta, &(duration, composition_time_offset))) in metas.iter().zip(timings).enumerate()
	{
		let data_size = usize::try_from(meta.byte_len)
			.map_err(|_| "video sample exceeds addressable size".to_owned())?;
		muxer
			.append_sample(&MuxSample {
				track_kind: TrackKind::Video,
				sample_entry: (idx == 0).then(|| sample_entry.clone()),
				keyframe: meta.is_key,
				timescale: TIMESCALE,
				duration,
				composition_time_offset,
				data_offset: offset,
				data_size,
			})
			.map_err(|e| e.to_string())?;
		offset = offset
			.checked_add(u64::from(meta.byte_len))
			.ok_or_else(|| "MP4 file size overflow".to_owned())?;
	}

	muxer.finalize().map_err(|e| e.to_string())?;
	let finalized = muxer.finalized_boxes().expect("muxer just finalized");
	if !finalized.is_faststart_enabled() {
		return Ok(Err(finalized.moov_box_size()));
	}

	let mut header = muxer.initial_boxes_bytes().to_vec();
	for (write_offset, bytes) in finalized.offset_and_bytes_pairs() {
		let start =
			usize::try_from(write_offset).map_err(|_| "MP4 header offset overflow".to_owned())?;
		let end = start
			.checked_add(bytes.len())
			.ok_or_else(|| "MP4 header size overflow".to_owned())?;
		if end > header.len() {
			return Err("faststart MP4 header exceeded reserved prefix".to_owned());
		}
		header[start..end].copy_from_slice(bytes);
	}
	Ok(Ok(header))
}

#[cfg(test)]
mod tests {
	use super::{SampleMeta, TrackConfig, mux_header};
	use shiguredo_mp4::{
		BoxHeader, BoxType, Encode,
		bitstream::h264::{
			H264NalUnitType, LengthSize, annexb_to_length_prefixed, collect_nal_units,
			parse_annexb_nal_units,
		},
		demux::{Input, Mp4FileDemuxer},
	};

	struct TestSample {
		data: Vec<u8>,
		timestamp_us: i64,
		duration_us: u64,
		is_key: bool,
	}

	fn mux_full(config: &TrackConfig, samples: &[TestSample]) -> Result<Vec<u8>, String> {
		let metas: Vec<SampleMeta> = samples
			.iter()
			.map(|s| SampleMeta {
				byte_len: s.data.len() as u32,
				timestamp_us: s.timestamp_us,
				duration_us: s.duration_us,
				is_key: s.is_key,
			})
			.collect();
		let payload_len: usize = samples.iter().map(|s| s.data.len()).sum();
		let mut out = mux_header(config, &metas)?;
		out.reserve(payload_len);
		for s in samples {
			out.extend_from_slice(&s.data);
		}
		Ok(out)
	}

	fn read_top_boxes(mut buf: &[u8]) -> Vec<(BoxType, usize, usize)> {
		let mut out = Vec::new();
		while !buf.is_empty() {
			let (header, payload) = BoxHeader::decode_header_and_payload(buf).expect("valid box");
			let total = header.external_size() + payload.len();
			out.push((header.box_type, header.external_size(), total));
			buf = &buf[total..];
		}
		out
	}

	#[test]
	fn mux_places_moov_before_mdat_and_demuxes_exact_samples() {
		let avcc = vec![
			1, 0x42, 0x00, 0x1F, 0xFF, 0xE1, 0, 4, 0x67, 0x42, 0x00, 0x1F, 1, 0, 2, 0x68, 0xCE,
		];
		let s0 = vec![0, 0, 0, 5, 0x65, 1, 2, 3, 4];
		let s1 = vec![0, 0, 0, 3, 0x41, 9, 8];
		let bytes = mux_full(
			&TrackConfig {
				width: 320,
				height: 240,
				fps: 30,
				avcc,
			},
			&[
				TestSample {
					data: s0.clone(),
					timestamp_us: 0,
					duration_us: 33_333,
					is_key: true,
				},
				TestSample {
					data: s1.clone(),
					timestamp_us: 33_333,
					duration_us: 33_334,
					is_key: false,
				},
			],
		)
		.expect("muxes");

		let top = read_top_boxes(&bytes);
		let moov_idx = top
			.iter()
			.position(|(ty, _, _)| *ty == BoxType::Normal(*b"moov"))
			.expect("moov present");
		let mdat_idx = top
			.iter()
			.position(|(ty, _, _)| *ty == BoxType::Normal(*b"mdat"))
			.expect("mdat present");
		assert_eq!(top[0].0, BoxType::Normal(*b"ftyp"));
		assert!(
			moov_idx < mdat_idx,
			"moov has to precede mdat for faststart"
		);

		let mdat_header_offset: usize = top[..mdat_idx].iter().map(|(_, _, len)| *len).sum();
		let mdat_payload_offset = mdat_header_offset + top[mdat_idx].1;
		assert_eq!(
			&bytes[mdat_payload_offset..mdat_payload_offset + s0.len()],
			&s0[..]
		);
		assert_eq!(&bytes[mdat_payload_offset + s0.len()..], &s1[..]);

		let mut demuxer = Mp4FileDemuxer::new();
		demuxer.handle_input(Input {
			position: 0,
			data: &bytes,
		});
		let tracks = demuxer.tracks().expect("demuxes tracks");
		assert_eq!(tracks.len(), 1);
		let first = demuxer.next_sample().expect("sample 0").expect("present");
		assert_eq!(first.data_offset as usize, mdat_payload_offset);
		assert_eq!(first.data_size, s0.len());
		assert!(first.keyframe);
		let second = demuxer.next_sample().expect("sample 1").expect("present");
		assert_eq!(second.data_offset as usize, mdat_payload_offset + s0.len());
		assert_eq!(second.data_size, s1.len());
		assert!(!second.keyframe);
	}

	#[test]
	fn high_profile_avcc_without_trailing_chroma_fields_muxes_cleanly() {
		// Profile 100 (High, 0x64) `avcC` omitting the 4 trailing
		// chroma/bit-depth bytes, matching what our JS Annex-B fallback and
		// some WebCodecs builds emit.
		let avcc = vec![
			1, 0x64, 0x00, 0x28, 0xFF, 0xE1, 0, 4, 0x67, 0x64, 0x00, 0x28, 1, 0, 2, 0x68, 0xEE,
		];
		let header = mux_header(
			&TrackConfig {
				width: 640,
				height: 480,
				fps: 30,
				avcc,
			},
			&[SampleMeta {
				byte_len: 9,
				timestamp_us: 0,
				duration_us: 33_333,
				is_key: true,
			}],
		)
		.expect("high-profile short avcC muxes");
		assert!(header.windows(4).any(|w| w == b"avcC"));
	}

	#[test]
	fn muxed_real_h264_decodes_cleanly_in_ffprobe() {
		use std::process::{Command, Stdio};

		let Ok(encoded) = Command::new("ffmpeg")
			.args([
				"-hide_banner",
				"-loglevel",
				"error",
				"-f",
				"lavfi",
				"-i",
				"testsrc=size=64x48:rate=30:duration=0.2",
				"-c:v",
				"libx264",
				"-pix_fmt",
				"yuv420p",
				"-bf",
				"0",
				"-g",
				"3",
				"-f",
				"h264",
				"-",
			])
			.stdout(Stdio::piped())
			.stderr(Stdio::null())
			.output()
		else {
			return;
		};
		if !encoded.status.success() || encoded.stdout.is_empty() {
			return;
		}

		let nals = parse_annexb_nal_units(&encoded.stdout).expect("valid annex-b stream");
		let sps = collect_nal_units(nals.iter().copied(), H264NalUnitType::Sps)
			.first()
			.expect("sps present")
			.to_vec();
		let pps = collect_nal_units(nals.iter().copied(), H264NalUnitType::Pps)
			.first()
			.expect("pps present")
			.to_vec();
		let avc1 = shiguredo_mp4::bitstream::h264::build_avc1_box(
			&[sps],
			&[pps],
			&shiguredo_mp4::bitstream::h264::H264SampleEntryConfig {
				length_size: LengthSize::FourBytes,
			},
		)
		.expect("builds avc1");
		let avcc_framed = avc1.avcc_box.encode_to_vec().expect("encodes avcC");
		let raw_avcc = avcc_framed[8..].to_vec();

		let mut samples = Vec::new();
		let mut cur_annexb = Vec::new();
		let mut is_key = false;
		for nal in nals {
			cur_annexb.extend_from_slice(&[0, 0, 0, 1]);
			cur_annexb.extend_from_slice(nal.data);
			if nal.nal_unit_type == H264NalUnitType::IdrSlice {
				is_key = true;
			}
			if matches!(
				nal.nal_unit_type,
				H264NalUnitType::NonIdrSlice | H264NalUnitType::IdrSlice
			) {
				let idx = samples.len() as i64;
				let data = annexb_to_length_prefixed(&cur_annexb, LengthSize::FourBytes)
					.expect("converts annex-b access unit");
				cur_annexb.clear();
				samples.push(TestSample {
					data,
					timestamp_us: idx * 33_333,
					duration_us: 33_333,
					is_key,
				});
				is_key = false;
			}
		}
		assert_eq!(samples.len(), 6);

		let mp4_bytes = mux_full(
			&TrackConfig {
				width: 64,
				height: 48,
				fps: 30,
				avcc: raw_avcc,
			},
			&samples,
		)
		.expect("muxes real h264 stream");

		let tmp = std::env::temp_dir().join("replay_native_mp4_mux_test.mp4");
		std::fs::write(&tmp, &mp4_bytes).expect("write temp mp4");
		let probe = Command::new("ffprobe")
			.args([
				"-v",
				"error",
				"-count_frames",
				"-select_streams",
				"v:0",
				"-show_entries",
				"stream=codec_name,width,height,nb_read_frames",
				"-of",
				"csv=p=0",
			])
			.arg(&tmp)
			.output();
		let _ = std::fs::remove_file(&tmp);
		if let Ok(probe) = probe
			&& probe.status.success()
		{
			let out = String::from_utf8_lossy(&probe.stdout);
			assert_eq!(out.trim(), "h264,64,48,6");
		}
	}
}
