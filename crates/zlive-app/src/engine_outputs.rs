use std::collections::HashMap;
use std::thread::JoinHandle;
use std::time::Instant;

use anyhow::anyhow;
use tracing::{error, info, warn};
use zlive_audio::{
    AudioEngine, AudioRecordingTap, AudioStreamTap, MAX_RECORD_TRACKS,
    default_audio_specific_config,
};
use zlive_core::{CanvasKind, DestinationConfig, RecordMode, StudioConfig, VideoCodec};
use zlive_encode::{
    HardwareVideoEncoder, RateControlMode, RecordingStats, RecordingWriter, ReplayBufferWriter,
    VideoEncoderConfig, next_recording_path,
};
use zlive_gpu::GpuContext;
use zlive_stream::{CanvasStreamSpec, MultistreamManager, StreamStartConfig, StreamTargetUrl};

pub(crate) enum ReplayVideoSource {
    Dedicated(HardwareVideoEncoder),
    /// Reuses encoded packets from `ActiveRecording` (zero extra NVENC session).
    SharedFromRecording,
}

pub(crate) struct WallClockPts {
    started_at: Instant,
    last_pts_100ns: i64,
    nominal_dur_100ns: i64,
}

impl WallClockPts {
    pub(crate) fn new(fps: u32) -> Self {
        Self {
            started_at: Instant::now(),
            last_pts_100ns: -1,
            nominal_dur_100ns: (10_000_000i64 / fps.max(1) as i64).max(1),
        }
    }

    /// Wall-clock-anchored video timestamps so compositor FPS drops never drift behind real-time 48 kHz audio.
    pub(crate) fn next(&mut self) -> (i64, i64) {
        let raw_pts = (self.started_at.elapsed().as_nanos() / 100) as i64;
        let pts = if self.last_pts_100ns < 0 {
            0
        } else {
            // Keep DTS/PTS strictly monotonic by >= 1 ms so FLV/RTMP millisecond timestamps never collide.
            raw_pts.max(self.last_pts_100ns + 10_000)
        };
        let dur = if self.last_pts_100ns < 0 {
            self.nominal_dur_100ns
        } else {
            (pts - self.last_pts_100ns).max(1)
        };
        self.last_pts_100ns = pts;
        (pts, dur)
    }
}

pub(crate) struct ActiveReplayBuffer {
    pub(crate) canvas: CanvasKind,
    pub(crate) video_source: ReplayVideoSource,
    pub(crate) writer: ReplayBufferWriter,
    pub(crate) pts_clock: WallClockPts,
    pub(crate) frame_index: u64,
    pub(crate) gop_frames: u64,
    pub(crate) force_idr_next: bool,
    pub(crate) fallback_enc_cfg: VideoEncoderConfig,
}

pub(crate) enum RecordingVideoSource {
    Dedicated(HardwareVideoEncoder),
    /// Reuses the matching canvas stream encoder's packets directly (zero extra NVENC session).
    SharedFromStream,
}

pub(crate) struct RecordingTrack {
    pub(crate) canvas: CanvasKind,
    pub(crate) video_source: RecordingVideoSource,
    pub(crate) writer: RecordingWriter,
    pub(crate) pts_clock: WallClockPts,
    pub(crate) frame_index: u64,
    pub(crate) gop_frames: u64,
    pub(crate) force_idr_next: bool,
    pub(crate) fallback_enc_cfg: VideoEncoderConfig,
}

pub(crate) struct ActiveRecording {
    pub(crate) tracks: Vec<RecordingTrack>,
    pub(crate) audio_fanout_join: Option<JoinHandle<()>>,
}

impl Drop for ActiveRecording {
    fn drop(&mut self) {
        self.tracks.clear();
        if let Some(join) = self.audio_fanout_join.take() {
            let _ = join.join();
        }
    }
}

impl ActiveRecording {
    pub(crate) fn saved_names(&self) -> String {
        self.tracks
            .iter()
            .filter_map(|t| t.writer.path().file_name())
            .map(|n| n.to_string_lossy().into_owned())
            .collect::<Vec<_>>()
            .join(" + ")
    }

    pub(crate) fn stats(&self) -> RecordingStats {
        let mut combined = RecordingStats::default();
        for t in &self.tracks {
            let s = t.writer.stats();
            combined.active |= s.active;
            if combined.path.is_none() {
                combined.path = s.path;
            }
            combined.elapsed_secs = combined.elapsed_secs.max(s.elapsed_secs);
            combined.bytes_written = combined.bytes_written.saturating_add(s.bytes_written);
            combined.video_frames = combined.video_frames.max(s.video_frames);
            if combined.last_error.is_none() {
                combined.last_error = s.last_error;
            }
        }
        combined
    }
}

pub(crate) struct StreamEncoderSlot {
    pub(crate) encoder: HardwareVideoEncoder,
    pub(crate) codec: VideoCodec,
    pub(crate) force_idr_next: bool,
}

pub(crate) struct ActiveStreaming {
    pub(crate) manager: MultistreamManager,
    pub(crate) enc_h: Option<StreamEncoderSlot>,
    pub(crate) enc_v: Option<StreamEncoderSlot>,
    pub(crate) active_dests: HashMap<String, DestinationConfig>,
    pub(crate) fps: u32,
    pub(crate) keyframe_secs: u32,
    pub(crate) requested_codec: VideoCodec,
    pub(crate) quality_preset: zlive_core::EncoderQualityPreset,
    pub(crate) h_bitrate: u32,
    pub(crate) v_bitrate: u32,
    pub(crate) pts_clock: WallClockPts,
    pub(crate) frame_index: u64,
    pub(crate) gop_frames: u64,
}

pub(crate) fn stop_streaming_clean(
    gpu: &GpuContext,
    audio_engine: &AudioEngine,
    mut streaming: ActiveStreaming,
    recording: Option<&mut ActiveRecording>,
) {
    let final_stats = streaming.manager.stats();
    let total_frames = streaming.frame_index;
    let total_reconnects: u32 = final_stats
        .destinations
        .iter()
        .map(|d| d.reconnect_attempts)
        .sum();
    info!(
        elapsed_secs = format!("{:.1}", final_stats.elapsed_secs),
        frames = total_frames,
        total_kbps = final_stats.total_kbps,
        dropped_frames = final_stats.total_dropped_frames,
        reconnects = total_reconnects,
        destinations = final_stats.total_count,
        "Finished multistreaming session"
    );
    for d in &final_stats.destinations {
        info!(
            dest = %d.name,
            canvas = ?d.canvas,
            state = ?d.state,
            bitrate_kbps = d.bitrate_kbps,
            rtt_ms = d.rtt_ms,
            dropped_frames = d.dropped_frames,
            reconnects = d.reconnect_attempts,
            "Stream destination summary"
        );
    }

    audio_engine.detach_stream_tap();
    // If Eco recording was sharing a stream encoder, seamlessly transfer ownership
    // of that live encoder into the recording so recording continues with 0 dropped frames!
    if let Some(rec) = recording {
        for track in &mut rec.tracks {
            if !matches!(track.video_source, RecordingVideoSource::SharedFromStream) {
                continue;
            }
            let taken_slot = match track.canvas {
                CanvasKind::Horizontal => streaming.enc_h.take(),
                CanvasKind::Vertical => streaming.enc_v.take(),
            };
            if let Some(slot) = taken_slot {
                track.video_source = RecordingVideoSource::Dedicated(slot.encoder);
                track.force_idr_next = true;
                info!(canvas = ?track.canvas, "Transferred stream encoder seamlessly to active Eco recording");
            } else if let Ok(fallback) = HardwareVideoEncoder::new(gpu, &track.fallback_enc_cfg) {
                track.video_source = RecordingVideoSource::Dedicated(fallback);
                track.force_idr_next = true;
            }
        }
    }
    drop(streaming);
}

fn create_stream_canvas_encoder(
    gpu: &GpuContext,
    canvas: CanvasKind,
    fps: u32,
    keyframe_secs: u32,
    requested_codec: VideoCodec,
    bitrate_kbps: u32,
    quality_preset: zlive_core::EncoderQualityPreset,
) -> anyhow::Result<(StreamEncoderSlot, CanvasStreamSpec)> {
    let (width, height) = canvas.dimensions();
    let enc_cfg = VideoEncoderConfig {
        width,
        height,
        fps,
        keyframe_interval_secs: keyframe_secs,
        codec: requested_codec,
        rate_control: RateControlMode::Cbr { bitrate_kbps },
        quality_preset,
        ten_bit: false,
    };
    let encoder = HardwareVideoEncoder::new(gpu, &enc_cfg)?;
    let actual_codec = encoder.actual_codec();
    let seq = encoder.sequence_headers_annex_b().to_vec();
    let spec = CanvasStreamSpec {
        codec: actual_codec,
        width,
        height,
        fps,
        bitrate_kbps,
        initial_seq_headers_annex_b: seq,
    };
    let slot = StreamEncoderSlot {
        encoder,
        codec: actual_codec,
        force_idr_next: true,
    };
    Ok((slot, spec))
}

fn destination_stream_params_equal(a: &DestinationConfig, b: &DestinationConfig) -> bool {
    a.name == b.name
        && a.platform == b.platform
        && a.canvas == b.canvas
        && a.server_url == b.server_url
        && a.stream_key == b.stream_key
        && a.twitch_bandwidth_test == b.twitch_bandwidth_test
}

pub(crate) fn sync_live_destinations(
    gpu: &GpuContext,
    st: &mut ActiveStreaming,
    destinations: &[DestinationConfig],
) -> Option<String> {
    let desired: HashMap<String, DestinationConfig> = destinations
        .iter()
        .filter(|d| d.enabled)
        .map(|d| (d.id.clone(), d.clone()))
        .collect();

    let mut last_msg: Option<String> = None;

    // 1. Stop destinations that were disabled or removed.
    let to_remove: Vec<String> = st
        .active_dests
        .keys()
        .filter(|id| !desired.contains_key(*id))
        .cloned()
        .collect();
    for id in to_remove {
        st.manager.remove_destination(&id);
        if let Some(prev) = st.active_dests.remove(&id) {
            info!(dest = %prev.name, "Hot-removed live destination");
            last_msg = Some(format!("Desconectado: {}", prev.name));
        }
    }

    // 2. Start or restart destinations that are newly enabled or had URL/key/canvas edited.
    for (id, dest) in desired {
        let unchanged = st
            .active_dests
            .get(&id)
            .is_some_and(|prev| destination_stream_params_equal(prev, &dest));
        if unchanged {
            continue;
        }

        if let Err(err) = StreamTargetUrl::parse_destination(&dest) {
            if st.active_dests.remove(&id).is_some() {
                st.manager.remove_destination(&id);
            }
            warn!(dest = %dest.name, error = %err, "Invalid live destination config");
            last_msg = Some(format!("{}: {err}", dest.name));
            continue;
        }

        // Lazily initialize the missing canvas encoder on demand if live started single-canvas.
        match dest.canvas {
            CanvasKind::Horizontal if st.enc_h.is_none() => {
                match create_stream_canvas_encoder(
                    gpu,
                    CanvasKind::Horizontal,
                    st.fps,
                    st.keyframe_secs,
                    st.requested_codec,
                    st.h_bitrate,
                    st.quality_preset,
                ) {
                    Ok((slot, spec)) => {
                        st.enc_h = Some(slot);
                        st.manager.register_canvas_spec(CanvasKind::Horizontal, spec);
                        info!("Lazily initialized 16:9 stream encoder while live");
                    }
                    Err(err) => {
                        error!(error = %err, "Failed to initialize 16:9 encoder while live");
                        last_msg = Some(format!("Error encoder 16:9: {err}"));
                        continue;
                    }
                }
            }
            CanvasKind::Vertical if st.enc_v.is_none() => {
                match create_stream_canvas_encoder(
                    gpu,
                    CanvasKind::Vertical,
                    st.fps,
                    st.keyframe_secs,
                    st.requested_codec,
                    st.v_bitrate,
                    st.quality_preset,
                ) {
                    Ok((slot, spec)) => {
                        st.enc_v = Some(slot);
                        st.manager.register_canvas_spec(CanvasKind::Vertical, spec);
                        info!("Lazily initialized 9:16 stream encoder while live");
                    }
                    Err(err) => {
                        error!(error = %err, "Failed to initialize 9:16 encoder while live");
                        last_msg = Some(format!("Error encoder 9:16: {err}"));
                        continue;
                    }
                }
            }
            _ => {}
        }

        match st.manager.add_or_restart_destination(dest.clone()) {
            Ok(()) => {
                let verb = if st.active_dests.contains_key(&id) {
                    "Reconectando"
                } else {
                    "Conectando"
                };
                info!(dest = %dest.name, canvas = ?dest.canvas, "Hot-synced live destination");
                last_msg = Some(format!("{verb} {}...", dest.name));
                st.active_dests.insert(id, dest);
            }
            Err(err) => {
                warn!(dest = %dest.name, error = %err, "Failed to hot-add destination");
                last_msg = Some(format!("{}: {err}", dest.name));
            }
        }
    }

    last_msg
}

pub(crate) fn start_streaming(
    gpu: &GpuContext,
    audio_engine: &AudioEngine,
    config: &StudioConfig,
) -> anyhow::Result<(ActiveStreaming, String)> {
    let enabled: Vec<_> = config
        .destinations
        .iter()
        .filter(|d| d.enabled)
        .cloned()
        .collect();
    if enabled.is_empty() {
        return Err(anyhow!(
            "Activa al menos un multistream antes de iniciar el directo"
        ));
    }

    for dest in &enabled {
        StreamTargetUrl::parse_destination(dest).map_err(|e| anyhow!("{}: {e}", dest.name))?;
    }

    let need_h = enabled.iter().any(|d| d.canvas == CanvasKind::Horizontal);
    let need_v = enabled.iter().any(|d| d.canvas == CanvasKind::Vertical);

    let fps = config.stream_profile.fps.clamp(30, 120);
    let keyframe_secs = config.stream_profile.keyframe_interval_secs.clamp(1, 4);
    let requested_codec = config.stream_profile.codec;
    let quality_preset = config.stream_profile.quality_preset;
    let h_bitrate = config.stream_profile.bitrate_kbps.clamp(1000, 30_000);
    let v_bitrate = config
        .stream_profile
        .vertical_bitrate_kbps
        .clamp(1000, 30_000);
    let audio_kbps = config.stream_profile.audio_bitrate_kbps.clamp(96, 192);

    let (enc_h, spec_h) = if need_h {
        let (slot, spec) = create_stream_canvas_encoder(
            gpu,
            CanvasKind::Horizontal,
            fps,
            keyframe_secs,
            requested_codec,
            h_bitrate,
            quality_preset,
        )?;
        (Some(slot), Some(spec))
    } else {
        (None, None)
    };

    let (enc_v, spec_v) = if need_v {
        let (slot, spec) = create_stream_canvas_encoder(
            gpu,
            CanvasKind::Vertical,
            fps,
            keyframe_secs,
            requested_codec,
            v_bitrate,
            quality_preset,
        )?;
        (Some(slot), Some(spec))
    } else {
        (None, None)
    };

    let vod_track_enabled = config
        .destinations
        .iter()
        .any(|d| d.platform == zlive_core::PlatformKind::Twitch);
    let dest_count = enabled.len();
    let active_dests: HashMap<String, DestinationConfig> = enabled
        .iter()
        .map(|d| (d.id.clone(), d.clone()))
        .collect();
    let (manager, audio_tx) = MultistreamManager::start(StreamStartConfig {
        destinations: enabled,
        horizontal: spec_h,
        vertical: spec_v,
        audio_bitrate_kbps: audio_kbps,
        audio_specific_config: default_audio_specific_config(),
        vod_track_enabled,
    })?;

    audio_engine.attach_stream_tap(AudioStreamTap {
        bitrate_bps: audio_kbps * 1000,
        vod_track_enabled,
        tx: audio_tx,
    });

    let layout_desc = match (enc_h.is_some(), enc_v.is_some()) {
        (true, true) => "16:9 + 9:16",
        (true, false) => "16:9",
        (false, true) => "9:16",
        (false, false) => "",
    };
    let banner = format!("Directo ({layout_desc}) · conectando {dest_count} multistream(s)...");
    info!(dest_count, layout_desc, "Started multistreaming pipeline");

    let gop_frames = (fps as u64 * keyframe_secs as u64).max(1);
    let st = ActiveStreaming {
        manager,
        enc_h,
        enc_v,
        active_dests,
        fps,
        keyframe_secs,
        requested_codec,
        quality_preset,
        h_bitrate,
        v_bitrate,
        pts_clock: WallClockPts::new(fps),
        frame_index: 0,
        gop_frames,
    };
    Ok((st, banner))
}

pub(crate) fn stop_recording_clean(
    gpu: &GpuContext,
    audio_engine: &AudioEngine,
    rec: ActiveRecording,
    replay: Option<&mut ActiveReplayBuffer>,
) -> String {
    audio_engine.detach_recording_tap();
    let fname = rec.saved_names();
    drop(rec);
    promote_replay_if_shared(gpu, replay);
    fname
}

pub(crate) fn start_recording(
    gpu: &GpuContext,
    audio_engine: &AudioEngine,
    config: &StudioConfig,
    mut streaming: Option<&mut ActiveStreaming>,
) -> anyhow::Result<(ActiveRecording, String)> {
    let fps = config.stream_profile.fps.clamp(30, 120);
    let (requested_codec, rate_control) = match config.record_profile.mode {
        RecordMode::IndependentCqp => (
            config.record_profile.codec,
            RateControlMode::Cqp {
                qp: config.record_profile.cqp,
            },
        ),
        RecordMode::SharedStreamEco => (
            config.stream_profile.codec,
            RateControlMode::Cbr {
                bitrate_kbps: config.stream_profile.bitrate_kbps,
            },
        ),
    };

    let canvases = config
        .record_profile
        .canvas_mode
        .canvases(config.viewport_mode);
    let keyframe_secs = 2u32;
    let track_count = if config.record_profile.multi_track_audio {
        MAX_RECORD_TRACKS
    } else {
        1
    };
    let gop_frames = (fps as u64 * keyframe_secs as u64).max(1);

    let mut tracks = Vec::with_capacity(canvases.len());
    let mut audio_txs = Vec::with_capacity(canvases.len());
    let mut labels = Vec::with_capacity(canvases.len());

    for &canvas in canvases {
        let (width, height) = canvas.dimensions();
        let enc_cfg = VideoEncoderConfig {
            width,
            height,
            fps,
            keyframe_interval_secs: keyframe_secs,
            codec: requested_codec,
            rate_control,
            quality_preset: config.record_profile.quality_preset,
            ten_bit: config.record_profile.mode == RecordMode::IndependentCqp
                && config.record_profile.ten_bit
                && requested_codec != VideoCodec::H264,
        };
        let out_path = next_recording_path(
            &config.record_profile.output_dir,
            canvas == CanvasKind::Vertical,
        );

        let eco_slot = if config.record_profile.mode == RecordMode::SharedStreamEco {
            streaming.as_deref_mut().and_then(|st| match canvas {
                CanvasKind::Horizontal => st.enc_h.as_mut(),
                CanvasKind::Vertical => st.enc_v.as_mut(),
            })
        } else {
            None
        };
        let (video_source, actual_codec, backend) = if let Some(slot) = eco_slot {
            slot.force_idr_next = true;
            (
                RecordingVideoSource::SharedFromStream,
                slot.codec,
                "Modo Eco (Compartido con directo)",
            )
        } else {
            let encoder = HardwareVideoEncoder::new(gpu, &enc_cfg)?;
            let actual_codec = encoder.actual_codec();
            let backend = encoder.backend_name();
            (
                RecordingVideoSource::Dedicated(encoder),
                actual_codec,
                backend,
            )
        };

        let (writer, audio_tx) = RecordingWriter::start(
            out_path.clone(),
            actual_codec,
            enc_cfg.width,
            enc_cfg.height,
            track_count,
        )?;
        info!(file = %out_path.display(), backend, canvas = ?canvas, "Started 60 Hz recording track");

        labels.push(format!("{backend} · {}", canvas.label()));
        audio_txs.push(audio_tx);
        tracks.push(RecordingTrack {
            canvas,
            video_source,
            writer,
            pts_clock: WallClockPts::new(fps),
            frame_index: 0,
            gop_frames,
            force_idr_next: true,
            fallback_enc_cfg: enc_cfg,
        });
    }

    let mut audio_fanout_join = None;
    let audio_tx = if audio_txs.len() == 1 {
        audio_txs
            .pop()
            .ok_or_else(|| anyhow!("missing single-track audio tx"))?
    } else {
        let (fanout_tx, fanout_rx) = std::sync::mpsc::sync_channel(256);
        audio_fanout_join = std::thread::Builder::new()
            .name("zlive-audio-fanout".to_string())
            .spawn(move || {
                while let Ok(pkt) = fanout_rx.recv() {
                    for (idx, tx) in audio_txs.iter().enumerate() {
                        if idx + 1 == audio_txs.len() {
                            let _ = tx.try_send(pkt);
                            break;
                        }
                        let _ = tx.try_send(pkt.clone());
                    }
                }
            })
            .ok();
        fanout_tx
    };

    audio_engine.attach_recording_tap(AudioRecordingTap {
        track_count,
        bitrate_bps: 192_000,
        tx: audio_tx,
    });

    let rec = ActiveRecording {
        tracks,
        audio_fanout_join,
    };
    Ok((rec, format!("{} -> grabando...", labels.join(" + "))))
}

pub(crate) fn start_replay_buffer(
    gpu: &GpuContext,
    audio_engine: &AudioEngine,
    config: &StudioConfig,
    recording: Option<&mut ActiveRecording>,
) -> anyhow::Result<(ActiveReplayBuffer, String)> {
    let fps = config.stream_profile.fps.clamp(30, 120);
    let target_secs = config.record_profile.replay_buffer_secs.clamp(15, 120);
    let keyframe_secs = 2u32;
    let requested_codec = config.record_profile.codec;
    let canvas = config
        .record_profile
        .canvas_mode
        .resolve_replay(config.viewport_mode);
    let (width, height) = canvas.dimensions();
    let enc_cfg = VideoEncoderConfig {
        width,
        height,
        fps,
        keyframe_interval_secs: keyframe_secs,
        codec: requested_codec,
        rate_control: RateControlMode::Cqp {
            qp: config.record_profile.cqp,
        },
        quality_preset: config.record_profile.quality_preset,
        ten_bit: config.record_profile.ten_bit && requested_codec != VideoCodec::H264,
    };
    let track_count = if config.record_profile.multi_track_audio {
        MAX_RECORD_TRACKS
    } else {
        1
    };

    // Share NVENC packets with an active recording track on the same canvas when available (0 extra NVENC session).
    let (video_source, actual_codec, msg) = if let Some(track) =
        recording.and_then(|r| r.tracks.iter_mut().find(|t| t.canvas == canvas))
    {
        track.force_idr_next = true;
        let rec_codec = track.fallback_enc_cfg.codec;
        (
            ReplayVideoSource::SharedFromRecording,
            rec_codec,
            format!("Búfer activo ({target_secs}s · compartido con grabación)"),
        )
    } else {
        let encoder = HardwareVideoEncoder::new(gpu, &enc_cfg)?;
        let actual_codec = encoder.actual_codec();
        let backend = encoder.backend_name();
        (
            ReplayVideoSource::Dedicated(encoder),
            actual_codec,
            format!("Búfer activo ({target_secs}s · {backend})"),
        )
    };

    let (writer, audio_tx) = ReplayBufferWriter::start(
        target_secs,
        actual_codec,
        enc_cfg.width,
        enc_cfg.height,
        track_count,
    )?;

    audio_engine.attach_replay_tap(AudioRecordingTap {
        track_count,
        bitrate_bps: 192_000,
        tx: audio_tx,
    });

    let gop_frames = (fps as u64 * keyframe_secs as u64).max(1);
    let rb = ActiveReplayBuffer {
        canvas,
        video_source,
        writer,
        pts_clock: WallClockPts::new(fps),
        frame_index: 0,
        gop_frames,
        force_idr_next: true,
        fallback_enc_cfg: enc_cfg,
    };
    Ok((rb, msg))
}

fn promote_replay_if_shared(gpu: &GpuContext, replay: Option<&mut ActiveReplayBuffer>) {
    let Some(rb) = replay else {
        return;
    };
    if matches!(rb.video_source, ReplayVideoSource::SharedFromRecording) {
        match HardwareVideoEncoder::new(gpu, &rb.fallback_enc_cfg) {
            Ok(enc) => {
                rb.video_source = ReplayVideoSource::Dedicated(enc);
                rb.force_idr_next = true;
                info!("Promoted Replay Buffer to dedicated encoder after recording stopped");
            }
            Err(err) => {
                warn!("Could not promote Replay Buffer encoder: {err:#}");
            }
        }
    }
}
