use super::widgets::*;
use super::*;

impl StudioUiState {
    pub(super) fn draw_audio_module(
        &mut self,
        ui: &mut egui::Ui,
        config: &mut StudioConfig,
        audio_engine: &AudioEngine,
        signals: &mut UiSignals,
    ) {
        // Contextual mini-toolbar: specs + Horizontal/Vertical OBS 31 toggle + +App WASAPI
        ui.horizontal(|ui| {
            ui.label(theme::mono("48 kHz", 10.5, theme::TEXT_SECONDARY));
            ui.label(
                RichText::new("· LIVE = Directo · 1–4 = MP4")
                    .size(10.5)
                    .color(theme::TEXT_MUTED),
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                let add_btn = icon_button(
                    ui,
                    IconKind::Plus,
                    vec2(22.0, 22.0),
                    if self.show_add_audio_app_modal {
                        theme::TEXT_PRIMARY
                    } else {
                        theme::TEXT_SECONDARY
                    },
                    theme::TEXT_PRIMARY,
                    if self.show_add_audio_app_modal {
                        theme::BG_SEGMENT_ACTIVE
                    } else {
                        theme::BG_ELEVATED
                    },
                    theme::BG_HOVER,
                    Stroke::new(1.0, theme::BORDER_STRONG),
                    "Añadir fuente de audio",
                );
                if add_btn.clicked() {
                    if self.show_add_audio_app_modal {
                        self.show_add_audio_app_modal = false;
                        self.add_audio_submenu = None;
                    } else {
                        signals.refresh_audio_apps = true;
                        self.audio_app_search.clear();
                        self.show_add_audio_app_modal = true;
                        self.add_audio_submenu = None;
                        self.add_audio_anchor = Some(add_btn.rect);
                        self.add_audio_opened_this_frame = true;
                    }
                }
                if icon_button(
                    ui,
                    if self.audio_mixer_vertical {
                        IconKind::LayoutHorizontal
                    } else {
                        IconKind::LayoutVertical
                    },
                    vec2(22.0, 22.0),
                    theme::TEXT_SECONDARY,
                    theme::TEXT_PRIMARY,
                    theme::BG_ELEVATED,
                    theme::BG_HOVER,
                    Stroke::new(1.0, theme::BORDER_SUBTLE),
                    if self.audio_mixer_vertical {
                        "Vista horizontal de canales"
                    } else {
                        "Vista vertical de consola (OBS 31)"
                    },
                )
                .clicked()
                {
                    self.audio_mixer_vertical = !self.audio_mixer_vertical;
                    config.audio_mixer_vertical = self.audio_mixer_vertical;
                    signals.config_dirty = true;
                }
            });
        });
        ui.add_space(6.0);

        let mut remove_idx: Option<usize> = None;
        let mut card_rects: Vec<Rect> = Vec::with_capacity(config.audio_channels.len());

        if config.audio_channels.is_empty() {
            ui.add_space(16.0);
            ui.vertical_centered(|ui| {
                ui.label(
                    RichText::new(
                        "Sin canales de audio.\nPulsa «+» para añadir micrófono, audio del sistema o una app.",
                    )
                    .size(11.5)
                    .color(theme::TEXT_MUTED),
                );
            });
            return;
        }

        self.last_audio_strip_rects.clear();
        if self.audio_mixer_vertical {
            let strip_h = (ui.available_height() - 8.0).max(140.0);
            egui::ScrollArea::horizontal()
                .id_salt("audio_console_vscroll")
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 10.0;
                        for (idx, ch) in config.audio_channels.iter_mut().enumerate() {
                            let is_dragging = self.dragging_audio_channel_idx == Some(idx);
                            let ch_icon = match ch.kind {
                                AudioSourceKind::Microphone { .. } => {
                                    if ch.muted {
                                        IconKind::MicOff
                                    } else {
                                        IconKind::Mic
                                    }
                                }
                                AudioSourceKind::SystemAudio { .. } => {
                                    if ch.muted {
                                        IconKind::SpeakerOff
                                    } else {
                                        IconKind::Speaker
                                    }
                                }
                                AudioSourceKind::Application { .. }
                                | AudioSourceKind::GameGroup { .. } => IconKind::AppAudio,
                                AudioSourceKind::Tts => IconKind::Chat,
                            };

                            let frame_resp = egui::Frame::new()
                                .fill(theme::BG_ELEVATED)
                                .stroke(Stroke::new(
                                    1.0,
                                    if is_dragging {
                                        theme::ACCENT
                                    } else if ch.muted {
                                        theme::LIVE_RED.linear_multiply(0.55)
                                    } else {
                                        theme::BORDER_SUBTLE
                                    },
                                ))
                                .corner_radius(CornerRadius::same(8))
                                .inner_margin(Margin::symmetric(8, 4))
                                .show(ui, |ui| {
                                    ui.set_width(142.0);
                                    ui.set_min_height((strip_h - 14.0).max(168.0));
                                    ui.vertical(|ui| {
                                        ui.spacing_mut().item_spacing.y = 3.0;
                                        // 1. Header: Grip + icon + name + close
                                        ui.horizontal(|ui| {
                                            ui.spacing_mut().item_spacing.x = 4.0;
                                            let (grip_r, grip_resp) = ui.allocate_exact_size(
                                                vec2(10.0, 14.0),
                                                Sense::click_and_drag(),
                                            );
                                            if grip_resp.hovered() || is_dragging {
                                                ui.ctx().set_cursor_icon(if is_dragging {
                                                    egui::CursorIcon::Grabbing
                                                } else {
                                                    egui::CursorIcon::Grab
                                                });
                                            }
                                            if grip_resp.drag_started() {
                                                self.dragging_audio_channel_idx = Some(idx);
                                            }
                                            paint_icon(
                                                ui.painter(),
                                                grip_r,
                                                IconKind::Grip,
                                                if is_dragging || grip_resp.hovered() {
                                                    theme::TEXT_PRIMARY
                                                } else {
                                                    theme::TEXT_MUTED
                                                },
                                            );
                                            grip_resp.on_hover_text("Arrastra para reordenar");

                                            let (ir, _) = ui.allocate_exact_size(
                                                Vec2::splat(12.0),
                                                Sense::hover(),
                                            );
                                            paint_icon(
                                                ui.painter(),
                                                ir,
                                                ch_icon,
                                                if ch.muted {
                                                    theme::LIVE_RED
                                                } else {
                                                    theme::TEXT_SECONDARY
                                                },
                                            );
                                            if self.renaming_audio_id.as_deref() == Some(ch.id.as_str()) {
                                                let edit_w = (ui.available_width() - 18.0).max(56.0);
                                                let mut resp_opt = None;
                                                egui::Frame::new()
                                                    .fill(theme::ACCENT_SOFT)
                                                    .stroke(Stroke::NONE)
                                                    .corner_radius(CornerRadius::same(4))
                                                    .inner_margin(Margin::symmetric(5, 2))
                                                    .show(ui, |ui| {
                                                        resp_opt = Some(
                                                            ui.add(
                                                                egui::TextEdit::singleline(
                                                                    &mut self.rename_buffer,
                                                                )
                                                                .frame(egui::Frame::NONE)
                                                                .desired_width(edit_w),
                                                            ),
                                                        );
                                                    });
                                                let resp = resp_opt.unwrap();
                                                if self.rename_needs_focus {
                                                    resp.request_focus();
                                                    self.rename_needs_focus = false;
                                                }
                                                let esc = ui.input(|i| i.key_pressed(egui::Key::Escape));
                                                let enter = ui.input(|i| i.key_pressed(egui::Key::Enter));
                                                if esc {
                                                    if !self.rename_original.is_empty() {
                                                        ch.name = self.rename_original.clone();
                                                        signals.config_dirty = true;
                                                    }
                                                    self.renaming_audio_id = None;
                                                    self.rename_saved_badge = None;
                                                } else {
                                                    if resp.changed() {
                                                        let trimmed = self.rename_buffer.trim().to_string();
                                                        if !trimmed.is_empty() && trimmed != ch.name {
                                                            ch.name = trimmed;
                                                            signals.config_dirty = true;
                                                            self.rename_saved_badge = Some((
                                                                ch.id.clone(),
                                                                std::time::Instant::now(),
                                                            ));
                                                        }
                                                    }
                                                    if enter || resp.lost_focus() {
                                                        self.renaming_audio_id = None;
                                                    }
                                                }
                                            } else {
                                                let lbl_resp = ui
                                                    .add(
                                                        egui::Label::new(theme::semibold(
                                                            truncate(&ch.name, 13),
                                                            11.0,
                                                            if ch.muted {
                                                                theme::TEXT_MUTED
                                                            } else {
                                                                theme::TEXT_PRIMARY
                                                            },
                                                        ))
                                                        .truncate()
                                                        .sense(Sense::click()),
                                                    )
                                                    .on_hover_text("Doble clic para renombrar");
                                                if lbl_resp.double_clicked() {
                                                    self.renaming_audio_id = Some(ch.id.clone());
                                                    self.renaming_scene_id = None;
                                                    self.renaming_layer_id = None;
                                                    self.rename_buffer = ch.name.clone();
                                                    self.rename_original = ch.name.clone();
                                                    self.rename_needs_focus = true;
                                                }
                                                if self.is_rename_saved_recent(ui.ctx(), &ch.id) {
                                                    let (chk_r, _) = ui.allocate_exact_size(
                                                        Vec2::splat(11.0),
                                                        Sense::hover(),
                                                    );
                                                    paint_icon(
                                                        ui.painter(),
                                                        chk_r,
                                                        IconKind::Check,
                                                        theme::OK_GREEN,
                                                    );
                                                }
                                            }
                                            ui.with_layout(
                                                egui::Layout::right_to_left(egui::Align::Center),
                                                |ui| {
                                                    if icon_button(
                                                        ui,
                                                        IconKind::Close,
                                                        vec2(14.0, 14.0),
                                                        theme::TEXT_MUTED,
                                                        theme::LIVE_RED,
                                                        Color32::TRANSPARENT,
                                                        theme::LIVE_BG,
                                                        Stroke::NONE,
                                                        "Quitar canal de audio",
                                                    )
                                                    .clicked()
                                                    {
                                                        remove_idx = Some(idx);
                                                    }
                                                },
                                            );
                                        });

                                        // 2. Meld-style FX Rack box
                                        let mut active_fx: Vec<(&'static str, AudioFxKind)> =
                                            Vec::new();
                                        if ch.filters.gate_enabled {
                                            active_fx.push(("Puerta", AudioFxKind::Gate));
                                        }
                                        if ch.filters.comp_enabled {
                                            active_fx.push(("Compresor", AudioFxKind::Compressor));
                                        }
                                        if ch.filters.duck_enabled {
                                            active_fx.push(("Ducking", AudioFxKind::Ducking));
                                        }
                                        let show_add_fx = active_fx.len() < 3;
                                        const FX_RACK_H: f32 = 48.0;
                                        let mut remove_fx: Option<AudioFxKind> = None;
                                        egui::Frame::new()
                                            .fill(theme::BG_CARD)
                                            .stroke(Stroke::new(1.0, theme::BORDER_SUBTLE))
                                            .corner_radius(CornerRadius::same(5))
                                            .inner_margin(Margin::symmetric(6, 4))
                                            .show(ui, |ui| {
                                                let rack_w = ui.available_width();
                                                ui.allocate_ui_with_layout(
                                                    vec2(rack_w, FX_RACK_H),
                                                    egui::Layout::top_down(egui::Align::Min),
                                                    |ui| {
                                                        egui::ScrollArea::vertical()
                                                            .id_salt(("fx_rack_scroll", &ch.id))
                                                            .min_scrolled_height(FX_RACK_H)
                                                            .max_height(FX_RACK_H)
                                                            .auto_shrink([false, false])
                                                            .show(ui, |ui| {
                                                                ui.spacing_mut().item_spacing.y =
                                                                    2.0;
                                                                for (fx_label, fx_kind) in
                                                                    &active_fx
                                                                {
                                                            ui.horizontal(|ui| {
                                                                ui.spacing_mut().item_spacing.x =
                                                                    5.0;
                                                                let (dot_r, _) = ui
                                                                    .allocate_exact_size(
                                                                        vec2(6.0, 14.0),
                                                                        Sense::hover(),
                                                                    );
                                                                ui.painter().circle_filled(
                                                                    dot_r.center(),
                                                                    3.0,
                                                                    theme::OK_GREEN,
                                                                );
                                                                ui.label(
                                                                    RichText::new(*fx_label)
                                                                        .size(10.5)
                                                                        .color(theme::TEXT_PRIMARY),
                                                                );
                                                                ui.with_layout(
                                                                    egui::Layout::right_to_left(
                                                                        egui::Align::Center,
                                                                    ),
                                                                    |ui| {
                                                                        if icon_button(
                                                                            ui,
                                                                            IconKind::Close,
                                                                            vec2(13.0, 13.0),
                                                                            theme::TEXT_MUTED,
                                                                            theme::LIVE_RED,
                                                                            Color32::TRANSPARENT,
                                                                            theme::LIVE_BG,
                                                                            Stroke::NONE,
                                                                            "Quitar efecto",
                                                                        )
                                                                        .clicked()
                                                                        {
                                                                            remove_fx =
                                                                                Some(*fx_kind);
                                                                        }
                                                                        let sl_resp = icon_button(
                                                                            ui,
                                                                            IconKind::Sliders,
                                                                            vec2(14.0, 14.0),
                                                                            theme::TEXT_MUTED,
                                                                            theme::TEXT_PRIMARY,
                                                                            Color32::TRANSPARENT,
                                                                            theme::BG_HOVER,
                                                                            Stroke::NONE,
                                                                            "Configurar efecto",
                                                                        );
                                                                        if sl_resp.clicked() {
                                                                            self.editing_audio_fx_id =
                                                                                Some(ch.id.clone());
                                                                            self.editing_audio_fx_kind =
                                                                                Some(*fx_kind);
                                                                            self.audio_fx_anchor =
                                                                                Some(sl_resp.rect);
                                                                            self.audio_fx_opened_this_frame = true;
                                                                        }
                                                                    },
                                                                );
                                                            });
                                                        }

                                                        if show_add_fx {
                                                            let add_btn_h = if active_fx.is_empty() {
                                                                FX_RACK_H
                                                            } else {
                                                                16.0
                                                            };
                                                            let (add_rect, add_fx_resp) = ui
                                                                .allocate_exact_size(
                                                                    vec2(
                                                                        ui.available_width(),
                                                                        add_btn_h,
                                                                    ),
                                                                    Sense::click(),
                                                                );
                                                            if add_fx_resp.hovered() {
                                                                ui.painter().rect_filled(
                                                                    add_rect,
                                                                    CornerRadius::same(4),
                                                                    theme::BG_HOVER,
                                                                );
                                                            }
                                                            paint_icon(
                                                                ui.painter(),
                                                                Rect::from_center_size(
                                                                    add_rect.center(),
                                                                    Vec2::splat(11.0),
                                                                ),
                                                                IconKind::Plus,
                                                                if add_fx_resp.hovered() {
                                                                    theme::TEXT_PRIMARY
                                                                } else {
                                                                    theme::TEXT_SECONDARY
                                                                },
                                                            );
                                                            if add_fx_resp
                                                                .clone()
                                                                .on_hover_text(
                                                                    "Añadir efecto de audio",
                                                                )
                                                                .clicked()
                                                            {
                                                                if self
                                                                    .add_fx_popover_channel_id
                                                                    .as_deref()
                                                                    == Some(ch.id.as_str())
                                                                {
                                                                    self.add_fx_popover_channel_id =
                                                                        None;
                                                                } else {
                                                                    self.add_fx_popover_channel_id =
                                                                        Some(ch.id.clone());
                                                                    self.add_fx_anchor =
                                                                        Some(add_fx_resp.rect);
                                                                    self.add_fx_opened_this_frame =
                                                                        true;
                                                                }
                                                            }
                                                        }
                                                            });
                                                    },
                                                );
                                            });
                                        if let Some(rm) = remove_fx {
                                            match rm {
                                                AudioFxKind::Gate => {
                                                    ch.filters.gate_enabled = false;
                                                }
                                                AudioFxKind::Compressor => {
                                                    ch.filters.comp_enabled = false;
                                                }
                                                AudioFxKind::Ducking => {
                                                    ch.filters.duck_enabled = false;
                                                }
                                            }
                                            if self.editing_audio_fx_id.as_deref()
                                                == Some(ch.id.as_str())
                                                && self.editing_audio_fx_kind == Some(rm)
                                            {
                                                self.editing_audio_fx_id = None;
                                                self.editing_audio_fx_kind = None;
                                            }
                                            signals.config_dirty = true;
                                            signals.audio_channels_dirty = true;
                                        }

                                        // 3. 3-Column Console Body: [VU w/ dB scale] | [dB + Fader] | [Action stack]
                                        // Fixed vertical strip overhead: header (~22) + FX rack (46) + LIVE/1-4 (22)
                                        // + Fuente dropdown (26) + card margins/spacing (~56) = 172 px.
                                        const VERTICAL_STRIP_OVERHEAD_H: f32 = 152.0;
                                        let body_h =
                                            (strip_h - VERTICAL_STRIP_OVERHEAD_H).clamp(32.0, 148.0);
                                        let fader_h = (body_h - 14.0).clamp(24.0, 134.0);
                                        let meter = audio_engine.channel_meter(&ch.id);

                                        ui.horizontal(|ui| {
                                            ui.spacing_mut().item_spacing.x = 6.0;
                                            draw_console_vu_meter_vertical(
                                                ui,
                                                if ch.muted { 0.0 } else { meter.peak_l },
                                                if ch.muted { 0.0 } else { meter.peak_r },
                                                body_h,
                                            );

                                            ui.vertical(|ui| {
                                                ui.spacing_mut().item_spacing.y = 2.0;
                                                ui.set_width(38.0);
                                                let db_text = if ch.muted {
                                                    "MUTE".to_string()
                                                } else {
                                                    format!("{:+.1} dB", ch.gain_db)
                                                };
                                                ui.vertical_centered(|ui| {
                                                    ui.label(theme::mono(
                                                        db_text,
                                                        8.5,
                                                        if ch.muted {
                                                            theme::LIVE_RED
                                                        } else {
                                                            theme::TEXT_SECONDARY
                                                        },
                                                    ));
                                                    if draw_studio_fader(
                                                        ui,
                                                        &mut ch.gain_db,
                                                        ch.muted,
                                                        true,
                                                        vec2(24.0, fader_h),
                                                    ) {
                                                        signals.config_dirty = true;
                                                        signals.audio_channels_dirty = true;
                                                    }
                                                });
                                            });

                                            ui.vertical(|ui| {
                                                ui.spacing_mut().item_spacing.y = 2.0;
                                                let btn_w = ui.available_width().max(52.0);
                                                let edit_btn = egui::Button::new(theme::semibold(
                                                    "Editar",
                                                    9.5,
                                                    theme::TEXT_PRIMARY,
                                                ))
                                                .fill(theme::BG_CARD)
                                                .stroke(Stroke::new(1.0, theme::BORDER_STRONG))
                                                .min_size(vec2(btn_w, 18.0));
                                                let edit_resp = ui
                                                    .add(edit_btn)
                                                    .on_hover_text(
                                                        "Configurar pista VOD y parámetros de filtros",
                                                    );
                                                if edit_resp.clicked() {
                                                    self.editing_audio_fx_id = Some(ch.id.clone());
                                                    self.editing_audio_fx_kind = None;
                                                    self.audio_fx_anchor = Some(edit_resp.rect);
                                                    self.audio_fx_opened_this_frame = true;
                                                }

                                                if ch.vod_excluded {
                                                    let vod_badge =
                                                        egui::Button::new(theme::semibold(
                                                            "NO VOD",
                                                            8.5,
                                                            theme::ACCENT_TEXT,
                                                        ))
                                                        .fill(theme::ACCENT_SOFT)
                                                        .stroke(Stroke::new(1.0, theme::ACCENT))
                                                        .min_size(vec2(btn_w, 16.0));
                                                    let vod_resp = ui
                                                        .add(vod_badge)
                                                        .on_hover_text(
                                                            "Excluido del VOD de Twitch (suena en vivo si LIVE está activo)",
                                                        );
                                                    if vod_resp.clicked() {
                                                        self.editing_audio_fx_id =
                                                            Some(ch.id.clone());
                                                        self.editing_audio_fx_kind = None;
                                                        self.audio_fx_anchor = Some(vod_resp.rect);
                                                        self.audio_fx_opened_this_frame = true;
                                                    }
                                                }

                                                let cue_btn = egui::Button::new(theme::semibold(
                                                    "CUE",
                                                    9.0,
                                                    if ch.monitor_cue {
                                                        theme::GAME_CYAN
                                                    } else {
                                                        theme::TEXT_MUTED
                                                    },
                                                ))
                                                .fill(theme::BG_CARD)
                                                .stroke(Stroke::new(
                                                    1.0,
                                                    if ch.monitor_cue {
                                                        theme::GAME_CYAN
                                                    } else {
                                                        theme::BORDER_SUBTLE
                                                    },
                                                ))
                                                .min_size(vec2(btn_w, 18.0));
                                                let cue_tip = if matches!(
                                                    ch.kind,
                                                    AudioSourceKind::SystemAudio { .. }
                                                ) {
                                                    "Escuchar canal en tus audífonos (cuidado: Audio del sistema ya suena en tu PC)"
                                                } else {
                                                    "Escuchar este canal procesado en tus audífonos (CUE)"
                                                };
                                                if ui.add(cue_btn).on_hover_text(cue_tip).clicked() {
                                                    ch.monitor_cue = !ch.monitor_cue;
                                                    signals.config_dirty = true;
                                                    signals.audio_channels_dirty = true;
                                                }

                                                let mute_btn = egui::Button::new(theme::semibold(
                                                    if ch.muted { "MUTE" } else { "ON" },
                                                    9.0,
                                                    if ch.muted {
                                                        Color32::WHITE
                                                    } else {
                                                        theme::TEXT_SECONDARY
                                                    },
                                                ))
                                                .fill(if ch.muted {
                                                    theme::LIVE_RED
                                                } else {
                                                    theme::BG_CARD
                                                })
                                                .stroke(Stroke::new(
                                                    1.0,
                                                    if ch.muted {
                                                        theme::LIVE_RED
                                                    } else {
                                                        theme::BORDER_SUBTLE
                                                    },
                                                ))
                                                .min_size(vec2(btn_w, 18.0));
                                                if ui
                                                    .add(mute_btn)
                                                    .on_hover_text("Silenciar / Activar canal")
                                                    .clicked()
                                                {
                                                    ch.muted = !ch.muted;
                                                    signals.config_dirty = true;
                                                    signals.audio_channels_dirty = true;
                                                }
                                            });
                                        });

                                        // 4. Bottom compact LIVE + tracks row
                                        ui.horizontal(|ui| {
                                            ui.spacing_mut().item_spacing.x = 3.0;
                                            let live_btn = egui::Button::new(theme::semibold(
                                                "LIVE",
                                                8.5,
                                                if ch.stream_enabled {
                                                    theme::OK_GREEN
                                                } else {
                                                    theme::TEXT_MUTED
                                                },
                                            ))
                                            .fill(if ch.stream_enabled {
                                                theme::OK_BG
                                            } else {
                                                theme::BG_CANVAS
                                            })
                                            .stroke(Stroke::new(
                                                1.0,
                                                if ch.stream_enabled {
                                                    theme::OK_GREEN
                                                } else {
                                                    theme::BORDER_SUBTLE
                                                },
                                            ))
                                            .min_size(vec2(34.0, 18.0));
                                            if ui
                                                .add(live_btn)
                                                .on_hover_text("Enviar este canal al directo RTMP")
                                                .clicked()
                                            {
                                                ch.stream_enabled = !ch.stream_enabled;
                                                signals.config_dirty = true;
                                                signals.audio_channels_dirty = true;
                                            }
                                            for trk in 0..4u8 {
                                                let on = ch.has_track(trk);
                                                let pill = egui::Button::new(theme::mono(
                                                    format!("{}", trk + 1),
                                                    9.0,
                                                    if on {
                                                        theme::TEXT_PRIMARY
                                                    } else {
                                                        theme::TEXT_MUTED
                                                    },
                                                ))
                                                .fill(if on {
                                                    theme::BG_SEGMENT_ACTIVE
                                                } else {
                                                    theme::BG_CANVAS
                                                })
                                                .stroke(Stroke::new(
                                                    1.0,
                                                    if on {
                                                        theme::BORDER_STRONG
                                                    } else {
                                                        theme::BORDER_SUBTLE
                                                    },
                                                ))
                                                .min_size(vec2(20.0, 18.0));
                                                let p_resp = ui.add(pill);
                                                if p_resp
                                                    .on_hover_text(format!(
                                                        "Incluir en pista MP4 {}",
                                                        trk + 1
                                                    ))
                                                    .clicked()
                                                {
                                                    ch.toggle_track(trk);
                                                    signals.config_dirty = true;
                                                    signals.audio_channels_dirty = true;
                                                }
                                            }
                                        });
                                        ui.add_space(2.0);
                                        let src_label = audio_source_short_label(&ch.kind);
                                        let src_resp = draw_audio_source_picker_btn(
                                            ui,
                                            &src_label,
                                            ui.available_width(),
                                            20.0,
                                        );
                                        if src_resp.clicked() {
                                            self.audio_source_picker_channel_id =
                                                Some(ch.id.clone());
                                            self.audio_source_picker_anchor = Some(src_resp.rect);
                                            self.audio_source_picker_opened_this_frame = true;
                                            self.audio_source_picker_search.clear();
                                            signals.refresh_audio_apps = true;
                                        }
                                    });
                                });
                            let strip_r = frame_resp.response.rect;
                            self.last_audio_strip_rects.push(strip_r);
                            card_rects.push(strip_r);
                        }
                    });
                });
        } else {
            egui::ScrollArea::vertical()
                .id_salt("audio_console_scroll")
                .show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 5.0;
                    for (idx, ch) in config.audio_channels.iter_mut().enumerate() {
                        let is_dragging = self.dragging_audio_channel_idx == Some(idx);
                        let ch_icon = match ch.kind {
                            AudioSourceKind::Microphone { .. } => {
                                if ch.muted {
                                    IconKind::MicOff
                                } else {
                                    IconKind::Mic
                                }
                            }
                            AudioSourceKind::SystemAudio { .. } => {
                                if ch.muted {
                                    IconKind::SpeakerOff
                                } else {
                                    IconKind::Speaker
                                }
                            }
                            AudioSourceKind::Application { .. }
                                | AudioSourceKind::GameGroup { .. } => IconKind::AppAudio,
                            AudioSourceKind::Tts => IconKind::Chat,
                        };

                        let frame = egui::Frame::new()
                            .fill(theme::BG_ELEVATED)
                            .stroke(Stroke::new(
                                1.0,
                                if is_dragging {
                                    theme::ACCENT
                                } else if ch.muted {
                                    theme::LIVE_RED.linear_multiply(0.55)
                                } else {
                                    theme::BORDER_SUBTLE
                                },
                            ))
                            .corner_radius(CornerRadius::same(6))
                            .inner_margin(Margin::symmetric(9, 6));

                        let inner_resp = frame.show(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 6.0;
                                let (grip_r, grip_resp) = ui.allocate_exact_size(
                                    vec2(12.0, 14.0),
                                    Sense::click_and_drag(),
                                );
                                if grip_resp.hovered() || is_dragging {
                                    ui.ctx().set_cursor_icon(if is_dragging {
                                        egui::CursorIcon::Grabbing
                                    } else {
                                        egui::CursorIcon::Grab
                                    });
                                }
                                if grip_resp.drag_started() {
                                    self.dragging_audio_channel_idx = Some(idx);
                                }
                                paint_icon(
                                    ui.painter(),
                                    grip_r,
                                    IconKind::Grip,
                                    if is_dragging || grip_resp.hovered() {
                                        theme::TEXT_PRIMARY
                                    } else {
                                        theme::TEXT_MUTED
                                    },
                                );
                                grip_resp.on_hover_text("Arrastra para reordenar");

                                let (ir, _) =
                                    ui.allocate_exact_size(Vec2::splat(13.0), Sense::hover());
                                paint_icon(
                                    ui.painter(),
                                    ir,
                                    ch_icon,
                                    if ch.muted {
                                        theme::LIVE_RED
                                    } else {
                                        theme::TEXT_SECONDARY
                                    },
                                );
                                if self.renaming_audio_id.as_deref() == Some(ch.id.as_str()) {
                                    let mut resp_opt = None;
                                    egui::Frame::new()
                                        .fill(theme::ACCENT_SOFT)
                                        .stroke(Stroke::NONE)
                                        .corner_radius(CornerRadius::same(4))
                                        .inner_margin(Margin::symmetric(6, 2))
                                        .show(ui, |ui| {
                                            resp_opt = Some(
                                                ui.add(
                                                    egui::TextEdit::singleline(
                                                        &mut self.rename_buffer,
                                                    )
                                                    .frame(egui::Frame::NONE)
                                                    .desired_width(140.0),
                                                ),
                                            );
                                        });
                                    let resp = resp_opt.unwrap();
                                    if self.rename_needs_focus {
                                        resp.request_focus();
                                        self.rename_needs_focus = false;
                                    }
                                    let esc = ui.input(|i| i.key_pressed(egui::Key::Escape));
                                    let enter = ui.input(|i| i.key_pressed(egui::Key::Enter));
                                    if esc {
                                        if !self.rename_original.is_empty() {
                                            ch.name = self.rename_original.clone();
                                            signals.config_dirty = true;
                                        }
                                        self.renaming_audio_id = None;
                                        self.rename_saved_badge = None;
                                    } else {
                                        if resp.changed() {
                                            let trimmed = self.rename_buffer.trim().to_string();
                                            if !trimmed.is_empty() && trimmed != ch.name {
                                                ch.name = trimmed;
                                                signals.config_dirty = true;
                                                self.rename_saved_badge = Some((
                                                    ch.id.clone(),
                                                    std::time::Instant::now(),
                                                ));
                                            }
                                        }
                                        if enter || resp.lost_focus() {
                                            self.renaming_audio_id = None;
                                        }
                                    }
                                } else {
                                    let lbl_resp = ui
                                        .add(
                                            egui::Label::new(theme::semibold(
                                                truncate(&ch.name, 26),
                                                11.5,
                                                if ch.muted {
                                                    theme::TEXT_MUTED
                                                } else {
                                                    theme::TEXT_PRIMARY
                                                },
                                            ))
                                            .sense(Sense::click()),
                                        )
                                        .on_hover_text("Doble clic para renombrar");
                                    if lbl_resp.double_clicked() {
                                        self.renaming_audio_id = Some(ch.id.clone());
                                        self.renaming_scene_id = None;
                                        self.renaming_layer_id = None;
                                        self.rename_buffer = ch.name.clone();
                                        self.rename_original = ch.name.clone();
                                        self.rename_needs_focus = true;
                                    }
                                    if self.is_rename_saved_recent(ui.ctx(), &ch.id) {
                                        let (chk_r, _) = ui.allocate_exact_size(
                                            Vec2::splat(11.0),
                                            Sense::hover(),
                                        );
                                        paint_icon(
                                            ui.painter(),
                                            chk_r,
                                            IconKind::Check,
                                            theme::OK_GREEN,
                                        );
                                    }
                                }
                                let src_label = audio_source_short_label(&ch.kind);
                                let src_resp =
                                    draw_audio_source_picker_btn(ui, &src_label, 98.0, 20.0);
                                if src_resp.clicked() {
                                    self.audio_source_picker_channel_id = Some(ch.id.clone());
                                    self.audio_source_picker_anchor = Some(src_resp.rect);
                                    self.audio_source_picker_opened_this_frame = true;
                                    self.audio_source_picker_search.clear();
                                    signals.refresh_audio_apps = true;
                                }
                                if ch.vod_excluded {
                                    let vod_badge = egui::Button::new(theme::semibold(
                                        "NO VOD",
                                        9.0,
                                        theme::ACCENT_TEXT,
                                    ))
                                    .fill(theme::ACCENT_SOFT)
                                    .stroke(Stroke::new(1.0, theme::ACCENT))
                                    .min_size(Vec2::new(0.0, 16.0));
                                    if ui
                                        .add(vod_badge)
                                        .on_hover_text(
                                            "Excluido del VOD de Twitch (suena en vivo si LIVE está activo)",
                                        )
                                        .clicked()
                                    {
                                        self.editing_audio_fx_id = Some(ch.id.clone());
                                        self.editing_audio_fx_kind = None;
                                    }
                                }
                                if let Some(fx_txt) = active_fx_summary(&ch.filters) {
                                    let fx_count = fx_txt.split(" · ").count();
                                    ui.label(
                                        RichText::new(format!("FX ({fx_count})"))
                                            .size(10.0)
                                            .color(theme::ACCENT_TEXT),
                                    )
                                    .on_hover_text(fx_txt);
                                }

                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        ui.spacing_mut().item_spacing.x = 6.0;
                                        if icon_button(
                                            ui,
                                            IconKind::Close,
                                            vec2(18.0, 18.0),
                                            theme::TEXT_MUTED,
                                            theme::LIVE_RED,
                                            Color32::TRANSPARENT,
                                            theme::LIVE_BG,
                                            Stroke::NONE,
                                            "Quitar canal de audio",
                                        )
                                        .clicked()
                                        {
                                            remove_idx = Some(idx);
                                        }
                                        let db_text = if ch.muted {
                                            "MUTE".to_string()
                                        } else {
                                            format!("{:+.1} dB", ch.gain_db)
                                        };
                                        ui.label(theme::mono(
                                            db_text,
                                            10.5,
                                            if ch.muted {
                                                theme::LIVE_RED
                                            } else {
                                                theme::TEXT_SECONDARY
                                            },
                                        ));
                                        if idx == 0 {
                                            ui.label(theme::mono(
                                                "-48  -24  -12  -6  0 dB",
                                                9.5,
                                                theme::TEXT_MUTED,
                                            ));
                                        }
                                    },
                                );
                            });

                            ui.add_space(2.0);
                            let meter = audio_engine.channel_meter(&ch.id);
                            draw_stereo_vu_bar(
                                ui,
                                if ch.muted { 0.0 } else { meter.peak_l },
                                if ch.muted { 0.0 } else { meter.peak_r },
                            );
                            ui.add_space(3.0);

                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 5.0;
                                ui.spacing_mut().button_padding = Vec2::new(3.0, 1.0);
                                let mute_btn = egui::Button::new(theme::semibold(
                                    if ch.muted { "MUTE" } else { "ON" },
                                    9.5,
                                    if ch.muted {
                                        Color32::WHITE
                                    } else {
                                        theme::TEXT_SECONDARY
                                    },
                                ))
                                .fill(if ch.muted {
                                    theme::LIVE_RED
                                } else {
                                    theme::BG_CARD
                                })
                                .stroke(Stroke::new(
                                    1.0,
                                    if ch.muted {
                                        theme::LIVE_RED
                                    } else {
                                        theme::BORDER_SUBTLE
                                    },
                                ))
                                .min_size(Vec2::new(40.0, 20.0));
                                if ui.add(mute_btn).clicked() {
                                    ch.muted = !ch.muted;
                                    signals.config_dirty = true;
                                    signals.audio_channels_dirty = true;
                                }

                                // Reserve exact room for FX (28px) + CUE (32px) + LIVE (36px) + 4 track pills + spacing
                                let controls_reserve = 204.0;
                                let fader_w = (ui.available_width() - controls_reserve).max(44.0);
                                if draw_studio_fader(
                                    ui,
                                    &mut ch.gain_db,
                                    ch.muted,
                                    false,
                                    vec2(fader_w, 18.0),
                                ) {
                                    signals.config_dirty = true;
                                    signals.audio_channels_dirty = true;
                                }

                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        ui.spacing_mut().item_spacing.x = 3.0;
                                        for trk in (0..4u8).rev() {
                                            let on = ch.has_track(trk);
                                            let pill = egui::Button::new(theme::mono(
                                                format!("{}", trk + 1),
                                                10.0,
                                                if on {
                                                    theme::TEXT_PRIMARY
                                                } else {
                                                    theme::TEXT_MUTED
                                                },
                                            ))
                                            .fill(if on {
                                                theme::BG_SEGMENT_ACTIVE
                                            } else {
                                                theme::BG_CANVAS
                                            })
                                            .stroke(Stroke::new(
                                                1.0,
                                                if on {
                                                    theme::BORDER_STRONG
                                                } else {
                                                    theme::BORDER_SUBTLE
                                                },
                                            ))
                                            .min_size(Vec2::new(19.0, 19.0));
                                            let p_resp = ui.add(pill);
                                            if p_resp
                                                .on_hover_text(format!(
                                                    "Incluir en pista MP4 {}",
                                                    trk + 1
                                                ))
                                                .clicked()
                                            {
                                                ch.toggle_track(trk);
                                                signals.config_dirty = true;
                                                signals.audio_channels_dirty = true;
                                            }
                                        }

                                        let live_btn = egui::Button::new(theme::semibold(
                                            "LIVE",
                                            9.0,
                                            if ch.stream_enabled {
                                                theme::OK_GREEN
                                            } else {
                                                theme::TEXT_MUTED
                                            },
                                        ))
                                        .fill(if ch.stream_enabled {
                                            theme::OK_BG
                                        } else {
                                            theme::BG_CANVAS
                                        })
                                        .stroke(Stroke::new(
                                            1.0,
                                            if ch.stream_enabled {
                                                theme::OK_GREEN
                                            } else {
                                                theme::BORDER_SUBTLE
                                            },
                                        ))
                                        .min_size(Vec2::new(36.0, 19.0));
                                        if ui
                                            .add(live_btn)
                                            .on_hover_text(
                                                "Enviar este canal al directo RTMP (desactívalo para música DMCA)",
                                            )
                                            .clicked()
                                        {
                                            ch.stream_enabled = !ch.stream_enabled;
                                            signals.config_dirty = true;
                                            signals.audio_channels_dirty = true;
                                        }

                                        let cue_btn = egui::Button::new(theme::semibold(
                                            "CUE",
                                            9.0,
                                            if ch.monitor_cue {
                                                theme::GAME_CYAN
                                            } else {
                                                theme::TEXT_MUTED
                                            },
                                        ))
                                        .fill(theme::BG_CANVAS)
                                        .stroke(Stroke::new(
                                            1.0,
                                            if ch.monitor_cue {
                                                theme::GAME_CYAN
                                            } else {
                                                theme::BORDER_SUBTLE
                                            },
                                        ))
                                        .min_size(Vec2::new(30.0, 19.0));
                                        let cue_tip = if matches!(
                                            ch.kind,
                                            AudioSourceKind::SystemAudio { .. }
                                        ) {
                                            "Monitoreo CUE en audífonos (aviso: Audio del sistema ya suena en tu PC)"
                                        } else {
                                            "Monitoreo CUE: escucha este canal procesado en tus audífonos"
                                        };
                                        if ui.add(cue_btn).on_hover_text(cue_tip).clicked() {
                                            ch.monitor_cue = !ch.monitor_cue;
                                            signals.config_dirty = true;
                                            signals.audio_channels_dirty = true;
                                        }

                                        let fx_on = ch.filters.any_enabled();
                                        let fx_btn = egui::Button::new(theme::semibold(
                                            "FX",
                                            9.0,
                                            if fx_on {
                                                theme::ACCENT_TEXT
                                            } else {
                                                theme::TEXT_SECONDARY
                                            },
                                        ))
                                        .fill(if fx_on {
                                            theme::ACCENT_SOFT
                                        } else {
                                            theme::BG_CANVAS
                                        })
                                        .stroke(Stroke::new(
                                            1.0,
                                            if fx_on {
                                                theme::ACCENT
                                            } else {
                                                theme::BORDER_SUBTLE
                                            },
                                        ))
                                        .min_size(Vec2::new(26.0, 19.0));
                                        let fx_resp = ui
                                            .add(fx_btn)
                                            .on_hover_text(
                                                "Filtros de audio (Puerta de ruido, Compresor, Ducking)",
                                            );
                                        if fx_resp.clicked() {
                                            self.editing_audio_fx_id = Some(ch.id.clone());
                                            self.audio_fx_anchor = Some(fx_resp.rect);
                                            self.audio_fx_opened_this_frame = true;
                                        }
                                    },
                                );
                            });
                        });
                        card_rects.push(inner_resp.response.rect);
                    }
                });
        }

        if let Some(src_idx) = self.dragging_audio_channel_idx {
            if src_idx < card_rects.len() {
                if let Some(pointer) = ui.input(|i| i.pointer.interact_pos()) {
                    let mut target_slot = card_rects.len();
                    for (i, r) in card_rects.iter().enumerate() {
                        let before = if self.audio_mixer_vertical {
                            pointer.x < r.center().x
                        } else {
                            pointer.y < r.center().y
                        };
                        if before {
                            target_slot = i;
                            break;
                        }
                    }

                    let line_stroke = Stroke::new(2.0, theme::ACCENT);
                    self.last_audio_strip_rects.clear();
        if self.audio_mixer_vertical {
                        let line_x = if target_slot == 0 {
                            card_rects[0].left() - 3.0
                        } else if target_slot >= card_rects.len() {
                            card_rects[card_rects.len() - 1].right() + 3.0
                        } else {
                            (card_rects[target_slot - 1].right() + card_rects[target_slot].left())
                                * 0.5
                        };
                        let y_min = card_rects[0].top();
                        let y_max = card_rects[0].bottom();
                        ui.painter()
                            .line_segment([pos2(line_x, y_min), pos2(line_x, y_max)], line_stroke);
                    } else {
                        let line_y = if target_slot == 0 {
                            card_rects[0].top() - 2.5
                        } else if target_slot >= card_rects.len() {
                            card_rects[card_rects.len() - 1].bottom() + 2.5
                        } else {
                            (card_rects[target_slot - 1].bottom() + card_rects[target_slot].top())
                                * 0.5
                        };
                        let x_min = card_rects[0].left();
                        let x_max = card_rects[0].right();
                        ui.painter()
                            .line_segment([pos2(x_min, line_y), pos2(x_max, line_y)], line_stroke);
                    }

                    if ui.input(|i| i.pointer.any_released()) {
                        if target_slot != src_idx && target_slot != src_idx + 1 {
                            let item = config.audio_channels.remove(src_idx);
                            let dst = if target_slot > src_idx {
                                target_slot - 1
                            } else {
                                target_slot
                            };
                            config.audio_channels.insert(dst, item);
                            signals.config_dirty = true;
                            signals.audio_channels_dirty = true;
                        }
                        self.dragging_audio_channel_idx = None;
                    }
                } else if ui.input(|i| i.pointer.any_released()) {
                    self.dragging_audio_channel_idx = None;
                }
            } else {
                self.dragging_audio_channel_idx = None;
            }
        }

        if let Some(idx) = remove_idx {
            config.audio_channels.remove(idx);
            signals.config_dirty = true;
            signals.audio_channels_dirty = true;
        }
    }
}
