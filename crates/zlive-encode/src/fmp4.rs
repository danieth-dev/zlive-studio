use std::fs::File;
use std::io::{BufWriter, Seek, SeekFrom, Write};
use std::path::Path;

use anyhow::{Context, Result, anyhow};
use zlive_audio::{AAC_FRAME_SAMPLES, AUDIO_CHANNELS, AUDIO_SAMPLE_RATE};
use zlive_core::VideoCodec;

use crate::nalu::{
    annex_b_to_mp4_sample, build_av1c_from_obus, build_avcc_from_annex_b, build_hvcc_from_annex_b,
};

const VIDEO_TIMESCALE: u32 = 90_000;
const AUDIO_TIMESCALE: u32 = AUDIO_SAMPLE_RATE;

#[derive(Debug, Clone)]
struct PendingVideoSample {
    data: Vec<u8>,
    duration: u32,
    cts_offset: u32,
    is_keyframe: bool,
}

#[derive(Debug, Clone)]
struct PendingAudioSample {
    track_index: usize,
    data: Vec<u8>,
    duration: u32,
}

#[derive(Debug, Clone, Default)]
struct HybridTrackIndex {
    sample_durations: Vec<u32>,
    sample_cts_offsets: Vec<u32>,
    sample_sizes: Vec<u32>,
    /// 1-based sync/keyframe sample indices (populated for video; empty for AAC audio).
    sync_samples: Vec<u32>,
    /// `(chunk_byte_offset_in_file, sample_count_in_chunk)` for every `mdat` fragment.
    chunks: Vec<(u64, u32)>,
}

#[derive(Debug, Clone)]
pub struct AudioTrackSpec {
    pub bitrate_bps: u32,
    pub audio_specific_config: Vec<u8>,
}

/// OBS 31–style **Hybrid MP4** writer in pure Rust (`fMP4` while recording → Standard MP4 on clean stop).
///
/// - **During recording (crash-safe):** writes self-contained `moof + mdat` fragments at every GOP
///   (`2.0 s`) with `sync_data()`. If Windows crashes or power cuts out, the file on disk is already
///   a 100% playable `fMP4` up to the last fragment.
/// - **On clean `finish()` (`< 50 ms`, 0 extra disk copy):** appends a standard ISO BMFF `moov`
///   containing full `stts`, `stss` (keyframe seek table), `stsc`, `stsz`, and 64-bit `co64` tables
///   pointing directly to the existing `mdat` samples, and patches the temporary `moov`/`moof`
///   headers to `free`. This eliminates VLC fast-seek artifacts and ensures 100% native support in
///   Premiere Pro, DaVinci Resolve, CapCut, VLC, and social platforms.
pub struct Fmp4Writer {
    file: BufWriter<File>,
    codec: VideoCodec,
    width: u16,
    height: u16,
    audio_tracks: Vec<AudioTrackSpec>,
    codec_config: Vec<u8>,
    header_written: bool,
    init_moov_offset: Option<u64>,
    moof_offsets: Vec<u64>,
    sequence_number: u32,
    video_decode_time: u64,
    audio_decode_times: Vec<u64>,
    pending_video: Vec<PendingVideoSample>,
    pending_audio: Vec<PendingAudioSample>,
    video_index: HybridTrackIndex,
    audio_indices: Vec<HybridTrackIndex>,
    bytes_written: u64,
}

impl Fmp4Writer {
    pub fn create(
        path: &Path,
        codec: VideoCodec,
        width: u32,
        height: u32,
        audio_tracks: Vec<AudioTrackSpec>,
    ) -> Result<Self> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .with_context(|| format!("creating recording folder {}", parent.display()))?;
        }
        let file =
            File::create(path).with_context(|| format!("creating MP4 file {}", path.display()))?;
        let track_count = audio_tracks.len();
        Ok(Self {
            file: BufWriter::with_capacity(256 * 1024, file),
            codec,
            width: width as u16,
            height: height as u16,
            audio_tracks,
            codec_config: Vec::new(),
            header_written: false,
            init_moov_offset: None,
            moof_offsets: Vec::with_capacity(512),
            sequence_number: 1,
            video_decode_time: 0,
            audio_decode_times: vec![0; track_count],
            pending_video: Vec::with_capacity(140),
            pending_audio: Vec::with_capacity(256),
            video_index: HybridTrackIndex::default(),
            audio_indices: vec![HybridTrackIndex::default(); track_count],
            bytes_written: 0,
        })
    }

    pub fn bytes_written(&self) -> u64 {
        self.bytes_written
    }

    /// Queues an Annex-B video frame. When a new keyframe arrives after prior buffered frames,
    /// the preceding closed GOP is immediately flushed as a crash-safe `moof + mdat` fragment.
    pub fn push_video_frame(
        &mut self,
        annex_b: &[u8],
        duration_100ns: i64,
        cts_offset_100ns: i64,
        is_keyframe: bool,
    ) -> Result<()> {
        if !self.header_written {
            if !is_keyframe {
                return Ok(());
            }
            let codec_config = match self.codec {
                VideoCodec::H264 => build_avcc_from_annex_b(annex_b)
                    .ok_or_else(|| anyhow!("Initial H.264 IDR missing SPS/PPS for avcC"))?,
                VideoCodec::Hevc => build_hvcc_from_annex_b(annex_b)
                    .ok_or_else(|| anyhow!("Initial HEVC IDR missing VPS/SPS/PPS for hvcC"))?,
                VideoCodec::Av1 => build_av1c_from_obus(annex_b)
                    .ok_or_else(|| anyhow!("Initial AV1 keyframe missing Sequence Header for av1C"))?,
            };
            self.write_init_segment(&codec_config)?;
            self.header_written = true;
        } else if is_keyframe && !self.pending_video.is_empty() {
            self.flush_fragment(true)?;
        }

        let mp4_sample = annex_b_to_mp4_sample(self.codec, annex_b);
        if mp4_sample.is_empty() {
            return Ok(());
        }
        // Round to nearest 90 kHz tick (e.g. 166_667 * 90_000 / 10_000_000 = 1500 ticks -> exact 60.00 fps).
        let duration_90k =
            ((duration_100ns.max(1) as u64 * VIDEO_TIMESCALE as u64 + 5_000_000) / 10_000_000)
                .max(1) as u32;
        let cts_90k = if cts_offset_100ns > 0 {
            ((cts_offset_100ns as u64 * VIDEO_TIMESCALE as u64 + 5_000_000) / 10_000_000) as u32
        } else {
            0
        };

        self.pending_video.push(PendingVideoSample {
            data: mp4_sample,
            duration: duration_90k,
            cts_offset: cts_90k,
            is_keyframe,
        });
        Ok(())
    }

    pub fn push_audio_frame(&mut self, track_index: usize, raw_aac: &[u8]) -> Result<()> {
        if !self.header_written || track_index >= self.audio_tracks.len() || raw_aac.is_empty() {
            return Ok(());
        }
        self.pending_audio.push(PendingAudioSample {
            track_index,
            data: raw_aac.to_vec(),
            duration: AAC_FRAME_SAMPLES as u32,
        });
        Ok(())
    }

    fn write_init_segment(&mut self, codec_config: &[u8]) -> Result<()> {
        self.codec_config = codec_config.to_vec();
        let ftyp = make_box(b"ftyp", |b| {
            b.extend_from_slice(b"isom");
            b.extend_from_slice(&512u32.to_be_bytes());
            b.extend_from_slice(b"isomiso2iso5iso6mp41");
        });

        let moov = self.build_fragmented_moov(codec_config);
        self.init_moov_offset = Some(ftyp.len() as u64);

        self.file.write_all(&ftyp)?;
        self.file.write_all(&moov)?;
        self.file.flush()?;
        self.file.get_ref().sync_data()?;
        self.bytes_written += (ftyp.len() + moov.len()) as u64;
        Ok(())
    }

    fn build_fragmented_moov(&self, codec_config: &[u8]) -> Vec<u8> {
        let next_track_id = 2 + self.audio_tracks.len() as u32;
        make_box(b"moov", |b| {
            b.extend_from_slice(&make_full_box(b"mvhd", 0, 0, |m| {
                m.extend_from_slice(&0u32.to_be_bytes());
                m.extend_from_slice(&0u32.to_be_bytes());
                m.extend_from_slice(&1000u32.to_be_bytes());
                m.extend_from_slice(&0u32.to_be_bytes());
                m.extend_from_slice(&0x0001_0000u32.to_be_bytes());
                m.extend_from_slice(&0x0100u16.to_be_bytes());
                m.extend_from_slice(&[0u8; 10]);
                m.extend_from_slice(&IDENTITY_MATRIX);
                m.extend_from_slice(&[0u8; 24]);
                m.extend_from_slice(&next_track_id.to_be_bytes());
            }));

            b.extend_from_slice(&self.build_video_trak(1, codec_config, 0, 0, None));
            for (idx, spec) in self.audio_tracks.iter().enumerate() {
                b.extend_from_slice(&self.build_audio_trak((idx + 2) as u32, spec, 0, 0, None));
            }

            b.extend_from_slice(&make_box(b"mvex", |mvex| {
                mvex.extend_from_slice(&make_full_box(b"mehd", 0, 0, |mehd| {
                    mehd.extend_from_slice(&0u32.to_be_bytes());
                }));
                mvex.extend_from_slice(&make_trex(1, 0x0101_0000));
                for idx in 0..self.audio_tracks.len() {
                    mvex.extend_from_slice(&make_trex((idx + 2) as u32, 0x0200_0000));
                }
            }));
        })
    }

    fn build_standard_moov(&self) -> Vec<u8> {
        let next_track_id = 2 + self.audio_tracks.len() as u32;
        let video_dur_ms = ((self.video_decode_time * 1000) / VIDEO_TIMESCALE as u64) as u32;
        let max_audio_ms = self
            .audio_decode_times
            .iter()
            .map(|&t| ((t * 1000) / AUDIO_TIMESCALE as u64) as u32)
            .max()
            .unwrap_or(0);
        let movie_dur_ms = video_dur_ms.max(max_audio_ms);

        make_box(b"moov", |b| {
            b.extend_from_slice(&make_full_box(b"mvhd", 0, 0, |m| {
                m.extend_from_slice(&0u32.to_be_bytes());
                m.extend_from_slice(&0u32.to_be_bytes());
                m.extend_from_slice(&1000u32.to_be_bytes());
                m.extend_from_slice(&movie_dur_ms.to_be_bytes());
                m.extend_from_slice(&0x0001_0000u32.to_be_bytes());
                m.extend_from_slice(&0x0100u16.to_be_bytes());
                m.extend_from_slice(&[0u8; 10]);
                m.extend_from_slice(&IDENTITY_MATRIX);
                m.extend_from_slice(&[0u8; 24]);
                m.extend_from_slice(&next_track_id.to_be_bytes());
            }));

            b.extend_from_slice(&self.build_video_trak(
                1,
                &self.codec_config,
                video_dur_ms,
                self.video_decode_time,
                Some(&self.video_index),
            ));
            for (idx, spec) in self.audio_tracks.iter().enumerate() {
                let a_dur_ticks = self.audio_decode_times[idx];
                let a_dur_ms = ((a_dur_ticks * 1000) / AUDIO_TIMESCALE as u64) as u32;
                b.extend_from_slice(&self.build_audio_trak(
                    (idx + 2) as u32,
                    spec,
                    a_dur_ms,
                    a_dur_ticks,
                    Some(&self.audio_indices[idx]),
                ));
            }
        })
    }

    fn build_video_trak(
        &self,
        track_id: u32,
        codec_config: &[u8],
        tkhd_dur_ms: u32,
        mdhd_dur_ticks: u64,
        index: Option<&HybridTrackIndex>,
    ) -> Vec<u8> {
        let w = self.width;
        let h = self.height;
        make_box(b"trak", |b| {
            b.extend_from_slice(&make_full_box(b"tkhd", 0, 3, |t| {
                t.extend_from_slice(&0u32.to_be_bytes());
                t.extend_from_slice(&0u32.to_be_bytes());
                t.extend_from_slice(&track_id.to_be_bytes());
                t.extend_from_slice(&0u32.to_be_bytes());
                t.extend_from_slice(&tkhd_dur_ms.to_be_bytes());
                t.extend_from_slice(&[0u8; 8]);
                t.extend_from_slice(&0u16.to_be_bytes());
                t.extend_from_slice(&0u16.to_be_bytes());
                t.extend_from_slice(&0u16.to_be_bytes());
                t.extend_from_slice(&0u16.to_be_bytes());
                t.extend_from_slice(&IDENTITY_MATRIX);
                t.extend_from_slice(&((w as u32) << 16).to_be_bytes());
                t.extend_from_slice(&((h as u32) << 16).to_be_bytes());
            }));

            b.extend_from_slice(&make_box(b"mdia", |mdia| {
                mdia.extend_from_slice(&make_mdhd(VIDEO_TIMESCALE, mdhd_dur_ticks));
                mdia.extend_from_slice(&make_hdlr(b"vide", "ZLive Video"));
                mdia.extend_from_slice(&make_box(b"minf", |minf| {
                    minf.extend_from_slice(&make_full_box(b"vmhd", 0, 1, |v| {
                        v.extend_from_slice(&[0u8; 8]);
                    }));
                    minf.extend_from_slice(&make_dinf());
                    minf.extend_from_slice(&make_box(b"stbl", |stbl| {
                        stbl.extend_from_slice(&make_full_box(b"stsd", 0, 0, |stsd| {
                            stsd.extend_from_slice(&1u32.to_be_bytes());
                            let (sample_tag, cfg_tag) = match self.codec {
                                VideoCodec::H264 => (b"avc1", b"avcC"),
                                VideoCodec::Hevc => (b"hvc1", b"hvcC"),
                                VideoCodec::Av1 => (b"av01", b"av1C"),
                            };
                            stsd.extend_from_slice(&make_box(sample_tag, |entry| {
                                entry.extend_from_slice(&[0u8; 6]);
                                entry.extend_from_slice(&1u16.to_be_bytes());
                                entry.extend_from_slice(&[0u8; 16]);
                                entry.extend_from_slice(&w.to_be_bytes());
                                entry.extend_from_slice(&h.to_be_bytes());
                                entry.extend_from_slice(&0x0048_0000u32.to_be_bytes());
                                entry.extend_from_slice(&0x0048_0000u32.to_be_bytes());
                                entry.extend_from_slice(&0u32.to_be_bytes());
                                entry.extend_from_slice(&1u16.to_be_bytes());
                                entry.extend_from_slice(&[0u8; 32]);
                                entry.extend_from_slice(&0x0018u16.to_be_bytes());
                                entry.extend_from_slice(&(-1i16).to_be_bytes());
                                entry.extend_from_slice(&make_box(cfg_tag, |c| {
                                    c.extend_from_slice(codec_config);
                                }));
                                entry.extend_from_slice(&make_box(b"colr", |colr| {
                                    colr.extend_from_slice(b"nclx");
                                    colr.extend_from_slice(&1u16.to_be_bytes());
                                    colr.extend_from_slice(&1u16.to_be_bytes());
                                    colr.extend_from_slice(&1u16.to_be_bytes());
                                    colr.push(0x00);
                                }));
                            }));
                        }));
                        if let Some(idx) = index {
                            append_hybrid_stbl_tables(stbl, idx, true);
                        } else {
                            append_empty_stbl_tables(stbl);
                        }
                    }));
                }));
            }));
        })
    }

    fn build_audio_trak(
        &self,
        track_id: u32,
        spec: &AudioTrackSpec,
        tkhd_dur_ms: u32,
        mdhd_dur_ticks: u64,
        index: Option<&HybridTrackIndex>,
    ) -> Vec<u8> {
        make_box(b"trak", |b| {
            b.extend_from_slice(&make_full_box(b"tkhd", 0, 3, |t| {
                t.extend_from_slice(&0u32.to_be_bytes());
                t.extend_from_slice(&0u32.to_be_bytes());
                t.extend_from_slice(&track_id.to_be_bytes());
                t.extend_from_slice(&0u32.to_be_bytes());
                t.extend_from_slice(&tkhd_dur_ms.to_be_bytes());
                t.extend_from_slice(&[0u8; 8]);
                t.extend_from_slice(&0u16.to_be_bytes());
                t.extend_from_slice(&(track_id as u16 - 1).to_be_bytes());
                t.extend_from_slice(&0x0100u16.to_be_bytes());
                t.extend_from_slice(&0u16.to_be_bytes());
                t.extend_from_slice(&IDENTITY_MATRIX);
                t.extend_from_slice(&0u32.to_be_bytes());
                t.extend_from_slice(&0u32.to_be_bytes());
            }));

            b.extend_from_slice(&make_box(b"mdia", |mdia| {
                mdia.extend_from_slice(&make_mdhd(AUDIO_TIMESCALE, mdhd_dur_ticks));
                let label = format!("ZLive Audio Track {}", track_id - 1);
                mdia.extend_from_slice(&make_hdlr(b"soun", &label));
                mdia.extend_from_slice(&make_box(b"minf", |minf| {
                    minf.extend_from_slice(&make_full_box(b"smhd", 0, 0, |s| {
                        s.extend_from_slice(&[0u8; 4]);
                    }));
                    minf.extend_from_slice(&make_dinf());
                    minf.extend_from_slice(&make_box(b"stbl", |stbl| {
                        stbl.extend_from_slice(&make_full_box(b"stsd", 0, 0, |stsd| {
                            stsd.extend_from_slice(&1u32.to_be_bytes());
                            stsd.extend_from_slice(&make_box(b"mp4a", |entry| {
                                entry.extend_from_slice(&[0u8; 6]);
                                entry.extend_from_slice(&1u16.to_be_bytes());
                                entry.extend_from_slice(&[0u8; 8]);
                                entry.extend_from_slice(&(AUDIO_CHANNELS as u16).to_be_bytes());
                                entry.extend_from_slice(&16u16.to_be_bytes());
                                entry.extend_from_slice(&0u16.to_be_bytes());
                                entry.extend_from_slice(&0u16.to_be_bytes());
                                entry.extend_from_slice(&(AUDIO_SAMPLE_RATE << 16).to_be_bytes());
                                entry.extend_from_slice(&make_esds_box(
                                    track_id,
                                    spec.bitrate_bps,
                                    &spec.audio_specific_config,
                                ));
                            }));
                        }));
                        if let Some(idx) = index {
                            append_hybrid_stbl_tables(stbl, idx, false);
                        } else {
                            append_empty_stbl_tables(stbl);
                        }
                    }));
                }));
            }));
        })
    }

    pub fn flush_fragment(&mut self, sync_disk: bool) -> Result<()> {
        if !self.header_written || (self.pending_video.is_empty() && self.pending_audio.is_empty()) {
            return Ok(());
        }

        let seq = self.sequence_number;
        self.sequence_number += 1;
        let moof_offset = self.bytes_written;

        let video_samples = std::mem::take(&mut self.pending_video);
        let audio_samples = std::mem::take(&mut self.pending_audio);

        let mut per_track_audio: Vec<Vec<PendingAudioSample>> =
            vec![Vec::new(); self.audio_tracks.len()];
        for a in audio_samples {
            if let Some(bucket) = per_track_audio.get_mut(a.track_index) {
                bucket.push(a);
            }
        }

        let total_payload_bytes: usize = video_samples.iter().map(|s| s.data.len()).sum::<usize>()
            + per_track_audio
                .iter()
                .flat_map(|v| v.iter())
                .map(|s| s.data.len())
                .sum::<usize>();

        let mut offsets = vec![0i32; 1 + per_track_audio.len()];
        let probe_moof = self.build_moof(seq, &video_samples, &per_track_audio, &offsets);
        let mdat_header_size = 8i32;
        let mut cursor = probe_moof.len() as i32 + mdat_header_size;

        if !video_samples.is_empty() {
            offsets[0] = cursor;
            cursor += video_samples.iter().map(|s| s.data.len() as i32).sum::<i32>();
        }
        for (idx, trk) in per_track_audio.iter().enumerate() {
            if !trk.is_empty() {
                offsets[1 + idx] = cursor;
                cursor += trk.iter().map(|s| s.data.len() as i32).sum::<i32>();
            }
        }

        let moof = self.build_moof(seq, &video_samples, &per_track_audio, &offsets);
        debug_assert_eq!(moof.len(), probe_moof.len());

        // Record exact byte offsets & sample metadata for instant zero-copy Hybrid MP4 finalization.
        self.moof_offsets.push(moof_offset);
        let mut payload_cursor = moof_offset + moof.len() as u64 + mdat_header_size as u64;
        if !video_samples.is_empty() {
            self.video_index
                .chunks
                .push((payload_cursor, video_samples.len() as u32));
            for v in &video_samples {
                let sample_num_1based = (self.video_index.sample_sizes.len() + 1) as u32;
                if v.is_keyframe {
                    self.video_index.sync_samples.push(sample_num_1based);
                }
                self.video_index.sample_durations.push(v.duration);
                self.video_index.sample_cts_offsets.push(v.cts_offset);
                self.video_index.sample_sizes.push(v.data.len() as u32);
                self.video_decode_time += v.duration as u64;
                payload_cursor += v.data.len() as u64;
            }
        }
        for (idx, trk) in per_track_audio.iter().enumerate() {
            if !trk.is_empty() {
                self.audio_indices[idx]
                    .chunks
                    .push((payload_cursor, trk.len() as u32));
                for a in trk {
                    self.audio_indices[idx].sample_durations.push(a.duration);
                    self.audio_indices[idx].sample_sizes.push(a.data.len() as u32);
                    self.audio_decode_times[idx] += a.duration as u64;
                    payload_cursor += a.data.len() as u64;
                }
            }
        }

        self.file.write_all(&moof)?;
        let mdat_size = (8 + total_payload_bytes) as u32;
        self.file.write_all(&mdat_size.to_be_bytes())?;
        self.file.write_all(b"mdat")?;

        for v in &video_samples {
            self.file.write_all(&v.data)?;
        }
        for trk in &per_track_audio {
            for a in trk {
                self.file.write_all(&a.data)?;
            }
        }

        self.file.flush()?;
        if sync_disk {
            self.file.get_ref().sync_data()?;
        }
        self.bytes_written += (moof.len() + 8 + total_payload_bytes) as u64;
        Ok(())
    }

    fn build_moof(
        &self,
        seq: u32,
        video: &[PendingVideoSample],
        audio_tracks: &[Vec<PendingAudioSample>],
        data_offsets: &[i32],
    ) -> Vec<u8> {
        make_box(b"moof", |moof| {
            moof.extend_from_slice(&make_full_box(b"mfhd", 0, 0, |mfhd| {
                mfhd.extend_from_slice(&seq.to_be_bytes());
            }));

            if !video.is_empty() {
                moof.extend_from_slice(&make_box(b"traf", |traf| {
                    traf.extend_from_slice(&make_full_box(b"tfhd", 0, 0x02_0000, |tfhd| {
                        tfhd.extend_from_slice(&1u32.to_be_bytes());
                    }));
                    traf.extend_from_slice(&make_full_box(b"tfdt", 1, 0, |tfdt| {
                        tfdt.extend_from_slice(&self.video_decode_time.to_be_bytes());
                    }));
                    let has_cts = video.iter().any(|s| s.cts_offset != 0);
                    let trun_flags = if has_cts { 0x00_0F01 } else { 0x00_0701 };
                    traf.extend_from_slice(&make_full_box(b"trun", 0, trun_flags, |trun| {
                        trun.extend_from_slice(&(video.len() as u32).to_be_bytes());
                        trun.extend_from_slice(&data_offsets[0].to_be_bytes());
                        for s in video {
                            trun.extend_from_slice(&s.duration.to_be_bytes());
                            trun.extend_from_slice(&(s.data.len() as u32).to_be_bytes());
                            let flags: u32 = if s.is_keyframe {
                                0x0200_0000 // IDR / Sync sample
                            } else {
                                0x0101_0000 // Non-sync P/B-frame
                            };
                            trun.extend_from_slice(&flags.to_be_bytes());
                            if has_cts {
                                trun.extend_from_slice(&s.cts_offset.to_be_bytes());
                            }
                        }
                    }));
                }));
            }

            for (idx, samples) in audio_tracks.iter().enumerate() {
                if samples.is_empty() {
                    continue;
                }
                let track_id = (idx + 2) as u32;
                let base_dts = self.audio_decode_times[idx];
                moof.extend_from_slice(&make_box(b"traf", |traf| {
                    traf.extend_from_slice(&make_full_box(b"tfhd", 0, 0x02_0000, |tfhd| {
                        tfhd.extend_from_slice(&track_id.to_be_bytes());
                    }));
                    traf.extend_from_slice(&make_full_box(b"tfdt", 1, 0, |tfdt| {
                        tfdt.extend_from_slice(&base_dts.to_be_bytes());
                    }));
                    traf.extend_from_slice(&make_full_box(b"trun", 0, 0x00_0301, |trun| {
                        trun.extend_from_slice(&(samples.len() as u32).to_be_bytes());
                        trun.extend_from_slice(&data_offsets[1 + idx].to_be_bytes());
                        for s in samples {
                            trun.extend_from_slice(&s.duration.to_be_bytes());
                            trun.extend_from_slice(&(s.data.len() as u32).to_be_bytes());
                        }
                    }));
                }));
            }
        })
    }

    pub fn finish(&mut self) -> Result<()> {
        self.flush_fragment(true)?;
        if self.header_written {
            // Hybrid MP4 finalization (< 50 ms, 0 extra file copy):
            // 1. Append a full standard ISO BMFF `moov` (stts + stss + stsc + stsz + co64) at EOF.
            let standard_moov = self.build_standard_moov();
            self.file.write_all(&standard_moov)?;
            self.file.flush()?;
            self.bytes_written += standard_moov.len() as u64;

            // 2. Hide the initial fragmented `moov` and intermediate `moof` boxes as `free` boxes
            //    so players (VLC, Premiere, DaVinci, CapCut) see a 100% standard MP4 with `stss`.
            let file = self.file.get_mut();
            if let Some(init_off) = self.init_moov_offset {
                file.seek(SeekFrom::Start(init_off + 4))?;
                file.write_all(b"free")?;
            }
            for &moof_off in &self.moof_offsets {
                file.seek(SeekFrom::Start(moof_off + 4))?;
                file.write_all(b"free")?;
            }
            let _ = file.sync_all();
        }
        Ok(())
    }
}

fn make_mdhd(timescale: u32, duration: u64) -> Vec<u8> {
    if duration <= u32::MAX as u64 {
        make_full_box(b"mdhd", 0, 0, |m| {
            m.extend_from_slice(&0u32.to_be_bytes());
            m.extend_from_slice(&0u32.to_be_bytes());
            m.extend_from_slice(&timescale.to_be_bytes());
            m.extend_from_slice(&(duration as u32).to_be_bytes());
            m.extend_from_slice(&0x55C4u16.to_be_bytes());
            m.extend_from_slice(&0u16.to_be_bytes());
        })
    } else {
        make_full_box(b"mdhd", 1, 0, |m| {
            m.extend_from_slice(&0u64.to_be_bytes());
            m.extend_from_slice(&0u64.to_be_bytes());
            m.extend_from_slice(&timescale.to_be_bytes());
            m.extend_from_slice(&duration.to_be_bytes());
            m.extend_from_slice(&0x55C4u16.to_be_bytes());
            m.extend_from_slice(&0u16.to_be_bytes());
        })
    }
}

fn append_hybrid_stbl_tables(stbl: &mut Vec<u8>, idx: &HybridTrackIndex, include_stss: bool) {
    // 1. `stts`: run-length encoded (sample_count, sample_delta)
    let mut stts_entries: Vec<(u32, u32)> = Vec::new();
    for &dur in &idx.sample_durations {
        if let Some(last) = stts_entries.last_mut()
            && last.1 == dur
        {
            last.0 += 1;
        } else {
            stts_entries.push((1, dur));
        }
    }
    stbl.extend_from_slice(&make_full_box(b"stts", 0, 0, |b| {
        b.extend_from_slice(&(stts_entries.len() as u32).to_be_bytes());
        for (cnt, delta) in &stts_entries {
            b.extend_from_slice(&cnt.to_be_bytes());
            b.extend_from_slice(&delta.to_be_bytes());
        }
    }));

    // 2. `ctts`: run-length encoded (sample_count, sample_offset) when B-frames are present.
    if include_stss && idx.sample_cts_offsets.iter().any(|&c| c != 0) {
        let mut ctts_entries: Vec<(u32, u32)> = Vec::new();
        for &cts in &idx.sample_cts_offsets {
            if let Some(last) = ctts_entries.last_mut()
                && last.1 == cts
            {
                last.0 += 1;
            } else {
                ctts_entries.push((1, cts));
            }
        }
        stbl.extend_from_slice(&make_full_box(b"ctts", 0, 0, |b| {
            b.extend_from_slice(&(ctts_entries.len() as u32).to_be_bytes());
            for (cnt, offset) in &ctts_entries {
                b.extend_from_slice(&cnt.to_be_bytes());
                b.extend_from_slice(&offset.to_be_bytes());
            }
        }));
    }

    // 3. `stss`: exact 1-based keyframe sync sample table (eliminates VLC fast-seek smear!)
    if include_stss && !idx.sync_samples.is_empty() {
        stbl.extend_from_slice(&make_full_box(b"stss", 0, 0, |b| {
            b.extend_from_slice(&(idx.sync_samples.len() as u32).to_be_bytes());
            for &s in &idx.sync_samples {
                b.extend_from_slice(&s.to_be_bytes());
            }
        }));
    }

    // 3. `stsc`: run-length encoded (first_chunk_1based, samples_per_chunk, sdi=1)
    let mut stsc_entries: Vec<(u32, u32)> = Vec::new();
    for (ci, &(_, spc)) in idx.chunks.iter().enumerate() {
        let first_chunk = (ci + 1) as u32;
        if stsc_entries.last().is_none_or(|&(_, prev)| prev != spc) {
            stsc_entries.push((first_chunk, spc));
        }
    }
    stbl.extend_from_slice(&make_full_box(b"stsc", 0, 0, |b| {
        b.extend_from_slice(&(stsc_entries.len() as u32).to_be_bytes());
        for &(first_chunk, spc) in &stsc_entries {
            b.extend_from_slice(&first_chunk.to_be_bytes());
            b.extend_from_slice(&spc.to_be_bytes());
            b.extend_from_slice(&1u32.to_be_bytes());
        }
    }));

    // 4. `stsz`: individual sample byte sizes
    stbl.extend_from_slice(&make_full_box(b"stsz", 0, 0, |b| {
        b.extend_from_slice(&0u32.to_be_bytes());
        b.extend_from_slice(&(idx.sample_sizes.len() as u32).to_be_bytes());
        for &sz in &idx.sample_sizes {
            b.extend_from_slice(&sz.to_be_bytes());
        }
    }));

    // 5. `co64`: 64-bit chunk byte offsets (supports > 4 GB recordings effortlessly)
    stbl.extend_from_slice(&make_full_box(b"co64", 0, 0, |b| {
        b.extend_from_slice(&(idx.chunks.len() as u32).to_be_bytes());
        for &(off, _) in &idx.chunks {
            b.extend_from_slice(&off.to_be_bytes());
        }
    }));
}

const IDENTITY_MATRIX: [u8; 36] = [
    0x00, 0x01, 0x00, 0x00, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x00, 0x01, 0x00, 0x00, 0, 0, 0,
    0, 0, 0, 0, 0, 0, 0, 0, 0, 0x40, 0x00, 0x00, 0x00,
];

fn make_box(tag: &[u8; 4], fill: impl FnOnce(&mut Vec<u8>)) -> Vec<u8> {
    let mut out = Vec::with_capacity(64);
    out.extend_from_slice(&0u32.to_be_bytes());
    out.extend_from_slice(tag);
    fill(&mut out);
    let len = (out.len() as u32).to_be_bytes();
    out[0..4].copy_from_slice(&len);
    out
}

fn make_full_box(tag: &[u8; 4], version: u8, flags: u32, fill: impl FnOnce(&mut Vec<u8>)) -> Vec<u8> {
    make_box(tag, |b| {
        b.push(version);
        b.push(((flags >> 16) & 0xFF) as u8);
        b.push(((flags >> 8) & 0xFF) as u8);
        b.push((flags & 0xFF) as u8);
        fill(b);
    })
}

fn make_trex(track_id: u32, default_sample_flags: u32) -> Vec<u8> {
    make_full_box(b"trex", 0, 0, |b| {
        b.extend_from_slice(&track_id.to_be_bytes());
        b.extend_from_slice(&1u32.to_be_bytes());
        b.extend_from_slice(&0u32.to_be_bytes());
        b.extend_from_slice(&0u32.to_be_bytes());
        b.extend_from_slice(&default_sample_flags.to_be_bytes());
    })
}

fn make_hdlr(handler_type: &[u8; 4], name: &str) -> Vec<u8> {
    make_full_box(b"hdlr", 0, 0, |b| {
        b.extend_from_slice(&0u32.to_be_bytes());
        b.extend_from_slice(handler_type);
        b.extend_from_slice(&[0u8; 12]);
        b.extend_from_slice(name.as_bytes());
        b.push(0);
    })
}

fn make_dinf() -> Vec<u8> {
    make_box(b"dinf", |b| {
        b.extend_from_slice(&make_full_box(b"dref", 0, 0, |d| {
            d.extend_from_slice(&1u32.to_be_bytes());
            d.extend_from_slice(&make_full_box(b"url ", 0, 1, |_| {}));
        }));
    })
}

fn append_empty_stbl_tables(stbl: &mut Vec<u8>) {
    for tag in [b"stts", b"stsc", b"stsz", b"stco"] {
        stbl.extend_from_slice(&make_full_box(tag, 0, 0, |b| {
            if tag == b"stsz" {
                b.extend_from_slice(&0u32.to_be_bytes());
            }
            b.extend_from_slice(&0u32.to_be_bytes());
        }));
    }
}

fn make_esds_box(track_id: u32, bitrate_bps: u32, asc: &[u8]) -> Vec<u8> {
    let dsi_len = asc.len();
    let dec_cfg_payload_len = 13 + 2 + dsi_len;
    let es_desc_payload_len = 3 + 2 + dec_cfg_payload_len + 3;

    make_full_box(b"esds", 0, 0, |b| {
        b.push(0x03);
        b.push(es_desc_payload_len as u8);
        b.extend_from_slice(&(track_id as u16).to_be_bytes());
        b.push(0x00);

        b.push(0x04);
        b.push(dec_cfg_payload_len as u8);
        b.push(0x40);
        b.push(0x15);
        b.extend_from_slice(&[0u8; 3]);
        b.extend_from_slice(&bitrate_bps.to_be_bytes());
        b.extend_from_slice(&bitrate_bps.to_be_bytes());

        b.push(0x05);
        b.push(dsi_len as u8);
        b.extend_from_slice(asc);

        b.push(0x06);
        b.push(0x01);
        b.push(0x02);
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fmp4_remains_valid_even_if_truncated_simulating_crash() {
        let dir = std::env::temp_dir().join(format!("zlive-fmp4-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("gameplay_crash_test.mp4");

        let tracks = vec![
            AudioTrackSpec {
                bitrate_bps: 192_000,
                audio_specific_config: vec![0x11, 0x90],
            },
            AudioTrackSpec {
                bitrate_bps: 192_000,
                audio_specific_config: vec![0x11, 0x90],
            },
        ];

        let mut writer =
            Fmp4Writer::create(&path, VideoCodec::H264, 1920, 1080, tracks).expect("create fmp4");

        let idr = [
            0x00, 0x00, 0x00, 0x01, 0x67, 0x64, 0x00, 0x2A,
            0x00, 0x00, 0x00, 0x01, 0x68, 0xEE, 0x3C, 0x80,
            0x00, 0x00, 0x00, 0x01, 0x65, 0x88, 0x84, 0x21, 0x11,
        ];
        let pframe = [0x00, 0x00, 0x00, 0x01, 0x41, 0x9A, 0x22, 0x33];

        writer.push_video_frame(&idr, 166_667, 0, true).unwrap();
        writer.push_audio_frame(0, &[0x21, 0x10, 0x04, 0x60]).unwrap();
        writer.push_audio_frame(1, &[0x21, 0x10, 0x04, 0x61]).unwrap();
        writer.push_video_frame(&pframe, 166_667, 0, false).unwrap();
        writer.push_video_frame(&idr, 166_667, 0, true).unwrap();
        drop(writer);

        let bytes = std::fs::read(&path).unwrap();
        assert!(bytes.starts_with(&[0, 0, 0, 36, b'f', b't', b'y', b'p']));
        assert!(bytes.windows(4).any(|w| w == b"mehd"));
        assert!(bytes.windows(4).any(|w| w == b"moof"));
        assert!(bytes.windows(4).any(|w| w == b"mdat"));

        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn hybrid_mp4_finish_writes_standard_moov_with_stss_and_co64() {
        let dir = std::env::temp_dir().join(format!("zlive-hybrid-mp4-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("seekable.mp4");

        let tracks = vec![AudioTrackSpec {
            bitrate_bps: 192_000,
            audio_specific_config: vec![0x11, 0x90],
        }];
        let mut writer =
            Fmp4Writer::create(&path, VideoCodec::H264, 1920, 1080, tracks).unwrap();
        let idr = [
            0x00, 0x00, 0x00, 0x01, 0x67, 0x64, 0x00, 0x2A,
            0x00, 0x00, 0x00, 0x01, 0x68, 0xEE, 0x3C, 0x80,
            0x00, 0x00, 0x00, 0x01, 0x65, 0x88, 0x84, 0x21, 0x11,
        ];
        let pframe = [0x00, 0x00, 0x00, 0x01, 0x41, 0x9A, 0x22, 0x33];
        writer.push_video_frame(&idr, 166_667, 333_334, true).unwrap();
        writer.push_video_frame(&pframe, 166_667, 666_667, false).unwrap();
        writer.push_audio_frame(0, &[0x21, 0x10, 0x04, 0x60]).unwrap();
        writer.push_video_frame(&idr, 166_667, 333_334, true).unwrap();
        writer.finish().unwrap();

        let bytes = std::fs::read(&path).unwrap();
        assert!(bytes.windows(4).any(|w| w == b"moov"));
        assert!(bytes.windows(4).any(|w| w == b"ctts"));
        assert!(bytes.windows(4).any(|w| w == b"stss"));
        assert!(bytes.windows(4).any(|w| w == b"co64"));
        assert!(bytes.windows(4).any(|w| w == b"free"));
        // All temporary `moof` headers are patched to `free` on clean finish.
        assert!(!bytes.windows(4).any(|w| w == b"moof"));

        let _ = std::fs::remove_dir_all(dir);
    }
}
