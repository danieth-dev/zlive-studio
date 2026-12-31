use super::widgets::*;
use super::*;

impl StudioUiState {
    pub(super) fn draw_add_audio_app_modal(
        &mut self,
        ctx: &egui::Context,
        config: &mut StudioConfig,
        audio_apps: &[AudioAppInfo],
        microphones: &[AudioDeviceInfo],
        signals: &mut UiSignals,
    ) {
        let mut added_channel: Option<AudioChannelConfig> = None;
        let mut close_popover = false;

        let has_system_audio = config
            .audio_channels
            .iter()
            .any(|ch| matches!(ch.kind, AudioSourceKind::SystemAudio { .. }));
        let has_tts_audio = config
            .audio_channels
            .iter()
            .any(|ch| matches!(ch.kind, AudioSourceKind::Tts));

        let popover_w = 304.0;
        let screen = ctx.content_rect().shrink(12.0);
        let fallback = self
            .last_pane_rects
            .get(&StudioPane::AudioMixer)
            .map(|r| Rect::from_min_size(pos2(r.right() - 30.0, r.top() + 4.0), vec2(22.0, 22.0)))
            .unwrap_or_else(|| Rect::from_center_size(screen.center(), vec2(22.0, 22.0)));
        let trigger = self.add_audio_anchor.unwrap_or(fallback);
        let avail_below = (screen.bottom() - trigger.bottom() - 6.0).max(0.0);
        let open_below = avail_below >= 220.0;
        let (list_max_h_apps, list_max_h_group) = if open_below {
            (
                (avail_below - 82.0).clamp(120.0, 240.0),
                (avail_below - 118.0).clamp(120.0, 210.0),
            )
        } else {
            (240.0, 210.0)
        };
        let (pivot, anchor) = if open_below {
            let x = trigger
                .right()
                .clamp((screen.left() + popover_w).min(screen.right()), screen.right());
            (egui::Align2::RIGHT_TOP, pos2(x, trigger.bottom() + 6.0))
        } else {
            let est_h = match self.add_audio_submenu {
                None => 260.0,
                Some(AddAudioSubmenu::Microphones) => {
                    85.0 + ((microphones.len() + 1) as f32 * 30.0).min(180.0)
                }
                Some(AddAudioSubmenu::GameGroup) | Some(AddAudioSubmenu::Apps) => 340.0,
            };
            smart_popover_placement(screen, trigger, popover_w, est_h, true)
        };

        let area_resp = egui::Area::new(egui::Id::unique("popover_add_audio"))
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

                        match self.add_audio_submenu {
                            None => {
                                let sys_desc = if has_system_audio {
                                    "Ya está añadido en el mezclador."
                                } else {
                                    "Captura todo el audio de salida de tu PC."
                                };
                                let sys_resp = ui.add_enabled_ui(!has_system_audio, |ui| {
                                    add_source_menu_row(
                                        ui,
                                        IconKind::Speaker,
                                        "Audio del sistema",
                                        sys_desc,
                                        false,
                                    )
                                });
                                if !has_system_audio && sys_resp.inner.clicked() {
                                    added_channel = Some(AudioChannelConfig {
                                        id: Uuid::new_v4().to_string(),
                                        name: "Audio del sistema".to_string(),
                                        kind: AudioSourceKind::SystemAudio { exclude_self: true },
                                        gain_db: 0.0,
                                        muted: false,
                                        stream_enabled: true,
                                        record_tracks: 0b0011,
                                        filters: AudioFilterConfig::default(),
                                        monitor_cue: false,
                                        vod_excluded: false,
                                    });
                                }
                                if add_source_menu_row(
                                    ui,
                                    IconKind::Mic,
                                    "Micrófono",
                                    "Añade el micrófono predeterminado o una interfaz.",
                                    true,
                                )
                                .clicked()
                                {
                                    self.add_audio_submenu = Some(AddAudioSubmenu::Microphones);
                                }
                                let tts_desc = if has_tts_audio {
                                    "Ya está añadido en el mezclador."
                                } else {
                                    "Lectura de voz nativa del chat y puntos canjeables."
                                };
                                let tts_resp = ui.add_enabled_ui(!has_tts_audio, |ui| {
                                    add_source_menu_row(
                                        ui,
                                        IconKind::Chat,
                                        "Chat TTS (Voz)",
                                        tts_desc,
                                        false,
                                    )
                                });
                                if !has_tts_audio && tts_resp.inner.clicked() {
                                    added_channel = Some(AudioChannelConfig {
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
                                }
                                if add_source_menu_row(
                                    ui,
                                    IconKind::AppAudio,
                                    "Grupo de apps",
                                    "Un solo canal que captura automáticamente cualquiera de tus apps.",
                                    true,
                                )
                                .clicked()
                                {
                                    signals.refresh_audio_apps = true;
                                    self.audio_group_draft_exes.clear();
                                    self.audio_group_exe_input.clear();
                                    self.add_audio_submenu = Some(AddAudioSubmenu::GameGroup);
                                }
                                if add_source_menu_row(
                                    ui,
                                    IconKind::AppAudio,
                                    "Aplicación (WASAPI)",
                                    "Aísla un juego, Discord o Spotify en su propia pista.",
                                    true,
                                )
                                .clicked()
                                {
                                    signals.refresh_audio_apps = true;
                                    self.audio_app_search.clear();
                                    self.add_audio_submenu = Some(AddAudioSubmenu::Apps);
                                }
                            }
                            Some(AddAudioSubmenu::Apps) => {
                                ui.horizontal(|ui| {
                                    ui.spacing_mut().item_spacing.x = 6.0;
                                    if icon_button(
                                        ui,
                                        IconKind::ChevronLeft,
                                        vec2(22.0, 22.0),
                                        theme::TEXT_SECONDARY,
                                        theme::TEXT_PRIMARY,
                                        Color32::TRANSPARENT,
                                        theme::BG_HOVER,
                                        Stroke::NONE,
                                        "Volver",
                                    )
                                    .clicked()
                                    {
                                        self.add_audio_submenu = None;
                                    }
                                    ui.label(theme::semibold(
                                        "Aplicación (WASAPI)",
                                        12.5,
                                        theme::TEXT_PRIMARY,
                                    ));
                                    ui.with_layout(
                                        egui::Layout::right_to_left(egui::Align::Center),
                                        |ui| {
                                            if icon_button(
                                                ui,
                                                IconKind::Refresh,
                                                vec2(22.0, 22.0),
                                                theme::TEXT_SECONDARY,
                                                theme::TEXT_PRIMARY,
                                                Color32::TRANSPARENT,
                                                theme::BG_HOVER,
                                                Stroke::NONE,
                                                "Actualizar apps",
                                            )
                                            .clicked()
                                            {
                                                signals.refresh_audio_apps = true;
                                            }
                                        },
                                    );
                                });
                                ui.add_space(4.0);
                                ui.add(
                                    egui::TextEdit::singleline(&mut self.audio_app_search)
                                        .hint_text("Buscar app (Discord, Valorant, Spotify...)")
                                        .desired_width(ui.available_width()),
                                );
                                ui.add_space(4.0);

                                let needle = self.audio_app_search.trim().to_ascii_lowercase();
                                let filtered: Vec<&AudioAppInfo> = audio_apps
                                    .iter()
                                    .filter(|a| {
                                        needle.is_empty()
                                            || a.display_name.to_ascii_lowercase().contains(&needle)
                                            || a.exe_name.to_ascii_lowercase().contains(&needle)
                                    })
                                    .collect();

                                if filtered.is_empty() {
                                    ui.label(
                                        RichText::new(
                                            "No se encontraron aplicaciones disponibles.",
                                        )
                                        .size(11.0)
                                        .color(theme::TEXT_MUTED),
                                    );
                                } else {
                                    let (active_audio, open_apps): (Vec<&AudioAppInfo>, Vec<&AudioAppInfo>) =
                                        filtered.into_iter().partition(|a| a.has_audio_session);
                                    egui::ScrollArea::vertical()
                                        .id_salt("popover_add_audio_apps")
                                        .max_height(list_max_h_apps)
                                        .show(ui, |ui| {
                                            ui.spacing_mut().item_spacing.y = 2.0;
                                            for (section_title, group) in [
                                                ("Con audio activo", active_audio),
                                                ("Apps abiertas", open_apps),
                                            ] {
                                                if group.is_empty() {
                                                    continue;
                                                }
                                                ui.add_space(2.0);
                                                ui.label(
                                                    RichText::new(section_title)
                                                        .size(10.5)
                                                        .color(theme::TEXT_MUTED),
                                                );
                                                for app in group {
                                                    let already_added =
                                                        config.audio_channels.iter().any(|ch| {
                                                            matches!(
                                                                &ch.kind,
                                                                AudioSourceKind::Application {
                                                                    exe_name,
                                                                    ..
                                                                } if exe_name.eq_ignore_ascii_case(&app.exe_name)
                                                            )
                                                        });
                                                    let label = if already_added {
                                                        format!(
                                                            "{} (añadida)",
                                                            truncate(&app.display_name, 22)
                                                        )
                                                    } else {
                                                        truncate(&app.display_name, 28)
                                                    };
                                                    let resp = icon_label_button(
                                                        ui,
                                                        IconKind::AppAudio,
                                                        &label,
                                                        if already_added {
                                                            theme::OK_GREEN
                                                        } else {
                                                            theme::TEXT_SECONDARY
                                                        },
                                                        theme::TEXT_PRIMARY,
                                                        Color32::TRANSPARENT,
                                                        theme::BG_HOVER,
                                                        Stroke::NONE,
                                                        vec2(ui.available_width(), 28.0),
                                                    );
                                                    if resp.clicked() && !already_added {
                                                        added_channel = Some(AudioChannelConfig {
                                                            id: Uuid::new_v4().to_string(),
                                                            name: app.display_name.clone(),
                                                            kind: AudioSourceKind::Application {
                                                                exe_name: app.exe_name.clone(),
                                                                display_name: app.display_name.clone(),
                                                                pid_hint: app.pid,
                                                            },
                                                            gain_db: 0.0,
                                                            muted: false,
                                                            stream_enabled: true,
                                                            record_tracks: 0b1001,
                                                            filters: AudioFilterConfig::default(),
                                                            monitor_cue: false,
                                                            vod_excluded: false,
                                                        });
                                                    }
                                                }
                                            }
                                        });
                                }
                            }
                            Some(AddAudioSubmenu::Microphones) => {
                                ui.horizontal(|ui| {
                                    ui.spacing_mut().item_spacing.x = 6.0;
                                    if icon_button(
                                        ui,
                                        IconKind::ChevronLeft,
                                        vec2(22.0, 22.0),
                                        theme::TEXT_SECONDARY,
                                        theme::TEXT_PRIMARY,
                                        Color32::TRANSPARENT,
                                        theme::BG_HOVER,
                                        Stroke::NONE,
                                        "Volver",
                                    )
                                    .clicked()
                                    {
                                        self.add_audio_submenu = None;
                                    }
                                    ui.label(theme::semibold(
                                        "Micrófono",
                                        12.5,
                                        theme::TEXT_PRIMARY,
                                    ));
                                });
                                ui.add_space(4.0);
                                let default_mic_added = config.audio_channels.iter().any(|ch| {
                                    matches!(
                                        &ch.kind,
                                        AudioSourceKind::Microphone { device_id: None }
                                    )
                                });
                                let default_mic_label = if default_mic_added {
                                    "Micrófono predeterminado (añadido)"
                                } else {
                                    "Micrófono predeterminado"
                                };
                                let def_resp = ui.add_enabled_ui(!default_mic_added, |ui| {
                                    icon_label_button(
                                        ui,
                                        IconKind::Mic,
                                        default_mic_label,
                                        if default_mic_added {
                                            theme::OK_GREEN
                                        } else {
                                            theme::TEXT_SECONDARY
                                        },
                                        theme::TEXT_PRIMARY,
                                        Color32::TRANSPARENT,
                                        theme::BG_HOVER,
                                        Stroke::NONE,
                                        vec2(ui.available_width(), 28.0),
                                    )
                                });
                                if !default_mic_added && def_resp.inner.clicked() {
                                    added_channel = Some(AudioChannelConfig {
                                        id: Uuid::new_v4().to_string(),
                                        name: "Micrófono".to_string(),
                                        kind: AudioSourceKind::Microphone { device_id: None },
                                        gain_db: 0.0,
                                        muted: false,
                                        stream_enabled: true,
                                        record_tracks: 0b0101,
                                        filters: AudioFilterConfig::default(),
                                        monitor_cue: false,
                                        vod_excluded: false,
                                    });
                                }
                                for mic in microphones {
                                    let mic_added = config.audio_channels.iter().any(|ch| {
                                        matches!(
                                            &ch.kind,
                                            AudioSourceKind::Microphone {
                                                device_id: Some(id)
                                            } if id == &mic.id
                                        )
                                    });
                                    let mic_label = if mic_added {
                                        format!("{} (añadido)", truncate(&mic.name, 22))
                                    } else {
                                        truncate(&mic.name, 30)
                                    };
                                    let mic_resp = ui.add_enabled_ui(!mic_added, |ui| {
                                        icon_label_button(
                                            ui,
                                            IconKind::Mic,
                                            &mic_label,
                                            if mic_added {
                                                theme::OK_GREEN
                                            } else {
                                                theme::TEXT_SECONDARY
                                            },
                                            theme::TEXT_PRIMARY,
                                            Color32::TRANSPARENT,
                                            theme::BG_HOVER,
                                            Stroke::NONE,
                                            vec2(ui.available_width(), 28.0),
                                        )
                                    });
                                    if !mic_added && mic_resp.inner.clicked() {
                                        added_channel = Some(AudioChannelConfig {
                                            id: Uuid::new_v4().to_string(),
                                            name: mic.name.clone(),
                                            kind: AudioSourceKind::Microphone {
                                                device_id: Some(mic.id.clone()),
                                            },
                                            gain_db: 0.0,
                                            muted: false,
                                            stream_enabled: true,
                                            record_tracks: 0b0101,
                                            filters: AudioFilterConfig::default(),
                                            monitor_cue: false,
                                            vod_excluded: false,
                                        });
                                    }
                                }
                            }
                            Some(AddAudioSubmenu::GameGroup) => {
                                ui.horizontal(|ui| {
                                    ui.spacing_mut().item_spacing.x = 6.0;
                                    if icon_button(
                                        ui,
                                        IconKind::ChevronLeft,
                                        vec2(22.0, 22.0),
                                        theme::TEXT_SECONDARY,
                                        theme::TEXT_PRIMARY,
                                        Color32::TRANSPARENT,
                                        theme::BG_HOVER,
                                        Stroke::NONE,
                                        "Volver",
                                    )
                                    .clicked()
                                    {
                                        self.add_audio_submenu = None;
                                    }
                                    ui.label(theme::semibold(
                                        "Grupo de apps",
                                        12.5,
                                        theme::TEXT_PRIMARY,
                                    ));
                                    ui.with_layout(
                                        egui::Layout::right_to_left(egui::Align::Center),
                                        |ui| {
                                            if icon_button(
                                                ui,
                                                IconKind::Refresh,
                                                vec2(22.0, 22.0),
                                                theme::TEXT_SECONDARY,
                                                theme::TEXT_PRIMARY,
                                                Color32::TRANSPARENT,
                                                theme::BG_HOVER,
                                                Stroke::NONE,
                                                "Actualizar apps",
                                            )
                                            .clicked()
                                            {
                                                signals.refresh_audio_apps = true;
                                            }
                                        },
                                    );
                                });
                                ui.add_space(4.0);
                                let resp = ui.add(
                                    egui::TextEdit::singleline(&mut self.audio_group_exe_input)
                                        .hint_text("Buscar app o añadir .exe (ej. eldenring)")
                                        .desired_width(ui.available_width()),
                                );
                                let query_raw = self.audio_group_exe_input.trim().to_string();
                                let needle = query_raw.to_ascii_lowercase();
                                let enter_add = resp.lost_focus()
                                    && ui.input(|i| i.key_pressed(egui::Key::Enter))
                                    && !query_raw.is_empty();
                                ui.add_space(4.0);

                                let filtered_apps: Vec<&AudioAppInfo> = audio_apps
                                    .iter()
                                    .filter(|a| {
                                        needle.is_empty()
                                            || a.display_name.to_ascii_lowercase().contains(&needle)
                                            || a.exe_name.to_ascii_lowercase().contains(&needle)
                                    })
                                    .collect();
                                let filtered_pending: Vec<String> = self
                                    .audio_group_draft_exes
                                    .iter()
                                    .filter(|exe| {
                                        let is_live = audio_apps
                                            .iter()
                                            .any(|a| a.exe_name.eq_ignore_ascii_case(exe));
                                        !is_live
                                            && (needle.is_empty()
                                                || exe.to_ascii_lowercase().contains(&needle))
                                    })
                                    .cloned()
                                    .collect();

                                let mut toggle_exe: Option<String> = None;
                                let mut add_closed_clicked = false;
                                let row_w = ui.available_width();
                                egui::ScrollArea::vertical()
                                    .id_salt("popover_add_audio_game_group")
                                    .max_height(list_max_h_group)
                                    .show(ui, |ui| {
                                        ui.spacing_mut().item_spacing.y = 3.0;
                                        for exe in &filtered_pending {
                                            if super::source_popover::draw_window_group_pick_row(
                                                ui,
                                                row_w,
                                                exe,
                                                Some("Pendiente"),
                                                true,
                                            )
                                            .clicked()
                                            {
                                                toggle_exe = Some(exe.clone());
                                            }
                                        }
                                        for app in &filtered_apps {
                                            let selected = self
                                                .audio_group_draft_exes
                                                .iter()
                                                .any(|e| e.eq_ignore_ascii_case(&app.exe_name));
                                            if super::source_popover::draw_window_group_pick_row(
                                                ui,
                                                row_w,
                                                &app.display_name,
                                                Some(&app.exe_name),
                                                selected,
                                            )
                                            .clicked()
                                            {
                                                toggle_exe = Some(app.exe_name.clone());
                                            }
                                        }
                                        if filtered_apps.is_empty() && filtered_pending.is_empty() {
                                            if needle.is_empty() {
                                                ui.label(
                                                    RichText::new("No se detectaron apps activas.")
                                                        .size(11.0)
                                                        .color(theme::TEXT_MUTED),
                                                );
                                            } else {
                                                ui.label(
                                                    RichText::new(format!(
                                                        "No se encuentra «{query_raw}» activa."
                                                    ))
                                                    .size(11.0)
                                                    .color(theme::TEXT_MUTED),
                                                );
                                                ui.add_space(4.0);
                                                let candidate =
                                                    super::source_popover::normalize_exe_name(
                                                        &query_raw,
                                                    );
                                                if ui
                                                    .add_sized(
                                                        vec2(ui.available_width(), 28.0),
                                                        egui::Button::new(
                                                            RichText::new(format!(
                                                                "+ Añadir «{candidate}» como app cerrada"
                                                            ))
                                                            .size(11.0)
                                                            .color(theme::TEXT_PRIMARY),
                                                        )
                                                        .fill(theme::BG_ELEVATED),
                                                    )
                                                    .clicked()
                                                {
                                                    add_closed_clicked = true;
                                                }
                                            }
                                        }
                                    });

                                if let Some(exe) = toggle_exe {
                                    if let Some(pos) = self
                                        .audio_group_draft_exes
                                        .iter()
                                        .position(|e| e.eq_ignore_ascii_case(&exe))
                                    {
                                        self.audio_group_draft_exes.remove(pos);
                                    } else {
                                        self.audio_group_draft_exes.push(exe);
                                    }
                                }
                                if (enter_add || add_closed_clicked) && !query_raw.is_empty() {
                                    let candidate =
                                        super::source_popover::normalize_exe_name(&query_raw);
                                    if !self
                                        .audio_group_draft_exes
                                        .iter()
                                        .any(|e| e.eq_ignore_ascii_case(&candidate))
                                    {
                                        self.audio_group_draft_exes.push(candidate);
                                    }
                                    self.audio_group_exe_input.clear();
                                }

                                ui.add_space(8.0);
                                let count = self.audio_group_draft_exes.len();
                                let btn_label = if count == 0 {
                                    "Crear grupo vacío".to_string()
                                } else {
                                    format!("Crear grupo ({count})")
                                };
                                let (cta_fill, cta_stroke, cta_text) = if count == 0 {
                                    (
                                        theme::BG_ELEVATED,
                                        Stroke::new(1.0, theme::BORDER_STRONG),
                                        theme::TEXT_SECONDARY,
                                    )
                                } else {
                                    (theme::ACCENT, Stroke::NONE, Color32::WHITE)
                                };
                                let (cta_rect, cta_resp) = ui.allocate_exact_size(
                                    vec2(ui.available_width(), 30.0),
                                    Sense::click(),
                                );
                                let bg = if cta_resp.hovered() {
                                    if count == 0 {
                                        theme::BG_HOVER
                                    } else {
                                        theme::ACCENT_HOVER
                                    }
                                } else {
                                    cta_fill
                                };
                                ui.painter().rect(
                                    cta_rect,
                                    CornerRadius::same(7),
                                    bg,
                                    cta_stroke,
                                    egui::StrokeKind::Inside,
                                );
                                ui.painter().text(
                                    cta_rect.center(),
                                    egui::Align2::CENTER_CENTER,
                                    btn_label,
                                    egui::FontId::proportional(12.0),
                                    cta_text,
                                );
                                if cta_resp.clicked() {
                                    added_channel = Some(AudioChannelConfig {
                                        id: Uuid::new_v4().to_string(),
                                        name: "Grupo de apps".to_string(),
                                        kind: AudioSourceKind::GameGroup {
                                            exe_names: std::mem::take(
                                                &mut self.audio_group_draft_exes,
                                            ),
                                        },
                                        gain_db: 0.0,
                                        muted: false,
                                        stream_enabled: true,
                                        record_tracks: 0b0011,
                                        filters: AudioFilterConfig::default(),
                                        monitor_cue: false,
                                        vod_excluded: false,
                                    });
                                }
                            }
                        }
                    });
            });

        if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            if self.add_audio_submenu.is_some() {
                self.add_audio_submenu = None;
            } else {
                close_popover = true;
            }
        }
        if !self.add_audio_opened_this_frame {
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
        self.add_audio_opened_this_frame = false;

        if let Some(ch) = added_channel {
            config.audio_channels.push(ch);
            signals.config_dirty = true;
            signals.audio_channels_dirty = true;
            self.show_add_audio_app_modal = false;
            self.add_audio_submenu = None;
        } else if close_popover {
            self.show_add_audio_app_modal = false;
            self.add_audio_submenu = None;
        }
    }

    pub(super) fn draw_add_fx_popover(
        &mut self,
        ctx: &egui::Context,
        config: &mut StudioConfig,
        signals: &mut UiSignals,
    ) {
        let Some(ch_id) = self.add_fx_popover_channel_id.clone() else {
            return;
        };
        let mut close_popover = false;
        let popover_w = 232.0;
        let screen = ctx.content_rect().shrink(12.0);
        let fallback = self
            .last_pane_rects
            .get(&StudioPane::AudioMixer)
            .map(|r| Rect::from_min_size(pos2(r.left() + 12.0, r.top() + 60.0), vec2(22.0, 22.0)))
            .unwrap_or_else(|| Rect::from_center_size(screen.center(), vec2(22.0, 22.0)));
        let trigger = self.add_fx_anchor.unwrap_or(fallback);
        let (pivot, anchor) = smart_popover_placement(screen, trigger, popover_w, 175.0, false);

        let area_resp = egui::Area::new(egui::Id::unique("popover_add_fx"))
            .order(egui::Order::Foreground)
            .pivot(pivot)
            .fixed_pos(anchor)
            .constrain(true)
            .show(ctx, |ui| {
                egui::Frame::new()
                    .fill(theme::BG_MODAL)
                    .stroke(Stroke::new(1.0, theme::BORDER_STRONG))
                    .corner_radius(CornerRadius::same(10))
                    .inner_margin(Margin::symmetric(10, 8))
                    .shadow(egui::Shadow {
                        offset: [0, 8],
                        blur: 24,
                        spread: 0,
                        color: Color32::from_black_alpha(150),
                    })
                    .show(ui, |ui| {
                        ui.set_width(popover_w - 20.0);
                        ui.spacing_mut().item_spacing.y = 4.0;

                        ui.horizontal(|ui| {
                            ui.label(theme::semibold("Añadir efecto", 12.5, theme::TEXT_PRIMARY));
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    if icon_button(
                                        ui,
                                        IconKind::Close,
                                        vec2(18.0, 18.0),
                                        theme::TEXT_MUTED,
                                        theme::TEXT_PRIMARY,
                                        Color32::TRANSPARENT,
                                        theme::BG_HOVER,
                                        Stroke::NONE,
                                        "Cerrar",
                                    )
                                    .clicked()
                                    {
                                        close_popover = true;
                                    }
                                },
                            );
                        });

                        let default_mic_id = config
                            .audio_channels
                            .iter()
                            .find(|c| {
                                c.id != ch_id
                                    && matches!(c.kind, AudioSourceKind::Microphone { .. })
                            })
                            .map(|c| c.id.clone());
                        let Some(ch) = config.audio_channels.iter_mut().find(|c| c.id == ch_id)
                        else {
                            close_popover = true;
                            return;
                        };

                        let effects = [
                            ("Puerta de ruido", AudioFxKind::Gate, ch.filters.gate_enabled),
                            ("Compresor", AudioFxKind::Compressor, ch.filters.comp_enabled),
                            ("Ducking (bajar con voz)", AudioFxKind::Ducking, ch.filters.duck_enabled),
                        ];
                        for (label, kind, enabled) in effects {
                            let text = if enabled {
                                format!("{label}  ✓")
                            } else {
                                label.to_string()
                            };
                            let btn = egui::Button::new(
                                RichText::new(text).size(11.5).color(if enabled {
                                    theme::OK_GREEN
                                } else {
                                    theme::TEXT_PRIMARY
                                }),
                            )
                            .fill(Color32::TRANSPARENT)
                            .stroke(Stroke::NONE)
                            .min_size(vec2(ui.available_width(), 26.0));
                            if ui.add(btn).clicked() {
                                if !enabled {
                                    match kind {
                                        AudioFxKind::Gate => ch.filters.gate_enabled = true,
                                        AudioFxKind::Compressor => ch.filters.comp_enabled = true,
                                        AudioFxKind::Ducking => {
                                            ch.filters.duck_enabled = true;
                                            if ch.filters.duck_trigger_channel_id.is_none() {
                                                ch.filters.duck_trigger_channel_id =
                                                    default_mic_id.clone();
                                            }
                                        }
                                    }
                                    signals.config_dirty = true;
                                    signals.audio_channels_dirty = true;
                                }
                                self.editing_audio_fx_id = Some(ch_id.clone());
                                self.editing_audio_fx_kind = Some(kind);
                                self.audio_fx_anchor = self.add_fx_anchor;
                                self.audio_fx_opened_this_frame = true;
                                close_popover = true;
                            }
                        }
                    });
            });

        if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            close_popover = true;
        }
        if !self.add_fx_opened_this_frame {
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
        self.add_fx_opened_this_frame = false;

        if close_popover {
            self.add_fx_popover_channel_id = None;
        }
    }

    pub(super) fn draw_audio_source_picker_popover(
        &mut self,
        ctx: &egui::Context,
        config: &mut StudioConfig,
        history: &mut UndoStack<StudioConfig>,
        audio_apps: &[AudioAppInfo],
        microphones: &[AudioDeviceInfo],
        signals: &mut UiSignals,
    ) {
        let Some(ch_id) = self.audio_source_picker_channel_id.clone() else {
            return;
        };
        let Some(ch) = config.audio_channels.iter().find(|c| c.id == ch_id) else {
            self.audio_source_picker_channel_id = None;
            return;
        };

        let popover_w = 290.0;
        let est_h = match &ch.kind {
            AudioSourceKind::SystemAudio { .. } => 135.0,
            AudioSourceKind::Tts => 145.0,
            AudioSourceKind::Microphone { .. } => {
                (115.0 + ((microphones.len() + 1) as f32 * 28.0)).min(300.0)
            }
            AudioSourceKind::Application { .. } | AudioSourceKind::GameGroup { .. } => 300.0,
        };
        let screen = ctx.content_rect().shrink(12.0);
        let fallback = self
            .last_pane_rects
            .get(&StudioPane::AudioMixer)
            .map(|r| Rect::from_min_size(pos2(r.left() + 12.0, r.bottom() - 32.0), vec2(120.0, 24.0)))
            .unwrap_or_else(|| Rect::from_center_size(screen.center(), vec2(120.0, 24.0)));
        let trigger = self.audio_source_picker_anchor.unwrap_or(fallback);
        let (pivot, anchor) = smart_popover_placement(screen, trigger, popover_w, est_h, false);

        let snapshot = config.clone();
        let mut changed = false;
        let mut close_popover = false;

        let area_resp = egui::Area::new(egui::Id::unique("popover_audio_source_picker"))
            .order(egui::Order::Foreground)
            .pivot(pivot)
            .fixed_pos(anchor)
            .constrain(true)
            .show(ctx, |ui| {
                egui::Frame::new()
                    .fill(theme::BG_MODAL)
                    .stroke(Stroke::new(1.0, theme::BORDER_STRONG))
                    .corner_radius(CornerRadius::same(10))
                    .inner_margin(Margin::symmetric(10, 10))
                    .shadow(egui::Shadow {
                        offset: [0, 8],
                        blur: 24,
                        spread: 0,
                        color: Color32::from_black_alpha(150),
                    })
                    .show(ui, |ui| {
                        ui.set_width(popover_w - 20.0);
                        ui.spacing_mut().item_spacing.y = 6.0;

                        // Header
                        ui.horizontal(|ui| {
                            ui.label(theme::semibold(
                                "Fuentes de audio",
                                12.5,
                                theme::TEXT_PRIMARY,
                            ));
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    if icon_button(
                                        ui,
                                        IconKind::Close,
                                        vec2(18.0, 18.0),
                                        theme::TEXT_MUTED,
                                        theme::LIVE_RED,
                                        Color32::TRANSPARENT,
                                        theme::LIVE_BG,
                                        Stroke::NONE,
                                        "Cerrar",
                                    )
                                    .clicked()
                                    {
                                        close_popover = true;
                                    }
                                },
                            );
                        });

                        let Some(ch) = config.audio_channels.iter_mut().find(|c| c.id == ch_id)
                        else {
                            return;
                        };
                        let cat_title = match &ch.kind {
                            AudioSourceKind::Microphone { .. } => "Dispositivos de entrada",
                            AudioSourceKind::Application { .. } => "Audio de aplicación",
                            AudioSourceKind::SystemAudio { .. } => "Audio del sistema",
                            AudioSourceKind::GameGroup { .. } => "Grupo de apps",
                            AudioSourceKind::Tts => "Chat TTS",
                        };
                        ui.label(
                            RichText::new(cat_title)
                                .size(11.0)
                                .color(theme::TEXT_MUTED),
                        );

                        // Search bar (hidden for SystemAudio which only has 2 fixed options)
                        if !matches!(ch.kind, AudioSourceKind::SystemAudio { .. }) {
                            egui::Frame::new()
                                .fill(theme::BG_CANVAS)
                                .stroke(Stroke::new(1.0, theme::BORDER_STRONG))
                                .corner_radius(CornerRadius::same(6))
                                .inner_margin(Margin::symmetric(8, 5))
                                .show(ui, |ui| {
                                    ui.set_width(ui.available_width());
                                    ui.add(
                                        egui::TextEdit::singleline(
                                            &mut self.audio_source_picker_search,
                                        )
                                        .frame(egui::Frame::NONE)
                                        .hint_text("Buscar fuente...")
                                        .desired_width(ui.available_width()),
                                    );
                                });
                        }
                        let q = self.audio_source_picker_search.trim().to_ascii_lowercase();

                        egui::ScrollArea::vertical()
                            .id_salt("audio_source_picker_list")
                            .max_height(200.0)
                            .show(ui, |ui| {
                                ui.set_width(ui.available_width());
                                ui.spacing_mut().item_spacing.y = 2.0;

                                match &ch.kind {
                                    AudioSourceKind::Microphone { .. } => {
                                        let def_selected = matches!(
                                            &ch.kind,
                                            AudioSourceKind::Microphone { device_id: None }
                                        );
                                        if (q.is_empty()
                                            || "predeterminado del sistema".contains(&q))
                                            && draw_audio_source_row(
                                                ui,
                                                "Dispositivo predeterminado",
                                                def_selected,
                                            )
                                            .clicked()
                                        {
                                            ch.kind =
                                                AudioSourceKind::Microphone { device_id: None };
                                            changed = true;
                                        }
                                        for mic in microphones {
                                            if !q.is_empty()
                                                && !mic.name.to_ascii_lowercase().contains(&q)
                                            {
                                                continue;
                                            }
                                            let selected = matches!(
                                                &ch.kind,
                                                AudioSourceKind::Microphone {
                                                    device_id: Some(id)
                                                } if id == &mic.id
                                            );
                                            if draw_audio_source_row(ui, &mic.name, selected)
                                                .clicked()
                                            {
                                                ch.kind = AudioSourceKind::Microphone {
                                                    device_id: Some(mic.id.clone()),
                                                };
                                                changed = true;
                                            }
                                        }
                                    }
                                    AudioSourceKind::Application { .. } => {
                                        let mut any = false;
                                        for app in audio_apps {
                                            if !q.is_empty()
                                                && !app
                                                    .display_name
                                                    .to_ascii_lowercase()
                                                    .contains(&q)
                                                && !app.exe_name.to_ascii_lowercase().contains(&q)
                                            {
                                                continue;
                                            }
                                            any = true;
                                            let selected = matches!(
                                                &ch.kind,
                                                AudioSourceKind::Application { exe_name, .. }
                                                    if exe_name.eq_ignore_ascii_case(&app.exe_name)
                                            );
                                            let label =
                                                format!("{} ({})", app.display_name, app.exe_name);
                                            if draw_audio_source_row(ui, &label, selected)
                                                .clicked()
                                            {
                                                ch.kind = AudioSourceKind::Application {
                                                    exe_name: app.exe_name.clone(),
                                                    display_name: app.display_name.clone(),
                                                    pid_hint: app.pid,
                                                };
                                                changed = true;
                                            }
                                        }
                                        if !any {
                                            ui.label(
                                                RichText::new("Sin apps activas coincidentes.")
                                                    .size(11.0)
                                                    .color(theme::TEXT_MUTED),
                                            );
                                        }
                                    }
                                    AudioSourceKind::SystemAudio { .. } => {
                                        let excl_sel = matches!(
                                            &ch.kind,
                                            AudioSourceKind::SystemAudio { exclude_self: true }
                                        );
                                        if draw_audio_source_row(
                                            ui,
                                            "Audio del sistema (excluir ZLive)",
                                            excl_sel,
                                        )
                                        .clicked()
                                        {
                                            ch.kind =
                                                AudioSourceKind::SystemAudio { exclude_self: true };
                                            changed = true;
                                        }
                                        let all_sel = matches!(
                                            &ch.kind,
                                            AudioSourceKind::SystemAudio {
                                                exclude_self: false
                                            }
                                        );
                                        if draw_audio_source_row(
                                            ui,
                                            "Todo el audio del sistema",
                                            all_sel,
                                        )
                                        .clicked()
                                        {
                                            ch.kind = AudioSourceKind::SystemAudio {
                                                exclude_self: false,
                                            };
                                            changed = true;
                                        }
                                    }
                                    AudioSourceKind::GameGroup { .. } => {
                                        let mut toggle_exe: Option<String> = None;
                                        let current_exes: Vec<String> = match &ch.kind {
                                            AudioSourceKind::GameGroup { exe_names } => {
                                                exe_names.clone()
                                            }
                                            _ => Vec::new(),
                                        };
                                        for exe in &current_exes {
                                            if !q.is_empty()
                                                && !exe.to_ascii_lowercase().contains(&q)
                                            {
                                                continue;
                                            }
                                            if draw_audio_source_row(ui, exe, true).clicked() {
                                                toggle_exe = Some(exe.clone());
                                            }
                                        }
                                        for app in audio_apps {
                                            if current_exes
                                                .iter()
                                                .any(|e| e.eq_ignore_ascii_case(&app.exe_name))
                                            {
                                                continue;
                                            }
                                            if !q.is_empty()
                                                && !app
                                                    .display_name
                                                    .to_ascii_lowercase()
                                                    .contains(&q)
                                                && !app.exe_name.to_ascii_lowercase().contains(&q)
                                            {
                                                continue;
                                            }
                                            let label =
                                                format!("{} ({})", app.display_name, app.exe_name);
                                            if draw_audio_source_row(ui, &label, false).clicked() {
                                                toggle_exe = Some(app.exe_name.clone());
                                            }
                                        }
                                        if let Some(exe) = toggle_exe {
                                            let mut next = current_exes;
                                            if let Some(pos) = next
                                                .iter()
                                                .position(|e| e.eq_ignore_ascii_case(&exe))
                                            {
                                                next.remove(pos);
                                            } else {
                                                next.push(exe);
                                            }
                                            ch.kind =
                                                AudioSourceKind::GameGroup { exe_names: next };
                                            changed = true;
                                        }
                                    }
                                    AudioSourceKind::Tts => {
                                        ui.label(
                                            RichText::new("Fuente interna del motor TTS de ZLive.")
                                                .size(11.0)
                                                .color(theme::TEXT_MUTED),
                                        );
                                    }
                                }
                            });
                    });
            });

        if changed {
            history.push_snapshot(snapshot);
            signals.config_dirty = true;
            signals.audio_channels_dirty = true;
        }
        if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            close_popover = true;
        }
        if !self.audio_source_picker_opened_this_frame {
            let popup_open = egui::Popup::is_any_open(ctx);
            let clicked_outside = !popup_open
                && ctx.input(|i| {
                    i.pointer.any_pressed()
                        && i.pointer
                            .interact_pos()
                            .is_some_and(|p| !area_resp.response.rect.contains(p))
                });
            if clicked_outside {
                close_popover = true;
            }
        }
        self.audio_source_picker_opened_this_frame = false;

        if close_popover {
            self.audio_source_picker_channel_id = None;
        }
    }

    pub(super) fn draw_audio_fx_modal(
        &mut self,
        ctx: &egui::Context,
        config: &mut StudioConfig,
        history: &mut UndoStack<StudioConfig>,
        audio_apps: &[AudioAppInfo],
        audio_engine: &AudioEngine,
        signals: &mut UiSignals,
    ) {
        let Some(ch_id) = self.editing_audio_fx_id.clone() else {
            return;
        };
        let meter = audio_engine.channel_meter(&ch_id);

        let other_channels: Vec<(String, String)> = config
            .audio_channels
            .iter()
            .filter(|c| c.id != ch_id)
            .map(|c| (c.id.clone(), c.name.clone()))
            .collect();
        let default_mic_id = config
            .audio_channels
            .iter()
            .find(|c| c.id != ch_id && matches!(c.kind, AudioSourceKind::Microphone { .. }))
            .map(|c| c.id.clone())
            .or_else(|| other_channels.first().map(|(id, _)| id.clone()));

        let Some(ch_name) = config
            .audio_channels
            .iter()
            .find(|c| c.id == ch_id)
            .map(|c| c.name.clone())
        else {
            self.editing_audio_fx_id = None;
            return;
        };

        let snapshot = config.clone();
        let mut changed = false;
        let single_fx = self.editing_audio_fx_kind;
        let title = match single_fx {
            Some(AudioFxKind::Gate) => format!("Puerta de ruido · {}", truncate(&ch_name, 18)),
            Some(AudioFxKind::Compressor) => format!("Compresor · {}", truncate(&ch_name, 22)),
            Some(AudioFxKind::Ducking) => format!("Ducking · {}", truncate(&ch_name, 24)),
            None => format!("Audio y filtros · {}", truncate(&ch_name, 26)),
        };
        let popover_w = if single_fx.is_some() { 340.0 } else { 460.0 };
        let screen = ctx.content_rect().shrink(12.0);
        let fallback = self
            .last_pane_rects
            .get(&StudioPane::AudioMixer)
            .map(|r| Rect::from_min_size(pos2(r.left() + 8.0, r.top() + 4.0), vec2(22.0, 22.0)))
            .unwrap_or_else(|| Rect::from_center_size(screen.center(), vec2(22.0, 22.0)));
        let trigger = self.audio_fx_anchor.unwrap_or(fallback);
        let est_h = if single_fx.is_some() { 210.0 } else { 460.0 };
        let mixer_top = self
            .last_pane_rects
            .get(&StudioPane::AudioMixer)
            .map(|r| r.top())
            .unwrap_or(trigger.top());
        let (pivot, anchor) =
            place_audio_side_popover(screen, trigger, popover_w, est_h, mixer_top);

        let mut close_after_remove = false;
        let should_close = show_studio_popover(
            ctx,
            "popover_audio_fx",
            &title,
            popover_w,
            pivot,
            anchor,
            &mut self.audio_fx_opened_this_frame,
            |ui| {
            let Some(ch) = config.audio_channels.iter_mut().find(|c| c.id == ch_id) else {
                return;
            };
            let is_mic_channel = matches!(ch.kind, AudioSourceKind::Microphone { .. });

            if let Some(fx_kind) = single_fx {
                ui.horizontal(|ui| {
                    let enabled_flag = match fx_kind {
                        AudioFxKind::Gate => &mut ch.filters.gate_enabled,
                        AudioFxKind::Compressor => &mut ch.filters.comp_enabled,
                        AudioFxKind::Ducking => &mut ch.filters.duck_enabled,
                    };
                    changed |= ui
                        .checkbox(
                            enabled_flag,
                            theme::semibold("Efecto activo", 11.5, theme::TEXT_PRIMARY),
                        )
                        .changed();
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui
                            .add(
                                egui::Button::new(
                                    RichText::new("Quitar efecto")
                                        .size(11.0)
                                        .color(theme::LIVE_RED),
                                )
                                .fill(theme::LIVE_BG)
                                .stroke(Stroke::new(1.0, theme::LIVE_RED))
                                .corner_radius(CornerRadius::same(6)),
                            )
                            .clicked()
                        {
                            match fx_kind {
                                AudioFxKind::Gate => ch.filters.gate_enabled = false,
                                AudioFxKind::Compressor => ch.filters.comp_enabled = false,
                                AudioFxKind::Ducking => ch.filters.duck_enabled = false,
                            }
                            changed = true;
                            close_after_remove = true;
                        }
                    });
                });
                ui.add_space(6.0);
                match fx_kind {
                    AudioFxKind::Gate => {
                        changed |= draw_gate_controls(ui, &mut ch.filters);
                    }
                    AudioFxKind::Compressor => {
                        changed |= draw_compressor_controls(ui, &mut ch.filters);
                    }
                    AudioFxKind::Ducking => {
                        changed |= draw_ducking_controls(
                            ui,
                            &mut ch.filters,
                            &other_channels,
                            is_mic_channel,
                        );
                    }
                }
                return;
            }

            if is_mic_channel {
                ui.horizontal_wrapped(|ui| {
                    ui.label(theme::semibold("Preajustes:", 11.0, theme::TEXT_SECONDARY));
                    let saved_routing = ch.filters.input_routing;
                    if ui
                        .button("Condensador")
                        .on_hover_text("Paso alto 85 Hz + IA Ruido 70% + Puerta + Compresor 3:1 + Limitador")
                        .clicked()
                    {
                        ch.filters = AudioFilterConfig::preset_voice_streaming();
                        ch.filters.input_routing = saved_routing;
                        changed = true;
                    }
                    if ui
                        .button("Dinámico XLR")
                        .on_hover_text("Pre-ganancia +12 dB + Paso alto 95 Hz + EQ Presencia + Compresor 3.5:1 + Limitador")
                        .clicked()
                    {
                        ch.filters = AudioFilterConfig::preset_voice_dynamic();
                        ch.filters.input_routing = saved_routing;
                        changed = true;
                    }
                    if ui
                        .button("Podcast IA")
                        .on_hover_text("IA Ruido 100% + EQ cálida + Compresor 4:1 + Limitador")
                        .clicked()
                    {
                        ch.filters = AudioFilterConfig::preset_voice_podcast();
                        ch.filters.input_routing = saved_routing;
                        changed = true;
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let reset_btn = egui::Button::new(
                            RichText::new("Restablecer")
                                .size(11.0)
                                .color(theme::TEXT_SECONDARY),
                        )
                        .fill(Color32::TRANSPARENT)
                        .stroke(Stroke::new(1.0, theme::BORDER_SUBTLE));
                        if ui
                            .add(reset_btn)
                            .on_hover_text("Restaurar todos los filtros a sus valores iniciales")
                            .clicked()
                        {
                            ch.filters = AudioFilterConfig::default();
                            ch.filters.input_routing = saved_routing;
                            changed = true;
                        }
                    });
                });
                ui.add_space(6.0);
            } else {
                ui.horizontal(|ui| {
                    ui.label(theme::semibold("Preajustes:", 11.0, theme::TEXT_SECONDARY));
                    if ui
                        .button("Bajar con mi voz")
                        .on_hover_text("Activa Ducking (-10 dB) disparado por tu micrófono")
                        .clicked()
                    {
                        ch.filters = AudioFilterConfig::preset_duck_with_voice(default_mic_id.clone());
                        changed = true;
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let reset_btn = egui::Button::new(
                            RichText::new("Restablecer")
                                .size(11.0)
                                .color(theme::TEXT_SECONDARY),
                        )
                        .fill(Color32::TRANSPARENT)
                        .stroke(Stroke::new(1.0, theme::BORDER_SUBTLE));
                        if ui
                            .add(reset_btn)
                            .on_hover_text("Restaurar todos los filtros a sus valores iniciales")
                            .clicked()
                        {
                            ch.filters = AudioFilterConfig::default();
                            changed = true;
                        }
                    });
                });
                ui.add_space(6.0);
            }

            let is_game_group = matches!(ch.kind, AudioSourceKind::GameGroup { .. });
            let max_scroll_h = (screen.height() - 150.0).clamp(280.0, 460.0);
            egui::ScrollArea::vertical()
                .id_salt("audio_fx_cards_scroll")
                .max_height(max_scroll_h)
                .show(ui, |ui| {
            ui.set_max_width((ui.available_width() - 14.0).max(220.0));
            let card_inner_w = (ui.available_width() - 26.0).max(200.0);

            // Twitch VOD Track exclusion card (Meld-style)
            egui::Frame::new()
                .fill(theme::BG_ELEVATED)
                .stroke(Stroke::new(
                    1.0,
                    if ch.vod_excluded {
                        theme::ACCENT
                    } else {
                        theme::BORDER_SUBTLE
                    },
                ))
                .corner_radius(CornerRadius::same(7))
                .inner_margin(Margin::symmetric(12, 8))
                .show(ui, |ui| {
                    ui.set_min_width(card_inner_w);
                    ui.horizontal(|ui| {
                        ui.label(theme::semibold(
                            "Excluir de la pista VOD (Twitch)",
                            12.0,
                            theme::TEXT_PRIMARY,
                        ));
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            changed |= draw_toggle_switch(ui, &mut ch.vod_excluded);
                            ui.label(
                                RichText::new(if ch.vod_excluded { "Activo" } else { "Inactivo" })
                                    .size(10.5)
                                    .color(if ch.vod_excluded {
                                        theme::ACCENT_TEXT
                                    } else {
                                        theme::TEXT_MUTED
                                    }),
                            );
                        });
                    });
                    ui.add_space(4.0);
                    ui.label(
                        RichText::new(
                            "Pista VOD: Excluye este canal del archivo VOD en Twitch. Seguirá sonando en el directo en vivo si «LIVE» está activo.",
                        )
                        .size(11.0)
                        .color(theme::TEXT_SECONDARY),
                    );
                });
            ui.add_space(6.0);

            if let AudioSourceKind::GameGroup { exe_names } = &mut ch.kind {
                egui::Frame::new()
                    .fill(theme::BG_ELEVATED)
                    .stroke(Stroke::new(1.0, theme::BORDER_SUBTLE))
                    .corner_radius(CornerRadius::same(7))
                    .inner_margin(Margin::symmetric(12, 8))
                    .show(ui, |ui| {
                        ui.set_min_width(card_inner_w);
                        let active_exe = exe_names.iter().find(|saved| {
                            audio_apps
                                .iter()
                                .any(|a| a.exe_name.eq_ignore_ascii_case(saved))
                        });
                        ui.horizontal(|ui| {
                            ui.label(theme::semibold(
                                "Apps guardadas",
                                12.0,
                                theme::TEXT_PRIMARY,
                            ));
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    if let Some(act) = active_exe {
                                        ui.label(
                                            RichText::new(format!("Activo: {act}"))
                                                .size(10.5)
                                                .color(theme::OK_GREEN),
                                        );
                                    } else {
                                        ui.label(
                                            RichText::new("Esperando app...")
                                                .size(10.5)
                                                .color(theme::TEXT_MUTED),
                                        );
                                    }
                                },
                            );
                        });
                        ui.add_space(4.0);
                        let mut remove_game_idx: Option<usize> = None;
                        for (gi, exe) in exe_names.iter().enumerate() {
                            let is_live = audio_apps
                                .iter()
                                .any(|a| a.exe_name.eq_ignore_ascii_case(exe));
                            ui.horizontal(|ui| {
                                let dot_col = if is_live {
                                    theme::OK_GREEN
                                } else {
                                    theme::TEXT_MUTED
                                };
                                let (dr, _) = ui.allocate_exact_size(
                                    vec2(8.0, 14.0),
                                    Sense::hover(),
                                );
                                ui.painter().circle_filled(dr.center(), 3.0, dot_col);
                                ui.label(
                                    RichText::new(exe)
                                        .size(11.5)
                                        .color(theme::TEXT_PRIMARY),
                                );
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        if icon_button(
                                            ui,
                                            IconKind::Close,
                                            vec2(16.0, 16.0),
                                            theme::TEXT_MUTED,
                                            theme::LIVE_RED,
                                            Color32::TRANSPARENT,
                                            theme::LIVE_BG,
                                            Stroke::NONE,
                                            "Quitar app",
                                        )
                                        .clicked()
                                        {
                                            remove_game_idx = Some(gi);
                                        }
                                    },
                                );
                            });
                        }
                        if let Some(gi) = remove_game_idx {
                            exe_names.remove(gi);
                            changed = true;
                        }
                        ui.add_space(4.0);
                        egui::CollapsingHeader::new(
                            RichText::new("Añadir app activa")
                                .size(11.0)
                                .color(theme::TEXT_SECONDARY),
                        )
                        .id_salt("game_group_add_app_collapse")
                        .default_open(exe_names.is_empty())
                        .show(ui, |ui| {
                            let q = self.audio_app_search.trim().to_ascii_lowercase();
                            let available_apps: Vec<&AudioAppInfo> = audio_apps
                                .iter()
                                .filter(|a| {
                                    !exe_names
                                        .iter()
                                        .any(|e| e.eq_ignore_ascii_case(&a.exe_name))
                                        && (q.is_empty()
                                            || a.display_name.to_ascii_lowercase().contains(&q)
                                            || a.exe_name.to_ascii_lowercase().contains(&q))
                                })
                                .collect();
                            ui.add(
                                egui::TextEdit::singleline(&mut self.audio_app_search)
                                    .hint_text("Buscar app o juego activo...")
                                    .desired_width(ui.available_width()),
                            );
                            ui.add_space(4.0);
                            if available_apps.is_empty() {
                                let msg = if q.is_empty() {
                                    "No se detectaron apps activas.".to_string()
                                } else {
                                    format!(
                                        "No se encuentra «{}» activa.",
                                        self.audio_app_search.trim()
                                    )
                                };
                                ui.label(RichText::new(msg).size(11.0).color(theme::TEXT_MUTED));
                            } else {
                                ui.spacing_mut().item_spacing.y = 3.0;
                                for app in available_apps {
                                    let row_w = ui.available_width();
                                    let resp = ui.add_sized(
                                        vec2(row_w, 26.0),
                                        egui::Button::new(
                                            RichText::new(format!(
                                                "{}  ({})",
                                                truncate(&app.display_name, 22),
                                                app.exe_name
                                            ))
                                            .size(11.0)
                                            .color(theme::TEXT_PRIMARY),
                                        )
                                        .fill(theme::BG_CARD),
                                    );
                                    if resp.clicked() {
                                        exe_names.push(app.exe_name.clone());
                                        changed = true;
                                    }
                                }
                            }
                        });
                    });
                ui.add_space(6.0);
            }

            if is_mic_channel {
                egui::Frame::new()
                    .fill(theme::BG_ELEVATED)
                    .stroke(Stroke::new(1.0, theme::BORDER_SUBTLE))
                    .corner_radius(CornerRadius::same(7))
                    .inner_margin(Margin::symmetric(12, 8))
                    .show(ui, |ui| {
                        ui.set_min_width(card_inner_w);
                        ui.label(theme::semibold(
                            "Entrada y pre-ganancia",
                            11.5,
                            theme::TEXT_PRIMARY,
                        ));
                        ui.add_space(4.0);
                        let routing_label = match ch.filters.input_routing {
                            zlive_core::MicInputRouting::Auto => "Automático (1ch Dual-Mono / 2ch Estéreo)",
                            zlive_core::MicInputRouting::Input1 => "Solo Entrada 1 (L → L+R)",
                            zlive_core::MicInputRouting::Input2 => "Solo Entrada 2 (R → L+R)",
                            zlive_core::MicInputRouting::MonoSum => "Suma Mono (L+R)",
                        };
                        ui.horizontal(|ui| {
                            ui.label("Enrutamiento:");
                            egui::ComboBox::from_id_salt("mic_input_routing_combo")
                                .selected_text(routing_label)
                                .width(205.0)
                                .show_ui(ui, |ui| {
                                    for (val, label) in [
                                        (zlive_core::MicInputRouting::Auto, "Automático (1ch Dual-Mono / 2ch Estéreo)"),
                                        (zlive_core::MicInputRouting::Input1, "Solo Entrada 1 (L → L+R)"),
                                        (zlive_core::MicInputRouting::Input2, "Solo Entrada 2 (R → L+R)"),
                                        (zlive_core::MicInputRouting::MonoSum, "Suma Mono (L+R)"),
                                    ] {
                                        if ui
                                            .selectable_value(&mut ch.filters.input_routing, val, label)
                                            .changed()
                                        {
                                            changed = true;
                                        }
                                    }
                                });
                        });
                        ui.add_space(3.0);
                        changed |= draw_fx_slider_row(
                            ui,
                            "Pre-ganancia",
                            &mut ch.filters.input_gain_db,
                            -12.0..=24.0,
                            0.5,
                            " dB",
                            "Ganancia de entrada previa a los filtros (Pre-Gain / Trim)",
                        );
                        ui.add_space(3.0);
                        changed |= draw_fx_slider_row(
                            ui,
                            "Retardo A/V",
                            &mut ch.filters.sync_offset_ms,
                            0.0..=500.0,
                            5.0,
                            " ms",
                            "Sincronización de audio respecto al video (Sync Offset)",
                        );
                    });
                ui.add_space(6.0);
            } else {
                egui::Frame::new()
                    .fill(theme::BG_ELEVATED)
                    .stroke(Stroke::new(1.0, theme::BORDER_SUBTLE))
                    .corner_radius(CornerRadius::same(7))
                    .inner_margin(Margin::symmetric(12, 8))
                    .show(ui, |ui| {
                        ui.set_min_width(card_inner_w);
                        changed |= draw_fx_slider_row(
                            ui,
                            "Retardo A/V",
                            &mut ch.filters.sync_offset_ms,
                            0.0..=500.0,
                            5.0,
                            " ms",
                            "Retrasa este canal de audio para sincronizarlo con el video (Sync Offset A/V)",
                        );
                    });
                ui.add_space(6.0);
            }

            // Live DSP telemetry strip
            egui::Frame::new()
                .fill(theme::BG_CARD)
                .stroke(Stroke::new(1.0, theme::BORDER_SUBTLE))
                .corner_radius(CornerRadius::same(6))
                .inner_margin(Margin::symmetric(10, 5))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        let in_color = if meter.input_peak_db > -1.0 {
                            theme::LIVE_RED
                        } else if meter.input_peak_db > -12.0 {
                            theme::OK_GREEN
                        } else {
                            theme::TEXT_SECONDARY
                        };
                        ui.label(
                            RichText::new(format!("Entrada: {:.1} dBFS", meter.input_peak_db.max(-96.0)))
                                .size(10.5)
                                .color(in_color),
                        );
                        if ch.filters.gate_enabled {
                            ui.separator();
                            let (gate_txt, gate_col) = if meter.gate_open {
                                ("Gate: Abierta", theme::OK_GREEN)
                            } else {
                                ("Gate: Cerrada", theme::TEXT_MUTED)
                            };
                            ui.label(RichText::new(gate_txt).size(10.5).color(gate_col));
                        }
                        if ch.filters.comp_enabled {
                            ui.separator();
                            let gr = meter.comp_gr_db.max(0.0);
                            let gr_col = if gr > 6.0 {
                                theme::LIVE_RED
                            } else if gr > 0.5 {
                                theme::ACCENT
                            } else {
                                theme::TEXT_MUTED
                            };
                            ui.label(
                                RichText::new(format!("GR: -{gr:.1} dB"))
                                    .size(10.5)
                                    .color(gr_col),
                            );
                        }
                    });
                });
            ui.add_space(6.0);

            if !is_game_group {
            // 1. High-Pass Filter (HPF)
            egui::Frame::new()
                .fill(theme::BG_ELEVATED)
                .stroke(Stroke::new(1.0, theme::BORDER_SUBTLE))
                .corner_radius(CornerRadius::same(7))
                .inner_margin(Margin::symmetric(12, 8))
                .show(ui, |ui| {
                    ui.set_min_width(card_inner_w);
                    changed |= ui
                        .checkbox(
                            &mut ch.filters.hpf_enabled,
                            theme::semibold("Filtro Pasa-Altos (HPF / Corta-graves)", 11.5, theme::TEXT_PRIMARY),
                        )
                        .changed();
                    if ch.filters.hpf_enabled {
                        ui.add_space(3.0);
                        changed |= with_crimson_slider(ui, 180.0, |ui| {
                            ui.add(
                                egui::Slider::new(&mut ch.filters.hpf_freq_hz, 60.0..=150.0)
                                    .suffix(" Hz")
                                    .text("Frecuencia de corte"),
                            )
                        })
                        .changed();
                    }
                });

            ui.add_space(6.0);

            // 2. RNNoise Spectral Denoiser
            egui::Frame::new()
                .fill(theme::BG_ELEVATED)
                .stroke(Stroke::new(1.0, theme::BORDER_SUBTLE))
                .corner_radius(CornerRadius::same(7))
                .inner_margin(Margin::symmetric(12, 8))
                .show(ui, |ui| {
                    ui.set_min_width(card_inner_w);
                    changed |= ui
                        .checkbox(
                            &mut ch.filters.rnnoise_enabled,
                            theme::semibold("Supresor de ruido IA (RNNoise)", 11.5, theme::TEXT_PRIMARY),
                        )
                        .changed();
                    if ch.filters.rnnoise_enabled {
                        ui.add_space(3.0);
                        let mut pct = ch.filters.rnnoise_mix * 100.0;
                        if with_crimson_slider(ui, 180.0, |ui| {
                            ui.add(
                                egui::Slider::new(&mut pct, 0.0..=100.0)
                                    .suffix(" %")
                                    .text("Intensidad"),
                            )
                        })
                        .changed()
                        {
                            ch.filters.rnnoise_mix = (pct / 100.0).clamp(0.0, 1.0);
                            changed = true;
                        }
                    }
                });

            ui.add_space(6.0);

            // 3. Noise Gate
            egui::Frame::new()
                .fill(theme::BG_ELEVATED)
                .stroke(Stroke::new(1.0, theme::BORDER_SUBTLE))
                .corner_radius(CornerRadius::same(7))
                .inner_margin(Margin::symmetric(12, 8))
                .show(ui, |ui| {
                    ui.set_min_width(card_inner_w);
                    changed |= ui
                        .checkbox(
                            &mut ch.filters.gate_enabled,
                            theme::semibold("Puerta de ruido (Noise Gate)", 11.5, theme::TEXT_PRIMARY),
                        )
                        .changed();
                    if ch.filters.gate_enabled {
                        ui.add_space(3.0);
                        changed |= draw_gate_controls(ui, &mut ch.filters);
                    }
                });

            ui.add_space(6.0);

            }

            // 4. 3-Band EQ
            egui::Frame::new()
                .fill(theme::BG_ELEVATED)
                .stroke(Stroke::new(1.0, theme::BORDER_SUBTLE))
                .corner_radius(CornerRadius::same(7))
                .inner_margin(Margin::symmetric(12, 8))
                .show(ui, |ui| {
                    ui.set_min_width(card_inner_w);
                    changed |= ui
                        .checkbox(
                            &mut ch.filters.eq_enabled,
                            theme::semibold("Ecualizador vocal (3 bandas)", 11.5, theme::TEXT_PRIMARY),
                        )
                        .changed();
                    if ch.filters.eq_enabled {
                        ui.add_space(3.0);
                        changed |= with_crimson_slider(ui, 180.0, |ui| {
                            ui.add(
                                egui::Slider::new(&mut ch.filters.eq_low_gain_db, -12.0..=12.0)
                                    .suffix(" dB")
                                    .text("Graves (120 Hz)"),
                            )
                        })
                        .changed();
                        changed |= with_crimson_slider(ui, 180.0, |ui| {
                            ui.add(
                                egui::Slider::new(&mut ch.filters.eq_mid_freq_hz, 200.0..=4000.0)
                                    .suffix(" Hz")
                                    .text("Medios (Frec)"),
                            )
                        })
                        .changed();
                        changed |= with_crimson_slider(ui, 180.0, |ui| {
                            ui.add(
                                egui::Slider::new(&mut ch.filters.eq_mid_gain_db, -12.0..=12.0)
                                    .suffix(" dB")
                                    .text("Medios (Gan)"),
                            )
                        })
                        .changed();
                        changed |= with_crimson_slider(ui, 180.0, |ui| {
                            ui.add(
                                egui::Slider::new(&mut ch.filters.eq_high_gain_db, -12.0..=12.0)
                                    .suffix(" dB")
                                    .text("Agudos (6 kHz)"),
                            )
                        })
                        .changed();
                    }
                });

            ui.add_space(6.0);

            // 4b. Dynamic De-esser (for non-GameGroup channels)
            if !is_game_group {
                egui::Frame::new()
                    .fill(theme::BG_ELEVATED)
                    .stroke(Stroke::new(1.0, theme::BORDER_SUBTLE))
                    .corner_radius(CornerRadius::same(7))
                    .inner_margin(Margin::symmetric(12, 8))
                    .show(ui, |ui| {
                        ui.set_min_width(card_inner_w);
                        changed |= ui
                            .checkbox(
                                &mut ch.filters.deesser_enabled,
                                theme::semibold("De-esser (suavizar 's' / sibilancias)", 11.5, theme::TEXT_PRIMARY),
                            )
                            .changed();
                        if ch.filters.deesser_enabled {
                            ui.add_space(3.0);
                            changed |= with_crimson_slider(ui, 180.0, |ui| {
                                ui.add(
                                    egui::Slider::new(&mut ch.filters.deesser_freq_hz, 4500.0..=9000.0)
                                        .suffix(" Hz")
                                        .text("Frecuencia"),
                                )
                            })
                            .changed();
                            changed |= with_crimson_slider(ui, 180.0, |ui| {
                                ui.add(
                                    egui::Slider::new(&mut ch.filters.deesser_threshold_db, -45.0..=-6.0)
                                        .suffix(" dB")
                                        .text("Umbral"),
                                )
                            })
                            .changed();
                            changed |= with_crimson_slider(ui, 180.0, |ui| {
                                ui.add(
                                    egui::Slider::new(&mut ch.filters.deesser_amount_db, 0.0..=15.0)
                                        .suffix(" dB")
                                        .text("Reducción máx."),
                                )
                            })
                            .changed();
                        }
                    });

                ui.add_space(6.0);
            }

            // 5. Compressor
            egui::Frame::new()
                .fill(theme::BG_ELEVATED)
                .stroke(Stroke::new(1.0, theme::BORDER_SUBTLE))
                .corner_radius(CornerRadius::same(7))
                .inner_margin(Margin::symmetric(12, 8))
                .show(ui, |ui| {
                    ui.set_min_width(card_inner_w);
                    changed |= ui
                        .checkbox(
                            &mut ch.filters.comp_enabled,
                            theme::semibold("Compresor dinámico", 11.5, theme::TEXT_PRIMARY),
                        )
                        .changed();
                    if ch.filters.comp_enabled {
                        ui.add_space(3.0);
                        changed |= draw_compressor_controls(ui, &mut ch.filters);
                    }
                });

            ui.add_space(6.0);

            // 6. Per-Channel Limiter
            egui::Frame::new()
                .fill(theme::BG_ELEVATED)
                .stroke(Stroke::new(1.0, theme::BORDER_SUBTLE))
                .corner_radius(CornerRadius::same(7))
                .inner_margin(Margin::symmetric(12, 8))
                .show(ui, |ui| {
                    ui.set_min_width(card_inner_w);
                    changed |= ui
                        .checkbox(
                            &mut ch.filters.limiter_enabled,
                            theme::semibold("Limitador de picos (Limiter)", 11.5, theme::TEXT_PRIMARY),
                        )
                        .changed();
                    if ch.filters.limiter_enabled {
                        ui.add_space(3.0);
                        changed |= with_crimson_slider(ui, 180.0, |ui| {
                            ui.add(
                                egui::Slider::new(&mut ch.filters.limiter_ceiling_db, -6.0..=0.0)
                                    .suffix(" dB")
                                    .text("Techo máximo"),
                            )
                        })
                        .changed();
                    }
                });

            ui.add_space(6.0);

            // 7. Sidechain Ducking
            egui::Frame::new()
                .fill(theme::BG_ELEVATED)
                .stroke(Stroke::new(1.0, theme::BORDER_SUBTLE))
                .corner_radius(CornerRadius::same(7))
                .inner_margin(Margin::symmetric(12, 8))
                .show(ui, |ui| {
                    ui.set_min_width(card_inner_w);
                    changed |= ui
                        .checkbox(
                            &mut ch.filters.duck_enabled,
                            theme::semibold(
                                "Ducking automático (bajar volumen al hablar)",
                                11.5,
                                theme::TEXT_PRIMARY,
                            ),
                        )
                        .changed();
                    if ch.filters.duck_enabled {
                        ui.add_space(4.0);
                        changed |= draw_ducking_controls(
                            ui,
                            &mut ch.filters,
                            &other_channels,
                            is_mic_channel,
                        );
                    }
                });
                });
        });

        if changed {
            history.push_snapshot(snapshot);
            signals.config_dirty = true;
            signals.audio_channels_dirty = true;
        }
        if should_close || close_after_remove {
            self.editing_audio_fx_id = None;
            self.editing_audio_fx_kind = None;
        }
    }
}

fn draw_fx_slider_row(
    ui: &mut egui::Ui,
    label: &str,
    val: &mut f32,
    range: std::ops::RangeInclusive<f32>,
    step: f64,
    suffix: &str,
    tooltip: &str,
) -> bool {
    let mut changed = false;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        let mut s = egui::Slider::new(val, range.clone()).show_value(false);
        if step > 0.0 {
            s = s.step_by(step);
        }
        changed |= with_crimson_slider(ui, 150.0, |ui| ui.add(s)).changed();
        let mut dv = egui::DragValue::new(val).range(range).suffix(suffix);
        if step > 0.0 {
            dv = dv.speed(step.min(1.0));
        }
        changed |= ui.add_sized([68.0, 20.0], dv).changed();
        ui.label(RichText::new(label).size(11.5).color(theme::TEXT_PRIMARY))
            .on_hover_text(tooltip);
    });
    changed
}

fn draw_gate_controls(ui: &mut egui::Ui, filters: &mut AudioFilterConfig) -> bool {
    let mut changed = false;
    changed |= draw_fx_slider_row(
        ui,
        "Umbral de apertura",
        &mut filters.gate_threshold_db,
        -70.0..=-20.0,
        0.5,
        " dB",
        "Nivel mínimo para abrir la puerta de ruido",
    );
    changed |= draw_fx_slider_row(
        ui,
        "Retención",
        &mut filters.gate_hold_ms,
        0.0..=400.0,
        5.0,
        " ms",
        "Tiempo que la puerta permanece abierta tras bajar del umbral (Hold)",
    );
    changed |= draw_fx_slider_row(
        ui,
        "Cierre suave",
        &mut filters.gate_release_ms,
        30.0..=500.0,
        5.0,
        " ms",
        "Velocidad de cierre gradual al dejar de hablar (Release)",
    );
    changed
}

fn draw_compressor_controls(ui: &mut egui::Ui, filters: &mut AudioFilterConfig) -> bool {
    let mut changed = false;
    changed |= draw_fx_slider_row(
        ui,
        "Umbral",
        &mut filters.comp_threshold_db,
        -36.0..=-6.0,
        0.5,
        " dB",
        "Nivel a partir del cual actúa el compresor",
    );
    changed |= draw_fx_slider_row(
        ui,
        "Proporción",
        &mut filters.comp_ratio,
        1.5..=8.0,
        0.1,
        ":1",
        "Relación de compresión aplicada sobre el umbral (Ratio)",
    );
    changed |= draw_fx_slider_row(
        ui,
        "Ataque",
        &mut filters.comp_attack_ms,
        1.0..=60.0,
        0.5,
        " ms",
        "Rapidez con la que el compresor reduce los picos (Attack)",
    );
    changed |= draw_fx_slider_row(
        ui,
        "Recuperación",
        &mut filters.comp_release_ms,
        20.0..=500.0,
        5.0,
        " ms",
        "Tiempo en volver al nivel normal tras un pico (Release)",
    );
    changed |= draw_fx_slider_row(
        ui,
        "Codo suave",
        &mut filters.comp_knee_db,
        0.0..=12.0,
        0.5,
        " dB",
        "Transición gradual alrededor del umbral de compresión (Knee)",
    );
    changed |= draw_fx_slider_row(
        ui,
        "Ganancia",
        &mut filters.comp_makeup_db,
        0.0..=12.0,
        0.5,
        " dB",
        "Compensación de volumen tras comprimir (Makeup Gain)",
    );
    changed
}

fn draw_ducking_controls(
    ui: &mut egui::Ui,
    filters: &mut AudioFilterConfig,
    other_channels: &[(String, String)],
    is_mic_channel: bool,
) -> bool {
    let mut changed = false;
    let selected_trigger_name = filters
        .duck_trigger_channel_id
        .as_deref()
        .and_then(|tid| other_channels.iter().find(|(id, _)| id == tid).map(|(_, n)| n.as_str()))
        .unwrap_or(if is_mic_channel {
            "Selecciona otro canal..."
        } else {
            "Micrófono (automático)"
        });
    ui.horizontal(|ui| {
        ui.label("Disparador:");
        egui::ComboBox::from_id_salt("duck_trigger_combo")
            .selected_text(selected_trigger_name)
            .width(200.0)
            .show_ui(ui, |ui| {
                if !is_mic_channel
                    && ui
                        .selectable_value(
                            &mut filters.duck_trigger_channel_id,
                            None,
                            "Micrófono (automático)",
                        )
                        .changed()
                {
                    changed = true;
                }
                for (oid, oname) in other_channels {
                    if ui
                        .selectable_value(
                            &mut filters.duck_trigger_channel_id,
                            Some(oid.clone()),
                            oname,
                        )
                        .changed()
                    {
                        changed = true;
                    }
                }
            });
    });
    if is_mic_channel && filters.duck_trigger_channel_id.is_none() {
        ui.label(
            RichText::new("Elige otro canal como disparador para evitar auto-atenuación.")
                .size(10.5)
                .color(theme::WARN_AMBER),
        );
    }
    ui.add_space(3.0);
    changed |= draw_fx_slider_row(
        ui,
        "Reducción",
        &mut filters.duck_amount_db,
        -24.0..=-2.0,
        0.5,
        " dB",
        "Atenuación aplicada cuando habla el disparador",
    );
    changed |= draw_fx_slider_row(
        ui,
        "Recuperación",
        &mut filters.duck_release_ms,
        80.0..=1000.0,
        10.0,
        " ms",
        "Tiempo de recuperación del volumen al callar el disparador",
    );
    changed
}
