use std::fs::File;
use std::io::{BufWriter, Seek, SeekFrom, Write};
use std::path::Path;

use anyhow::{Context, Result, anyhow};
use zlive_audio::{AAC_FRAME_SAMPLES, AUDIO_CHANNELS, AUDIO_SAMPLE_RATE};
use zlive_core::VideoCodec;

use crate::nalu::{annex_b_to_mp4_sample, build_avcc_from_annex_b, build_hvcc_from_annex_b};

const VIDEO_TIMESCALE: u32 = 90_000;
const AUDIO_TIMESCALE: u32 = AUDIO_SAMPLE_RATE;

#[derive(Debug, Clone)]
struct PendingVideoSample {
    data: Vec<u8>,
    duration: u32,
    is_keyframe: bool,
}

#[derive(Debug, Clone)]
struct PendingAudioSample {
    track_index: usize,
    data: Vec<u8>,
    duration: u32,
}

#[derive(Debug, Clone, Copy)]
struct TfraEntry {
    time: u64,
    moof_offset: u64,
}

#[derive(Debug, Clone)]
pub struct AudioTrackSpec {
    pub bitrate_bps: u32,
    pub audio_specific_config: Vec<u8>,
}

/// Crash-safe Fragmented MP4 (`fMP4`) writer in pure Rust.
/// Supports H.264 (`avc1`) & HEVC (`hvc1`) plus 1–4 synchronized AAC audio tracks, flushing
/// complete `moof + mdat` fragments at every GOP (~2 s) with `sync_data()` AND writing an `mfra`
/// (`tfra` + `mfro`) seek index on finish so Windows Media Player, VLC, Premiere, and DaVinci
/// Resolve scrub without any reference corruption.
pub struct Fmp4Writer {
    file: BufWriter<File>,
    codec: VideoCodec,
    width: u16,
    height: u16,
    audio_tracks: Vec<AudioTrackSpec>,
    header_written: bool,
    sequence_number: u32,
    video_decode_time: u64,
    audio_decode_times: Vec<u64>,
    pending_video: Vec<PendingVideoSample>,
    pending_audio: Vec<PendingAudioSample>,
    video_tfra: Vec<TfraEntry>,
    audio_tfras: Vec<Vec<TfraEntry>>,
    mvhd_duration_offset: Option<u64>,
    mehd_duration_offset: Option<u64>,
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
            header_written: false,
            sequence_number: 1,
            video_decode_time: 0,
            audio_decode_times: vec![0; track_count],
            pending_video: Vec::with_capacity(140),
            pending_audio: Vec::with_capacity(256),
            video_tfra: Vec::with_capacity(512),
            audio_tfras: vec![Vec::with_capacity(512); track_count],
            mvhd_duration_offset: None,
            mehd_duration_offset: None,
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

        self.pending_video.push(PendingVideoSample {
            data: mp4_sample,
            duration: duration_90k,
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
        let ftyp = make_box(b"ftyp", |b| {
            b.extend_from_slice(b"iso5");
            b.extend_from_slice(&512u32.to_be_bytes());
            b.extend_from_slice(b"iso5iso6mp41");
        });

        let (moov, mvhd_rel, mehd_rel) = self.build_moov(codec_config);
        self.mvhd_duration_offset = Some(ftyp.len() as u64 + mvhd_rel);
        self.mehd_duration_offset = mehd_rel.map(|r| ftyp.len() as u64 + r);

        self.file.write_all(&ftyp)?;
        self.file.write_all(&moov)?;
        self.file.flush()?;
        self.file.get_ref().sync_data()?;
        self.bytes_written += (ftyp.len() + moov.len()) as u64;
        Ok(())
    }

    fn build_moov(&self, codec_config: &[u8]) -> (Vec<u8>, u64, Option<u64>) {
        let next_track_id = 2 + self.audio_tracks.len() as u32;
        let mut mvhd_rel = 0u64;
        let mut mehd_rel = None;

        let moov = make_box(b"moov", |b| {
            // `mvhd` starts immediately at offset 8 inside `moov`; duration field is at +24 inside `mvhd`.
            mvhd_rel = b.len() as u64 + 24;
            b.extend_from_slice(&make_full_box(b"mvhd", 0, 0, |m| {
                m.extend_from_slice(&0u32.to_be_bytes()); // creation_time
                m.extend_from_slice(&0u32.to_be_bytes()); // modification_time
                m.extend_from_slice(&1000u32.to_be_bytes()); // timescale (ms)
                m.extend_from_slice(&0u32.to_be_bytes()); // duration (patched on finish)
                m.extend_from_slice(&0x0001_0000u32.to_be_bytes());
                m.extend_from_slice(&0x0100u16.to_be_bytes());
                m.extend_from_slice(&[0u8; 10]);
                m.extend_from_slice(&IDENTITY_MATRIX);
                m.extend_from_slice(&[0u8; 24]);
                m.extend_from_slice(&next_track_id.to_be_bytes());
            }));

            b.extend_from_slice(&self.build_video_trak(1, codec_config));
            for (idx, spec) in self.audio_tracks.iter().enumerate() {
                b.extend_from_slice(&self.build_audio_trak((idx + 2) as u32, spec));
            }

            b.extend_from_slice(&make_box(b"mvex", |mvex| {
                // `mehd` version 0 -> fragment_duration is at +12 inside `mehd`.
                mehd_rel = Some(b.len() as u64 + mvex.len() as u64 + 12);
                mvex.extend_from_slice(&make_full_box(b"mehd", 0, 0, |mehd| {
                    mehd.extend_from_slice(&0u32.to_be_bytes());
                }));
                mvex.extend_from_slice(&make_trex(1, 0x0101_0000));
                for idx in 0..self.audio_tracks.len() {
                    mvex.extend_from_slice(&make_trex((idx + 2) as u32, 0x0200_0000));
                }
            }));
        });
        (moov, mvhd_rel, mehd_rel)
    }

    fn build_video_trak(&self, track_id: u32, codec_config: &[u8]) -> Vec<u8> {
        let w = self.width;
        let h = self.height;
        make_box(b"trak", |b| {
            b.extend_from_slice(&make_full_box(b"tkhd", 0, 3, |t| {
                t.extend_from_slice(&0u32.to_be_bytes());
                t.extend_from_slice(&0u32.to_be_bytes());
                t.extend_from_slice(&track_id.to_be_bytes());
                t.extend_from_slice(&0u32.to_be_bytes());
                t.extend_from_slice(&0u32.to_be_bytes());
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
                mdia.extend_from_slice(&make_full_box(b"mdhd", 0, 0, |m| {
                    m.extend_from_slice(&0u32.to_be_bytes());
                    m.extend_from_slice(&0u32.to_be_bytes());
                    m.extend_from_slice(&VIDEO_TIMESCALE.to_be_bytes());
                    m.extend_from_slice(&0u32.to_be_bytes());
                    m.extend_from_slice(&0x55C4u16.to_be_bytes());
                    m.extend_from_slice(&0u16.to_be_bytes());
                }));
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
                        append_empty_stbl_tables(stbl);
                    }));
                }));
            }));
        })
    }

    fn build_audio_trak(&self, track_id: u32, spec: &AudioTrackSpec) -> Vec<u8> {
        make_box(b"trak", |b| {
            b.extend_from_slice(&make_full_box(b"tkhd", 0, 3, |t| {
                t.extend_from_slice(&0u32.to_be_bytes());
                t.extend_from_slice(&0u32.to_be_bytes());
                t.extend_from_slice(&track_id.to_be_bytes());
                t.extend_from_slice(&0u32.to_be_bytes());
                t.extend_from_slice(&0u32.to_be_bytes());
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
                mdia.extend_from_slice(&make_full_box(b"mdhd", 0, 0, |m| {
                    m.extend_from_slice(&0u32.to_be_bytes());
                    m.extend_from_slice(&0u32.to_be_bytes());
                    m.extend_from_slice(&AUDIO_TIMESCALE.to_be_bytes());
                    m.extend_from_slice(&0u32.to_be_bytes());
                    m.extend_from_slice(&0x55C4u16.to_be_bytes());
                    m.extend_from_slice(&0u16.to_be_bytes());
                }));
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
                        append_empty_stbl_tables(stbl);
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

        // Record random-access fragment offsets for `mfra` before advancing decode times.
        if !video_samples.is_empty() && video_samples[0].is_keyframe {
            self.video_tfra.push(TfraEntry {
                time: self.video_decode_time,
                moof_offset,
            });
        }
        for (idx, trk) in per_track_audio.iter().enumerate() {
            if !trk.is_empty() {
                self.audio_tfras[idx].push(TfraEntry {
                    time: self.audio_decode_times[idx],
                    moof_offset,
                });
            }
        }

        for v in &video_samples {
            self.video_decode_time += v.duration as u64;
        }
        for (idx, trk) in per_track_audio.iter().enumerate() {
            for a in trk {
                self.audio_decode_times[idx] += a.duration as u64;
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
                    traf.extend_from_slice(&make_full_box(b"trun", 0, 0x00_0701, |trun| {
                        trun.extend_from_slice(&(video.len() as u32).to_be_bytes());
                        trun.extend_from_slice(&data_offsets[0].to_be_bytes());
                        for s in video {
                            trun.extend_from_slice(&s.duration.to_be_bytes());
                            trun.extend_from_slice(&(s.data.len() as u32).to_be_bytes());
                            let flags: u32 = if s.is_keyframe {
                                0x0200_0000 // IDR / Sync sample
                            } else {
                                0x0101_0000 // Non-sync P-frame
                            };
                            trun.extend_from_slice(&flags.to_be_bytes());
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

    fn build_mfra(&self) -> Vec<u8> {
        let mut traf_number_by_audio = Vec::with_capacity(self.audio_tracks.len());
        let has_video = !self.video_tfra.is_empty();
        for idx in 0..self.audio_tracks.len() {
            let num = if has_video { 2 + idx as u32 } else { 1 + idx as u32 };
            traf_number_by_audio.push(num);
        }

        make_box(b"mfra", |mfra| {
            if has_video {
                mfra.extend_from_slice(&build_tfra(1, &self.video_tfra, 1));
            }
            for (idx, entries) in self.audio_tfras.iter().enumerate() {
                if !entries.is_empty() {
                    mfra.extend_from_slice(&build_tfra(
                        (idx + 2) as u32,
                        entries,
                        traf_number_by_audio[idx],
                    ));
                }
            }
            let total_mfra_size = (mfra.len() + 16) as u32;
            mfra.extend_from_slice(&make_full_box(b"mfro", 0, 0, |mfro| {
                mfro.extend_from_slice(&total_mfra_size.to_be_bytes());
            }));
        })
    }

    pub fn finish(&mut self) -> Result<()> {
        self.flush_fragment(true)?;
        if self.header_written {
            // Write `mfra` random access box at EOF for glitch-free seeking in Media Player & NLEs.
            let mfra = self.build_mfra();
            self.file.write_all(&mfra)?;
            self.file.flush()?;
            self.bytes_written += mfra.len() as u64;

            let duration_ms = ((self.video_decode_time * 1000) / VIDEO_TIMESCALE as u64) as u32;
            let file = self.file.get_mut();
            if let Some(off) = self.mvhd_duration_offset
                && file.seek(SeekFrom::Start(off)).is_ok()
            {
                let _ = file.write_all(&duration_ms.to_be_bytes());
            }
            if let Some(off) = self.mehd_duration_offset
                && file.seek(SeekFrom::Start(off)).is_ok()
            {
                let _ = file.write_all(&duration_ms.to_be_bytes());
            }
            let _ = file.sync_all();
        }
        Ok(())
    }
}

fn build_tfra(track_id: u32, entries: &[TfraEntry], traf_number: u32) -> Vec<u8> {
    make_full_box(b"tfra", 1, 0, |tfra| {
        tfra.extend_from_slice(&track_id.to_be_bytes());
        // length_size_of_traf_num = 0 (1 byte), trun_num = 0 (1 byte), sample_num = 0 (1 byte)
        tfra.extend_from_slice(&0u32.to_be_bytes());
        tfra.extend_from_slice(&(entries.len() as u32).to_be_bytes());
        for e in entries {
            tfra.extend_from_slice(&e.time.to_be_bytes());
            tfra.extend_from_slice(&e.moof_offset.to_be_bytes());
            tfra.push(traf_number as u8);
            tfra.push(1); // trun_number = 1
            tfra.push(1); // sample_number = 1
        }
    })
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

        writer.push_video_frame(&idr, 166_667, true).unwrap();
        writer.push_audio_frame(0, &[0x21, 0x10, 0x04, 0x60]).unwrap();
        writer.push_audio_frame(1, &[0x21, 0x10, 0x04, 0x61]).unwrap();
        writer.push_video_frame(&pframe, 166_667, false).unwrap();
        writer.push_video_frame(&idr, 166_667, true).unwrap();
        drop(writer);

        let bytes = std::fs::read(&path).unwrap();
        assert!(bytes.starts_with(&[0, 0, 0, 28, b'f', b't', b'y', b'p']));
        assert!(bytes.windows(4).any(|w| w == b"mehd"));
        assert!(bytes.windows(4).any(|w| w == b"moof"));
        assert!(bytes.windows(4).any(|w| w == b"mdat"));

        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn fmp4_finish_appends_mfra_seek_index() {
        let dir = std::env::temp_dir().join(format!("zlive-fmp4-mfra-{}", std::process::id()));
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
        writer.push_video_frame(&idr, 166_667, true).unwrap();
        writer.push_audio_frame(0, &[0x21, 0x10, 0x04, 0x60]).unwrap();
        writer.push_video_frame(&idr, 166_667, true).unwrap();
        writer.finish().unwrap();

        let bytes = std::fs::read(&path).unwrap();
        assert!(bytes.windows(4).any(|w| w == b"mfra"));
        assert!(bytes.windows(4).any(|w| w == b"tfra"));
        assert!(bytes.windows(4).any(|w| w == b"mfro"));

        let _ = std::fs::remove_dir_all(dir);
    }
}
