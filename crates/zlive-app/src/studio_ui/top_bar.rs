use super::widgets::*;
use super::*;

impl StudioUiState {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn draw_top_bar(
        &mut self,
        ui: &mut egui::Ui,
        config: &mut StudioConfig,
        history: &mut UndoStack<StudioConfig>,
        recording_stats: &RecordingStats,
        replay_stats: &ReplayBufferStats,
        stream_stats: &StreamStats,
        telemetry: &EngineTelemetry,
        signals: &mut UiSignals,
    ) {
        ui.horizontal_centered(|ui| {
            ui.spacing_mut().item_spacing.x = 7.0;

            let top_bar_rect = ui.max_rect();
            let center_switcher = top_bar_rect.width() >= 1120.0;
            let mut draw_viewport_switcher = |ui: &mut egui::Ui| {
                egui::Frame::new()
                    .fill(theme::BG_CANVAS)
                    .stroke(Stroke::new(1.0, theme::BORDER_SUBTLE))
                    .corner_radius(CornerRadius::same(7))
                    .inner_margin(Margin::symmetric(3, 2))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 2.0;
                            let dual_active = config.viewport_mode == ViewportMode::Dual;
                            let dual_btn = egui::Button::new(if dual_active {
                                theme::semibold("Doble", 11.5, theme::TEXT_PRIMARY)
                            } else {
                                RichText::new("Doble")
                                    .size(11.5)
                                    .color(theme::TEXT_SECONDARY)
                            })
                            .fill(if dual_active {
                                theme::BG_SEGMENT_ACTIVE
                            } else {
                                Color32::TRANSPARENT
                            })
                            .stroke(if dual_active {
                                Stroke::new(1.0, theme::BORDER_STRONG)
                            } else {
                                Stroke::NONE
                            })
                            .min_size(Vec2::new(0.0, 22.0));
                            if ui
                                .add(dual_btn)
                                .on_hover_text("Mostrar lienzos Horizontal y Vertical")
                                .clicked()
                            {
                                self.switch_viewport_mode(
                                    config,
                                    ViewportMode::Dual,
                                    None,
                                    recording_stats.active || replay_stats.active,
                                    signals,
                                );
                            }

                            for (mode, icon, canvas, tooltip) in [
                                (
                                    ViewportMode::HorizontalOnly,
                                    IconKind::CanvasHorizontal,
                                    CanvasKind::Horizontal,
                                    "Solo lienzo Horizontal (16:9)",
                                ),
                                (
                                    ViewportMode::VerticalOnly,
                                    IconKind::CanvasVertical,
                                    CanvasKind::Vertical,
                                    "Solo lienzo Vertical (9:16)",
                                ),
                            ] {
                                let active = config.viewport_mode == mode;
                                let resp = icon_button(
                                    ui,
                                    icon,
                                    vec2(26.0, 22.0),
                                    if active {
                                        theme::TEXT_PRIMARY
                                    } else {
                                        theme::TEXT_SECONDARY
                                    },
                                    theme::TEXT_PRIMARY,
                                    if active {
                                        theme::BG_SEGMENT_ACTIVE
                                    } else {
                                        Color32::TRANSPARENT
                                    },
                                    theme::BG_HOVER,
                                    if active {
                                        Stroke::new(1.0, theme::BORDER_STRONG)
                                    } else {
                                        Stroke::NONE
                                    },
                                    tooltip,
                                );
                                if resp.clicked() {
                                    self.switch_viewport_mode(
                                        config,
                                        mode,
                                        Some(canvas),
                                        recording_stats.active || replay_stats.active,
                                        signals,
                                    );
                                }
                            }
                        });
                    });
            };

            if center_switcher {
                let sw_w = 122.0;
                let center_r = Rect::from_center_size(
                    top_bar_rect.center(),
                    vec2(sw_w, top_bar_rect.height()),
                );
                ui.scope_builder(egui::UiBuilder::new().max_rect(center_r), |ui| {
                    ui.horizontal_centered(|ui| {
                        draw_viewport_switcher(ui);
                    });
                });
            } else {
                draw_viewport_switcher(ui);
            }

            // On-Air & Recording tally badges
            if stream_stats.active {
                let any_live = stream_stats.live_count > 0;
                let any_issue = stream_stats.destinations.iter().any(|d| {
                    matches!(
                        d.state,
                        DestinationConnectionState::Reconnecting
                            | DestinationConnectionState::Error
                    )
                });
                let (bg, border, text_col) = if any_live && !any_issue {
                    (theme::LIVE_BG, theme::LIVE_RED, theme::LIVE_RED)
                } else {
                    (theme::WARN_BG, theme::WARN_AMBER, theme::WARN_AMBER)
                };
                egui::Frame::new()
                    .fill(bg)
                    .stroke(Stroke::new(1.0, border))
                    .corner_radius(CornerRadius::same(6))
                    .inner_margin(Margin::symmetric(8, 3))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 5.0;
                            let (dot_r, _) =
                                ui.allocate_exact_size(Vec2::splat(7.0), Sense::hover());
                            ui.painter().circle_filled(dot_r.center(), 3.3, text_col);
                            let label = if any_live {
                                format!(
                                    "LIVE {} · {}/{} · {}",
                                    format_duration(stream_stats.elapsed_secs),
                                    stream_stats.live_count,
                                    stream_stats.total_count,
                                    format_kbps(stream_stats.total_kbps)
                                )
                            } else {
                                format!(
                                    "CONECTANDO {}/{}",
                                    stream_stats.live_count, stream_stats.total_count
                                )
                            };
                            ui.label(theme::semibold(label, 11.0, text_col));
                        });
                    });
            }

            if recording_stats.active {
                egui::Frame::new()
                    .fill(theme::LIVE_BG)
                    .stroke(Stroke::new(1.0, theme::LIVE_RED))
                    .corner_radius(CornerRadius::same(6))
                    .inner_margin(Margin::symmetric(8, 3))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 5.0;
                            let (dot_r, _) =
                                ui.allocate_exact_size(Vec2::splat(7.0), Sense::hover());
                            ui.painter()
                                .circle_filled(dot_r.center(), 3.3, theme::LIVE_RED);
                            ui.label(theme::semibold(
                                format!(
                                    "REC {} · {:.0} MB",
                                    format_duration(recording_stats.elapsed_secs),
                                    recording_stats.bytes_written as f64 / (1024.0 * 1024.0)
                                ),
                                11.0,
                                theme::LIVE_RED,
                            ));
                        });
                    });
            }

            // Right: Ajustes + Paneles + Lock + Undo/Redo + Telemetry Pill
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 6.0;

                if icon_label_button(
                    ui,
                    IconKind::Settings,
                    "Ajustes",
                    theme::TEXT_SECONDARY,
                    theme::TEXT_PRIMARY,
                    theme::BG_ELEVATED,
                    theme::BG_HOVER,
                    Stroke::new(1.0, theme::BORDER_STRONG),
                    vec2(0.0, 26.0),
                )
                .clicked()
                {
                    self.show_settings = true;
                    signals.refresh_audio_devices = true;
                }

                // Paneles menu button with painted vector Menu icon
                let mb = ui.menu_button(
                    RichText::new("     Paneles").size(12.0).color(theme::TEXT_PRIMARY),
                    |ui| {
                        ui.set_min_width(220.0);
                        ui.label(theme::semibold("Paneles acoplables", 11.5, theme::TEXT_MUTED));
                        ui.add_space(2.0);
                        for pane in StudioPane::ALL_DOCKS {
                            let mut open = is_pane_open(&self.dock_state, pane);
                            if ui.checkbox(&mut open, pane.title()).changed() {
                                toggle_pane(&mut self.dock_state, pane);
                                self.dock_layout_dirty = true;
                            }
                        }
                        let mut insp_open =
                            self.right_sidebar_tab == Some(super::RightSidebarTab::Inspector);
                        if ui.checkbox(&mut insp_open, "Inspector (Ctrl+I)").changed() {
                            self.set_inspector_open(insp_open, config, signals);
                        }
                        ui.separator();
                        if ui
                            .checkbox(&mut config.dock_locked, "Bloquear paneles")
                            .on_hover_text(
                                "Impide mover, desacoplar o cerrar paneles accidentalmente durante el directo",
                            )
                            .changed()
                        {
                            signals.config_dirty = true;
                        }
                        if ui.button("Restablecer diseño").clicked() {
                            self.reset_dock_layout_for_mode(config.viewport_mode);
                            config.audio_mixer_vertical = true;
                            config.dock_locked = false;
                            config.inspector_pinned = false;
                            signals.config_dirty = true;
                            ui.close();
                        }
                    },
                );
                let menu_icon_r = Rect::from_center_size(
                    pos2(mb.response.rect.left() + 14.0, mb.response.rect.center().y),
                    Vec2::splat(13.0),
                );
                paint_icon(ui.painter(), menu_icon_r, IconKind::Menu, theme::TEXT_SECONDARY);

                let locked = config.dock_locked;
                if icon_label_button(
                    ui,
                    if locked {
                        IconKind::Lock
                    } else {
                        IconKind::Unlock
                    },
                    if locked { "Fijo" } else { "Libre" },
                    if locked {
                        theme::WARN_AMBER
                    } else {
                        theme::TEXT_SECONDARY
                    },
                    if locked {
                        theme::WARN_AMBER
                    } else {
                        theme::TEXT_SECONDARY
                    },
                    if locked {
                        theme::WARN_BG
                    } else {
                        theme::BG_ELEVATED
                    },
                    if locked {
                        theme::WARN_BG
                    } else {
                        theme::BG_HOVER
                    },
                    Stroke::new(
                        1.0,
                        if locked {
                            theme::WARN_AMBER
                        } else {
                            theme::BORDER_SUBTLE
                        },
                    ),
                    vec2(0.0, 26.0),
                )
                .on_hover_text("Bloquear o desbloquear el movimiento/redimensionamiento de paneles")
                .clicked()
                {
                    config.dock_locked = !config.dock_locked;
                    signals.config_dirty = true;
                }

                if ui
                    .add_enabled_ui(history.can_redo(), |ui| {
                        icon_button(
                            ui,
                            IconKind::Redo,
                            vec2(26.0, 26.0),
                            theme::TEXT_SECONDARY,
                            theme::TEXT_PRIMARY,
                            theme::BG_ELEVATED,
                            theme::BG_HOVER,
                            Stroke::new(1.0, theme::BORDER_SUBTLE),
                            "Rehacer (Ctrl+Y)",
                        )
                    })
                    .inner
                    .clicked()
                    && history.redo(config)
                {
                    signals.config_dirty = true;
                }
                if ui
                    .add_enabled_ui(history.can_undo(), |ui| {
                        icon_button(
                            ui,
                            IconKind::Undo,
                            vec2(26.0, 26.0),
                            theme::TEXT_SECONDARY,
                            theme::TEXT_PRIMARY,
                            theme::BG_ELEVATED,
                            theme::BG_HOVER,
                            Stroke::new(1.0, theme::BORDER_SUBTLE),
                            "Deshacer (Ctrl+Z)",
                        )
                    })
                    .inner
                    .clicked()
                    && history.undo(config)
                {
                    signals.config_dirty = true;
                }

                // Clickable Telemetry Health Pill -> "Salud y Encoders" live popover
                if ui.available_width() > 220.0 {
                    let has_error = stream_stats
                        .destinations
                        .iter()
                        .any(|d| d.state == DestinationConnectionState::Error)
                        || recording_stats.last_error.is_some();
                    let has_warning = telemetry.dropped_frames > 0
                        || stream_stats
                            .destinations
                            .iter()
                            .any(|d| d.state == DestinationConnectionState::Reconnecting);
                    let (health_label, health_col) = if has_error {
                        ("Error", theme::LIVE_RED)
                    } else if has_warning {
                        ("Atención", theme::WARN_AMBER)
                    } else {
                        ("Óptimo", theme::OK_GREEN)
                    };

                    let mut telem = format!(
                        "{:.0} fps | {:.2} ms | {:.0} MB",
                        telemetry.compositor_fps,
                        telemetry.gpu_frame_ms,
                        telemetry.process_ram_mb,
                    );
                    if telemetry.dropped_frames > 0 {
                        telem.push_str(&format!(" | {} drop", telemetry.dropped_frames));
                    }
                    if ui.available_width() > 260.0 {
                        let rec_tag = match config.record_profile.mode {
                            RecordMode::IndependentCqp => {
                                if config.record_profile.multi_track_audio {
                                    "48 kHz · 4p fMP4"
                                } else {
                                    "48 kHz · 1p fMP4"
                                }
                            }
                            RecordMode::SharedStreamEco => "48 kHz · Eco fMP4",
                        };
                        telem.push_str(&format!(" | {rec_tag}"));
                    }
                    if ui.available_width() > 110.0 {
                        telem.push_str(&format!(" | {}", short_gpu_name(&telemetry.gpu_name)));
                    }

                    let mb = ui.menu_button(
                        theme::mono(
                            format!("    {telem}"),
                            10.5,
                            if has_error {
                                theme::LIVE_RED
                            } else if has_warning {
                                theme::WARN_AMBER
                            } else {
                                theme::TEXT_SECONDARY
                            },
                        ),
                        |ui| {
                            ui.set_min_width(310.0);
                            ui.horizontal(|ui| {
                                ui.label(theme::semibold(
                                    "Salud y Encoders",
                                    12.5,
                                    theme::TEXT_PRIMARY,
                                ));
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        ui.label(theme::semibold(health_label, 11.0, health_col));
                                        let (dr, _) = ui
                                            .allocate_exact_size(Vec2::splat(8.0), Sense::hover());
                                        ui.painter().circle_filled(dr.center(), 3.5, health_col);
                                    },
                                );
                            });
                            ui.separator();

                            // GPU & Compositor stats
                            egui::Grid::new("health_gpu_grid")
                                .num_columns(2)
                                .spacing([12.0, 3.0])
                                .show(ui, |ui| {
                                    ui.label(
                                        RichText::new("GPU").size(11.0).color(theme::TEXT_MUTED),
                                    );
                                    ui.label(theme::mono(
                                        format!(
                                            "{} ({} MB VRAM)",
                                            short_gpu_name(&telemetry.gpu_name),
                                            telemetry.gpu_vram_mb
                                        ),
                                        10.5,
                                        theme::TEXT_PRIMARY,
                                    ));
                                    ui.end_row();

                                    ui.label(
                                        RichText::new("Compositor")
                                            .size(11.0)
                                            .color(theme::TEXT_MUTED),
                                    );
                                    let vista = match config.viewport_mode {
                                        ViewportMode::Dual => "Doble",
                                        ViewportMode::HorizontalOnly => "16:9",
                                        ViewportMode::VerticalOnly => "9:16",
                                    };
                                    ui.label(theme::mono(
                                        format!(
                                            "{:.1} fps · {:.2} ms · 48 kHz · Vista {vista}",
                                            telemetry.compositor_fps,
                                            telemetry.gpu_frame_ms,
                                        ),
                                        10.5,
                                        theme::TEXT_PRIMARY,
                                    ));
                                    ui.end_row();

                                    ui.label(
                                        RichText::new("Sesiones NVENC")
                                            .size(11.0)
                                            .color(theme::TEXT_MUTED),
                                    );
                                    ui.label(theme::mono(
                                        format!(
                                            "{} activas · {} frames perdidos",
                                            telemetry.active_nvenc_sessions,
                                            telemetry.dropped_frames
                                        ),
                                        10.5,
                                        if telemetry.dropped_frames > 0 {
                                            theme::WARN_AMBER
                                        } else {
                                            theme::OK_GREEN
                                        },
                                    ));
                                    ui.end_row();
                                });

                            ui.add_space(4.0);
                            ui.separator();

                            // Recording & Replay Buffer
                            ui.label(theme::semibold(
                                "Grabación y Búfer",
                                11.0,
                                theme::TEXT_SECONDARY,
                            ));
                            if recording_stats.active {
                                let mb = recording_stats.bytes_written as f64 / (1024.0 * 1024.0);
                                ui.label(theme::mono(
                                    format!(
                                        "REC · {} · {:.1} MB · {}",
                                        format_duration(recording_stats.elapsed_secs),
                                        mb,
                                        format_kbps(telemetry.record_kbps)
                                    ),
                                    10.5,
                                    theme::LIVE_RED,
                                ));
                            } else {
                                ui.label(
                                    RichText::new("Grabación: en reposo")
                                        .size(10.5)
                                        .color(theme::TEXT_MUTED),
                                );
                            }
                            if replay_stats.active {
                                let rmb = replay_stats.ram_bytes as f64 / (1024.0 * 1024.0);
                                ui.label(theme::mono(
                                    format!(
                                        "Búfer RAM · {:.0}s/{}s · {:.1} MB · {} clips",
                                        replay_stats.buffered_secs,
                                        replay_stats.target_secs,
                                        rmb,
                                        replay_stats.clips_saved
                                    ),
                                    10.5,
                                    theme::OK_GREEN,
                                ));
                            } else {
                                ui.label(
                                    RichText::new("Replay Buffer: inactivo")
                                        .size(10.5)
                                        .color(theme::TEXT_MUTED),
                                );
                            }

                            ui.add_space(4.0);
                            ui.separator();

                            // Active Multistreams breakdown
                            ui.label(theme::semibold(
                                "Salidas Multistream",
                                11.0,
                                theme::TEXT_SECONDARY,
                            ));
                            if stream_stats.active && !stream_stats.destinations.is_empty() {
                                for d in &stream_stats.destinations {
                                    let (st_txt, st_col) = match d.state {
                                        DestinationConnectionState::Live => {
                                            ("Vivo", theme::OK_GREEN)
                                        }
                                        DestinationConnectionState::Connecting => {
                                            ("Conectando", theme::GAME_CYAN)
                                        }
                                        DestinationConnectionState::Reconnecting => {
                                            ("Reintento", theme::WARN_AMBER)
                                        }
                                        DestinationConnectionState::Error => {
                                            ("Error", theme::LIVE_RED)
                                        }
                                        DestinationConnectionState::Idle => {
                                            ("Detenido", theme::TEXT_MUTED)
                                        }
                                    };
                                    ui.horizontal(|ui| {
                                        ui.label(theme::semibold(
                                            truncate(&d.name, 14),
                                            10.5,
                                            theme::TEXT_PRIMARY,
                                        ));
                                        ui.with_layout(
                                            egui::Layout::right_to_left(egui::Align::Center),
                                            |ui| {
                                                let rtt_s = if d.rtt_ms > 0 {
                                                    format!(" · {} ms", d.rtt_ms)
                                                } else {
                                                    String::new()
                                                };
                                                let q_s = if d.queued_video_frames > 0 {
                                                    format!(" · cola {}f", d.queued_video_frames)
                                                } else {
                                                    String::new()
                                                };
                                                ui.label(theme::mono(
                                                    format!(
                                                        "{st_txt} · {}{rtt_s}{q_s} · {} drop",
                                                        format_kbps(d.bitrate_kbps),
                                                        d.dropped_frames
                                                    ),
                                                    10.0,
                                                    st_col,
                                                ));
                                            },
                                        );
                                    });
                                }
                            } else {
                                ui.label(
                                    RichText::new("Sin emisiones activas (0 sesiones RTMP)")
                                        .size(10.5)
                                        .color(theme::TEXT_MUTED),
                                );
                            }
                        },
                    );
                    ui.painter().circle_filled(
                        pos2(mb.response.rect.left() + 11.0, mb.response.rect.center().y),
                        3.2,
                        health_col,
                    );
                    mb.response
                        .on_hover_text("Clic para abrir Salud y Encoders en vivo");
                }
            });
        });
    }

    fn switch_viewport_mode(
        &mut self,
        config: &mut StudioConfig,
        mode: ViewportMode,
        canvas: Option<CanvasKind>,
        lock_record_canvas: bool,
        signals: &mut UiSignals,
    ) {
        let prev_mode = config.viewport_mode;
        config.viewport_mode = mode;
        if let Some(c) = canvas {
            self.active_canvas = c;
        }
        if prev_mode != mode {
            if !lock_record_canvas {
                config.record_profile.canvas_mode = match mode {
                    ViewportMode::HorizontalOnly | ViewportMode::Dual => {
                        RecordCanvasMode::Horizontal
                    }
                    ViewportMode::VerticalOnly => RecordCanvasMode::Vertical,
                };
            }
            let next_dock = self
                .dock_cache_slot_mut(mode)
                .take()
                .unwrap_or_else(|| crate::dock::load_dock_state_for_mode(config, mode));
            let prev_dock = std::mem::replace(&mut self.dock_state, next_dock);
            *self.dock_cache_slot_mut(prev_mode) = Some(prev_dock);
            self.last_dock_fingerprint = crate::dock::dock_layout_fingerprint(&self.dock_state);
            self.dock_layout_dirty = false;
        }
        signals.config_dirty = true;
    }
}
