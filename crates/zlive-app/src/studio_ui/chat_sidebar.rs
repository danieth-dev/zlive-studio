use zlive_chat::{ChatConnectionState, ChatManager};

use super::*;

impl StudioUiState {
    pub(super) fn set_inspector_open(
        &mut self,
        open: bool,
        config: &mut StudioConfig,
        signals: &mut UiSignals,
    ) {
        self.inspector_open = open;
        if open {
            self.right_sidebar_tab = Some(RightSidebarTab::Inspector);
            if config.chat_sidebar_open {
                config.chat_sidebar_open = false;
                signals.config_dirty = true;
            }
        } else if self.right_sidebar_tab == Some(RightSidebarTab::Inspector) {
            self.right_sidebar_tab = None;
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn draw_right_sidebar(
        &mut self,
        ui: &mut egui::Ui,
        config: &mut StudioConfig,
        history: &mut UndoStack<StudioConfig>,
        layer_sizes: &HashMap<String, [f32; 2]>,
        windows: &[WindowInfo],
        chat: &mut ChatManager,
        signals: &mut UiSignals,
    ) {
        self.last_pane_rects.clear();

        // 1. Always-visible floating right icon rail (Inspector first, Chat second)
        egui::Panel::right("zlive_right_rail")
            .exact_size(56.0)
            .resizable(false)
            .show_separator_line(false)
            .frame(
                egui::Frame::new()
                    .fill(theme::BG_CANVAS)
                    .inner_margin(Margin {
                        left: 4,
                        right: 10,
                        top: 4,
                        bottom: 8,
                    }),
            )
            .show(ui, |ui| {
                egui::Frame::new()
                    .fill(theme::BG_PANEL)
                    .stroke(Stroke::NONE)
                    .corner_radius(CornerRadius::same(12))
                    .inner_margin(Margin::symmetric(4, 10))
                    .show(ui, |ui| {
                        ui.set_min_height(ui.available_height());
                        ui.vertical_centered(|ui| {
                    let insp_active = self.right_sidebar_tab == Some(RightSidebarTab::Inspector);
                    if icon_button(
                        ui,
                        IconKind::Sliders,
                        vec2(34.0, 34.0),
                        if insp_active {
                            theme::ACCENT_TEXT
                        } else {
                            theme::TEXT_SECONDARY
                        },
                        theme::TEXT_PRIMARY,
                        if insp_active {
                            theme::ACCENT_SOFT
                        } else {
                            theme::BG_ELEVATED
                        },
                        theme::BG_HOVER,
                        Stroke::new(
                            1.0,
                            if insp_active {
                                theme::ACCENT
                            } else {
                                theme::BORDER_SUBTLE
                            },
                        ),
                        "Inspector de fuente (Ctrl+I)",
                    )
                    .clicked()
                    {
                        self.set_inspector_open(!insp_active, config, signals);
                    }

                    ui.add_space(8.0);

                    let chat_active = self.right_sidebar_tab == Some(RightSidebarTab::Chat);
                    if icon_button(
                        ui,
                        IconKind::Chat,
                        vec2(34.0, 34.0),
                        if chat_active {
                            theme::ACCENT_TEXT
                        } else {
                            theme::TEXT_SECONDARY
                        },
                        theme::TEXT_PRIMARY,
                        if chat_active {
                            theme::ACCENT_SOFT
                        } else {
                            theme::BG_ELEVATED
                        },
                        theme::BG_HOVER,
                        Stroke::new(
                            1.0,
                            if chat_active {
                                theme::ACCENT
                            } else {
                                theme::BORDER_SUBTLE
                            },
                        ),
                        "Chat de stream",
                    )
                    .clicked()
                    {
                        if chat_active {
                            self.right_sidebar_tab = None;
                            config.chat_sidebar_open = false;
                        } else {
                            self.right_sidebar_tab = Some(RightSidebarTab::Chat);
                            self.inspector_open = false;
                            config.chat_sidebar_open = true;
                            chat.clear_unread();
                        }
                        signals.config_dirty = true;
                    }

                    let unread = chat.unread_count();
                    if unread > 0 && !chat_active {
                        ui.add_space(4.0);
                        let label = if unread > 99 {
                            "99+".to_string()
                        } else {
                            unread.to_string()
                        };
                        egui::Frame::new()
                            .fill(theme::ACCENT)
                            .corner_radius(CornerRadius::same(8))
                            .inner_margin(Margin::symmetric(5, 2))
                            .show(ui, |ui| {
                                ui.label(
                                    RichText::new(label)
                                        .size(10.0)
                                        .strong()
                                        .color(Color32::WHITE),
                                );
                            });
                    }
                        });
                    });
            });

        // 2. Expandable drawer immediately to the left of the rail
        let Some(active_tab) = self.right_sidebar_tab else {
            return;
        };

        egui::Panel::right("zlive_right_sidebar_drawer")
            .default_size(330.0)
            .size_range(270.0..=470.0)
            .resizable(true)
            .show_separator_line(false)
            .frame(
                egui::Frame::new()
                    .fill(theme::BG_CANVAS)
                    .inner_margin(Margin {
                        left: 6,
                        right: 4,
                        top: 4,
                        bottom: 8,
                    }),
            )
            .show(ui, |ui| {
                egui::Frame::new()
                    .fill(theme::BG_PANEL)
                    .stroke(Stroke::NONE)
                    .corner_radius(CornerRadius::same(12))
                    .inner_margin(Margin::symmetric(12, 10))
                    .show(ui, |ui| match active_tab {
                        RightSidebarTab::Inspector => {
                            self.last_pane_rects
                                .insert(StudioPane::Inspector, ui.max_rect());
                            self.draw_inspector_pane(
                                ui,
                                config,
                                history,
                                layer_sizes,
                                windows,
                                signals,
                            );
                        }
                        RightSidebarTab::Chat => {
                            self.draw_chat_panel_body(ui, config, chat, signals);
                        }
                    });
            });
    }

    fn draw_chat_panel_body(
        &mut self,
        ui: &mut egui::Ui,
        config: &mut StudioConfig,
        chat: &mut ChatManager,
        signals: &mut UiSignals,
    ) {
        // Header
        ui.horizontal(|ui| {
            let (icon_rect, _) = ui.allocate_exact_size(vec2(20.0, 20.0), egui::Sense::hover());
            paint_icon(ui.painter(), icon_rect, IconKind::Chat, theme::TEXT_PRIMARY);
            ui.label(theme::semibold("Chat", 13.5, theme::TEXT_PRIMARY));

            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if icon_button(
                    ui,
                    IconKind::ChevronRight,
                    vec2(28.0, 28.0),
                    theme::TEXT_SECONDARY,
                    theme::TEXT_PRIMARY,
                    Color32::TRANSPARENT,
                    theme::BG_HOVER,
                    Stroke::NONE,
                    "Contraer chat",
                )
                .clicked()
                {
                    self.right_sidebar_tab = None;
                    config.chat_sidebar_open = false;
                    signals.config_dirty = true;
                }

                if icon_button(
                    ui,
                    IconKind::Settings,
                    vec2(28.0, 28.0),
                    if self.chat_show_setup {
                        theme::TEXT_PRIMARY
                    } else {
                        theme::TEXT_SECONDARY
                    },
                    theme::TEXT_PRIMARY,
                    if self.chat_show_setup {
                        theme::BG_HOVER
                    } else {
                        Color32::TRANSPARENT
                    },
                    theme::BG_HOVER,
                    Stroke::NONE,
                    "Configurar canales de chat",
                )
                .clicked()
                {
                    self.chat_show_setup = !self.chat_show_setup;
                }

                let enabled = chat.is_enabled();
                let toggle_label = if enabled { "Conectado" } else { "Pausado" };
                let toggle_bg = if enabled {
                    theme::OK_GREEN.gamma_multiply(0.16)
                } else {
                    theme::BG_ELEVATED
                };
                let toggle_fg = if enabled {
                    theme::OK_GREEN
                } else {
                    theme::TEXT_MUTED
                };
                if ui
                    .add(
                        egui::Button::new(RichText::new(toggle_label).size(11.0).color(toggle_fg))
                            .fill(toggle_bg)
                            .stroke(Stroke::new(1.0, theme::BORDER_SUBTLE))
                            .corner_radius(CornerRadius::same(6)),
                    )
                    .on_hover_text("Conectar o pausar lectura de chat")
                    .clicked()
                {
                    chat.set_enabled(!enabled);
                }
            });
        });

        ui.add_space(4.0);

        // Compact TTS voice bar (kept on its own row so header pills never collide)
        ui.horizontal(|ui| {
            ui.label(
                RichText::new("Lectura de voz")
                    .size(11.0)
                    .color(theme::TEXT_MUTED),
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let tts_gear_resp = icon_button(
                    ui,
                    IconKind::Sliders,
                    vec2(24.0, 24.0),
                    if self.chat_show_tts_popover {
                        theme::TEXT_PRIMARY
                    } else {
                        theme::TEXT_SECONDARY
                    },
                    theme::TEXT_PRIMARY,
                    if self.chat_show_tts_popover {
                        theme::BG_HOVER
                    } else {
                        Color32::TRANSPARENT
                    },
                    theme::BG_HOVER,
                    Stroke::NONE,
                    "Configurar lectura de voz (TTS)",
                );
                if tts_gear_resp.clicked() {
                    self.chat_show_tts_popover = !self.chat_show_tts_popover;
                    self.chat_tts_anchor = Some(tts_gear_resp.rect);
                    self.chat_tts_opened_this_frame = true;
                }

                if config.tts.enabled {
                    let skip_resp = ui
                        .add(
                            egui::Button::new(
                                RichText::new("Saltar")
                                    .size(10.5)
                                    .color(theme::TEXT_SECONDARY),
                            )
                            .fill(theme::BG_ELEVATED)
                            .stroke(Stroke::new(1.0, theme::BORDER_SUBTLE))
                            .corner_radius(CornerRadius::same(6)),
                        )
                        .on_hover_text("Saltar el mensaje de voz actual");
                    if skip_resp.clicked() {
                        signals.skip_tts = true;
                    }
                }

                let tts_btn = ui
                    .add(
                        egui::Button::new(
                            RichText::new("TTS")
                                .size(10.5)
                                .strong()
                                .color(if config.tts.enabled {
                                    theme::ACCENT_TEXT
                                } else {
                                    theme::TEXT_MUTED
                                }),
                        )
                        .fill(if config.tts.enabled {
                            theme::ACCENT_SOFT
                        } else {
                            theme::BG_ELEVATED
                        })
                        .stroke(Stroke::new(
                            1.0,
                            if config.tts.enabled {
                                theme::ACCENT
                            } else {
                                theme::BORDER_SUBTLE
                            },
                        ))
                        .corner_radius(CornerRadius::same(6)),
                    )
                    .on_hover_text("Activar o pausar lectura de chat por voz (TTS)");
                if tts_btn.clicked() {
                    config.tts.enabled = !config.tts.enabled;
                    if config.tts.enabled
                        && !config
                            .audio_channels
                            .iter()
                            .any(|c| matches!(c.kind, AudioSourceKind::Tts))
                    {
                        config.audio_channels.push(AudioChannelConfig {
                            id: Uuid::new_v4().to_string(),
                            name: "Chat TTS".to_string(),
                            kind: AudioSourceKind::Tts,
                            gain_db: 0.0,
                            muted: false,
                            stream_enabled: true,
                            record_tracks: 0b0011,
                            filters: AudioFilterConfig::default(),
                            monitor_cue: true,
                            vod_excluded: false,
                        });
                        signals.audio_channels_dirty = true;
                    }
                    signals.config_dirty = true;
                }
            });
        });

        ui.add_space(6.0);

        // Platform filter chips + connection status dots
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = vec2(4.0, 4.0);
            let all_active = self.chat_filter.is_none();
            if ui
                .add(
                    egui::Button::new(RichText::new("Todos").size(11.0).color(if all_active {
                        theme::TEXT_PRIMARY
                    } else {
                        theme::TEXT_SECONDARY
                    }))
                    .fill(if all_active {
                        theme::ACCENT_SOFT
                    } else {
                        theme::BG_ELEVATED
                    })
                    .stroke(Stroke::new(
                        1.0,
                        if all_active {
                            theme::ACCENT
                        } else {
                            theme::BORDER_SUBTLE
                        },
                    ))
                    .corner_radius(CornerRadius::same(6)),
                )
                .clicked()
            {
                self.chat_filter = None;
            }

            for dest in &config.destinations {
                if dest.chat_channel.trim().is_empty() {
                    continue;
                }
                let selected = self.chat_filter == Some(dest.platform);
                let st = chat.status(&dest.id);
                let dot_color = match st {
                    ChatConnectionState::Connected => theme::OK_GREEN,
                    ChatConnectionState::Connecting => theme::WARN_AMBER,
                    ChatConnectionState::Error(_) => theme::LIVE_RED,
                    ChatConnectionState::Unsupported(_) | ChatConnectionState::Disconnected => {
                        theme::TEXT_MUTED
                    }
                };
                let resp = ui
                    .add(
                        egui::Button::new(
                            RichText::new(format!("● {}", dest.platform.label()))
                                .size(11.0)
                                .color(dot_color),
                        )
                        .fill(if selected {
                            theme::ACCENT_SOFT
                        } else {
                            theme::BG_ELEVATED
                        })
                        .stroke(Stroke::new(
                            1.0,
                            if selected {
                                theme::ACCENT
                            } else {
                                theme::BORDER_SUBTLE
                            },
                        ))
                        .corner_radius(CornerRadius::same(6)),
                    )
                    .on_hover_text(match &st {
                        ChatConnectionState::Connected => {
                            format!("Conectado a {}", dest.chat_channel)
                        }
                        ChatConnectionState::Connecting => {
                            format!("Conectando a {}...", dest.chat_channel)
                        }
                        ChatConnectionState::Error(e) => format!("Error: {e}"),
                        ChatConnectionState::Unsupported(e) => e.clone(),
                        ChatConnectionState::Disconnected => "Desconectado".to_string(),
                    });
                if resp.clicked() {
                    self.chat_filter = if selected { None } else { Some(dest.platform) };
                }
            }
        });

        let has_any_channel = config
            .destinations
            .iter()
            .any(|d| !d.chat_channel.trim().is_empty());

        if self.chat_show_setup || !has_any_channel {
            ui.add_space(6.0);
            egui::Frame::new()
                .fill(theme::BG_ELEVATED)
                .stroke(Stroke::new(1.0, theme::BORDER_SUBTLE))
                .corner_radius(CornerRadius::same(8))
                .inner_margin(Margin::symmetric(8, 8))
                .show(ui, |ui| {
                    ui.label(theme::semibold(
                        "Canales de chat por plataforma",
                        11.5,
                        theme::TEXT_PRIMARY,
                    ));
                    ui.add_space(4.0);
                    if config.destinations.is_empty() {
                        ui.label(
                            RichText::new("Agrega un destino en Multistream primero.")
                                .size(11.0)
                                .color(theme::TEXT_MUTED),
                        );
                    } else {
                        for dest in &mut config.destinations {
                            ui.horizontal(|ui| {
                                let (icon_r, _) =
                                    ui.allocate_exact_size(vec2(18.0, 18.0), egui::Sense::hover());
                                paint_platform_icon(ui, icon_r, dest.platform);
                                ui.label(
                                    RichText::new(dest.platform.label())
                                        .size(11.5)
                                        .color(theme::TEXT_SECONDARY),
                                );
                            });
                            let hint = match dest.platform {
                                PlatformKind::YouTube => "@canal o ID/URL del directo",
                                PlatformKind::Twitch | PlatformKind::Kick => {
                                    "nombre de usuario / canal"
                                }
                                _ => "no disponible nativamente aún",
                            };
                            let resp = ui.add(
                                egui::TextEdit::singleline(&mut dest.chat_channel)
                                    .hint_text(hint)
                                    .desired_width(ui.available_width()),
                            );
                            if resp.changed() {
                                signals.config_dirty = true;
                            }
                            ui.add_space(4.0);
                        }
                    }
                });
        }

        ui.add_space(6.0);
        ui.separator();
        ui.add_space(4.0);

        // Message feed
        let avail_h = (ui.available_height() - 28.0).max(80.0);
        let scroll_out = egui::ScrollArea::vertical()
            .id_salt("zlive_chat_messages_scroll")
            .max_height(avail_h)
            .auto_shrink([false, false])
            .stick_to_bottom(self.chat_auto_scroll)
            .show(ui, |ui| {
                let msgs: Vec<_> = chat
                    .messages()
                    .iter()
                    .filter(|m| self.chat_filter.is_none_or(|p| p == m.platform))
                    .collect();

                if msgs.is_empty() {
                    ui.add_space(16.0);
                    ui.vertical_centered(|ui| {
                        ui.label(
                            RichText::new(if has_any_channel {
                                "Esperando mensajes del chat..."
                            } else {
                                "Configura un canal arriba para ver el chat en vivo."
                            })
                            .size(11.5)
                            .color(theme::TEXT_MUTED),
                        );
                    });
                    return;
                }

                for msg in msgs {
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = vec2(6.0, 3.0);
                        let (icon_r, _) =
                            ui.allocate_exact_size(vec2(18.0, 18.0), egui::Sense::hover());
                        paint_platform_icon(ui, icon_r, msg.platform);

                        let author_col = Color32::from_rgb(
                            msg.author_color[0],
                            msg.author_color[1],
                            msg.author_color[2],
                        );
                        ui.label(
                            RichText::new(format!("{}:", msg.author))
                                .size(13.0)
                                .strong()
                                .color(author_col),
                        );
                        ui.label(
                            RichText::new(&msg.text)
                                .size(13.0)
                                .color(theme::TEXT_PRIMARY),
                        );
                    });
                    ui.add_space(5.0);
                }
            });

        let max_scroll = (scroll_out.content_size.y - scroll_out.inner_rect.height()).max(0.0);
        if max_scroll > 4.0 {
            let at_bottom = scroll_out.state.unclamped_offset().y >= max_scroll - 16.0;
            self.chat_auto_scroll = at_bottom;
        }

        ui.horizontal(|ui| {
            if !self.chat_auto_scroll
                && ui
                    .small_button("Ir al final")
                    .on_hover_text("Reanudar desplazamiento automático")
                    .clicked()
            {
                self.chat_auto_scroll = true;
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if !chat.messages().is_empty() && ui.small_button("Limpiar").clicked() {
                    chat.clear_messages();
                }
            });
        });
    }

    pub(super) fn draw_chat_tts_popover(
        &mut self,
        ctx: &egui::Context,
        config: &mut StudioConfig,
        signals: &mut UiSignals,
    ) {
        let popover_w = 296.0;
        let screen = ctx.content_rect().shrink(12.0);
        let trigger = self.chat_tts_anchor.unwrap_or_else(|| {
            Rect::from_min_size(pos2(screen.right() - 280.0, screen.top() + 72.0), vec2(26.0, 26.0))
        });
        let (pivot, anchor) = super::widgets::smart_popover_placement(screen, trigger, popover_w, 340.0, true);
        let mut close = false;

        let area_resp = egui::Area::new(egui::Id::unique("popover_chat_tts"))
            .order(egui::Order::Foreground)
            .pivot(pivot)
            .fixed_pos(anchor)
            .constrain(true)
            .show(ctx, |ui| {
                egui::Frame::new()
                    .fill(theme::BG_MODAL)
                    .stroke(Stroke::new(1.0, theme::BORDER_STRONG))
                    .corner_radius(CornerRadius::same(10))
                    .inner_margin(Margin::symmetric(12, 10))
                    .shadow(egui::Shadow {
                        offset: [0, 8],
                        blur: 24,
                        spread: 0,
                        color: Color32::from_black_alpha(150),
                    })
                    .show(ui, |ui| {
                        ui.set_width(popover_w - 24.0);
                        ui.spacing_mut().item_spacing.y = 7.0;

                        ui.horizontal(|ui| {
                            ui.label(theme::semibold("Lectura de voz (TTS)", 12.5, theme::TEXT_PRIMARY));
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                if ui
                                    .checkbox(&mut config.tts.enabled, "Activo")
                                    .changed()
                                {
                                    signals.config_dirty = true;
                                }
                            });
                        });
                        ui.separator();

                        ui.horizontal(|ui| {
                            ui.label(RichText::new("Modo").size(11.5).color(theme::TEXT_MUTED));
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                if ui
                                    .selectable_label(
                                        config.tts.mode == TtsMode::AllMessages,
                                        "Todo el chat",
                                    )
                                    .clicked()
                                {
                                    config.tts.mode = TtsMode::AllMessages;
                                    signals.config_dirty = true;
                                }
                                if ui
                                    .selectable_label(
                                        config.tts.mode == TtsMode::CommandOnly,
                                        "Comando",
                                    )
                                    .clicked()
                                {
                                    config.tts.mode = TtsMode::CommandOnly;
                                    signals.config_dirty = true;
                                }
                            });
                        });

                        if config.tts.mode == TtsMode::CommandOnly {
                            ui.horizontal(|ui| {
                                ui.label(RichText::new("Prefijo").size(11.5).color(theme::TEXT_MUTED));
                                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                    if ui
                                        .add(
                                            egui::TextEdit::singleline(&mut config.tts.command_prefix)
                                                .desired_width(110.0)
                                                .hint_text("!tts"),
                                        )
                                        .changed()
                                    {
                                        signals.config_dirty = true;
                                    }
                                });
                            });
                        }

                        ui.horizontal(|ui| {
                            ui.label(RichText::new("Voz").size(11.5).color(theme::TEXT_MUTED));
                            let selected_label = config
                                .tts
                                .voice_id
                                .as_deref()
                                .and_then(|id| {
                                    self.tts_voices
                                        .iter()
                                        .find(|v| v.id == id)
                                        .map(|v| v.display_name.as_str())
                                })
                                .unwrap_or("Predeterminada de Windows");
                            egui::ComboBox::from_id_salt("tts_voice_combo")
                                .width(185.0)
                                .selected_text(selected_label)
                                .show_ui(ui, |ui| {
                                    if ui
                                        .selectable_value(
                                            &mut config.tts.voice_id,
                                            None,
                                            "Predeterminada de Windows",
                                        )
                                        .changed()
                                    {
                                        signals.config_dirty = true;
                                    }
                                    for v in &self.tts_voices {
                                        let label = if v.language.is_empty() {
                                            v.display_name.clone()
                                        } else {
                                            format!("{} ({})", v.display_name, v.language)
                                        };
                                        if ui
                                            .selectable_value(
                                                &mut config.tts.voice_id,
                                                Some(v.id.clone()),
                                                label,
                                            )
                                            .changed()
                                        {
                                            signals.config_dirty = true;
                                        }
                                    }
                                });
                        });

                        ui.horizontal(|ui| {
                            ui.label(RichText::new("Velocidad").size(11.5).color(theme::TEXT_MUTED));
                            if ui
                                .add(
                                    egui::Slider::new(&mut config.tts.rate, 0.7..=1.8)
                                        .fixed_decimals(2)
                                        .suffix("x"),
                                )
                                .changed()
                            {
                                signals.config_dirty = true;
                            }
                        });

                        ui.horizontal(|ui| {
                            ui.label(RichText::new("Cooldown").size(11.5).color(theme::TEXT_MUTED));
                            if ui
                                .add(
                                    egui::DragValue::new(&mut config.tts.cooldown_secs)
                                        .range(0..=30)
                                        .suffix(" s"),
                                )
                                .changed()
                            {
                                signals.config_dirty = true;
                            }
                            ui.add_space(6.0);
                            ui.label(RichText::new("Máx.").size(11.5).color(theme::TEXT_MUTED));
                            if ui
                                .add(
                                    egui::DragValue::new(&mut config.tts.max_chars)
                                        .range(40..=300)
                                        .suffix(" car."),
                                )
                                .changed()
                            {
                                signals.config_dirty = true;
                            }
                        });

                        if ui
                            .checkbox(&mut config.tts.read_author, "Decir nombre del usuario")
                            .changed()
                        {
                            signals.config_dirty = true;
                        }
                        if ui
                            .checkbox(&mut config.tts.ignore_links, "Ignorar mensajes con enlaces")
                            .changed()
                        {
                            signals.config_dirty = true;
                        }
                        if ui
                            .checkbox(&mut config.tts.ignore_bots, "Ignorar bots conocidos")
                            .changed()
                        {
                            signals.config_dirty = true;
                        }

                        ui.add_space(2.0);
                        ui.horizontal(|ui| {
                            if ui.button("Probar voz").clicked() {
                                signals.test_tts =
                                    Some("Hola, prueba de lectura de chat en ZLive Studio.".to_string());
                            }
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                if ui.button("Cerrar").clicked() {
                                    close = true;
                                }
                            });
                        });
                    });
            });

        if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            close = true;
        }
        if !self.chat_tts_opened_this_frame {
            let popup_open = egui::Popup::is_any_open(ctx);
            let clicked_outside = !popup_open
                && ctx.input(|i| {
                    i.pointer.any_pressed()
                        && i.pointer
                            .interact_pos()
                            .is_some_and(|p| !area_resp.response.rect.contains(p))
                });
            if clicked_outside {
                close = true;
            }
        }
        self.chat_tts_opened_this_frame = false;
        if close {
            self.chat_show_tts_popover = false;
        }
    }
}
