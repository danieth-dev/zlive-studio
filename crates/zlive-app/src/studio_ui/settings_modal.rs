use super::widgets::*;
use super::*;

fn settings_segment<T: PartialEq>(
    ui: &mut egui::Ui,
    value: &mut T,
    target: T,
    label: &str,
) -> egui::Response {
    let active = *value == target;
    let btn = egui::Button::new(if active {
        theme::semibold(label, 11.5, theme::TEXT_PRIMARY)
    } else {
        RichText::new(label).size(11.5).color(theme::TEXT_SECONDARY)
    })
    .fill(if active {
        theme::BG_SEGMENT_ACTIVE
    } else {
        theme::BG_CARD
    })
    .stroke(Stroke::new(
        1.0,
        if active {
            theme::ACCENT
        } else {
            theme::BORDER_SUBTLE
        },
    ))
    .corner_radius(CornerRadius::same(5))
    .min_size(vec2(0.0, 24.0));
    let resp = ui.add(btn);
    if resp.clicked() {
        *value = target;
    }
    resp
}

impl StudioUiState {
    pub(super) fn draw_settings_modal(
        &mut self,
        ctx: &egui::Context,
        config: &mut StudioConfig,
        history: &mut UndoStack<StudioConfig>,
        microphones: &[AudioDeviceInfo],
        telemetry: &EngineTelemetry,
        signals: &mut UiSignals,
    ) {
        let snapshot = config.clone();
        let mut changed = false;
        let mut close_clicked = false;
        let mut active_tab = self.settings_tab;

        let (should_close, modal_rect) = show_studio_modal(
            ctx,
            "modal_settings",
            "Ajustes de ZLive",
            620.0,
            |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 14.0;

                    // Left vertical navigation sidebar (136 px)
                    ui.vertical(|ui| {
                        ui.set_width(136.0);
                        ui.spacing_mut().item_spacing.y = 4.0;
                        for tab in SettingsTab::ALL {
                            let on = active_tab == tab;
                            let (tab_r, resp) =
                                ui.allocate_exact_size(vec2(136.0, 34.0), Sense::click());
                            if resp.clicked() {
                                active_tab = tab;
                            }
                            let fill = if on {
                                theme::ACCENT_SOFT
                            } else if resp.hovered() {
                                theme::BG_ELEVATED
                            } else {
                                Color32::TRANSPARENT
                            };
                            let stroke = if on {
                                Stroke::new(1.0, theme::ACCENT)
                            } else {
                                Stroke::NONE
                            };
                            ui.painter().rect(
                                tab_r,
                                CornerRadius::same(6),
                                fill,
                                stroke,
                                StrokeKind::Inside,
                            );
                            let ir = Rect::from_center_size(
                                pos2(tab_r.left() + 18.0, tab_r.center().y),
                                Vec2::splat(13.0),
                            );
                            paint_icon(
                                ui.painter(),
                                ir,
                                tab.icon(),
                                if on {
                                    theme::ACCENT_TEXT
                                } else {
                                    theme::TEXT_MUTED
                                },
                            );
                            let txt = if on {
                                theme::semibold(tab.label(), 11.5, theme::TEXT_PRIMARY)
                            } else {
                                RichText::new(tab.label())
                                    .size(11.5)
                                    .color(theme::TEXT_SECONDARY)
                            };
                            let g = egui::WidgetText::from(txt).into_galley(
                                ui,
                                Some(egui::TextWrapMode::Truncate),
                                98.0,
                                egui::TextStyle::Body,
                            );
                            ui.painter().galley(
                                pos2(ir.right() + 7.0, tab_r.center().y - g.size().y * 0.5),
                                g,
                                if on {
                                    theme::TEXT_PRIMARY
                                } else {
                                    theme::TEXT_SECONDARY
                                },
                            );
                        }
                    });

                    // Subtle vertical divider
                    let (div_r, _) =
                        ui.allocate_exact_size(vec2(1.0, 340.0), Sense::hover());
                    ui.painter().line_segment(
                        [div_r.center_top(), div_r.center_bottom()],
                        Stroke::new(1.0, theme::BORDER_SUBTLE),
                    );

                    // Right content pane (450 px, fits cleanly with zero awkward cutoff!)
                    ui.vertical(|ui| {
                        ui.set_width(452.0);
                        ui.set_min_height(340.0);
                        ui.spacing_mut().slider_width = 190.0;

                        match active_tab {
                            SettingsTab::General => {
                                ui.label(theme::semibold(
                                    "Hardware y Motor Gráfico",
                                    13.5,
                                    theme::TEXT_PRIMARY,
                                ));
                                ui.add_space(3.0);
                                egui::Frame::new()
                                    .fill(theme::BG_ELEVATED)
                                    .stroke(Stroke::new(1.0, theme::BORDER_SUBTLE))
                                    .corner_radius(CornerRadius::same(7))
                                    .inner_margin(Margin::symmetric(12, 6))
                                    .show(ui, |ui| {
                                        ui.set_width(ui.available_width());
                                        ui.horizontal(|ui| {
                                            ui.label(theme::semibold(
                                                &telemetry.gpu_name,
                                                12.5,
                                                theme::TEXT_PRIMARY,
                                            ));
                                            ui.with_layout(
                                                egui::Layout::right_to_left(egui::Align::Center),
                                                |ui| {
                                                    ui.label(theme::mono(
                                                        "Direct3D 11 Zero-Copy",
                                                        10.5,
                                                        theme::OK_GREEN,
                                                    ));
                                                },
                                            );
                                        });
                                        ui.label(theme::mono(
                                            format!(
                                                "{} MB VRAM · {:.0} fps · {:.2} ms/frame",
                                                telemetry.gpu_vram_mb,
                                                telemetry.compositor_fps,
                                                telemetry.gpu_frame_ms
                                            ),
                                            10.5,
                                            theme::TEXT_MUTED,
                                        ));
                                        ui.add_space(4.0);
                                        ui.horizontal(|ui| {
                                            ui.label(theme::semibold(
                                                "Escalado de fuentes",
                                                11.0,
                                                theme::TEXT_SECONDARY,
                                            ))
                                            .on_hover_text(
                                                "Filtro HLSL usado al reducir fuentes 1440p/4K hacia el lienzo 1080p.",
                                            );
                                            ui.with_layout(
                                                egui::Layout::right_to_left(egui::Align::Center),
                                                |ui| {
                                                    egui::ComboBox::from_id_salt(
                                                        "settings_scale_filter",
                                                    )
                                                    .width(196.0)
                                                    .selected_text(config.scale_filter.label())
                                                    .show_ui(ui, |ui| {
                                                        for filter in zlive_core::ScaleFilter::ALL {
                                                            if ui
                                                                .selectable_value(
                                                                    &mut config.scale_filter,
                                                                    filter,
                                                                    filter.label(),
                                                                )
                                                                .changed()
                                                            {
                                                                signals.config_dirty = true;
                                                            }
                                                        }
                                                    });
                                                },
                                            );
                                        });
                                    });

                                ui.add_space(2.0);
                                egui::Frame::new()
                                    .fill(theme::BG_ELEVATED)
                                    .stroke(Stroke::new(1.0, theme::BORDER_SUBTLE))
                                    .corner_radius(CornerRadius::same(7))
                                    .inner_margin(Margin::symmetric(12, 4))
                                    .show(ui, |ui| {
                                        ui.set_width(ui.available_width());
                                        ui.label(theme::semibold(
                                            "Rendimiento e Integración",
                                            11.5,
                                            theme::TEXT_SECONDARY,
                                        ));
                                        ui.add_space(4.0);
                                        ui.horizontal(|ui| {
                                            if ui
                                                .checkbox(&mut config.game_mode, "Modo Juego")
                                                .on_hover_text(
                                                    "Oculta la vista previa del lienzo y limita la interfaz (~8 Hz) para ahorrar GPU mientras juegas o haces directo; grabación y directo siguen a FPS nativos.",
                                                )
                                                .changed()
                                            {
                                                signals.config_dirty = true;
                                            }
                                            ui.with_layout(
                                                egui::Layout::right_to_left(egui::Align::Center),
                                                |ui| {
                                                    ui.add_enabled_ui(!config.game_mode, |ui| {
                                                        egui::ComboBox::from_id_salt(
                                                            "settings_preview_refresh",
                                                        )
                                                        .width(164.0)
                                                        .selected_text(
                                                            config.preview_refresh.label(),
                                                        )
                                                        .show_ui(ui, |ui| {
                                                            for mode in
                                                                zlive_core::PreviewRefreshMode::ALL
                                                            {
                                                                if ui
                                                                    .selectable_value(
                                                                        &mut config.preview_refresh,
                                                                        mode,
                                                                        mode.label(),
                                                                    )
                                                                    .changed()
                                                                {
                                                                    signals.config_dirty = true;
                                                                }
                                                            }
                                                        });
                                                    });
                                                    ui.label(theme::semibold(
                                                        "Vista previa",
                                                        11.0,
                                                        theme::TEXT_SECONDARY,
                                                    ))
                                                    .on_hover_text(
                                                        "Frecuencia de refresco de la interfaz y vista previa. En Automático baja a 25 Hz cuando la ventana no tiene foco. El directo y la grabación siempre van a FPS nativos.",
                                                    );
                                                },
                                            );
                                        });
                                        ui.add_space(3.0);
                                        ui.horizontal(|ui| {
                                            if ui
                                                .checkbox(
                                                    &mut config.minimize_to_tray,
                                                    "Minimizar a la bandeja",
                                                )
                                                .on_hover_text(
                                                    "Oculta la ventana de la barra de tareas al minimizarla; puedes restaurarla desde el icono de la bandeja.",
                                                )
                                                .changed()
                                            {
                                                signals.config_dirty = true;
                                            }
                                            ui.add_space(12.0);
                                            if ui
                                                .checkbox(
                                                    &mut config.close_to_tray_when_active,
                                                    "Ocultar al cerrar si hay salidas activas",
                                                )
                                                .on_hover_text(
                                                    "Evita cortes accidentales al pulsar la X: oculta la ventana en la bandeja mientras sigas en directo, grabando o con el Replay Buffer activo.",
                                                )
                                                .changed()
                                            {
                                                signals.config_dirty = true;
                                            }
                                        });
                                        ui.add_space(3.0);
                                        ui.horizontal(|ui| {
                                            if ui
                                                .checkbox(
                                                    &mut config.obs_ws_enabled,
                                                    "Puente OBS WebSocket (Streamer.bot)",
                                                )
                                                .on_hover_text(
                                                    "Servidor obs-websocket v5 local en 127.0.0.1 para conectar Streamer.bot (escenas, capas, audio y clips).",
                                                )
                                                .changed()
                                            {
                                                signals.config_dirty = true;
                                            }
                                            ui.with_layout(
                                                egui::Layout::right_to_left(egui::Align::Center),
                                                |ui| {
                                                    ui.label(theme::mono(
                                                        format!(
                                                            "ws://127.0.0.1:{}",
                                                            config.obs_ws_port
                                                        ),
                                                        10.0,
                                                        if config.obs_ws_enabled {
                                                            theme::OK_GREEN
                                                        } else {
                                                            theme::TEXT_MUTED
                                                        },
                                                    ));
                                                },
                                            );
                                        });
                                        ui.add_space(3.0);
                                        ui.horizontal(|ui| {
                                            if ui
                                                .checkbox(
                                                    &mut config.mcp_enabled,
                                                    "Servidor MCP local",
                                                )
                                                .on_hover_text(
                                                    "Expone FPS, escenas, audio y clips solo en 127.0.0.1. Nunca expone stream_key ni inicia directos.",
                                                )
                                                .changed()
                                            {
                                                signals.config_dirty = true;
                                            }
                                            ui.with_layout(
                                                egui::Layout::right_to_left(egui::Align::Center),
                                                |ui| {
                                                    ui.label(theme::mono(
                                                        format!(
                                                            "http://127.0.0.1:{}/mcp",
                                                            config.mcp_port
                                                        ),
                                                        10.0,
                                                        if config.mcp_enabled {
                                                            theme::OK_GREEN
                                                        } else {
                                                            theme::TEXT_MUTED
                                                        },
                                                    ));
                                                },
                                            );
                                        });
                                    });

                                ui.add_space(2.0);
                                egui::Frame::new()
                                    .fill(theme::BG_ELEVATED)
                                    .stroke(Stroke::new(1.0, theme::BORDER_SUBTLE))
                                    .corner_radius(CornerRadius::same(7))
                                    .inner_margin(Margin::symmetric(12, 4))
                                    .show(ui, |ui| {
                                        ui.set_width(ui.available_width());
                                        ui.horizontal(|ui| {
                                            ui.label(theme::semibold(
                                                "Diagnóstico y registro",
                                                11.5,
                                                theme::TEXT_SECONDARY,
                                            ));
                                            ui.with_layout(
                                                egui::Layout::right_to_left(egui::Align::Center),
                                                |ui| {
                                                    if icon_label_button(
                                                        ui,
                                                        IconKind::Folder,
                                                        "Abrir carpeta de logs",
                                                        theme::ACCENT_TEXT,
                                                        theme::TEXT_PRIMARY,
                                                        theme::BG_CARD,
                                                        theme::BG_HOVER,
                                                        Stroke::new(1.0, theme::BORDER_STRONG),
                                                        vec2(0.0, 24.0),
                                                    )
                                                    .on_hover_text(
                                                        "Abre %APPDATA%\\ZLive\\ZLive\\config\\logs",
                                                    )
                                                    .clicked()
                                                    {
                                                        signals.open_logs_folder = true;
                                                    }
                                                },
                                            );
                                        });
                                        ui.add_space(2.0);
                                        ui.label(
                                            RichText::new(
                                                "Logs locales con rotación automática (5 MB). Nunca guardan stream_key.",
                                            )
                                            .size(11.0)
                                            .color(theme::TEXT_MUTED),
                                        );
                                    });

                                ui.add_space(3.0);
                                egui::Frame::new()
                                    .fill(theme::BG_ELEVATED)
                                    .stroke(Stroke::new(1.0, theme::BORDER_SUBTLE))
                                    .corner_radius(CornerRadius::same(7))
                                    .inner_margin(Margin::symmetric(12, 5))
                                    .show(ui, |ui| {
                                        ui.set_width(ui.available_width());
                                        ui.horizontal(|ui| {
                                            let text_w = (ui.available_width() - 196.0).max(160.0);
                                            ui.allocate_ui(vec2(text_w, 0.0), |ui| {
                                                ui.label(theme::semibold(
                                                    "Apoyar el proyecto",
                                                    11.5,
                                                    theme::TEXT_SECONDARY,
                                                ));
                                                ui.add(
                                                    egui::Label::new(
                                                        RichText::new(
                                                            "Si no puedes donar, apóyame siguiéndome :D",
                                                        )
                                                        .size(10.5)
                                                        .color(theme::TEXT_MUTED),
                                                    )
                                                    .wrap(),
                                                );
                                            });
                                            ui.with_layout(
                                                egui::Layout::right_to_left(egui::Align::Center),
                                                |ui| {
                                                    ui.spacing_mut().item_spacing.x = 6.0;
                                                    if ui
                                                        .button(
                                                            RichText::new("Instagram")
                                                                .size(11.5)
                                                                .color(theme::TEXT_PRIMARY),
                                                        )
                                                        .on_hover_text(
                                                            "https://www.instagram.com/daniethperez/",
                                                        )
                                                        .clicked()
                                                    {
                                                        ui.ctx().open_url(egui::OpenUrl::new_tab(
                                                            "https://www.instagram.com/daniethperez/",
                                                        ));
                                                    }
                                                    if ui
                                                        .button(
                                                            RichText::new("Donar en Ko-fi")
                                                                .size(11.5)
                                                                .color(theme::TEXT_PRIMARY),
                                                        )
                                                        .on_hover_text("https://ko-fi.com/danieth")
                                                        .clicked()
                                                    {
                                                        ui.ctx().open_url(egui::OpenUrl::new_tab(
                                                            "https://ko-fi.com/danieth",
                                                        ));
                                                    }
                                                },
                                            );
                                        });
                                    });
                            }
                            SettingsTab::Audio => {
                                ui.label(theme::semibold(
                                    "Audio y Micrófono (WASAPI 48 kHz)",
                                    13.5,
                                    theme::TEXT_PRIMARY,
                                ));
                                ui.add_space(3.0);
                                egui::Frame::new()
                                    .fill(theme::BG_ELEVATED)
                                    .stroke(Stroke::new(1.0, theme::BORDER_SUBTLE))
                                    .corner_radius(CornerRadius::same(7))
                                    .inner_margin(Margin::symmetric(12, 8))
                                    .show(ui, |ui| {
                                        ui.set_width(ui.available_width());
                                        ui.label(theme::semibold(
                                            "Dispositivo de micrófono",
                                            11.5,
                                            theme::TEXT_SECONDARY,
                                        ));
                                        ui.add_space(6.0);
                                        if let Some(mic_ch) = config.audio_channels.iter_mut().find(
                                            |ch| matches!(ch.kind, AudioSourceKind::Microphone { .. }),
                                        ) && let AudioSourceKind::Microphone { device_id } =
                                            &mut mic_ch.kind
                                        {
                                            let selected_label = match device_id.as_deref() {
                                                None | Some("") => {
                                                    "Predeterminado de Windows".to_string()
                                                }
                                                Some(id) => microphones
                                                    .iter()
                                                    .find(|m| m.id == id)
                                                    .map(|m| m.name.clone())
                                                    .unwrap_or_else(|| {
                                                        "Dispositivo guardado (no conectado)"
                                                            .to_string()
                                                    }),
                                            };
                                            ui.horizontal(|ui| {
                                                egui::ComboBox::from_id_salt("settings_mic_device")
                                                    .width(340.0)
                                                    .selected_text(truncate(&selected_label, 42))
                                                    .show_ui(ui, |ui| {
                                                        if ui
                                                            .selectable_label(
                                                                device_id.is_none(),
                                                                "Predeterminado de Windows",
                                                            )
                                                            .clicked()
                                                        {
                                                            *device_id = None;
                                                            changed = true;
                                                            signals.audio_channels_dirty = true;
                                                        }
                                                        for mic in microphones {
                                                            let is_sel = device_id.as_deref()
                                                                == Some(mic.id.as_str());
                                                            if ui
                                                                .selectable_label(is_sel, &mic.name)
                                                                .clicked()
                                                            {
                                                                *device_id = Some(mic.id.clone());
                                                                changed = true;
                                                                signals.audio_channels_dirty = true;
                                                            }
                                                        }
                                                    });
                                                if icon_button(
                                                    ui,
                                                    IconKind::Refresh,
                                                    vec2(26.0, 26.0),
                                                    theme::TEXT_SECONDARY,
                                                    theme::TEXT_PRIMARY,
                                                    theme::BG_CARD,
                                                    theme::BG_HOVER,
                                                    Stroke::new(1.0, theme::BORDER_SUBTLE),
                                                    "Actualizar dispositivos de audio",
                                                )
                                                .clicked()
                                                {
                                                    signals.refresh_audio_devices = true;
                                                }
                                            });
                                        }
                                    });

                                ui.add_space(8.0);
                                egui::Frame::new()
                                    .fill(theme::BG_ELEVATED)
                                    .stroke(Stroke::new(1.0, theme::BORDER_SUBTLE))
                                    .corner_radius(CornerRadius::same(7))
                                    .inner_margin(Margin::symmetric(12, 10))
                                    .show(ui, |ui| {
                                        ui.set_width(ui.available_width());
                                        ui.label(theme::semibold(
                                            "Bitrate de audio AAC (directo)",
                                            11.5,
                                            theme::TEXT_SECONDARY,
                                        ));
                                        ui.add_space(6.0);
                                        ui.horizontal(|ui| {
                                            ui.spacing_mut().item_spacing.x = 6.0;
                                            for kbps in [128u32, 160, 192] {
                                                changed |= settings_segment(
                                                    ui,
                                                    &mut config.stream_profile.audio_bitrate_kbps,
                                                    kbps,
                                                    &format!("{kbps} kbps"),
                                                )
                                                .changed();
                                            }
                                        });
                                        ui.add_space(4.0);
                                        ui.label(
                                            RichText::new(
                                                "Frecuencia fija de estudio: 48 kHz estéreo con 4 pistas independientes para grabación fMP4.",
                                            )
                                            .size(10.5)
                                            .color(theme::TEXT_MUTED),
                                        );
                                    });
                            }
                            SettingsTab::Stream => {
                                ui.label(theme::semibold(
                                    "Perfil de Emisión (CBR NVENC)",
                                    13.5,
                                    theme::TEXT_PRIMARY,
                                ));
                                ui.add_space(3.0);
                                egui::Frame::new()
                                    .fill(theme::BG_ELEVATED)
                                    .stroke(Stroke::new(1.0, theme::BORDER_SUBTLE))
                                    .corner_radius(CornerRadius::same(7))
                                    .inner_margin(Margin::symmetric(12, 6))
                                    .show(ui, |ui| {
                                        ui.set_width(ui.available_width());
                                        ui.label(theme::semibold(
                                            "Códec de vídeo",
                                            11.5,
                                            theme::TEXT_SECONDARY,
                                        ));
                                        ui.add_space(2.0);
                                        ui.horizontal(|ui| {
                                            ui.spacing_mut().item_spacing.x = 6.0;
                                            changed |= settings_segment(
                                                ui,
                                                &mut config.stream_profile.codec,
                                                VideoCodec::H264,
                                                VideoCodec::H264.label(),
                                            )
                                            .changed();
                                            changed |= settings_segment(
                                                ui,
                                                &mut config.stream_profile.codec,
                                                VideoCodec::Hevc,
                                                VideoCodec::Hevc.label(),
                                            )
                                            .changed();
                                            let av1_label = if telemetry.av1_supported {
                                                VideoCodec::Av1.label()
                                            } else {
                                                "AV1 (RTX 40+)"
                                            };
                                            changed |= ui
                                                .add_enabled_ui(telemetry.av1_supported, |ui| {
                                                    settings_segment(
                                                        ui,
                                                        &mut config.stream_profile.codec,
                                                        VideoCodec::Av1,
                                                        av1_label,
                                                    )
                                                })
                                                .inner
                                                .on_disabled_hover_text(
                                                    "Tu GPU actual no incluye NVENC AV1 (requiere RTX 40+).",
                                                )
                                                .on_hover_text(
                                                    "Enhanced RTMP (av01) para YouTube: máxima calidad por bitrate.",
                                                )
                                                .changed();
                                        });
                                        ui.add_space(3.0);
                                        ui.label(
                                            RichText::new(
                                                "H.264: Twitch/Kick/TikTok · HEVC / AV1: Enhanced RTMP (YouTube)",
                                            )
                                            .size(10.5)
                                            .color(theme::TEXT_MUTED),
                                        );
                                    });

                                ui.add_space(8.0);
                                egui::Frame::new()
                                    .fill(theme::BG_ELEVATED)
                                    .stroke(Stroke::new(1.0, theme::BORDER_SUBTLE))
                                    .corner_radius(CornerRadius::same(7))
                                    .inner_margin(Margin::symmetric(12, 10))
                                    .show(ui, |ui| {
                                        ui.set_width(ui.available_width());
                                        ui.label(theme::semibold(
                                            "Tasas de bits y sincronía",
                                            11.5,
                                            theme::TEXT_SECONDARY,
                                        ));
                                        ui.add_space(6.0);
                                        let sw = 190.0;
                                        changed |= with_crimson_slider(ui, sw, |ui| {
                                            ui.add(
                                                egui::Slider::new(
                                                    &mut config.stream_profile.bitrate_kbps,
                                                    2500..=15000,
                                                )
                                                .text("Bitrate 16:9 (kbps)"),
                                            )
                                        })
                                        .changed();
                                        changed |= with_crimson_slider(ui, sw, |ui| {
                                            ui.add(
                                                egui::Slider::new(
                                                    &mut config
                                                        .stream_profile
                                                        .vertical_bitrate_kbps,
                                                    2500..=15000,
                                                )
                                                .text("Bitrate 9:16 (kbps)"),
                                            )
                                        })
                                        .changed();
                                        ui.add_space(6.0);
                                        ui.horizontal(|ui| {
                                            ui.spacing_mut().item_spacing.x = 6.0;
                                            ui.label("FPS:");
                                            changed |= settings_segment(
                                                ui,
                                                &mut config.stream_profile.fps,
                                                60,
                                                "60 fps",
                                            )
                                            .changed();
                                            changed |= settings_segment(
                                                ui,
                                                &mut config.stream_profile.fps,
                                                30,
                                                "30 fps",
                                            )
                                            .changed();
                                            ui.add_space(12.0);
                                            ui.label("Keyframe:");
                                            changed |= settings_segment(
                                                ui,
                                                &mut config.stream_profile.keyframe_interval_secs,
                                                2,
                                                "2 s",
                                            )
                                            .changed();
                                            changed |= settings_segment(
                                                ui,
                                                &mut config.stream_profile.keyframe_interval_secs,
                                                1,
                                                "1 s",
                                            )
                                            .changed();
                                        });
                                        ui.add_space(4.0);
                                        ui.horizontal(|ui| {
                                            ui.spacing_mut().item_spacing.x = 6.0;
                                            ui.label("Calidad NVENC:");
                                            for q in zlive_core::EncoderQualityPreset::ALL {
                                                changed |= settings_segment(
                                                    ui,
                                                    &mut config.stream_profile.quality_preset,
                                                    q,
                                                    q.label(),
                                                )
                                                .changed();
                                            }
                                        });
                                    });
                            }
                            SettingsTab::Recording => {
                                ui.label(theme::semibold(
                                    "Grabación Local y Replay Buffer (Hybrid MP4)",
                                    13.5,
                                    theme::TEXT_PRIMARY,
                                ));
                                ui.add_space(2.0);
                                egui::Frame::new()
                                    .fill(theme::BG_ELEVATED)
                                    .stroke(Stroke::new(1.0, theme::BORDER_SUBTLE))
                                    .corner_radius(CornerRadius::same(7))
                                    .inner_margin(Margin::symmetric(12, 4))
                                    .show(ui, |ui| {
                                        ui.set_width(ui.available_width());
                                        ui.label(theme::semibold(
                                            "Modo de codificación",
                                            11.5,
                                            theme::TEXT_SECONDARY,
                                        ));
                                        ui.add_space(1.0);
                                        changed |= ui
                                            .radio_value(
                                                &mut config.record_profile.mode,
                                                RecordMode::IndependentCqp,
                                                RecordMode::IndependentCqp.label(),
                                            )
                                            .changed();
                                        changed |= ui
                                            .radio_value(
                                                &mut config.record_profile.mode,
                                                RecordMode::SharedStreamEco,
                                                RecordMode::SharedStreamEco.label(),
                                            )
                                            .changed();

                                        if config.record_profile.mode == RecordMode::IndependentCqp
                                        {
                                            ui.add_space(2.0);
                                            ui.horizontal(|ui| {
                                                ui.spacing_mut().item_spacing.x = 6.0;
                                                ui.label("Códec:");
                                                changed |= settings_segment(
                                                    ui,
                                                    &mut config.record_profile.codec,
                                                    VideoCodec::Hevc,
                                                    "HEVC (Recomendado)",
                                                )
                                                .changed();
                                                let av1_rec_label = if telemetry.av1_supported {
                                                    "AV1"
                                                } else {
                                                    "AV1 (RTX 40+)"
                                                };
                                                changed |= ui
                                                    .add_enabled_ui(telemetry.av1_supported, |ui| {
                                                        settings_segment(
                                                            ui,
                                                            &mut config.record_profile.codec,
                                                            VideoCodec::Av1,
                                                            av1_rec_label,
                                                        )
                                                    })
                                                    .inner
                                                    .on_disabled_hover_text(
                                                        "Tu GPU actual no incluye NVENC AV1 (requiere RTX 40+).",
                                                    )
                                                    .on_hover_text(
                                                        "Grabación fMP4 en AV1 (av01): menor peso con máxima calidad.",
                                                    )
                                                    .changed();
                                                changed |= settings_segment(
                                                    ui,
                                                    &mut config.record_profile.codec,
                                                    VideoCodec::H264,
                                                    "H.264",
                                                )
                                                .changed();
                                                if config.record_profile.codec != VideoCodec::H264 {
                                                    ui.add_space(4.0);
                                                    changed |= ui
                                                        .checkbox(
                                                            &mut config.record_profile.ten_bit,
                                                            "10-bit",
                                                        )
                                                        .on_hover_text(
                                                            "Graba en P010 10-bit HEVC/AV1 para eliminar banding en escenas oscuras.",
                                                        )
                                                        .changed();
                                                }
                                            });
                                            changed |= with_crimson_slider(ui, 190.0, |ui| {
                                                ui.add(
                                                    egui::Slider::new(
                                                        &mut config.record_profile.cqp,
                                                        14..=26,
                                                    )
                                                    .text("CQP (18–20 ideal)"),
                                                )
                                            })
                                            .changed();
                                            ui.horizontal(|ui| {
                                                ui.spacing_mut().item_spacing.x = 6.0;
                                                ui.label("Calidad NVENC:");
                                                for q in zlive_core::EncoderQualityPreset::ALL {
                                                    changed |= settings_segment(
                                                        ui,
                                                        &mut config
                                                            .record_profile
                                                            .quality_preset,
                                                        q,
                                                        q.label(),
                                                    )
                                                    .changed();
                                                }
                                            });
                                        }
                                        ui.add_space(2.0);
                                        ui.horizontal(|ui| {
                                            ui.spacing_mut().item_spacing.x = 6.0;
                                            ui.label("Lienzo:");
                                            if config.viewport_mode == ViewportMode::Dual {
                                                for mode in [
                                                    RecordCanvasMode::Horizontal,
                                                    RecordCanvasMode::Vertical,
                                                    RecordCanvasMode::Both,
                                                ] {
                                                    changed |= settings_segment(
                                                        ui,
                                                        &mut config.record_profile.canvas_mode,
                                                        mode,
                                                        mode.label(),
                                                    )
                                                    .changed();
                                                }
                                            } else {
                                                let fixed_label = match config.viewport_mode {
                                                    ViewportMode::VerticalOnly => {
                                                        "Vertical (9:16)"
                                                    }
                                                    ViewportMode::HorizontalOnly
                                                    | ViewportMode::Dual => "Horizontal (16:9)",
                                                };
                                                ui.label(theme::semibold(
                                                    fixed_label,
                                                    11.5,
                                                    theme::TEXT_PRIMARY,
                                                ));
                                                ui.label(
                                                    RichText::new(
                                                        "· Cambia a vista Doble para 9:16 o Ambos",
                                                    )
                                                    .size(10.5)
                                                    .color(theme::TEXT_MUTED),
                                                );
                                            }
                                        });
                                    });

                                ui.add_space(2.0);
                                egui::Frame::new()
                                    .fill(theme::BG_ELEVATED)
                                    .stroke(Stroke::new(1.0, theme::BORDER_SUBTLE))
                                    .corner_radius(CornerRadius::same(7))
                                    .inner_margin(Margin::symmetric(12, 4))
                                    .show(ui, |ui| {
                                        ui.set_width(ui.available_width());
                                        changed |= ui
                                            .checkbox(
                                                &mut config.record_profile.multi_track_audio,
                                                "4 pistas de audio separadas (Master / Juego / Mic / Apps)",
                                            )
                                            .changed();
                                        ui.add_space(1.0);
                                        ui.horizontal(|ui| {
                                            ui.label("Carpeta:");
                                            changed |= ui
                                                .add(
                                                    egui::TextEdit::singleline(
                                                        &mut config.record_profile.output_dir,
                                                    )
                                                    .desired_width(ui.available_width() - 84.0),
                                                )
                                                .changed();
                                            let pick_busy = self.pending_output_dir_pick.is_some();
                                            if ui
                                                .add_enabled(
                                                    !pick_busy,
                                                    egui::Button::new(if pick_busy {
                                                        "Abriendo..."
                                                    } else {
                                                        "Elegir..."
                                                    }),
                                                )
                                                .clicked()
                                            {
                                                let (tx, rx) = std::sync::mpsc::sync_channel(1);
                                                self.pending_output_dir_pick = Some(rx);
                                                let _ = std::thread::Builder::new()
                                                    .name("zlive-rfd-folder".to_string())
                                                    .spawn(move || {
                                                        let dir =
                                                            rfd::FileDialog::new().pick_folder();
                                                        let _ = tx.send(dir);
                                                    });
                                            }
                                        });
                                    });

                                ui.add_space(2.0);
                                egui::Frame::new()
                                    .fill(theme::BG_ELEVATED)
                                    .stroke(Stroke::new(1.0, theme::BORDER_SUBTLE))
                                    .corner_radius(CornerRadius::same(7))
                                    .inner_margin(Margin::symmetric(12, 4))
                                    .show(ui, |ui| {
                                        ui.set_width(ui.available_width());
                                        ui.horizontal(|ui| {
                                            ui.label(theme::semibold(
                                                "Replay Buffer (Clips en RAM)",
                                                11.5,
                                                theme::TEXT_SECONDARY,
                                            ));
                                            let est_mb =
                                                config.record_profile.replay_buffer_secs * 3;
                                            ui.label(theme::mono(
                                                format!("~{est_mb} MB RAM · subcarpeta Clips"),
                                                10.0,
                                                theme::TEXT_MUTED,
                                            ));
                                        });
                                        ui.add_space(1.0);
                                        ui.horizontal(|ui| {
                                            ui.spacing_mut().item_spacing.x = 6.0;
                                            ui.label("Duración:");
                                            for secs in [15u32, 30, 60, 90, 120] {
                                                changed |= settings_segment(
                                                    ui,
                                                    &mut config.record_profile.replay_buffer_secs,
                                                    secs,
                                                    &format!("{secs} s"),
                                                )
                                                .changed();
                                            }
                                        });
                                        ui.add_space(3.0);
                                        changed |= ui
                                            .checkbox(
                                                &mut config.record_profile.replay_auto_on_stream,
                                                "Activar automáticamente al iniciar Directo",
                                            )
                                            .changed();
                                    });
                            }
                            SettingsTab::Hotkeys => {
                                ui.label(theme::semibold(
                                    "Atajos Globales (funcionan en pantalla completa)",
                                    13.5,
                                    theme::TEXT_PRIMARY,
                                ));
                                ui.add_space(4.0);

                                // Live key capture when user clicked "Asignar"
                                if let Some(target_action) = self.capturing_hotkey {
                                    let captured = ui.input(|i| {
                                        for ev in &i.events {
                                            if let egui::Event::Key {
                                                key,
                                                pressed: true,
                                                modifiers,
                                                ..
                                            } = ev
                                            {
                                                if *key == egui::Key::Escape {
                                                    return Some(None);
                                                }
                                                if let Some(vk) = egui_key_to_vk(*key) {
                                                    return Some(Some(HotkeyBinding {
                                                        ctrl: modifiers.ctrl || modifiers.command,
                                                        alt: modifiers.alt,
                                                        shift: modifiers.shift,
                                                        vk,
                                                    }));
                                                }
                                            }
                                        }
                                        None
                                    });
                                    if let Some(res) = captured {
                                        if let Some(binding) = res {
                                            config.hotkeys.set(target_action, Some(binding));
                                            changed = true;
                                            signals.hotkeys_dirty = true;
                                        }
                                        self.capturing_hotkey = None;
                                    }
                                }

                                egui::Frame::new()
                                    .fill(theme::BG_ELEVATED)
                                    .stroke(Stroke::new(1.0, theme::BORDER_SUBTLE))
                                    .corner_radius(CornerRadius::same(7))
                                    .inner_margin(Margin::symmetric(12, 8))
                                    .show(ui, |ui| {
                                        ui.set_width(ui.available_width());
                                        if ui
                                            .checkbox(
                                                &mut config.hotkeys.enabled,
                                                "Activar atajos globales de Windows (seguros con anti-cheat)",
                                            )
                                            .changed()
                                        {
                                            changed = true;
                                            signals.hotkeys_dirty = true;
                                        }
                                        if ui
                                            .checkbox(
                                                &mut config.hotkeys.sound_feedback,
                                                "Tono sutil de confirmación al guardar Clip o silenciar Micrófono",
                                            )
                                            .changed()
                                        {
                                            changed = true;
                                        }
                                    });

                                ui.add_space(5.0);
                                egui::Frame::new()
                                    .fill(theme::BG_ELEVATED)
                                    .stroke(Stroke::new(1.0, theme::BORDER_SUBTLE))
                                    .corner_radius(CornerRadius::same(7))
                                    .inner_margin(Margin::symmetric(12, 8))
                                    .show(ui, |ui| {
                                        ui.spacing_mut().item_spacing.y = 5.0;
                                        for action in HotkeyAction::ALL {
                                            let is_capturing =
                                                self.capturing_hotkey == Some(action);
                                            ui.horizontal(|ui| {
                                                ui.label(
                                                    RichText::new(action.label())
                                                        .size(11.5)
                                                        .color(theme::TEXT_PRIMARY),
                                                );
                                                ui.with_layout(
                                                    egui::Layout::right_to_left(
                                                        egui::Align::Center,
                                                    ),
                                                    |ui| {
                                                        ui.spacing_mut().item_spacing.x = 4.0;
                                                        if ui
                                                            .small_button("Limpiar")
                                                            .on_hover_text("Desactivar este atajo")
                                                            .clicked()
                                                        {
                                                            config.hotkeys.set(action, None);
                                                            if is_capturing {
                                                                self.capturing_hotkey = None;
                                                            }
                                                            changed = true;
                                                            signals.hotkeys_dirty = true;
                                                        }
                                                        let assign_btn = egui::Button::new(
                                                            theme::semibold(
                                                                if is_capturing {
                                                                    "Pulsa teclas... (Esc)"
                                                                } else {
                                                                    "Asignar"
                                                                },
                                                                10.5,
                                                                if is_capturing {
                                                                    Color32::WHITE
                                                                } else {
                                                                    theme::TEXT_PRIMARY
                                                                },
                                                            ),
                                                        )
                                                        .fill(if is_capturing {
                                                            theme::ACCENT
                                                        } else {
                                                            theme::BG_CARD
                                                        })
                                                        .stroke(Stroke::new(
                                                            1.0,
                                                            if is_capturing {
                                                                theme::ACCENT_HOVER
                                                            } else {
                                                                theme::BORDER_STRONG
                                                            },
                                                        ));
                                                        if ui.add(assign_btn).clicked() {
                                                            self.capturing_hotkey = if is_capturing
                                                            {
                                                                None
                                                            } else {
                                                                Some(action)
                                                            };
                                                        }
                                                        let cur_txt = config
                                                            .hotkeys
                                                            .get(action)
                                                            .map(|b| b.display_label())
                                                            .unwrap_or_else(|| {
                                                                "Sin asignar".to_string()
                                                            });
                                                        egui::Frame::new()
                                                            .fill(theme::BG_CANVAS)
                                                            .stroke(Stroke::new(
                                                                1.0,
                                                                theme::BORDER_SUBTLE,
                                                            ))
                                                            .corner_radius(CornerRadius::same(4))
                                                            .inner_margin(Margin::symmetric(6, 2))
                                                            .show(ui, |ui| {
                                                                ui.label(theme::mono(
                                                                    cur_txt,
                                                                    10.5,
                                                                    if config
                                                                        .hotkeys
                                                                        .get(action)
                                                                        .is_some()
                                                                    {
                                                                        theme::ACCENT_TEXT
                                                                    } else {
                                                                        theme::TEXT_MUTED
                                                                    },
                                                                ));
                                                            });
                                                    },
                                                );
                                            });
                                        }
                                    });

                                ui.add_space(5.0);
                                if ui.button("Restablecer atajos por defecto").clicked() {
                                    config.hotkeys = HotkeysConfig::default();
                                    self.capturing_hotkey = None;
                                    changed = true;
                                    signals.hotkeys_dirty = true;
                                }
                            }
                        }
                    });
                });

                ui.add_space(10.0);
                ui.separator();
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    ui.label(theme::mono(
                        format!(
                            "ZLive Studio v{} · Cambios guardados automáticamente",
                            env!("CARGO_PKG_VERSION")
                        ),
                        10.5,
                        theme::TEXT_MUTED,
                    ));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui
                            .add(
                                egui::Button::new(theme::semibold(
                                    "Cerrar",
                                    12.0,
                                    theme::TEXT_PRIMARY,
                                ))
                                .fill(theme::BG_ELEVATED)
                                .stroke(Stroke::new(1.0, theme::BORDER_STRONG))
                                .min_size(Vec2::new(96.0, 28.0)),
                            )
                            .clicked()
                        {
                            close_clicked = true;
                        }
                    });
                });
            },
        );

        self.settings_tab = active_tab;
        self.last_settings_modal_rect = Some(modal_rect);

        if changed {
            history.push_snapshot(snapshot);
            signals.config_dirty = true;
        }
        self.show_settings = !(close_clicked || should_close);
    }
}
