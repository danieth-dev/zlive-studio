use super::widgets::*;
use super::*;

impl StudioUiState {
    pub(super) fn draw_destinations_module(
        &mut self,
        ui: &mut egui::Ui,
        config: &mut StudioConfig,
        stream_stats: &StreamStats,
        signals: &mut UiSignals,
    ) {
        let total_dests = config.destinations.len();
        let enabled_dests = config.enabled_destination_count();
        // Contextual mini-toolbar (no redundant "MULTISTREAMS" header!)
        ui.horizontal(|ui| {
            ui.label(
                RichText::new(format!("{enabled_dests}/{total_dests} activos"))
                    .size(11.0)
                    .color(if enabled_dests > 0 {
                        theme::TEXT_SECONDARY
                    } else {
                        theme::TEXT_MUTED
                    }),
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let btn_resp = icon_button(
                    ui,
                    IconKind::Plus,
                    vec2(22.0, 22.0),
                    if self.show_add_dest_popover {
                        theme::TEXT_PRIMARY
                    } else {
                        theme::TEXT_SECONDARY
                    },
                    theme::TEXT_PRIMARY,
                    if self.show_add_dest_popover {
                        theme::BG_SEGMENT_ACTIVE
                    } else {
                        theme::BG_ELEVATED
                    },
                    theme::BG_HOVER,
                    Stroke::new(1.0, theme::BORDER_STRONG),
                    "Añadir plataforma",
                );
                if btn_resp.clicked() {
                    if self.show_add_dest_popover {
                        self.show_add_dest_popover = false;
                    } else {
                        self.show_add_dest_popover = true;
                        self.add_dest_anchor = Some(btn_resp.rect);
                        self.add_dest_opened_this_frame = true;
                    }
                }
            });
        });
        ui.add_space(6.0);

        if config.destinations.is_empty() {
            ui.add_space(12.0);
            ui.vertical_centered(|ui| {
                ui.label(
                    RichText::new("Sin multistreams configurados")
                        .size(11.5)
                        .color(theme::TEXT_MUTED),
                );
                ui.label(
                    RichText::new("Pulsa «+» para agregar Twitch, YouTube, TikTok, Kick o RTMP.")
                        .size(10.5)
                        .color(theme::TEXT_MUTED),
                );
            });
            return;
        }

        egui::ScrollArea::vertical()
            .id_salt("dest_console_scroll")
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 4.0;
                for dest in &mut config.destinations {
                    let rt = stream_stats.destination(&dest.id);
                    let (row_fill, row_stroke) = match rt.map(|r| r.state) {
                        Some(DestinationConnectionState::Live) => {
                            (theme::BG_ELEVATED, Stroke::new(1.0, theme::OK_GREEN))
                        }
                        Some(DestinationConnectionState::Reconnecting) => {
                            (theme::BG_ELEVATED, Stroke::new(1.0, theme::WARN_AMBER))
                        }
                        Some(DestinationConnectionState::Error) => {
                            (theme::BG_ELEVATED, Stroke::new(1.0, theme::LIVE_RED))
                        }
                        _ => (Color32::TRANSPARENT, Stroke::NONE),
                    };
                    let _frame_resp = egui::Frame::new()
                        .fill(row_fill)
                        .stroke(row_stroke)
                        .corner_radius(CornerRadius::same(6))
                        .inner_margin(Margin::symmetric(6, 5))
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 8.0;
                                let (ico_r, _) =
                                    ui.allocate_exact_size(Vec2::splat(20.0), Sense::hover());
                                paint_platform_icon(ui, ico_r, dest.platform);
                                ui.vertical(|ui| {
                                    ui.spacing_mut().item_spacing.y = 1.0;
                                    ui.horizontal(|ui| {
                                        ui.spacing_mut().item_spacing.x = 5.0;
                                        let link_resp = ui
                                            .link(theme::semibold(
                                                truncate(&dest.name, 14),
                                                12.0,
                                                theme::TEXT_PRIMARY,
                                            ))
                                            .on_hover_text("Clic para editar URL, lienzo y clave");
                                        if link_resp.clicked() {
                                            if self.editing_dest_id.as_deref()
                                                != Some(dest.id.as_str())
                                            {
                                                self.dest_show_key = false;
                                                self.dest_edit_dirty = false;
                                                self.dest_test_state = None;
                                            }
                                            self.editing_dest_id = Some(dest.id.clone());
                                            self.dest_popover_anchor = Some(link_resp.rect);
                                            self.dest_popover_opened_this_frame = true;
                                        }
                                        let (badge_icon, badge_bg, badge_fg, badge_tip) =
                                            match dest.canvas {
                                                CanvasKind::Vertical => (
                                                    IconKind::CanvasVertical,
                                                    theme::ACCENT_SOFT,
                                                    theme::ACCENT_TEXT,
                                                    "Lienzo Vertical (9:16)",
                                                ),
                                                CanvasKind::Horizontal => (
                                                    IconKind::CanvasHorizontal,
                                                    theme::BG_CARD,
                                                    theme::TEXT_MUTED,
                                                    "Lienzo Horizontal (16:9)",
                                                ),
                                            };
                                        let (badge_r, badge_resp) = ui.allocate_exact_size(
                                            vec2(18.0, 16.0),
                                            Sense::hover(),
                                        );
                                        ui.painter().rect_filled(
                                            badge_r,
                                            CornerRadius::same(4),
                                            badge_bg,
                                        );
                                        paint_icon(
                                            ui.painter(),
                                            Rect::from_center_size(
                                                badge_r.center(),
                                                Vec2::splat(11.0),
                                            ),
                                            badge_icon,
                                            badge_fg,
                                        );
                                        badge_resp.on_hover_text(badge_tip);
                                    });

                                    let (status_text, status_color, hover_err) =
                                        if let Some(live) = rt {
                                            match live.state {
                                                DestinationConnectionState::Connecting => (
                                                    "Conectando...".to_string(),
                                                    theme::GAME_CYAN,
                                                    None,
                                                ),
                                                DestinationConnectionState::Live => {
                                                    let rtt_s = if live.rtt_ms > 0 {
                                                        format!(" · {} ms", live.rtt_ms)
                                                    } else {
                                                        String::new()
                                                    };
                                                    let q_s = if live.queued_video_frames >= 3 {
                                                        format!(" · cola {}f", live.queued_video_frames)
                                                    } else {
                                                        String::new()
                                                    };
                                                    let drop_s = if live.dropped_frames > 0 {
                                                        format!(" · {} drop", live.dropped_frames)
                                                    } else {
                                                        String::new()
                                                    };
                                                    let live_col = if live.rtt_ms >= 220
                                                        || live.queued_video_frames >= 35
                                                    {
                                                        theme::LIVE_RED
                                                    } else if live.rtt_ms >= 120
                                                        || live.queued_video_frames >= 15
                                                        || live.dropped_frames > 0
                                                    {
                                                        theme::WARN_AMBER
                                                    } else {
                                                        theme::OK_GREEN
                                                    };
                                                    (
                                                        format!(
                                                            "Vivo · {}{rtt_s}{q_s}{drop_s}",
                                                            format_kbps(live.bitrate_kbps)
                                                        ),
                                                        live_col,
                                                        None,
                                                    )
                                                }
                                                DestinationConnectionState::Reconnecting => (
                                                    format!(
                                                        "Reintento #{} ({:.0}s)",
                                                        live.reconnect_attempts,
                                                        live.next_retry_secs.ceil().max(1.0)
                                                    ),
                                                    theme::WARN_AMBER,
                                                    live.last_error.clone(),
                                                ),
                                                DestinationConnectionState::Error => (
                                                    "Error de conexión".to_string(),
                                                    theme::LIVE_RED,
                                                    live.last_error.clone(),
                                                ),
                                                DestinationConnectionState::Idle => (
                                                    "Detenido".to_string(),
                                                    theme::TEXT_MUTED,
                                                    None,
                                                ),
                                            }
                                        } else if dest.stream_key.trim().is_empty() {
                                            ("Sin clave".to_string(), theme::TEXT_MUTED, None)
                                        } else if dest.enabled {
                                            ("Listo para emitir".to_string(), theme::OK_GREEN, None)
                                        } else {
                                            ("Desactivado".to_string(), theme::TEXT_MUTED, None)
                                        };

                                    let lbl = ui.label(
                                        RichText::new(status_text)
                                            .size(10.0)
                                            .color(status_color),
                                    );
                                    if let Some(err) = hover_err {
                                        lbl.on_hover_text(err);
                                    }
                                });

                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        ui.spacing_mut().item_spacing.x = 6.0;
                                        if draw_toggle_switch(ui, &mut dest.enabled) {
                                            signals.config_dirty = true;
                                            if stream_stats.active {
                                                if dest.enabled
                                                    && dest.stream_key.trim().is_empty()
                                                {
                                                    self.editing_dest_id = Some(dest.id.clone());
                                                    self.dest_show_key = false;
                                                    self.dest_edit_dirty = true;
                                                    self.dest_test_state = None;
                                                    self.dest_popover_anchor = None;
                                                    self.dest_popover_opened_this_frame = true;
                                                } else {
                                                    signals.sync_stream_destinations = true;
                                                }
                                            }
                                        }

                                        let gear_resp = icon_button(
                                            ui,
                                            IconKind::Settings,
                                            vec2(22.0, 22.0),
                                            theme::TEXT_MUTED,
                                            theme::TEXT_PRIMARY,
                                            Color32::TRANSPARENT,
                                            theme::BG_HOVER,
                                            Stroke::NONE,
                                            "Configurar URL y clave",
                                        );
                                        if gear_resp.clicked() {
                                            if self.editing_dest_id.as_deref()
                                                != Some(dest.id.as_str())
                                            {
                                                self.dest_show_key = false;
                                                self.dest_edit_dirty = false;
                                                self.dest_test_state = None;
                                            }
                                            self.editing_dest_id = Some(dest.id.clone());
                                            self.dest_popover_anchor = Some(gear_resp.rect);
                                            self.dest_popover_opened_this_frame = true;
                                        }

                                        if stream_stats.active
                                            && rt.is_some_and(|r| {
                                                matches!(
                                                    r.state,
                                                    DestinationConnectionState::Reconnecting
                                                        | DestinationConnectionState::Error
                                                )
                                            })
                                        {
                                            let retry_resp = icon_button(
                                                ui,
                                                IconKind::Refresh,
                                                vec2(22.0, 22.0),
                                                theme::WARN_AMBER,
                                                theme::TEXT_PRIMARY,
                                                Color32::TRANSPARENT,
                                                theme::BG_HOVER,
                                                Stroke::NONE,
                                                "Reconectar ahora",
                                            );
                                            if retry_resp.clicked() {
                                                signals.reconnect_dest_id = Some(dest.id.clone());
                                            }
                                        }
                                    },
                                );
                            });
                        });
                }
            });
    }

    pub(super) fn draw_add_dest_popover(
        &mut self,
        ctx: &egui::Context,
        config: &mut StudioConfig,
        signals: &mut UiSignals,
    ) {
        let mut close_popover = false;
        let popover_w = 286.0;
        let screen = ctx.content_rect().shrink(12.0);
        let fallback = self
            .last_pane_rects
            .get(&StudioPane::Destinations)
            .map(|r| Rect::from_min_size(pos2(r.right() - 30.0, r.top() + 4.0), vec2(22.0, 22.0)))
            .unwrap_or_else(|| Rect::from_center_size(screen.center(), vec2(22.0, 22.0)));
        let trigger = self.add_dest_anchor.unwrap_or(fallback);
        let (pivot, anchor) = smart_popover_placement(screen, trigger, popover_w, 320.0, true);

        let area_resp = egui::Area::new(egui::Id::unique("popover_add_dest"))
            .order(egui::Order::Foreground)
            .pivot(pivot)
            .fixed_pos(anchor)
            .constrain(true)
            .show(ctx, |ui| {
                egui::Frame::new()
                    .fill(theme::BG_MODAL)
                    .stroke(Stroke::new(1.0, theme::BORDER_STRONG))
                    .corner_radius(CornerRadius::same(10))
                    .inner_margin(Margin::symmetric(8, 8))
                    .shadow(egui::Shadow {
                        offset: [0, 8],
                        blur: 24,
                        spread: 0,
                        color: Color32::from_black_alpha(150),
                    })
                    .show(ui, |ui| {
                        ui.set_width(popover_w - 16.0);
                        ui.spacing_mut().item_spacing.y = 2.0;

                        for platform in PlatformKind::ALL {
                            let canvas = platform.default_canvas();
                            let desc = match platform {
                                PlatformKind::Twitch => {
                                    "Emisión en directo por defecto en lienzo horizontal."
                                }
                                PlatformKind::YouTube => {
                                    "Stream de baja latencia por defecto en horizontal."
                                }
                                PlatformKind::Kick => {
                                    "Canal RTMP en directo por defecto en horizontal."
                                }
                                PlatformKind::TikTok => {
                                    "Live en formato vertical listo para móvil."
                                }
                                PlatformKind::Instagram => {
                                    "Emisión vertical en directo mediante RTMPS."
                                }
                                PlatformKind::Custom => {
                                    "Servidor RTMP o RTMPS personalizado."
                                }
                            };
                            if add_dest_menu_row(ui, platform, canvas, desc).clicked() {
                                let dest = DestinationConfig {
                                    id: Uuid::new_v4().to_string(),
                                    name: platform.label().to_string(),
                                    platform,
                                    canvas,
                                    enabled: false,
                                    server_url: platform.default_rtmp_url().to_string(),
                                    stream_key: String::new(),
                                    chat_channel: String::new(),
                                    twitch_bandwidth_test: false,
                                };
                                self.editing_dest_id = Some(dest.id.clone());
                                self.dest_popover_anchor = self.add_dest_anchor;
                                self.dest_popover_opened_this_frame = true;
                                self.dest_show_key = false;
                                self.dest_edit_dirty = false;
                                self.dest_test_state = None;
                                config.destinations.push(dest);
                                signals.config_dirty = true;
                                close_popover = true;
                            }
                        }
                    });
            });

        if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            close_popover = true;
        }
        if !self.add_dest_opened_this_frame {
            let clicked_outside = ctx.input(|i| {
                i.pointer.any_pressed()
                    && i.pointer
                        .interact_pos()
                        .is_some_and(|p| !area_resp.response.rect.contains(p))
            });
            if clicked_outside {
                close_popover = true;
            }
        }
        self.add_dest_opened_this_frame = false;

        if close_popover {
            self.show_add_dest_popover = false;
        }
    }

    pub(super) fn draw_destination_modal(
        &mut self,
        ctx: &egui::Context,
        config: &mut StudioConfig,
        history: &mut UndoStack<StudioConfig>,
        stream_active: bool,
        signals: &mut UiSignals,
    ) {
        let Some(dest_id) = self.editing_dest_id.clone() else {
            return;
        };

        if let Some(DestTestState::Running { rx }) = &self.dest_test_state {
            match rx.try_recv() {
                Ok(Ok(elapsed)) => self.dest_test_state = Some(DestTestState::Ok(elapsed)),
                Ok(Err(err)) => self.dest_test_state = Some(DestTestState::Err(err)),
                Err(mpsc::TryRecvError::Empty) => {
                    ctx.request_repaint_after(std::time::Duration::from_millis(50));
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.dest_test_state = Some(DestTestState::Err(
                        "La prueba de conexión terminó inesperadamente".to_string(),
                    ));
                }
            }
        }

        let snapshot = config.clone();
        let mut changed = false;
        let mut apply_live_now = false;
        let mut delete_dest = false;
        let mut start_probe: Option<(DestinationConfig, PublishMetadata)> = None;
        let is_testing = matches!(self.dest_test_state, Some(DestTestState::Running { .. }));
        let stream_profile = config.stream_profile.clone();

        let popover_w = 400.0;
        let screen = ctx.content_rect().shrink(12.0);
        let fallback = self
            .last_pane_rects
            .get(&StudioPane::Destinations)
            .map(|r| Rect::from_min_size(pos2(r.right() - 30.0, r.top() + 4.0), vec2(22.0, 22.0)))
            .unwrap_or_else(|| Rect::from_center_size(screen.center(), vec2(22.0, 22.0)));
        let trigger = self.dest_popover_anchor.unwrap_or(fallback);
        let prefer_right = self
            .last_pane_rects
            .get(&StudioPane::Destinations)
            .is_some_and(|r| trigger.center().x > r.center().x);
        let (pivot, anchor) =
            smart_popover_placement(screen, trigger, popover_w, 380.0, prefer_right);

        let should_close = show_studio_popover(
            ctx,
            "popover_edit_dest",
            "Configurar multistream (RTMP / RTMPS)",
            popover_w,
            pivot,
            anchor,
            &mut self.dest_popover_opened_this_frame,
            |ui| {
                if let Some(dest) = config.destinations.iter_mut().find(|d| d.id == dest_id) {
                    ui.horizontal(|ui| {
                        ui.label("Nombre:");
                        changed |= ui.text_edit_singleline(&mut dest.name).changed();
                    });
                    ui.horizontal(|ui| {
                        ui.label("Lienzo:");
                        changed |= ui
                            .selectable_value(
                                &mut dest.canvas,
                                CanvasKind::Horizontal,
                                "Horizontal (16:9)",
                            )
                            .changed();
                        changed |= ui
                            .selectable_value(
                                &mut dest.canvas,
                                CanvasKind::Vertical,
                                "Vertical (9:16)",
                            )
                            .changed();
                    });

                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        ui.label("Servidor RTMP / RTMPS:");
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui
                                .small_button("Restaurar URL")
                                .on_hover_text(dest.platform.default_rtmp_url())
                                .clicked()
                            {
                                dest.server_url = dest.platform.default_rtmp_url().to_string();
                                self.dest_test_state = None;
                                changed = true;
                            }
                        });
                    });
                    let is_srt = dest
                        .server_url
                        .trim()
                        .to_ascii_lowercase()
                        .starts_with("srt://");
                    if ui
                        .add(
                            egui::TextEdit::singleline(&mut dest.server_url)
                                .hint_text("rtmp://..., rtmps://... o srt://host:9000?latency=120")
                                .desired_width(f32::INFINITY),
                        )
                        .changed()
                    {
                        self.dest_test_state = None;
                        changed = true;
                    }

                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        ui.label(if is_srt {
                            "Stream ID (SRT) / Clave:"
                        } else {
                            "Clave de emisión (Stream Key):"
                        });
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui
                                .small_button(if self.dest_show_key {
                                    "Ocultar"
                                } else {
                                    "Mostrar"
                                })
                                .clicked()
                            {
                                self.dest_show_key = !self.dest_show_key;
                            }
                        });
                    });
                    if ui
                        .add(
                            egui::TextEdit::singleline(&mut dest.stream_key)
                                .password(!self.dest_show_key)
                                .desired_width(f32::INFINITY),
                        )
                        .changed()
                    {
                        self.dest_test_state = None;
                        changed = true;
                    }
                    ui.add_space(6.0);
                    ui.label(
                        RichText::new("Canal de chat (opcional)")
                            .size(11.0)
                            .color(theme::TEXT_MUTED),
                    );
                    let chat_hint = match dest.platform {
                        PlatformKind::YouTube => "@canal o ID/URL de directo",
                        _ => "usuario o canal",
                    };
                    if ui
                        .add(
                            egui::TextEdit::singleline(&mut dest.chat_channel)
                                .hint_text(chat_hint)
                                .desired_width(f32::INFINITY),
                        )
                        .changed()
                    {
                        changed = true;
                    }

                    if dest.platform == PlatformKind::Twitch {
                        ui.add_space(4.0);
                        let resp = ui
                            .checkbox(
                                &mut dest.twitch_bandwidth_test,
                                "Modo prueba de ancho de banda (?bandwidthtest=true)",
                            )
                            .on_hover_text(
                                "Valida la ingesta real en Twitch sin salir público ni notificar a tus seguidores",
                            );
                        if resp.changed() {
                            self.dest_test_state = None;
                            changed = true;
                        }
                    }

                    ui.add_space(10.0);
                    ui.separator();
                    ui.add_space(6.0);

                    ui.horizontal(|ui| {
                        let dest_live_active = stream_active && dest.enabled;
                        let probe_btn = ui
                            .add_enabled(
                                !dest_live_active && !is_testing,
                                egui::Button::new(if is_testing {
                                    "Probando..."
                                } else {
                                    "Probar conexión"
                                })
                                .fill(theme::ACCENT_SOFT)
                                .stroke(Stroke::new(1.0, theme::ACCENT)),
                            )
                            .on_disabled_hover_text(if dest_live_active {
                                "Desactiva este destino para probar la conexión"
                            } else {
                                "Prueba en curso..."
                            });
                        if probe_btn.clicked() {
                            let (width, height) = dest.canvas.dimensions();
                            let v_kbps = match dest.canvas {
                                CanvasKind::Horizontal => stream_profile.bitrate_kbps,
                                CanvasKind::Vertical => stream_profile.vertical_bitrate_kbps,
                            };
                            let meta = PublishMetadata {
                                width,
                                height,
                                fps: stream_profile.fps.clamp(30, 120),
                                video_bitrate_kbps: v_kbps,
                                audio_bitrate_kbps: stream_profile.audio_bitrate_kbps,
                                codec: stream_profile.codec,
                                vod_track_enabled: false,
                            };
                            start_probe = Some((dest.clone(), meta));
                        }

                        if dest_live_active
                            && ui
                                .add_enabled(
                                    self.dest_edit_dirty || changed,
                                    egui::Button::new("Aplicar en vivo")
                                        .fill(theme::ACCENT_SOFT)
                                        .stroke(Stroke::new(1.0, theme::ACCENT)),
                                )
                                .on_hover_text(
                                    "Reconecta solo este destino con los nuevos datos sin cortar los demás",
                                )
                                .clicked()
                        {
                            apply_live_now = true;
                        }

                        ui.with_layout(
                            egui::Layout::right_to_left(egui::Align::Center),
                            |ui| {
                                if ui
                                    .add(egui::Button::new(
                                        RichText::new("Eliminar").color(theme::LIVE_RED),
                                    ))
                                    .on_hover_text(if stream_active {
                                        "Desconecta y elimina solo este destino sin cortar los demás"
                                    } else {
                                        "Eliminar destino"
                                    })
                                    .clicked()
                                {
                                    delete_dest = true;
                                }
                            },
                        );
                    });

                    if let Some(st) = &self.dest_test_state {
                        ui.add_space(5.0);
                        match st {
                            DestTestState::Running { .. } => {
                                ui.label(
                                    RichText::new("Probando conexión RTMP/RTMPS...")
                                        .size(11.5)
                                        .color(theme::GAME_CYAN),
                                );
                            }
                            DestTestState::Ok(dur) => {
                                ui.label(theme::semibold(
                                    format!("Conexión exitosa ({} ms)", dur.as_millis()),
                                    11.5,
                                    theme::OK_GREEN,
                                ));
                            }
                            DestTestState::Err(err) => {
                                ui.label(
                                    RichText::new(err).size(11.0).color(theme::LIVE_RED),
                                );
                            }
                        }
                    }
                }
            },
        );

        if let Some((dest_clone, meta)) = start_probe {
            let (tx, rx) = mpsc::channel();
            self.dest_test_state = Some(DestTestState::Running { rx });
            let _ = std::thread::Builder::new()
                .name("zlive-rtmp-probe".to_string())
                .spawn(move || {
                    let res = zlive_stream::test_destination_connection(&dest_clone, &meta)
                        .map_err(|e| e.to_string());
                    let _ = tx.send(res);
                });
        }

        if delete_dest {
            history.push_snapshot(snapshot);
            config.destinations.retain(|d| d.id != dest_id);
            signals.config_dirty = true;
            if stream_active {
                signals.sync_stream_destinations = true;
            }
            self.editing_dest_id = None;
            self.dest_show_key = false;
            self.dest_edit_dirty = false;
            self.dest_test_state = None;
            return;
        }
        if changed {
            history.push_snapshot(snapshot);
            signals.config_dirty = true;
            self.dest_edit_dirty = true;
        }
        if apply_live_now {
            signals.sync_stream_destinations = true;
            self.dest_edit_dirty = false;
        }
        if should_close {
            if stream_active && self.dest_edit_dirty {
                signals.sync_stream_destinations = true;
            }
            self.editing_dest_id = None;
            self.dest_show_key = false;
            self.dest_edit_dirty = false;
            self.dest_test_state = None;
        }
    }
}
