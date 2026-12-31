use super::*;

impl StudioUiState {
    pub(super) fn draw_scenes_pane(
        &mut self,
        ui: &mut egui::Ui,
        config: &mut StudioConfig,
        history: &mut UndoStack<StudioConfig>,
        signals: &mut UiSignals,
    ) {
        let scenes_len = config.scenes.len();
        // Contextual mini-toolbar (no redundant "ESCENAS" header!)
        ui.horizontal(|ui| {
            ui.label(
                RichText::new(format!(
                    "{scenes_len} {}",
                    if scenes_len == 1 { "escena" } else { "escenas" }
                ))
                .size(11.0)
                .color(theme::TEXT_MUTED),
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                if icon_button(
                    ui,
                    IconKind::Plus,
                    vec2(22.0, 22.0),
                    theme::TEXT_SECONDARY,
                    theme::TEXT_PRIMARY,
                    theme::BG_ELEVATED,
                    theme::BG_HOVER,
                    Stroke::new(1.0, theme::BORDER_STRONG),
                    "Crear nueva escena",
                )
                .clicked()
                {
                    history.push_snapshot(config.clone());
                    let idx = config.scenes.len() + 1;
                    let scene = Scene::new(format!("Escena {idx}"), vec![]);
                    let new_id = scene.id.clone();
                    config.scenes.push(scene);
                    config.active_scene_id = new_id;
                    self.selected_layer_id = None;
                    signals.config_dirty = true;
                }
                if icon_button(
                    ui,
                    IconKind::Duplicate,
                    vec2(22.0, 22.0),
                    theme::TEXT_SECONDARY,
                    theme::TEXT_PRIMARY,
                    theme::BG_ELEVATED,
                    theme::BG_HOVER,
                    Stroke::new(1.0, theme::BORDER_SUBTLE),
                    "Duplicar escena activa",
                )
                .clicked()
                    && let Some(active) = config.active_scene().cloned()
                {
                    history.push_snapshot(config.clone());
                    let mut dup = active;
                    dup.id = Uuid::new_v4().to_string();
                    dup.name = format!("{} (copia)", dup.name);
                    for l in &mut dup.layers {
                        l.id = Uuid::new_v4().to_string();
                    }
                    let dup_id = dup.id.clone();
                    config.scenes.push(dup);
                    config.active_scene_id = dup_id;
                    signals.config_dirty = true;
                }
            });
        });
        ui.add_space(6.0);

        let mut switch_to: Option<String> = None;
        let mut delete_scene_id: Option<String> = None;
        let mut live_scene_rename: Option<(String, String)> = None;
        let mut finish_scene_rename = false;
        let mut cancel_scene_rename = false;
        let mut scene_row_rects: Vec<(usize, Rect)> = Vec::with_capacity(config.scenes.len());
        let scroll_h = (ui.available_height() - 32.0).max(40.0);

        egui::ScrollArea::vertical()
            .id_salt("dock_scenes_scroll")
            .max_height(scroll_h)
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 4.0;
                for (scene_idx, scene) in config.scenes.iter().enumerate() {
                    let is_active = scene.id == config.active_scene_id;
                    let is_renaming =
                        self.renaming_scene_id.as_deref() == Some(scene.id.as_str());
                    let is_dragging = self.dragging_scene_idx == Some(scene_idx);

                    if is_renaming {
                        egui::Frame::new()
                            .fill(theme::ACCENT_SOFT)
                            .stroke(Stroke::NONE)
                            .corner_radius(CornerRadius::same(6))
                            .inner_margin(Margin::symmetric(8, 5))
                            .show(ui, |ui| {
                                ui.horizontal(|ui| {
                                    let edit_w = ui.available_width().max(60.0);
                                    let resp = ui.add(
                                        egui::TextEdit::singleline(&mut self.rename_buffer)
                                            .frame(egui::Frame::NONE)
                                            .desired_width(edit_w),
                                    );
                                    if self.rename_needs_focus {
                                        resp.request_focus();
                                        self.rename_needs_focus = false;
                                    }
                                    let esc = ui.input(|i| i.key_pressed(egui::Key::Escape));
                                    let enter = ui.input(|i| i.key_pressed(egui::Key::Enter));
                                    if esc {
                                        cancel_scene_rename = true;
                                    } else {
                                        if resp.changed() {
                                            let trimmed = self.rename_buffer.trim().to_string();
                                            if !trimmed.is_empty() && trimmed != scene.name {
                                                live_scene_rename =
                                                    Some((scene.id.clone(), trimmed));
                                            }
                                        }
                                        if enter || resp.lost_focus() {
                                            finish_scene_rename = true;
                                        }
                                    }
                                });
                            });
                        continue;
                    }

                    // Custom left-aligned scene row (Meld Studio hover-clean + muted oxblood rail)
                    let row_w = ui.available_width();
                    let row_h = 30.0;
                    let (row_rect, _) =
                        ui.allocate_exact_size(vec2(row_w, row_h), Sense::hover());
                    scene_row_rects.push((scene_idx, row_rect));
                    let row_hovered = ui.rect_contains_pointer(row_rect);
                    let show_actions = is_active || row_hovered;
                    let bg_fill = if is_dragging {
                        theme::ACCENT_SOFT
                    } else if is_active {
                        theme::BG_ROW_SELECTED
                    } else if row_hovered {
                        theme::BG_HOVER
                    } else {
                        Color32::TRANSPARENT
                    };
                    if bg_fill != Color32::TRANSPARENT {
                        ui.painter()
                            .rect_filled(row_rect, CornerRadius::same(6), bg_fill);
                    }

                    let inner = row_rect.shrink2(vec2(7.0, 3.0));
                    ui.scope_builder(egui::UiBuilder::new().max_rect(inner), |ui| {
                        ui.horizontal_centered(|ui| {
                            ui.spacing_mut().item_spacing.x = 4.0;
                            if scenes_len > 1 {
                                let (grip_r, grip_resp) =
                                    ui.allocate_exact_size(vec2(10.0, 16.0), Sense::click_and_drag());
                                if grip_resp.hovered() || is_dragging {
                                    ui.ctx().set_cursor_icon(if is_dragging {
                                        egui::CursorIcon::Grabbing
                                    } else {
                                        egui::CursorIcon::Grab
                                    });
                                }
                                if grip_resp.drag_started() {
                                    self.dragging_scene_idx = Some(scene_idx);
                                }
                                let grip_col = if is_dragging || grip_resp.hovered() {
                                    theme::TEXT_PRIMARY
                                } else if row_hovered {
                                    theme::TEXT_MUTED
                                } else {
                                    theme::BORDER_STRONG
                                };
                                paint_icon(ui.painter(), grip_r, IconKind::Grip, grip_col);
                                grip_resp.on_hover_text("Arrastra para reordenar escenas");
                            }
                            let actions_w = if show_actions && scenes_len > 1 {
                                22.0
                            } else {
                                0.0
                            };
                            let click_w = (ui.available_width() - actions_w - 4.0).max(50.0);
                            let (click_r, click_resp) =
                                ui.allocate_exact_size(vec2(click_w, 22.0), Sense::click());
                            if click_resp.double_clicked() {
                                self.renaming_scene_id = Some(scene.id.clone());
                                self.renaming_layer_id = None;
                                self.renaming_audio_id = None;
                                self.rename_buffer = scene.name.clone();
                                self.rename_original = scene.name.clone();
                                self.rename_needs_focus = true;
                            } else if click_resp.clicked() && !is_active {
                                switch_to = Some(scene.id.clone());
                            }
                            click_resp.on_hover_text("Doble clic para renombrar");
                            let dot_c = pos2(click_r.left() + 4.0, click_r.center().y);
                            if is_active {
                                ui.painter().circle_filled(dot_c, 3.0, theme::ACCENT);
                            } else {
                                ui.painter().circle_stroke(
                                    dot_c,
                                    2.8,
                                    Stroke::new(1.1, theme::TEXT_MUTED),
                                );
                            }
                            let saved_recent = self.is_rename_saved_recent(ui.ctx(), &scene.id);
                            let text_max_w =
                                (click_r.width() - if saved_recent { 52.0 } else { 36.0 }).max(20.0);
                            let name_rt = if is_active {
                                theme::semibold(&scene.name, 11.5, theme::TEXT_PRIMARY)
                            } else {
                                RichText::new(&scene.name)
                                    .size(11.5)
                                    .color(theme::TEXT_SECONDARY)
                            };
                            let galley = egui::WidgetText::from(name_rt).into_galley(
                                ui,
                                Some(egui::TextWrapMode::Truncate),
                                text_max_w,
                                egui::TextStyle::Body,
                            );
                            let text_pos = pos2(
                                click_r.left() + 13.0,
                                click_r.center().y - galley.size().y * 0.5,
                            );
                            let text_w = galley.size().x;
                            ui.painter().galley(
                                text_pos,
                                galley,
                                if is_active {
                                    theme::TEXT_PRIMARY
                                } else {
                                    theme::TEXT_SECONDARY
                                },
                            );
                            if saved_recent {
                                let chk_r = Rect::from_center_size(
                                    pos2(
                                        (text_pos.x + text_w + 9.0).min(click_r.right() - 26.0),
                                        click_r.center().y,
                                    ),
                                    Vec2::splat(11.0),
                                );
                                paint_icon(ui.painter(), chk_r, IconKind::Check, theme::OK_GREEN);
                            }
                            // Compact layer count badge
                            let cnt_txt = format!("{}", scene.layers.len());
                            let cnt_rect = Rect::from_center_size(
                                pos2(click_r.right() - 10.0, click_r.center().y),
                                vec2(18.0, 16.0),
                            );
                            ui.painter().rect_filled(
                                cnt_rect,
                                CornerRadius::same(4),
                                if is_active {
                                    theme::BG_MODAL
                                } else {
                                    theme::BG_CARD
                                },
                            );
                            ui.painter().text(
                                cnt_rect.center(),
                                egui::Align2::CENTER_CENTER,
                                cnt_txt,
                                egui::FontId::monospace(9.5),
                                theme::TEXT_MUTED,
                            );

                            if show_actions && scenes_len > 1 {
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        ui.spacing_mut().item_spacing.x = 2.0;
                                        if icon_button(
                                            ui,
                                            IconKind::Close,
                                            vec2(20.0, 20.0),
                                            theme::TEXT_MUTED,
                                            theme::LIVE_RED,
                                            Color32::TRANSPARENT,
                                            theme::LIVE_BG,
                                            Stroke::NONE,
                                            "Eliminar escena",
                                        )
                                        .clicked()
                                        {
                                            delete_scene_id = Some(scene.id.clone());
                                        }
                                    },
                                );
                            }
                        });
                    });
                }
            });

        if let Some(src_idx) = self.dragging_scene_idx {
            if src_idx < config.scenes.len() && !scene_row_rects.is_empty() {
                if let Some(pointer) = ui.input(|i| i.pointer.interact_pos()) {
                    let mut target_slot = scene_row_rects.len();
                    for (slot_i, (_, r)) in scene_row_rects.iter().enumerate() {
                        if pointer.y < r.center().y {
                            target_slot = slot_i;
                            break;
                        }
                    }
                    let line_y = if target_slot < scene_row_rects.len() {
                        scene_row_rects[target_slot].1.top() - 2.0
                    } else {
                        scene_row_rects[scene_row_rects.len() - 1].1.bottom() + 2.0
                    };
                    let x0 = scene_row_rects[0].1.left() + 4.0;
                    let x1 = scene_row_rects[0].1.right() - 4.0;
                    ui.painter().line_segment(
                        [pos2(x0, line_y), pos2(x1, line_y)],
                        Stroke::new(2.0, theme::ACCENT),
                    );
                    if ui.input(|i| i.pointer.any_released()) {
                        let dst = if target_slot > src_idx {
                            target_slot - 1
                        } else {
                            target_slot
                        };
                        if dst != src_idx && dst < config.scenes.len() {
                            history.push_snapshot(config.clone());
                            let moved = config.scenes.remove(src_idx);
                            config.scenes.insert(dst, moved);
                            signals.config_dirty = true;
                        }
                        self.dragging_scene_idx = None;
                    }
                } else if ui.input(|i| i.pointer.any_released()) {
                    self.dragging_scene_idx = None;
                }
            } else {
                self.dragging_scene_idx = None;
            }
        }

        if let Some((scene_id, new_name)) = live_scene_rename
            && let Some(s) = config.scenes.iter_mut().find(|s| s.id == scene_id)
        {
            s.name = new_name;
            signals.config_dirty = true;
            self.rename_saved_badge = Some((scene_id, std::time::Instant::now()));
        }
        if cancel_scene_rename {
            if let Some(scene_id) = self.renaming_scene_id.take()
                && let Some(s) = config.scenes.iter_mut().find(|s| s.id == scene_id)
                && !self.rename_original.is_empty()
            {
                s.name = self.rename_original.clone();
                signals.config_dirty = true;
            }
            self.rename_saved_badge = None;
        } else if finish_scene_rename {
            self.renaming_scene_id = None;
        }

        if let Some(id) = switch_to {
            config.active_scene_id = id;
            self.selected_layer_id = None;
            if config.transition == TransitionKind::Fade {
                signals.scene_switched_fade_ms = Some(config.transition_ms);
            }
            signals.config_dirty = true;
        }
        if let Some(id) = delete_scene_id {
            let removed_name = config
                .scenes
                .iter()
                .find(|s| s.id == id)
                .map(|s| s.name.clone())
                .unwrap_or_else(|| "Escena".to_string());
            history.push_snapshot(config.clone());
            config.scenes.retain(|s| s.id != id);
            if config.active_scene_id == id
                && let Some(first) = config.scenes.first()
            {
                config.active_scene_id = first.id.clone();
            }
            self.selected_layer_id = None;
            signals.config_dirty = true;
            self.push_toast(
                format!("Escena «{removed_name}» eliminada"),
                ToastTone::Info,
                true,
            );
        }

        // Transition footer pinned cleanly at bottom (mode toggle + duration cycle)
        ui.with_layout(egui::Layout::bottom_up(egui::Align::LEFT), |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new("Transición").size(11.0).color(theme::TEXT_MUTED));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 4.0;
                    let is_fade = config.transition == TransitionKind::Fade;
                    if is_fade {
                        let dur_btn = egui::Button::new(theme::mono(
                            format!("{}ms", config.transition_ms),
                            10.0,
                            theme::TEXT_PRIMARY,
                        ))
                        .fill(theme::BG_ELEVATED)
                        .stroke(Stroke::new(1.0, theme::BORDER_STRONG))
                        .min_size(vec2(0.0, 20.0));
                        if ui
                            .add(dur_btn)
                            .on_hover_text("Cambiar duración (150 / 300 / 500 / 750 ms)")
                            .clicked()
                        {
                            config.transition_ms = match config.transition_ms {
                                d if d < 225 => 300,
                                d if d < 400 => 500,
                                d if d < 625 => 750,
                                _ => 150,
                            };
                            signals.config_dirty = true;
                        }
                    }
                    let mode_btn = egui::Button::new(RichText::new(if is_fade {
                        "Fade"
                    } else {
                        "Corte"
                    })
                    .size(10.5)
                    .color(theme::TEXT_PRIMARY))
                    .fill(theme::BG_ELEVATED)
                    .stroke(Stroke::new(1.0, theme::BORDER_STRONG))
                    .min_size(vec2(0.0, 20.0));
                    if ui
                        .add(mode_btn)
                        .on_hover_text("Alternar entre transición suave (Fade) y corte directo")
                        .clicked()
                    {
                        config.transition = if is_fade {
                            TransitionKind::Cut
                        } else {
                            TransitionKind::Fade
                        };
                        signals.config_dirty = true;
                    }
                });
            });
            ui.painter().line_segment(
                [
                    pos2(ui.max_rect().left(), ui.cursor().top() - 4.0),
                    pos2(ui.max_rect().right(), ui.cursor().top() - 4.0),
                ],
                Stroke::new(1.0, theme::BORDER_SUBTLE),
            );
        });
    }

    pub(super) fn draw_sources_pane(
        &mut self,
        ui: &mut egui::Ui,
        config: &mut StudioConfig,
        history: &mut UndoStack<StudioConfig>,
        offline_layer_ids: &HashSet<String>,
        signals: &mut UiSignals,
    ) {
        let canvas = self.active_canvas;
        // Contextual mini-toolbar: active canvas orientation icon + Refresh + +Fuente
        ui.horizontal(|ui| {
            let (scope_icon, scope_tooltip) = match canvas {
                CanvasKind::Horizontal => (
                    IconKind::CanvasHorizontal,
                    "Lienzo activo: Horizontal (16:9)",
                ),
                CanvasKind::Vertical => (
                    IconKind::CanvasVertical,
                    "Lienzo activo: Vertical (9:16)",
                ),
            };
            let (badge_rect, badge_resp) = ui.allocate_exact_size(vec2(22.0, 22.0), Sense::hover());
            ui.painter().rect(
                badge_rect,
                CornerRadius::same(4),
                theme::BG_ELEVATED,
                Stroke::new(1.0, theme::BORDER_STRONG),
                egui::StrokeKind::Inside,
            );
            let icon_rect = Rect::from_center_size(badge_rect.center(), Vec2::splat(14.0));
            paint_icon(ui.painter(), icon_rect, scope_icon, theme::TEXT_SECONDARY);
            badge_resp.on_hover_text(scope_tooltip);

            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                let add_btn = icon_button(
                    ui,
                    IconKind::Plus,
                    vec2(22.0, 22.0),
                    if self.show_add_source_modal {
                        theme::TEXT_PRIMARY
                    } else {
                        theme::TEXT_SECONDARY
                    },
                    theme::TEXT_PRIMARY,
                    if self.show_add_source_modal {
                        theme::BG_SEGMENT_ACTIVE
                    } else {
                        theme::BG_ELEVATED
                    },
                    theme::BG_HOVER,
                    Stroke::new(1.0, theme::BORDER_STRONG),
                    "Añadir fuente",
                );
                if add_btn.clicked() {
                    if self.show_add_source_modal {
                        self.show_add_source_modal = false;
                        self.add_source_submenu = None;
                    } else {
                        signals.refresh_capture_sources = true;
                        self.show_add_source_modal = true;
                        self.add_source_submenu = None;
                        self.add_source_anchor =
                            Some(pos2(add_btn.rect.right() + 8.0, add_btn.rect.top()));
                        self.add_source_opened_this_frame = true;
                    }
                }
                if icon_button(
                    ui,
                    IconKind::Refresh,
                    vec2(22.0, 22.0),
                    theme::TEXT_SECONDARY,
                    theme::TEXT_PRIMARY,
                    theme::BG_ELEVATED,
                    theme::BG_HOVER,
                    Stroke::new(1.0, theme::BORDER_SUBTLE),
                    "Actualizar monitores y ventanas",
                )
                .clicked()
                {
                    signals.refresh_capture_sources = true;
                }
            });
        });
        ui.add_space(6.0);

        let mut move_action: Option<(usize, isize)> = None;
        let mut remove_idx: Option<usize> = None;
        let mut live_layer_rename: Option<(String, String)> = None;
        let mut finish_layer_rename = false;
        let mut cancel_layer_rename = false;
        let mut layer_row_rects: Vec<(usize, Rect)> = Vec::new();

        egui::ScrollArea::vertical()
            .id_salt("dock_sources_scroll")
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 4.0;
                let Some(scene) = config.active_scene_mut() else {
                    return;
                };
                if scene.layers.is_empty() {
                    ui.add_space(12.0);
                    ui.vertical_centered(|ui| {
                        let (ir, _) = ui.allocate_exact_size(Vec2::splat(24.0), Sense::hover());
                        paint_icon(ui.painter(), ir, IconKind::Monitor, theme::TEXT_MUTED);
                        ui.add_space(4.0);
                        ui.label(
                            RichText::new(
                                "Sin fuentes activas.\nPulsa «+» para capturar\nun juego, pantalla o overlay.",
                            )
                            .size(11.5)
                            .color(theme::TEXT_MUTED),
                        );
                    });
                    return;
                }

                let count = scene.layers.len();
                for rev_i in (0..count).rev() {
                    let layer = &mut scene.layers[rev_i];
                    let layer_id = layer.id.clone();
                    let layer_name = layer.name.clone();
                    let src_icon = match &layer.kind {
                        SourceKind::Display { .. } => IconKind::Monitor,
                        SourceKind::Window { .. } => IconKind::Window,
                        SourceKind::WindowGroup { .. } => IconKind::Gamepad,
                        SourceKind::Image { .. } => IconKind::Image,
                        SourceKind::SolidColor { .. } => IconKind::ColorSwatch,
                        SourceKind::Webcam { .. } => IconKind::Camera,
                        SourceKind::Spout2 { .. } => IconKind::Broadcast,
                        SourceKind::Text { .. } => IconKind::TypeText,
                    };
                    let is_window_group = matches!(layer.kind, SourceKind::WindowGroup { .. });
                    let is_selected = self.selected_layer_id.as_deref() == Some(layer_id.as_str());
                    let is_renaming =
                        self.renaming_layer_id.as_deref() == Some(layer_id.as_str());
                    let t = layer.transform_mut(canvas);

                    if is_renaming {
                        egui::Frame::new()
                            .fill(theme::ACCENT_SOFT)
                            .stroke(Stroke::NONE)
                            .corner_radius(CornerRadius::same(6))
                            .inner_margin(Margin::symmetric(8, 5))
                            .show(ui, |ui| {
                                ui.horizontal(|ui| {
                                    let edit_w = ui.available_width().max(60.0);
                                    let resp = ui.add(
                                        egui::TextEdit::singleline(&mut self.rename_buffer)
                                            .frame(egui::Frame::NONE)
                                            .desired_width(edit_w),
                                    );
                                    if self.rename_needs_focus {
                                        resp.request_focus();
                                        self.rename_needs_focus = false;
                                    }
                                    let esc = ui.input(|i| i.key_pressed(egui::Key::Escape));
                                    let enter = ui.input(|i| i.key_pressed(egui::Key::Enter));
                                    if esc {
                                        cancel_layer_rename = true;
                                    } else {
                                        if resp.changed() {
                                            let trimmed = self.rename_buffer.trim().to_string();
                                            if !trimmed.is_empty() && trimmed != layer_name {
                                                live_layer_rename =
                                                    Some((layer_id.clone(), trimmed));
                                            }
                                        }
                                        if enter || resp.lost_focus() {
                                            finish_layer_rename = true;
                                        }
                                    }
                                });
                            });
                        continue;
                    }

                    let row_w = ui.available_width();
                    let row_h = 30.0;
                    let (row_rect, _) =
                        ui.allocate_exact_size(vec2(row_w, row_h), Sense::hover());
                    layer_row_rects.push((rev_i, row_rect));
                    let row_hovered = ui.rect_contains_pointer(row_rect);
                    let is_dragging = self.dragging_layer_idx == Some(rev_i);
                    let is_offline = t.visible && offline_layer_ids.contains(&layer_id);
                    let show_hover_tools = is_selected || row_hovered;
                    let bg_fill = if is_dragging {
                        theme::ACCENT_SOFT
                    } else if is_selected {
                        theme::BG_ROW_SELECTED
                    } else if row_hovered {
                        theme::BG_HOVER
                    } else {
                        Color32::TRANSPARENT
                    };
                    if bg_fill != Color32::TRANSPARENT {
                        ui.painter()
                            .rect_filled(row_rect, CornerRadius::same(6), bg_fill);
                    }

                    let inner = row_rect.shrink2(vec2(6.0, 3.0));
                    ui.scope_builder(egui::UiBuilder::new().max_rect(inner), |ui| {
                        ui.horizontal_centered(|ui| {
                            ui.spacing_mut().item_spacing.x = 2.0;
                            if count > 1 {
                                let (grip_r, grip_resp) =
                                    ui.allocate_exact_size(vec2(10.0, 16.0), Sense::click_and_drag());
                                if grip_resp.hovered() || is_dragging {
                                    ui.ctx().set_cursor_icon(if is_dragging {
                                        egui::CursorIcon::Grabbing
                                    } else {
                                        egui::CursorIcon::Grab
                                    });
                                }
                                if grip_resp.drag_started() {
                                    self.dragging_layer_idx = Some(rev_i);
                                }
                                let grip_col = if is_dragging || grip_resp.hovered() {
                                    theme::TEXT_PRIMARY
                                } else if row_hovered {
                                    theme::TEXT_MUTED
                                } else {
                                    theme::BORDER_STRONG
                                };
                                paint_icon(ui.painter(), grip_r, IconKind::Grip, grip_col);
                                grip_resp.on_hover_text("Arrastra para cambiar el orden de capa");
                            }
                            let btn_sz = vec2(18.0, 20.0);
                            let visible_btn_count = if show_hover_tools {
                                6.0
                            } else if t.locked {
                                2.0
                            } else {
                                1.0
                            };
                            let reserved = visible_btn_count * (btn_sz.x + 2.0) + 4.0;
                            let click_w = (ui.available_width() - reserved).max(38.0);

                            let (click_r, click_resp) =
                                ui.allocate_exact_size(vec2(click_w, 22.0), Sense::click());
                            if click_resp.double_clicked() {
                                self.selected_layer_id = Some(layer_id.clone());
                                self.renaming_layer_id = Some(layer_id.clone());
                                self.renaming_scene_id = None;
                                self.renaming_audio_id = None;
                                self.rename_buffer = layer_name.clone();
                                self.rename_original = layer_name.clone();
                                self.rename_needs_focus = true;
                            } else if click_resp.clicked() {
                                self.selected_layer_id = Some(layer_id.clone());
                            }
                            click_resp.on_hover_text(if is_offline {
                                "Sin señal (ventana cerrada, cámara desconectada o archivo no encontrado)\nDoble clic para renombrar"
                            } else {
                                "Doble clic para renombrar"
                            });
                            let icon_r = Rect::from_center_size(
                                pos2(click_r.left() + 8.0, click_r.center().y),
                                Vec2::splat(13.0),
                            );
                            let icon_col = if !t.visible {
                                theme::TEXT_MUTED
                            } else if is_offline {
                                theme::WARN_AMBER
                            } else if is_selected {
                                theme::ACCENT_TEXT
                            } else {
                                theme::TEXT_SECONDARY
                            };
                            paint_icon(ui.painter(), icon_r, src_icon, icon_col);

                            let text_col = if !t.visible {
                                theme::TEXT_MUTED
                            } else {
                                theme::TEXT_PRIMARY
                            };
                            let text_rt = if is_selected {
                                theme::semibold(&layer_name, 11.5, text_col)
                            } else {
                                RichText::new(&layer_name).size(11.5).color(text_col)
                            };
                            let saved_recent = self.is_rename_saved_recent(ui.ctx(), &layer_id);
                            let extra_pad = if saved_recent || is_offline { 34.0 } else { 20.0 };
                            let galley = egui::WidgetText::from(text_rt).into_galley(
                                ui,
                                Some(egui::TextWrapMode::Truncate),
                                (click_r.width() - extra_pad).max(16.0),
                                egui::TextStyle::Body,
                            );
                            let text_pos = pos2(
                                icon_r.right() + 5.0,
                                click_r.center().y - galley.size().y * 0.5,
                            );
                            let text_w = galley.size().x;
                            ui.painter().galley(text_pos, galley, text_col);
                            if saved_recent {
                                let chk_r = Rect::from_center_size(
                                    pos2(
                                        (text_pos.x + text_w + 8.0).min(click_r.right() - 7.0),
                                        click_r.center().y,
                                    ),
                                    Vec2::splat(11.0),
                                );
                                paint_icon(ui.painter(), chk_r, IconKind::Check, theme::OK_GREEN);
                            } else if is_offline {
                                let dot_pos = pos2(
                                    (text_pos.x + text_w + 8.0).min(click_r.right() - 6.0),
                                    click_r.center().y,
                                );
                                ui.painter().circle_filled(dot_pos, 3.0, theme::WARN_AMBER);
                            }

                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    ui.spacing_mut().item_spacing.x = 1.5;
                                    if show_hover_tools
                                        && icon_button(
                                            ui,
                                            IconKind::Close,
                                            btn_sz,
                                            theme::TEXT_MUTED,
                                            theme::LIVE_RED,
                                            Color32::TRANSPARENT,
                                            theme::LIVE_BG,
                                            Stroke::NONE,
                                            "Eliminar capa",
                                        )
                                        .clicked()
                                    {
                                        remove_idx = Some(rev_i);
                                    }
                                    if icon_button(
                                        ui,
                                        if t.visible {
                                            IconKind::Eye
                                        } else {
                                            IconKind::EyeOff
                                        },
                                        btn_sz,
                                        if t.visible {
                                            theme::TEXT_SECONDARY
                                        } else {
                                            theme::LIVE_RED
                                        },
                                        theme::TEXT_PRIMARY,
                                        Color32::TRANSPARENT,
                                        theme::BG_HOVER,
                                        Stroke::NONE,
                                        if t.visible {
                                            "Ocultar capa"
                                        } else {
                                            "Mostrar capa"
                                        },
                                    )
                                    .clicked()
                                    {
                                        t.visible = !t.visible;
                                        signals.config_dirty = true;
                                    }
                                    if (t.locked || show_hover_tools)
                                        && icon_button(
                                            ui,
                                            if t.locked {
                                                IconKind::Lock
                                            } else {
                                                IconKind::Unlock
                                            },
                                            btn_sz,
                                            if t.locked {
                                                theme::WARN_AMBER
                                            } else {
                                                theme::TEXT_MUTED
                                            },
                                            theme::WARN_AMBER,
                                            Color32::TRANSPARENT,
                                            theme::BG_HOVER,
                                            Stroke::NONE,
                                            if t.locked {
                                                "Desbloquear capa"
                                            } else {
                                                "Bloquear capa"
                                            },
                                        )
                                        .clicked()
                                    {
                                        t.locked = !t.locked;
                                        signals.config_dirty = true;
                                    }
                                    if show_hover_tools {
                                        if is_window_group {
                                            let is_editing_group =
                                                self.editing_window_group_layer_id.as_deref()
                                                    == Some(layer_id.as_str());
                                            let plus_resp = icon_button(
                                                ui,
                                                IconKind::Plus,
                                                btn_sz,
                                                if is_editing_group {
                                                    theme::ACCENT_TEXT
                                                } else {
                                                    theme::TEXT_MUTED
                                                },
                                                theme::TEXT_PRIMARY,
                                                Color32::TRANSPARENT,
                                                theme::BG_HOVER,
                                                Stroke::NONE,
                                                "Añadir o quitar apps del grupo",
                                            );
                                            if plus_resp.clicked() {
                                                self.selected_layer_id = Some(layer_id.clone());
                                                if is_editing_group {
                                                    self.editing_window_group_layer_id = None;
                                                } else {
                                                    self.editing_window_group_layer_id =
                                                        Some(layer_id.clone());
                                                    self.editing_window_group_anchor =
                                                        Some(plus_resp.rect);
                                                    self.editing_window_group_opened_this_frame =
                                                        true;
                                                    self.window_group_exe_input.clear();
                                                    signals.refresh_capture_sources = true;
                                                }
                                            }
                                        } else if icon_button(
                                            ui,
                                            IconKind::Sliders,
                                            btn_sz,
                                            if is_selected && self.inspector_open {
                                                theme::ACCENT_TEXT
                                            } else {
                                                theme::TEXT_MUTED
                                            },
                                            theme::TEXT_PRIMARY,
                                            Color32::TRANSPARENT,
                                            theme::BG_HOVER,
                                            Stroke::NONE,
                                            "Abrir Inspector",
                                        )
                                        .clicked()
                                        {
                                            self.selected_layer_id = Some(layer_id.clone());
                                            self.inspector_open = true;
                                            self.right_sidebar_tab =
                                                Some(RightSidebarTab::Inspector);
                                        }
                                        if icon_button(
                                            ui,
                                            IconKind::ChevronDown,
                                            btn_sz,
                                            theme::TEXT_MUTED,
                                            theme::TEXT_PRIMARY,
                                            Color32::TRANSPARENT,
                                            theme::BG_HOVER,
                                            Stroke::NONE,
                                            "Bajar capa",
                                        )
                                        .clicked()
                                            && rev_i > 0
                                        {
                                            move_action = Some((rev_i, -1));
                                        }
                                        if icon_button(
                                            ui,
                                            IconKind::ChevronUp,
                                            btn_sz,
                                            theme::TEXT_MUTED,
                                            theme::TEXT_PRIMARY,
                                            Color32::TRANSPARENT,
                                            theme::BG_HOVER,
                                            Stroke::NONE,
                                            "Subir capa",
                                        )
                                        .clicked()
                                            && rev_i + 1 < count
                                        {
                                            move_action = Some((rev_i, 1));
                                        }
                                    }
                                },
                            );
                        });
                    });
                }
            });

        if let Some(src_layer_idx) = self.dragging_layer_idx {
            let layer_count = config
                .active_scene()
                .map(|s| s.layers.len())
                .unwrap_or(0);
            if src_layer_idx < layer_count && !layer_row_rects.is_empty() {
                if let Some(pointer) = ui.input(|i| i.pointer.interact_pos()) {
                    // `layer_row_rects` is ordered visually top-to-bottom (highest Z to lowest Z).
                    let mut target_visual_slot = layer_row_rects.len();
                    for (slot_i, (_, r)) in layer_row_rects.iter().enumerate() {
                        if pointer.y < r.center().y {
                            target_visual_slot = slot_i;
                            break;
                        }
                    }
                    let line_y = if target_visual_slot < layer_row_rects.len() {
                        layer_row_rects[target_visual_slot].1.top() - 2.0
                    } else {
                        layer_row_rects[layer_row_rects.len() - 1].1.bottom() + 2.0
                    };
                    let x0 = layer_row_rects[0].1.left() + 4.0;
                    let x1 = layer_row_rects[0].1.right() - 4.0;
                    ui.painter().line_segment(
                        [pos2(x0, line_y), pos2(x1, line_y)],
                        Stroke::new(2.0, theme::ACCENT),
                    );
                    if ui.input(|i| i.pointer.any_released()) {
                        let src_visual_slot = layer_count - 1 - src_layer_idx;
                        let dst_visual_slot = if target_visual_slot > src_visual_slot {
                            target_visual_slot - 1
                        } else {
                            target_visual_slot
                        };
                        let dst_layer_idx = layer_count.saturating_sub(1 + dst_visual_slot);
                        if dst_layer_idx != src_layer_idx && dst_layer_idx < layer_count {
                            history.push_snapshot(config.clone());
                            if let Some(scene) = config.active_scene_mut() {
                                let moved = scene.layers.remove(src_layer_idx);
                                scene.layers.insert(dst_layer_idx, moved);
                                signals.config_dirty = true;
                            }
                        }
                        self.dragging_layer_idx = None;
                    }
                } else if ui.input(|i| i.pointer.any_released()) {
                    self.dragging_layer_idx = None;
                }
            } else {
                self.dragging_layer_idx = None;
            }
        }

        if let Some((layer_id, new_name)) = live_layer_rename
            && let Some(s) = config.active_scene_mut()
            && let Some(l) = s.layer_mut(&layer_id)
        {
            l.name = new_name;
            signals.config_dirty = true;
            self.rename_saved_badge = Some((layer_id, std::time::Instant::now()));
        }
        if cancel_layer_rename {
            if let Some(layer_id) = self.renaming_layer_id.take()
                && let Some(s) = config.active_scene_mut()
                && let Some(l) = s.layer_mut(&layer_id)
                && !self.rename_original.is_empty()
            {
                l.name = self.rename_original.clone();
                signals.config_dirty = true;
            }
            self.rename_saved_badge = None;
        } else if finish_layer_rename {
            self.renaming_layer_id = None;
        }

        if let Some((idx, delta)) = move_action {
            history.push_snapshot(config.clone());
            if let Some(scene) = config.active_scene_mut() {
                let new_idx = (idx as isize + delta) as usize;
                scene.layers.swap(idx, new_idx);
                signals.config_dirty = true;
            }
        }
        if let Some(idx) = remove_idx {
            history.push_snapshot(config.clone());
            let mut removed_name: Option<String> = None;
            if let Some(scene) = config.active_scene_mut() {
                let removed = scene.layers.remove(idx);
                if self.selected_layer_id.as_deref() == Some(removed.id.as_str()) {
                    self.selected_layer_id = None;
                }
                removed_name = Some(removed.name);
                signals.config_dirty = true;
            }
            if let Some(name) = removed_name {
                self.push_toast(format!("Fuente «{name}» eliminada"), ToastTone::Info, true);
            }
        }
    }
}
