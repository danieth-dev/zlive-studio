use super::widgets::*;
use super::*;

impl StudioUiState {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn draw_control_room_module(
        &mut self,
        ui: &mut egui::Ui,
        config: &mut StudioConfig,
        recording_stats: &RecordingStats,
        replay_stats: &ReplayBufferStats,
        stream_stats: &StreamStats,
        telemetry: &EngineTelemetry,
        signals: &mut UiSignals,
    ) {
        let is_rec = recording_stats.active;
        let is_live = stream_stats.active;
        let is_replay = replay_stats.active;
        let active_dests = config.enabled_destination_count();

        // Contextual mini-toolbar: NVENC badge + Carpeta button
        ui.horizontal(|ui| {
            let badge = if telemetry.active_nvenc_sessions > 0 {
                format!("NVENC ×{}", telemetry.active_nvenc_sessions)
            } else {
                "NVENC DX11".to_string()
            };
            let (led_r, _) = ui.allocate_exact_size(Vec2::splat(7.0), Sense::hover());
            ui.painter().circle_filled(
                led_r.center(),
                3.2,
                if is_live || is_rec {
                    theme::LIVE_RED
                } else {
                    theme::OK_GREEN
                },
            );
            ui.label(theme::mono(badge, 10.5, theme::TEXT_SECONDARY));

            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if icon_label_button(
                    ui,
                    IconKind::Folder,
                    "Carpeta",
                    theme::TEXT_SECONDARY,
                    theme::TEXT_PRIMARY,
                    theme::BG_ELEVATED,
                    theme::BG_HOVER,
                    Stroke::new(1.0, theme::BORDER_SUBTLE),
                    vec2(0.0, 22.0),
                )
                .on_hover_text(&config.record_profile.output_dir)
                .clicked()
                {
                    signals.open_recordings_folder = true;
                }
            });
        });
        ui.add_space(10.0);

        let half_w = ((ui.available_width() - 10.0) * 0.5).max(80.0);

        // Two spacious 58px primary broadcast CTAs
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 10.0;

            let (stream_icon, stream_icon_col, stream_title, stream_sub, stream_fill, stream_stroke, stream_fg) =
                if is_live {
                    (
                        IconKind::StopSquare,
                        Color32::WHITE,
                        "Detener Directo".to_string(),
                        format!(
                            "{} · {}/{}",
                            format_duration(stream_stats.elapsed_secs),
                            stream_stats.live_count,
                            stream_stats.total_count
                        ),
                        theme::LIVE_RED,
                        Stroke::new(1.0, theme::LIVE_RED),
                        Color32::WHITE,
                    )
                } else if active_dests == 0 {
                    (
                        IconKind::Broadcast,
                        theme::ACCENT,
                        "Directo".to_string(),
                        "Sin multistreams".to_string(),
                        theme::BG_ELEVATED,
                        Stroke::new(1.0, theme::BORDER_STRONG),
                        theme::TEXT_PRIMARY,
                    )
                } else {
                    (
                        IconKind::Broadcast,
                        Color32::WHITE,
                        "Iniciar Directo".to_string(),
                        format!("{active_dests} multistream(s)"),
                        theme::ACCENT,
                        Stroke::new(1.0, theme::ACCENT_HOVER),
                        Color32::WHITE,
                    )
                };
            if draw_control_cta_with_icon_color(
                ui,
                vec2(half_w, 50.0),
                stream_icon,
                stream_icon_col,
                &stream_title,
                &stream_sub,
                stream_fg,
                stream_fill,
                stream_stroke,
            )
            .clicked()
            {
                signals.toggle_streaming = true;
            }

            let codec_tag = match config.record_profile.codec {
                VideoCodec::H264 => "H.264",
                VideoCodec::Hevc => "HEVC",
            };
            let canvases = config
                .record_profile
                .canvas_mode
                .canvases(config.viewport_mode);
            let canvas_tag = match canvases {
                [CanvasKind::Horizontal, CanvasKind::Vertical] => "16:9 + 9:16",
                [CanvasKind::Vertical] => "9:16",
                _ => "16:9",
            };
            let (rec_icon, rec_icon_col, rec_title, rec_sub, rec_fill, rec_stroke, rec_fg) =
                if is_rec {
                    (
                        IconKind::StopSquare,
                        Color32::WHITE,
                        "Detener Grab.".to_string(),
                        format!("{canvas_tag} · {}", format_duration(recording_stats.elapsed_secs)),
                        theme::LIVE_RED,
                        Stroke::new(1.0, theme::LIVE_RED),
                        Color32::WHITE,
                    )
                } else {
                    (
                        IconKind::RecordDot,
                        theme::LIVE_RED,
                        "Grabar".to_string(),
                        format!("{canvas_tag} · {codec_tag} · CQP {}", config.record_profile.cqp),
                        theme::BG_ELEVATED,
                        Stroke::new(1.0, theme::BORDER_STRONG),
                        theme::TEXT_PRIMARY,
                    )
                };
            if draw_control_cta_with_icon_color(
                ui,
                vec2(half_w, 50.0),
                rec_icon,
                rec_icon_col,
                &rec_title,
                &rec_sub,
                rec_fg,
                rec_fill,
                rec_stroke,
            )
            .clicked()
            {
                signals.toggle_recording = true;
            }
        });

        ui.add_space(5.0);
        // Compact recording/replay canvas selector:
        // - Dual viewport: 16:9 | 9:16 | Ambos (locked while recording or replay is active)
        // - Single viewport: fixed badge matching the active canvas
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            ui.label(
                RichText::new("Formato grab.:")
                    .size(11.0)
                    .color(theme::TEXT_MUTED),
            );
            if config.viewport_mode == ViewportMode::Dual {
                let can_change_canvas = !is_rec && !is_replay;
                ui.add_enabled_ui(can_change_canvas, |ui| {
                    for mode in [
                        RecordCanvasMode::Horizontal,
                        RecordCanvasMode::Vertical,
                        RecordCanvasMode::Both,
                    ] {
                        let active = config.record_profile.canvas_mode == mode;
                        let btn = egui::Button::new(if active {
                            theme::semibold(mode.short_label(), 11.0, theme::TEXT_PRIMARY)
                        } else {
                            RichText::new(mode.short_label())
                                .size(11.0)
                                .color(theme::TEXT_SECONDARY)
                        })
                        .fill(if active {
                            theme::BG_SEGMENT_ACTIVE
                        } else {
                            theme::BG_ELEVATED
                        })
                        .stroke(Stroke::new(
                            1.0,
                            if active {
                                theme::BORDER_STRONG
                            } else {
                                theme::BORDER_SUBTLE
                            },
                        ))
                        .min_size(vec2(0.0, 22.0));
                        if ui
                            .add(btn)
                            .on_hover_text(if can_change_canvas {
                                mode.label()
                            } else {
                                "Detén la grabación y el búfer de clips para cambiar el formato"
                            })
                            .clicked()
                        {
                            config.record_profile.canvas_mode = mode;
                            signals.config_dirty = true;
                        }
                    }
                });
            } else {
                let (fixed_short, fixed_tip) = match config.viewport_mode {
                    ViewportMode::VerticalOnly => (
                        "9:16",
                        "Lienzo Vertical activo. Cambia a vista Doble para grabar en 16:9 o Ambos.",
                    ),
                    ViewportMode::HorizontalOnly | ViewportMode::Dual => (
                        "16:9",
                        "Lienzo Horizontal activo. Cambia a vista Doble para grabar en 9:16 o Ambos.",
                    ),
                };
                egui::Frame::new()
                    .fill(theme::BG_ELEVATED)
                    .stroke(Stroke::new(1.0, theme::BORDER_SUBTLE))
                    .corner_radius(CornerRadius::same(4))
                    .inner_margin(Margin::symmetric(8, 3))
                    .show(ui, |ui| {
                        ui.label(theme::semibold(fixed_short, 11.0, theme::TEXT_SECONDARY));
                    })
                    .response
                    .on_hover_text(fixed_tip);
            }
        });

        ui.add_space(6.0);

        // Compact Replay Buffer row: toggle RAM buffer + instant Save Clip
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            let ram_mb = replay_stats.ram_bytes as f64 / (1024.0 * 1024.0);
            let target_s = config.record_profile.replay_buffer_secs.clamp(15, 120);
            let buf_label = if is_replay {
                format!("Búfer · {:.0}s · {:.0} MB", replay_stats.buffered_secs, ram_mb)
            } else {
                format!("Búfer · {target_s}s")
            };
            let (buf_fill, buf_stroke, buf_fg) = if is_replay {
                (
                    theme::OK_BG,
                    Stroke::new(1.0, theme::OK_GREEN),
                    theme::OK_GREEN,
                )
            } else {
                (
                    theme::BG_ELEVATED,
                    Stroke::new(1.0, theme::BORDER_SUBTLE),
                    theme::TEXT_SECONDARY,
                )
            };
            if ui
                .add_sized(
                    vec2(half_w, 28.0),
                    egui::Button::new(theme::semibold(&buf_label, 11.0, buf_fg))
                        .fill(buf_fill)
                        .stroke(buf_stroke)
                        .corner_radius(CornerRadius::same(6)),
                )
                .on_hover_text(if is_replay {
                    "Detener Replay Buffer en RAM"
                } else {
                    "Activar Replay Buffer en RAM para guardar clips al instante"
                })
                .clicked()
            {
                signals.toggle_replay_buffer = true;
            }

            let can_clip = is_replay && replay_stats.buffered_secs >= 1.5 && !replay_stats.saving;
            let clip_label = if replay_stats.saving {
                "Guardando clip..."
            } else {
                "Guardar Clip"
            };
            if ui
                .add_enabled(
                    can_clip,
                    egui::Button::new(theme::semibold(
                        clip_label,
                        11.0,
                        if can_clip {
                            theme::TEXT_PRIMARY
                        } else {
                            theme::TEXT_MUTED
                        },
                    ))
                    .min_size(vec2(half_w, 28.0))
                    .fill(if can_clip {
                        theme::ACCENT_SOFT
                    } else {
                        theme::BG_CARD
                    })
                    .stroke(Stroke::new(
                        1.0,
                        if can_clip {
                            theme::ACCENT
                        } else {
                            theme::BORDER_SUBTLE
                        },
                    ))
                    .corner_radius(CornerRadius::same(6)),
                )
                .on_disabled_hover_text("Activa el Búfer primero para guardar clips")
                .clicked()
            {
                signals.save_replay_clip = true;
            }
        });

        ui.add_space(6.0);

        let active_status: Option<(String, Color32)> = if is_live && is_rec {
            let mb = recording_stats.bytes_written as f64 / (1024.0 * 1024.0);
            Some((
                format!(
                    "↑ {} · REC {:.1} MB · {} drop",
                    format_kbps(stream_stats.total_kbps),
                    mb,
                    stream_stats.total_dropped_frames
                ),
                if stream_stats.total_dropped_frames > 0 {
                    theme::WARN_AMBER
                } else {
                    theme::OK_GREEN
                },
            ))
        } else if is_live {
            Some((
                format!(
                    "↑ {} · {} frames drop",
                    format_kbps(stream_stats.total_kbps),
                    stream_stats.total_dropped_frames
                ),
                if stream_stats.total_dropped_frames > 0 {
                    theme::WARN_AMBER
                } else {
                    theme::OK_GREEN
                },
            ))
        } else if is_rec {
            let mb = recording_stats.bytes_written as f64 / (1024.0 * 1024.0);
            Some((
                format!("{:.1} MB · {} frames", mb, recording_stats.video_frames),
                theme::OK_GREEN,
            ))
        } else {
            replay_stats
                .last_clip_summary
                .as_ref()
                .map(|summary| (summary.clone(), theme::OK_GREEN))
        };

        if let Some((status_text, status_color)) = active_status {
            egui::Frame::new()
                .fill(theme::BG_CARD)
                .stroke(Stroke::new(1.0, theme::BORDER_SUBTLE))
                .corner_radius(CornerRadius::same(6))
                .inner_margin(Margin::symmetric(9, 6))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.add(
                            egui::Label::new(theme::mono(&status_text, 10.5, status_color))
                                .truncate(),
                        )
                        .on_hover_text(&status_text);
                    });
                });
        }

        let active_err = recording_stats
            .last_error
            .as_deref()
            .or(replay_stats.last_error.as_deref())
            .or_else(|| {
                stream_stats
                    .destinations
                    .iter()
                    .find_map(|d| d.last_error.as_deref())
            });
        if let Some(err) = active_err {
            ui.add_space(4.0);
            ui.add(
                egui::Label::new(RichText::new(err).size(10.5).color(theme::LIVE_RED)).truncate(),
            )
            .on_hover_text(err);
        }
    }

    pub(super) fn draw_close_confirm_modal(
        &mut self,
        ctx: &egui::Context,
        stream_active: bool,
        recording_active: bool,
        signals: &mut UiSignals,
    ) {
        let mut close_modal = false;
        let what = match (stream_active, recording_active) {
            (true, true) => "hay un directo y una grabación activos",
            (true, false) => "hay un directo en vivo activo",
            (false, true) => "hay una grabación en curso",
            (false, false) => "no hay sesiones activas",
        };

        let (should_close, _) = show_studio_modal(
            ctx,
            "modal_close_confirm",
            "¿Detener y cerrar ZLive?",
            410.0,
            |ui| {
                ui.label(
                    RichText::new(format!(
                        "Actualmente {what}. Si cierras la ventana ahora, se detendrán de forma ordenada y se guardará el archivo fMP4."
                    ))
                    .size(12.0)
                    .color(theme::TEXT_SECONDARY),
                );
                ui.add_space(16.0);
                ui.horizontal(|ui| {
                    if ui
                        .add(
                            egui::Button::new(theme::semibold(
                                "Seguir en ZLive",
                                12.0,
                                theme::TEXT_PRIMARY,
                            ))
                            .fill(theme::BG_ELEVATED)
                            .stroke(Stroke::new(1.0, theme::BORDER_STRONG))
                            .min_size(Vec2::new(156.0, 34.0)),
                        )
                        .clicked()
                    {
                        close_modal = true;
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui
                            .add(
                                egui::Button::new(theme::semibold(
                                    "Detener y cerrar",
                                    12.0,
                                    Color32::WHITE,
                                ))
                                .fill(theme::LIVE_RED)
                                .stroke(Stroke::NONE)
                                .min_size(Vec2::new(156.0, 34.0)),
                            )
                            .clicked()
                        {
                            signals.confirm_force_close = true;
                            close_modal = true;
                        }
                    });
                });
            },
        );

        self.show_close_confirm = !(close_modal || should_close);
    }
}
