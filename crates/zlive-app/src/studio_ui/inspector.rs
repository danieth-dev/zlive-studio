use super::widgets::*;
use super::*;

struct InspectorTracker {
    discrete_changed: bool,
    any_changed: bool,
    any_widget_dragged: bool,
    dragging_active: bool,
    started_drag: bool,
}

impl InspectorTracker {
    fn discrete(&mut self) {
        self.discrete_changed = true;
        self.any_changed = true;
    }

    fn continuous(&mut self, resp: &egui::Response) {
        if (resp.drag_started() || (resp.changed() && resp.dragged())) && !self.dragging_active {
            self.dragging_active = true;
            self.started_drag = true;
        }
        if resp.dragged() {
            self.any_widget_dragged = true;
        }
        if resp.changed() {
            self.any_changed = true;
            if !resp.dragged() && !resp.drag_stopped() {
                self.discrete_changed = true;
            }
        }
    }
}

impl StudioUiState {
    pub(super) fn draw_inspector_pane(
        &mut self,
        ui: &mut egui::Ui,
        config: &mut StudioConfig,
        history: &mut UndoStack<StudioConfig>,
        layer_sizes: &HashMap<String, [f32; 2]>,
        windows: &[WindowInfo],
        signals: &mut UiSignals,
    ) {
        if self.selected_layer_id.is_none() {
            self.draw_inspector_header(ui, config, signals, "Inspector", None);
            ui.add_space(4.0);
            ui.separator();
            ui.centered_and_justified(|ui| {
                ui.vertical_centered(|ui| {
                    let (ir, _) = ui.allocate_exact_size(Vec2::splat(30.0), Sense::hover());
                    paint_icon(ui.painter(), ir, IconKind::Sliders, theme::TEXT_MUTED);
                    ui.add_space(6.0);
                    ui.label(theme::semibold("Sin capa seleccionada", 12.0, theme::TEXT_SECONDARY));
                    ui.add_space(4.0);
                    ui.label(
                        RichText::new(
                            "Haz doble clic en una capa del lienzo o\npulsa en «Fuentes» para ajustar transformación,\nmarco, color o recorte.",
                        )
                        .size(11.0)
                        .color(theme::TEXT_MUTED),
                    );
                });
            });
            return;
        }
        ui.spacing_mut().slider_width = (ui.available_width() - 108.0).max(66.0);
        self.draw_layer_inspector(ui, config, history, layer_sizes, windows, signals);
    }

    fn draw_inspector_header(
        &mut self,
        ui: &mut egui::Ui,
        config: &mut StudioConfig,
        signals: &mut UiSignals,
        title: &str,
        type_label: Option<&str>,
    ) {
        let canvas = self.active_canvas;
        ui.horizontal(|ui| {
            ui.label(theme::semibold(
                truncate(title, 20),
                13.0,
                theme::TEXT_PRIMARY,
            ));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                if icon_button(
                    ui,
                    IconKind::ChevronRight,
                    vec2(24.0, 24.0),
                    theme::TEXT_MUTED,
                    theme::TEXT_PRIMARY,
                    Color32::TRANSPARENT,
                    theme::BG_HOVER,
                    Stroke::NONE,
                    "Contraer Inspector (Esc)",
                )
                .clicked()
                {
                    self.set_inspector_open(false, config, signals);
                }
                if let Some(type_label) = type_label {
                    let (scope_icon, scope_tip) = match canvas {
                        CanvasKind::Horizontal => (
                            IconKind::CanvasHorizontal,
                            "Lienzo activo: Horizontal (16:9)",
                        ),
                        CanvasKind::Vertical => (
                            IconKind::CanvasVertical,
                            "Lienzo activo: Vertical (9:16)",
                        ),
                    };
                    let (badge_r, badge_resp) =
                        ui.allocate_exact_size(vec2(20.0, 18.0), Sense::hover());
                    ui.painter().rect(
                        badge_r,
                        CornerRadius::same(4),
                        theme::ACCENT_SOFT,
                        Stroke::new(1.0, theme::ACCENT),
                        egui::StrokeKind::Inside,
                    );
                    paint_icon(
                        ui.painter(),
                        Rect::from_center_size(badge_r.center(), Vec2::splat(12.0)),
                        scope_icon,
                        theme::ACCENT_TEXT,
                    );
                    badge_resp.on_hover_text(scope_tip);
                    egui::Frame::new()
                        .fill(theme::BG_ELEVATED)
                        .corner_radius(CornerRadius::same(4))
                        .inner_margin(Margin::symmetric(5, 1))
                        .show(ui, |ui| {
                            ui.label(
                                RichText::new(type_label)
                                    .size(9.5)
                                    .color(theme::TEXT_SECONDARY),
                            );
                        });
                }
            });
        });
    }

    pub(super) fn draw_layer_inspector(
        &mut self,
        ui: &mut egui::Ui,
        config: &mut StudioConfig,
        history: &mut UndoStack<StudioConfig>,
        layer_sizes: &HashMap<String, [f32; 2]>,
        windows: &[WindowInfo],
        signals: &mut UiSignals,
    ) {
        let Some(sel_id) = self.selected_layer_id.clone() else {
            return;
        };
        let canvas = self.active_canvas;
        let dual_mode = config.viewport_mode == ViewportMode::Dual;

        let Some((layer_name, type_label)) = config
            .active_scene()
            .and_then(|s| s.layer(&sel_id))
            .map(|l| (l.name.clone(), l.kind.short_type_label()))
        else {
            self.selected_layer_id = None;
            return;
        };

        self.draw_inspector_header(ui, config, signals, &layer_name, Some(type_label));
        ui.add_space(6.0);

        egui::ScrollArea::vertical()
            .id_salt("inspector_tab_scroll")
            .show(ui, |ui| {
                // Clone only the single selected Layer on idle frames instead of the entire
                // StudioConfig + dock_layout JSON tree at 60 Hz; materialize a full StudioConfig
                // snapshot lazily only on frames where an edit or drag transaction actually begins.
                let layer_before = config
                    .active_scene()
                    .and_then(|s| s.layer(&sel_id))
                    .cloned();
                let mut tracker = InspectorTracker {
                    discrete_changed: false,
                    any_changed: false,
                    any_widget_dragged: false,
                    dragging_active: self.inspector_dragging,
                    started_drag: false,
                };

                let presets_snapshot = config.effect_presets.clone();
                let folders_snapshot = config.effect_preset_folders.clone();
                let mut pending_save_preset: Option<(
                    String,
                    Option<String>,
                    Vec<zlive_core::LayerEffect>,
                )> = None;
                let mut pending_delete_preset_id: Option<String> = None;
                let mut pending_move_preset: Option<(String, Option<String>)> = None;
                let mut pending_add_folder: Option<String> = None;
                let mut pending_delete_folder: Option<String> = None;
                let mut pending_add_fx_kind: Option<zlive_core::LayerEffectKind> = None;
                let mut current_layer_effects: Option<Vec<zlive_core::LayerEffect>> = None;

                if let Some(layer) = config.active_scene_mut().and_then(|s| s.layer_mut(&sel_id)) {
                    // Contextual source properties (Text / Webcam)
                    match &mut layer.kind {
                                SourceKind::Text {
                                    content,
                                    font_size,
                                    color,
                                    bg_color,
                                    bold,
                                } => {
                                    ui.add_space(4.0);
                                    ui.label(theme::semibold(
                                        "Texto",
                                        11.5,
                                        theme::TEXT_PRIMARY,
                                    ));
                                    ui.add_space(4.0);
                                            ui.add_space(3.0);
                                            let r = ui.add(
                                                egui::TextEdit::multiline(content)
                                                    .desired_rows(2)
                                                    .desired_width(f32::INFINITY),
                                            );
                                            if r.changed() {
                                                tracker.discrete();
                                            }
                                            ui.add_space(4.0);
                                            ui.horizontal(|ui| {
                                                let r = ui.add(
                                                    egui::DragValue::new(font_size)
                                                        .range(16..=160)
                                                        .suffix(" px"),
                                                );
                                                tracker.continuous(&r);
                                                if ui.checkbox(bold, "Negrita").changed() {
                                                    tracker.discrete();
                                                }
                                            });
                                            ui.add_space(3.0);
                                            ui.horizontal(|ui| {
                                                ui.label("Texto:");
                                                let mut fg = Color32::from_rgba_unmultiplied(
                                                    color[0], color[1], color[2], color[3],
                                                );
                                                if ui.color_edit_button_srgba(&mut fg).changed() {
                                                    *color = [fg.r(), fg.g(), fg.b(), fg.a()];
                                                    tracker.discrete();
                                                }
                                                ui.add_space(8.0);
                                                ui.label("Fondo:");
                                                let mut bg = Color32::from_rgba_unmultiplied(
                                                    bg_color[0],
                                                    bg_color[1],
                                                    bg_color[2],
                                                    bg_color[3],
                                                );
                                                if ui.color_edit_button_srgba(&mut bg).changed() {
                                                    *bg_color = [bg.r(), bg.g(), bg.b(), bg.a()];
                                                    tracker.discrete();
                                                }
                                            });
                                    ui.add_space(6.0);
                                    ui.separator();
                                }
                                SourceKind::Window { use_alpha, .. } => {
                                    ui.add_space(4.0);
                                    ui.label(theme::semibold(
                                        "Ventana",
                                        11.5,
                                        theme::TEXT_PRIMARY,
                                    ));
                                    ui.add_space(4.0);
                                    if ui
                                        .checkbox(use_alpha, "Transparencia de ventana (Alpha)")
                                        .changed()
                                    {
                                        tracker.discrete();
                                    }
                                    ui.add_space(6.0);
                                    ui.separator();
                                }
                                SourceKind::WindowGroup {
                                    exe_names,
                                    use_alpha,
                                } => {
                                    ui.add_space(4.0);
                                    let active_exe = exe_names.iter().find(|saved| {
                                        windows
                                            .iter()
                                            .any(|w| w.exe_name.eq_ignore_ascii_case(saved))
                                    });
                                    ui.horizontal(|ui| {
                                        ui.label(theme::semibold(
                                            "Grupo de apps",
                                            11.5,
                                            theme::TEXT_PRIMARY,
                                        ));
                                        ui.with_layout(
                                            egui::Layout::right_to_left(egui::Align::Center),
                                            |ui| {
                                                if icon_button(
                                                    ui,
                                                    IconKind::Refresh,
                                                    vec2(20.0, 20.0),
                                                    theme::TEXT_SECONDARY,
                                                    theme::TEXT_PRIMARY,
                                                    Color32::TRANSPARENT,
                                                    theme::BG_HOVER,
                                                    Stroke::NONE,
                                                    "Actualizar ventanas abiertas",
                                                )
                                                .clicked()
                                                {
                                                    signals.refresh_capture_sources = true;
                                                }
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

                                    if exe_names.is_empty() {
                                        ui.label(
                                            RichText::new(
                                                "Añade apps o juegos abajo. El primero que esté abierto se capturará automáticamente.",
                                            )
                                            .size(10.5)
                                            .color(theme::TEXT_MUTED),
                                        );
                                    } else {
                                        let mut remove_idx: Option<usize> = None;
                                        for (idx, exe) in exe_names.iter().enumerate() {
                                            let live_win = windows
                                                .iter()
                                                .find(|w| w.exe_name.eq_ignore_ascii_case(exe));
                                            ui.horizontal(|ui| {
                                                let dot_col = if live_win.is_some() {
                                                    theme::OK_GREEN
                                                } else {
                                                    theme::TEXT_MUTED
                                                };
                                                let (dr, _) = ui.allocate_exact_size(
                                                    vec2(8.0, 8.0),
                                                    Sense::hover(),
                                                );
                                                ui.painter().circle_filled(dr.center(), 3.5, dot_col);
                                                let label_resp = ui.label(
                                                    RichText::new(exe)
                                                        .size(11.0)
                                                        .color(theme::TEXT_PRIMARY),
                                                );
                                                if let Some(w) = live_win {
                                                    label_resp.on_hover_text(&w.title);
                                                }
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
                                                            "Quitar del grupo",
                                                        )
                                                        .clicked()
                                                        {
                                                            remove_idx = Some(idx);
                                                        }
                                                    },
                                                );
                                            });
                                        }
                                        if let Some(idx) = remove_idx {
                                            exe_names.remove(idx);
                                            tracker.discrete();
                                        }
                                    }

                                    ui.add_space(6.0);
                                    ui.horizontal(|ui| {
                                        let edit_w = (ui.available_width() - 62.0).max(80.0);
                                        let resp = ui.add(
                                            egui::TextEdit::singleline(&mut self.window_group_exe_input)
                                                .desired_width(edit_w)
                                                .hint_text("Buscar app o añadir .exe..."),
                                        );
                                        let enter = resp.lost_focus()
                                            && ui.input(|i| i.key_pressed(egui::Key::Enter));
                                        let add_clicked = ui
                                            .add_enabled(
                                                !self.window_group_exe_input.trim().is_empty(),
                                                egui::Button::new("Añadir").min_size(vec2(54.0, 22.0)),
                                            )
                                            .clicked();
                                        if (enter || add_clicked)
                                            && !self.window_group_exe_input.trim().is_empty()
                                        {
                                            let candidate =
                                                super::source_popover::normalize_exe_name(
                                                    &self.window_group_exe_input,
                                                );
                                            if !exe_names
                                                .iter()
                                                .any(|e| e.eq_ignore_ascii_case(&candidate))
                                            {
                                                exe_names.push(candidate);
                                                tracker.discrete();
                                            }
                                            self.window_group_exe_input.clear();
                                        }
                                    });

                                    let query_raw = self.window_group_exe_input.trim().to_string();
                                    let needle = query_raw.to_ascii_lowercase();
                                    let mut available: Vec<&WindowInfo> = Vec::new();
                                    for w in windows {
                                        if w.exe_name.is_empty()
                                            || exe_names
                                                .iter()
                                                .any(|e| e.eq_ignore_ascii_case(&w.exe_name))
                                            || available
                                                .iter()
                                                .any(|a| a.exe_name.eq_ignore_ascii_case(&w.exe_name))
                                            || !super::source_popover::window_matches_query(w, &needle)
                                        {
                                            continue;
                                        }
                                        available.push(w);
                                    }
                                    if available.is_empty() {
                                        if !needle.is_empty() {
                                            ui.add_space(4.0);
                                            ui.label(
                                                RichText::new(format!(
                                                    "No se encuentra «{query_raw}» activa."
                                                ))
                                                .size(10.5)
                                                .color(theme::TEXT_MUTED),
                                            );
                                        }
                                    } else {
                                        ui.add_space(6.0);
                                        ui.label(
                                            RichText::new("Ventanas abiertas")
                                                .size(10.5)
                                                .color(theme::TEXT_MUTED),
                                        );
                                        ui.add_space(2.0);
                                        egui::ScrollArea::vertical()
                                            .id_salt("inspector_window_group_open")
                                            .max_height(132.0)
                                            .show(ui, |ui| {
                                                ui.spacing_mut().item_spacing.y = 2.0;
                                                for w in available {
                                                    let clean =
                                                        super::source_popover::clean_window_title(
                                                            &w.title,
                                                        );
                                                    let label = truncate(
                                                        &format!("+ {clean} ({})", w.exe_name),
                                                        36,
                                                    );
                                                    if icon_label_button(
                                                        ui,
                                                        IconKind::Window,
                                                        &label,
                                                        theme::TEXT_SECONDARY,
                                                        theme::TEXT_PRIMARY,
                                                        Color32::TRANSPARENT,
                                                        theme::BG_HOVER,
                                                        Stroke::NONE,
                                                        vec2(ui.available_width(), 24.0),
                                                    )
                                                    .clicked()
                                                    {
                                                        exe_names.push(w.exe_name.clone());
                                                        tracker.discrete();
                                                    }
                                                }
                                            });
                                    }

                                    ui.add_space(4.0);
                                    if ui
                                        .checkbox(use_alpha, "Transparencia de ventana (Alpha)")
                                        .changed()
                                    {
                                        tracker.discrete();
                                    }
                                    ui.add_space(6.0);
                                    ui.separator();
                                }
                                SourceKind::Spout2 {
                                    sender_name,
                                    use_alpha,
                                } => {
                                    ui.add_space(4.0);
                                    ui.label(theme::semibold(
                                        "Spout2",
                                        11.5,
                                        theme::TEXT_PRIMARY,
                                    ));
                                    ui.add_space(4.0);
                                    ui.label(
                                        RichText::new("Nombre del emisor")
                                            .size(10.5)
                                            .color(theme::TEXT_MUTED),
                                    );
                                    let resp = ui.add(
                                        egui::TextEdit::singleline(sender_name)
                                            .desired_width(ui.available_width())
                                            .hint_text("ej. veadotube mini"),
                                    );
                                    if resp.changed() {
                                        tracker.continuous(&resp);
                                    }
                                    ui.add_space(4.0);
                                    if ui
                                        .checkbox(use_alpha, "Canal alfa (transparencia)")
                                        .changed()
                                    {
                                        tracker.discrete();
                                    }
                                    ui.add_space(6.0);
                                    ui.separator();
                                }
                                SourceKind::Webcam { mirror_x, .. } => {
                                    ui.add_space(4.0);
                                    ui.label(theme::semibold(
                                        "Cámara",
                                        11.5,
                                        theme::TEXT_PRIMARY,
                                    ));
                                    ui.add_space(4.0);
                                    if ui.checkbox(mirror_x, "Espejo horizontal").changed() {
                                        tracker.discrete();
                                    }
                                    ui.add_space(6.0);
                                    ui.separator();
                                }
                                _ => {}
                            }
                            let (sw, sh) =
                                crate::canvas_view::source_size_for_layer(layer, canvas, layer_sizes);
                            let (other_sw, other_sh) = if dual_mode {
                                let other = match canvas {
                                    CanvasKind::Horizontal => CanvasKind::Vertical,
                                    CanvasKind::Vertical => CanvasKind::Horizontal,
                                };
                                crate::canvas_view::source_size_for_layer(layer, other, layer_sizes)
                            } else {
                                (sw, sh)
                            };

                            // 1. Transformación (X, Y, W, H + Ajustar/Rellenar/Centrar + Copiar)
                            ui.add_space(4.0);
                            ui.label(theme::semibold(
                                "Transformación",
                                11.5,
                                theme::TEXT_PRIMARY,
                            ));
                            ui.add_space(4.0);
                            {
                                let t = layer.transform_mut(canvas);
                                        let col_w = ((ui.available_width() - 8.0) * 0.5).max(76.0);
                                        egui::Grid::new("inspector_transform_grid")
                                            .num_columns(2)
                                            .spacing(vec2(8.0, 4.0))
                                            .show(ui, |ui| {
                                                ui.horizontal(|ui| {
                                                    ui.set_width(col_w);
                                                    ui.label(theme::mono("X", 10.5, theme::TEXT_MUTED));
                                                    let r = ui.add_sized(
                                                        vec2((col_w - 18.0).max(50.0), 22.0),
                                                        egui::DragValue::new(&mut t.x)
                                                            .speed(1.0)
                                                            .suffix(" px"),
                                                    );
                                                    tracker.continuous(&r);
                                                });
                                                ui.horizontal(|ui| {
                                                    ui.set_width(col_w);
                                                    ui.label(theme::mono("Y", 10.5, theme::TEXT_MUTED));
                                                    let r = ui.add_sized(
                                                        vec2((col_w - 18.0).max(50.0), 22.0),
                                                        egui::DragValue::new(&mut t.y)
                                                            .speed(1.0)
                                                            .suffix(" px"),
                                                    );
                                                    tracker.continuous(&r);
                                                });
                                                ui.end_row();
                                                ui.horizontal(|ui| {
                                                    ui.set_width(col_w);
                                                    ui.label(theme::mono("W", 10.5, theme::TEXT_MUTED));
                                                    let r = ui.add_sized(
                                                        vec2((col_w - 18.0).max(50.0), 22.0),
                                                        egui::DragValue::new(&mut t.width)
                                                            .range(32.0..=7680.0)
                                                            .speed(1.0)
                                                            .suffix(" px"),
                                                    );
                                                    tracker.continuous(&r);
                                                });
                                                ui.horizontal(|ui| {
                                                    ui.set_width(col_w);
                                                    ui.label(theme::mono("H", 10.5, theme::TEXT_MUTED));
                                                    let r = ui.add_sized(
                                                        vec2((col_w - 18.0).max(50.0), 22.0),
                                                        egui::DragValue::new(&mut t.height)
                                                            .range(32.0..=4320.0)
                                                            .speed(1.0)
                                                            .suffix(" px"),
                                                    );
                                                    tracker.continuous(&r);
                                                });
                                                ui.end_row();
                                            });
                                    }
                                    ui.add_space(5.0);
                                    let btn_w = ((ui.available_width() - 8.0) / 3.0).max(52.0);
                                    ui.horizontal(|ui| {
                                        ui.spacing_mut().item_spacing.x = 4.0;
                                        if ui
                                            .add_sized(
                                                vec2(btn_w, 24.0),
                                                egui::Button::new(
                                                    RichText::new("Ajustar").size(11.0),
                                                )
                                                .fill(theme::BG_CARD),
                                            )
                                            .clicked()
                                        {
                                            layer
                                                .transform_mut(canvas)
                                                .fit_to_canvas(canvas, sw, sh);
                                            tracker.discrete();
                                        }
                                        if ui
                                            .add_sized(
                                                vec2(btn_w, 24.0),
                                                egui::Button::new(
                                                    RichText::new("Rellenar").size(11.0),
                                                )
                                                .fill(theme::BG_CARD),
                                            )
                                            .clicked()
                                        {
                                            layer
                                                .transform_mut(canvas)
                                                .fill_canvas(canvas, sw, sh);
                                            tracker.discrete();
                                        }
                                        if ui
                                            .add_sized(
                                                vec2(btn_w, 24.0),
                                                egui::Button::new(
                                                    RichText::new("Centrar").size(11.0),
                                                )
                                                .fill(theme::BG_CARD),
                                            )
                                            .clicked()
                                        {
                                            layer.transform_mut(canvas).center_on(canvas);
                                            tracker.discrete();
                                        }
                                    });
                                    if dual_mode {
                                        ui.add_space(4.0);
                                        let copy_label = match canvas {
                                            CanvasKind::Horizontal => "Copiar estilo y ajustar a 9:16",
                                            CanvasKind::Vertical => "Copiar estilo y ajustar a 16:9",
                                        };
                                        if ui
                                            .add_sized(
                                                vec2(ui.available_width(), 24.0),
                                                egui::Button::new(
                                                    RichText::new(copy_label).size(11.0),
                                                )
                                                .fill(theme::BG_CARD),
                                            )
                                            .clicked()
                                        {
                                            let style_copy = layer.transform(canvas).style;
                                            let effects_copy =
                                                layer.transform(canvas).effects.clone();
                                            let other = match canvas {
                                                CanvasKind::Horizontal => CanvasKind::Vertical,
                                                CanvasKind::Vertical => CanvasKind::Horizontal,
                                            };
                                            let ot = layer.transform_mut(other);
                                            ot.style = style_copy;
                                            ot.effects = effects_copy;
                                            ot.fit_to_canvas(other, other_sw, other_sh);
                                            tracker.discrete();
                                        }
                                    }

                            ui.add_space(6.0);
                            ui.separator();
                            ui.add_space(4.0);

                            // 2. Marco y opacidad
                            {
                                let t = layer.transform_mut(canvas);
                                ui.label(theme::semibold(
                                    "Marco y opacidad",
                                    11.5,
                                    theme::TEXT_PRIMARY,
                                ));
                                ui.add_space(4.0);
                                let sw = (ui.available_width() - 126.0).max(66.0);
                                        let r = with_crimson_slider(ui, sw, |ui| {
                                            ui.add(
                                                egui::Slider::new(
                                                    &mut t.style.corner_radius,
                                                    0.0..=120.0,
                                                )
                                                .text("Esquinas"),
                                            )
                                        });
                                        tracker.continuous(&r);
                                        let r = with_crimson_slider(ui, sw, |ui| {
                                            ui.add(
                                                egui::Slider::new(
                                                    &mut t.style.border_width,
                                                    0.0..=20.0,
                                                )
                                                .text("Borde px"),
                                            )
                                        });
                                        tracker.continuous(&r);
                                        ui.horizontal(|ui| {
                                            let [r, g, b, a] = t.style.border_color;
                                            let mut col = Color32::from_rgba_unmultiplied(
                                                (r.clamp(0.0, 1.0) * 255.0).round() as u8,
                                                (g.clamp(0.0, 1.0) * 255.0).round() as u8,
                                                (b.clamp(0.0, 1.0) * 255.0).round() as u8,
                                                (a.clamp(0.0, 1.0) * 255.0).round() as u8,
                                            );
                                            if ui.color_edit_button_srgba(&mut col).changed() {
                                                t.style.border_color = [
                                                    f32::from(col.r()) / 255.0,
                                                    f32::from(col.g()) / 255.0,
                                                    f32::from(col.b()) / 255.0,
                                                    f32::from(col.a()) / 255.0,
                                                ];
                                                tracker.discrete();
                                            }
                                            ui.label(
                                                RichText::new("Color del borde")
                                                    .size(11.5)
                                                    .color(theme::TEXT_PRIMARY),
                                            );
                                        });
                                        let r = with_crimson_slider(ui, sw, |ui| {
                                            ui.add(
                                                egui::Slider::new(
                                                    &mut t.style.shadow_strength,
                                                    0.0..=1.0,
                                                )
                                                .text("Sombra"),
                                            )
                                        });
                                        tracker.continuous(&r);
                                        let r = with_crimson_slider(ui, sw, |ui| {
                                            ui.add(
                                                egui::Slider::new(&mut t.style.opacity, 0.0..=1.0)
                                                    .text("Opacidad"),
                                            )
                                        });
                                        tracker.continuous(&r);
                                        ui.add_space(4.0);
                                        if ui
                                            .add_sized(
                                                vec2(ui.available_width(), 24.0),
                                                egui::Button::new(
                                                    RichText::new("Restablecer estilo").size(11.0),
                                                )
                                                .fill(theme::BG_CARD),
                                            )
                                            .clicked()
                                        {
                                            t.style = zlive_core::LayerStyle::default();
                                            tracker.discrete();
                                        }
                            }

                            ui.add_space(6.0);
                            ui.separator();
                            ui.add_space(4.0);

                            // 3. Recorte por borde
                            {
                                let t = layer.transform_mut(canvas);
                                ui.label(theme::semibold(
                                    "Recorte por borde",
                                    11.5,
                                    theme::TEXT_PRIMARY,
                                ));
                                ui.add_space(4.0);
                                let sw = (ui.available_width() - 126.0).max(66.0);
                                        for (val, label) in [
                                            (&mut t.crop.left, "Izquierda"),
                                            (&mut t.crop.right, "Derecha"),
                                            (&mut t.crop.top, "Arriba"),
                                            (&mut t.crop.bottom, "Abajo"),
                                        ] {
                                            let r = with_crimson_slider(ui, sw, |ui| {
                                                ui.add(
                                                    egui::Slider::new(val, 0.0..=0.8)
                                                        .custom_formatter(|v, _| {
                                                            format!("{:.0}%", v * 100.0)
                                                        })
                                                        .text(label),
                                                )
                                            });
                                            tracker.continuous(&r);
                                        }
                                        t.crop = t.crop.clamped();
                                        ui.add_space(4.0);
                                        if ui
                                            .add_sized(
                                                vec2(ui.available_width(), 24.0),
                                                egui::Button::new(
                                                    RichText::new("Restablecer recorte").size(11.0),
                                                )
                                                .fill(theme::BG_CARD),
                                            )
                                            .clicked()
                                        {
                                            t.crop = CropRect::default();
                                            tracker.discrete();
                                        }
                            }

                            ui.add_space(6.0);
                            ui.separator();
                            ui.add_space(4.0);

                            // 4. Presets & Efectos
                            {
                                let t = layer.transform_mut(canvas);
                                ui.horizontal(|ui| {
                                    ui.spacing_mut().item_spacing.x = 12.0;
                                    for (tab, label) in [
                                        (InspectorBottomTab::Presets, "Presets"),
                                        (InspectorBottomTab::Effects, "Efectos"),
                                    ] {
                                        let active = self.inspector_bottom_tab == tab;
                                        let resp = ui.add(
                                            egui::Button::new(theme::semibold(
                                                label,
                                                12.0,
                                                if active {
                                                    theme::TEXT_PRIMARY
                                                } else {
                                                    theme::TEXT_MUTED
                                                },
                                            ))
                                            .fill(Color32::TRANSPARENT)
                                            .stroke(Stroke::NONE),
                                        );
                                        if active {
                                            let r = resp.rect;
                                            ui.painter().line_segment(
                                                [
                                                    pos2(r.left() + 4.0, r.bottom()),
                                                    pos2(r.right() - 4.0, r.bottom()),
                                                ],
                                                Stroke::new(2.0, theme::ACCENT),
                                            );
                                        }
                                        if resp.clicked() {
                                            self.inspector_bottom_tab = tab;
                                        }
                                    }

                                    ui.with_layout(
                                        egui::Layout::right_to_left(egui::Align::Center),
                                        |ui| {
                                            if self.inspector_bottom_tab
                                                == InspectorBottomTab::Effects
                                            {
                                                let plus_resp = icon_button(
                                                    ui,
                                                    IconKind::Plus,
                                                    vec2(22.0, 22.0),
                                                    theme::TEXT_SECONDARY,
                                                    theme::TEXT_PRIMARY,
                                                    Color32::TRANSPARENT,
                                                    theme::BG_HOVER,
                                                    Stroke::NONE,
                                                    "Añadir efecto",
                                                );
                                                if plus_resp.clicked() {
                                                    self.show_add_layer_fx_popover =
                                                        !self.show_add_layer_fx_popover;
                                                    self.add_layer_fx_search.clear();
                                                    self.add_layer_fx_anchor = Some(plus_resp.rect);
                                                    self.add_layer_fx_opened_this_frame = true;
                                                }
                                                if !t.effects.is_empty() {
                                                    let save_resp = ui
                                                        .add(
                                                            egui::Button::new(
                                                                RichText::new("Guardar preset")
                                                                    .size(11.0)
                                                                    .color(theme::ACCENT_TEXT),
                                                            )
                                                            .fill(theme::ACCENT_SOFT)
                                                            .stroke(Stroke::new(
                                                                1.0,
                                                                theme::ACCENT,
                                                            ))
                                                            .corner_radius(CornerRadius::same(6)),
                                                        )
                                                        .on_hover_text(
                                                            "Guardar estos efectos como un preset reutilizable",
                                                        );
                                                    if save_resp.clicked() {
                                                        self.show_save_preset_popover =
                                                            !self.show_save_preset_popover;
                                                        if self.show_save_preset_popover {
                                                            self.new_preset_name = if t.effects.len()
                                                                == 1
                                                            {
                                                                t.effects[0]
                                                                    .kind
                                                                    .label()
                                                                    .to_string()
                                                            } else {
                                                                "Mi preset".to_string()
                                                            };
                                                            self.save_preset_new_folder.clear();
                                                            self.save_preset_anchor =
                                                                Some(save_resp.rect);
                                                            self.save_preset_opened_this_frame =
                                                                true;
                                                        }
                                                    }
                                                }
                                            } else {
                                                if ui
                                                    .add(
                                                        egui::Button::new(
                                                            RichText::new("+ Carpeta")
                                                                .size(11.0)
                                                                .color(theme::TEXT_SECONDARY),
                                                        )
                                                        .fill(theme::BG_ELEVATED)
                                                        .stroke(Stroke::new(
                                                            1.0,
                                                            theme::BORDER_SUBTLE,
                                                        ))
                                                        .corner_radius(CornerRadius::same(6)),
                                                    )
                                                    .on_hover_text("Crear carpeta de presets")
                                                    .clicked()
                                                {
                                                    self.show_new_preset_folder_bar =
                                                        !self.show_new_preset_folder_bar;
                                                    self.new_preset_folder_input.clear();
                                                }
                                            }
                                        },
                                    );
                                });
                                ui.add_space(6.0);
                                current_layer_effects = Some(t.effects.clone());

                                match self.inspector_bottom_tab {
                                    InspectorBottomTab::Presets => {
                                        if self.show_new_preset_folder_bar {
                                            ui.horizontal(|ui| {
                                                let w = (ui.available_width() - 68.0).max(80.0);
                                                let resp = ui.add_sized(
                                                    [w, 24.0],
                                                    egui::TextEdit::singleline(
                                                        &mut self.new_preset_folder_input,
                                                    )
                                                    .hint_text("Nombre de carpeta"),
                                                );
                                                let enter = resp.lost_focus()
                                                    && ui.input(|i| i.key_pressed(egui::Key::Enter));
                                                let can_add =
                                                    !self.new_preset_folder_input.trim().is_empty();
                                                if ui
                                                    .add_enabled(
                                                        can_add,
                                                        egui::Button::new(
                                                            RichText::new("Crear").size(11.0),
                                                        )
                                                        .min_size(vec2(60.0, 24.0)),
                                                    )
                                                    .clicked()
                                                    || (enter && can_add)
                                                {
                                                    pending_add_folder = Some(
                                                        self.new_preset_folder_input
                                                            .trim()
                                                            .to_string(),
                                                    );
                                                    self.new_preset_folder_input.clear();
                                                    self.show_new_preset_folder_bar = false;
                                                }
                                            });
                                            ui.add_space(4.0);
                                        }

                                        if !t.effects.is_empty()
                                            && ui
                                                .add_sized(
                                                    vec2(ui.available_width(), 24.0),
                                                    egui::Button::new(
                                                        RichText::new("Ninguno (quitar efectos)")
                                                            .size(11.0)
                                                            .color(theme::TEXT_SECONDARY),
                                                    )
                                                    .fill(theme::BG_CARD),
                                                )
                                                .clicked()
                                        {
                                            t.effects.clear();
                                            tracker.discrete();
                                        }

                                        let mut all_folders = folders_snapshot.clone();
                                        for p in &presets_snapshot {
                                            if let Some(f) = &p.folder
                                                && !all_folders.iter().any(|x| x == f)
                                            {
                                                all_folders.push(f.clone());
                                            }
                                        }

                                        if presets_snapshot.is_empty() && all_folders.is_empty() {
                                            ui.add_space(4.0);
                                            ui.label(
                                                RichText::new(
                                                    "No tienes presets aún. Configura efectos en la pestaña «Efectos» y pulsa «Guardar preset».",
                                                )
                                                .size(11.0)
                                                .color(theme::TEXT_MUTED),
                                            );
                                        } else {
                                            let ungrouped: Vec<_> = presets_snapshot
                                                .iter()
                                                .filter(|p| p.folder.is_none())
                                                .collect();
                                            for preset in ungrouped {
                                                draw_preset_row(
                                                    ui,
                                                    preset,
                                                    &all_folders,
                                                    t,
                                                    &mut tracker,
                                                    &mut pending_move_preset,
                                                    &mut pending_delete_preset_id,
                                                );
                                            }

                                            for folder_name in &all_folders {
                                                let folder_presets: Vec<_> = presets_snapshot
                                                    .iter()
                                                    .filter(|p| {
                                                        p.folder.as_deref()
                                                            == Some(folder_name.as_str())
                                                    })
                                                    .collect();
                                                ui.add_space(2.0);
                                                ui.horizontal(|ui| {
                                                    let hdr_title = format!(
                                                        "{} ({})",
                                                        folder_name,
                                                        folder_presets.len()
                                                    );
                                                    egui::CollapsingHeader::new(theme::semibold(
                                                        hdr_title,
                                                        11.5,
                                                        theme::TEXT_PRIMARY,
                                                    ))
                                                    .id_salt(("preset_folder", folder_name))
                                                    .default_open(true)
                                                    .show(ui, |ui| {
                                                        if folder_presets.is_empty() {
                                                            ui.label(
                                                                RichText::new("Carpeta vacía")
                                                                    .size(10.5)
                                                                    .color(theme::TEXT_MUTED),
                                                            );
                                                        } else {
                                                            for preset in folder_presets {
                                                                draw_preset_row(
                                                                    ui,
                                                                    preset,
                                                                    &all_folders,
                                                                    t,
                                                                    &mut tracker,
                                                                    &mut pending_move_preset,
                                                                    &mut pending_delete_preset_id,
                                                                );
                                                            }
                                                        }
                                                    });
                                                    ui.with_layout(
                                                        egui::Layout::right_to_left(
                                                            egui::Align::Min,
                                                        ),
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
                                                                "Eliminar carpeta (conserva presets)",
                                                            )
                                                            .clicked()
                                                            {
                                                                pending_delete_folder =
                                                                    Some(folder_name.clone());
                                                            }
                                                        },
                                                    );
                                                });
                                            }
                                        }
                                    }
                                    InspectorBottomTab::Effects => {
                                        if t.effects.is_empty() {
                                            ui.vertical_centered(|ui| {
                                                ui.add_space(6.0);
                                                ui.label(
                                                    RichText::new(
                                                        "Blur, Chroma Key, brillo, nitidez y más.",
                                                    )
                                                    .size(11.0)
                                                    .color(theme::TEXT_MUTED),
                                                );
                                                ui.add_space(8.0);
                                                let btn_resp = ui.add(
                                                    egui::Button::new(
                                                        RichText::new("+ Añadir efecto")
                                                            .size(11.5)
                                                            .color(theme::TEXT_PRIMARY),
                                                    )
                                                    .fill(theme::BG_ELEVATED)
                                                    .stroke(Stroke::new(
                                                        1.0,
                                                        theme::BORDER_STRONG,
                                                    ))
                                                    .corner_radius(CornerRadius::same(6))
                                                    .min_size(vec2(130.0, 28.0)),
                                                );
                                                if btn_resp.clicked() {
                                                    self.show_add_layer_fx_popover = true;
                                                    self.add_layer_fx_search.clear();
                                                    self.add_layer_fx_anchor = Some(btn_resp.rect);
                                                    self.add_layer_fx_opened_this_frame = true;
                                                }
                                            });
                                        } else {
                                            let mut remove_idx: Option<usize> = None;
                                            let mut move_up_idx: Option<usize> = None;
                                            let mut move_down_idx: Option<usize> = None;
                                            let fx_len = t.effects.len();
                                            let sw = (ui.available_width() - 126.0).max(66.0);

                                            for (idx, fx) in t.effects.iter_mut().enumerate() {
                                                ui.horizontal(|ui| {
                                                    if ui
                                                        .checkbox(
                                                            &mut fx.enabled,
                                                            theme::semibold(
                                                                fx.kind.label(),
                                                                11.5,
                                                                theme::TEXT_PRIMARY,
                                                            ),
                                                        )
                                                        .changed()
                                                    {
                                                        tracker.discrete();
                                                    }
                                                    ui.with_layout(
                                                        egui::Layout::right_to_left(
                                                            egui::Align::Center,
                                                        ),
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
                                                                "Quitar efecto",
                                                            )
                                                            .clicked()
                                                            {
                                                                remove_idx = Some(idx);
                                                            }
                                                            if idx + 1 < fx_len
                                                                && icon_button(
                                                                    ui,
                                                                    IconKind::ChevronDown,
                                                                    vec2(18.0, 18.0),
                                                                    theme::TEXT_MUTED,
                                                                    theme::TEXT_PRIMARY,
                                                                    Color32::TRANSPARENT,
                                                                    theme::BG_HOVER,
                                                                    Stroke::NONE,
                                                                    "Bajar",
                                                                )
                                                                .clicked()
                                                            {
                                                                move_down_idx = Some(idx);
                                                            }
                                                            if idx > 0
                                                                && icon_button(
                                                                    ui,
                                                                    IconKind::ChevronUp,
                                                                    vec2(18.0, 18.0),
                                                                    theme::TEXT_MUTED,
                                                                    theme::TEXT_PRIMARY,
                                                                    Color32::TRANSPARENT,
                                                                    theme::BG_HOVER,
                                                                    Stroke::NONE,
                                                                    "Subir",
                                                                )
                                                                .clicked()
                                                            {
                                                                move_up_idx = Some(idx);
                                                            }
                                                        },
                                                    );
                                                });

                                                if fx.enabled {
                                                    draw_layer_effect_params(
                                                        ui,
                                                        sw,
                                                        &mut fx.kind,
                                                        &mut tracker,
                                                    );
                                                }
                                                ui.add_space(4.0);
                                                ui.separator();
                                                ui.add_space(4.0);
                                            }

                                            if let Some(i) = remove_idx {
                                                t.effects.remove(i);
                                                tracker.discrete();
                                            } else if let Some(i) = move_up_idx {
                                                t.effects.swap(i, i - 1);
                                                tracker.discrete();
                                            } else if let Some(i) = move_down_idx {
                                                t.effects.swap(i, i + 1);
                                                tracker.discrete();
                                            }

                                            ui.add_space(4.0);
                                            let add_more_resp = ui.add_sized(
                                                vec2(ui.available_width(), 26.0),
                                                egui::Button::new(
                                                    RichText::new("+ Añadir otro efecto")
                                                        .size(11.0)
                                                        .color(theme::TEXT_SECONDARY),
                                                )
                                                .fill(theme::BG_CARD),
                                            );
                                            if add_more_resp.clicked() {
                                                self.show_add_layer_fx_popover = true;
                                                self.add_layer_fx_search.clear();
                                                self.add_layer_fx_anchor = Some(add_more_resp.rect);
                                                self.add_layer_fx_opened_this_frame = true;
                                            }
                                        }
                                    }
                                }
                            }
                }

                if self.show_add_layer_fx_popover {
                    pending_add_fx_kind = self.draw_add_layer_fx_popover(ui.ctx());
                }
                if self.show_save_preset_popover
                    && let Some(effects) = current_layer_effects
                {
                    pending_save_preset = self.draw_save_preset_popover(
                        ui.ctx(),
                        &folders_snapshot,
                        effects,
                    );
                }
                if let Some(kind) = pending_add_fx_kind
                    && let Some(layer) =
                        config.active_scene_mut().and_then(|s| s.layer_mut(&sel_id))
                {
                    layer
                        .transform_mut(canvas)
                        .effects
                        .push(zlive_core::LayerEffect::new(kind));
                    tracker.discrete();
                }
                if let Some(folder) = pending_add_folder
                    && !config.effect_preset_folders.iter().any(|f| f == &folder)
                {
                    config.effect_preset_folders.push(folder);
                    signals.config_dirty = true;
                }
                if let Some(del_folder) = pending_delete_folder {
                    config.effect_preset_folders.retain(|f| f != &del_folder);
                    for p in &mut config.effect_presets {
                        if p.folder.as_deref() == Some(del_folder.as_str()) {
                            p.folder = None;
                        }
                    }
                    signals.config_dirty = true;
                }
                if let Some((pid, new_folder)) = pending_move_preset
                    && let Some(p) = config.effect_presets.iter_mut().find(|p| p.id == pid)
                {
                    p.folder = new_folder;
                    signals.config_dirty = true;
                }
                if let Some((name, folder, effects)) = pending_save_preset {
                    if let Some(ref f) = folder
                        && !config.effect_preset_folders.iter().any(|x| x == f)
                    {
                        config.effect_preset_folders.push(f.clone());
                    }
                    config.effect_presets.push(zlive_core::EffectPreset {
                        id: uuid::Uuid::new_v4().to_string(),
                        name: name.clone(),
                        folder,
                        effects,
                    });
                    signals.config_dirty = true;
                    self.push_toast(
                        format!("Preset «{name}» guardado"),
                        ToastTone::Success,
                        false,
                    );
                }
                if let Some(del_id) = pending_delete_preset_id {
                    config.effect_presets.retain(|p| p.id != del_id);
                    signals.config_dirty = true;
                }

                let make_snapshot_before = |cfg: &StudioConfig| -> StudioConfig {
                    let mut snap = cfg.clone();
                    if let Some(orig_layer) = &layer_before
                        && let Some(slot) = snap
                            .active_scene_mut()
                            .and_then(|s| s.layer_mut(&sel_id))
                    {
                        *slot = orig_layer.clone();
                    }
                    snap
                };

                if tracker.started_drag {
                    let snap = make_snapshot_before(config);
                    history.begin_transaction(&snap);
                }
                self.inspector_dragging = tracker.dragging_active;
                if tracker.discrete_changed {
                    let snap = make_snapshot_before(config);
                    if self.inspector_dragging {
                        history.commit_transaction(&snap);
                        self.inspector_dragging = false;
                    }
                    history.push_snapshot(snap);
                } else if self.inspector_dragging && !tracker.any_widget_dragged {
                    history.commit_transaction(config);
                    self.inspector_dragging = false;
                }
                if tracker.any_changed {
                    signals.config_dirty = true;
                }
            });
    }

    fn draw_add_layer_fx_popover(
        &mut self,
        ctx: &egui::Context,
    ) -> Option<zlive_core::LayerEffectKind> {
        let mut chosen = None;
        let mut close_popover = false;
        let popover_w = 240.0;
        let screen = ctx.content_rect().shrink(12.0);
        let fallback = self
            .last_pane_rects
            .get(&StudioPane::Inspector)
            .map(|r| Rect::from_min_size(pos2(r.left() + 12.0, r.bottom() - 120.0), vec2(22.0, 22.0)))
            .unwrap_or_else(|| Rect::from_center_size(screen.center(), vec2(22.0, 22.0)));
        let trigger = self.add_layer_fx_anchor.unwrap_or(fallback);
        let (pivot, anchor) = smart_popover_placement(screen, trigger, popover_w, 290.0, false);

        let area_resp = egui::Area::new(egui::Id::unique("popover_add_layer_fx"))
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
                        ui.spacing_mut().item_spacing.y = 3.0;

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

                        ui.add(
                            egui::TextEdit::singleline(&mut self.add_layer_fx_search)
                                .hint_text("Buscar efecto...")
                                .desired_width(ui.available_width()),
                        );

                        let query_raw = self.add_layer_fx_search.trim().to_string();
                        let needle = query_raw.to_ascii_lowercase();
                        egui::ScrollArea::vertical()
                            .id_salt("add_layer_fx_list")
                            .max_height(220.0)
                            .show(ui, |ui| {
                                ui.spacing_mut().item_spacing.y = 2.0;
                                let mut any_match = false;
                                for (idx, name) in
                                    zlive_core::LayerEffectKind::ALL_NAMES.iter().enumerate()
                                {
                                    if !needle.is_empty()
                                        && !name.to_ascii_lowercase().contains(&needle)
                                    {
                                        continue;
                                    }
                                    any_match = true;
                                    if ui
                                        .add(
                                            egui::Button::new(
                                                RichText::new(*name)
                                                    .size(11.5)
                                                    .color(theme::TEXT_PRIMARY),
                                            )
                                            .fill(Color32::TRANSPARENT)
                                            .stroke(Stroke::NONE)
                                            .min_size(vec2(ui.available_width(), 26.0)),
                                        )
                                        .clicked()
                                    {
                                        chosen = Some(
                                            zlive_core::LayerEffectKind::default_for_index(idx),
                                        );
                                        close_popover = true;
                                    }
                                }
                                if !any_match {
                                    ui.label(
                                        RichText::new(format!("No se encuentra «{query_raw}»."))
                                            .size(11.0)
                                            .color(theme::TEXT_MUTED),
                                    );
                                }
                            });
                    });
            });

        if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            close_popover = true;
        }
        if !self.add_layer_fx_opened_this_frame {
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
        self.add_layer_fx_opened_this_frame = false;

        if close_popover {
            self.show_add_layer_fx_popover = false;
        }
        chosen
    }
}

fn draw_layer_effect_params(
    ui: &mut egui::Ui,
    sw: f32,
    kind: &mut zlive_core::LayerEffectKind,
    tracker: &mut InspectorTracker,
) {
    use zlive_core::LayerEffectKind;
    ui.add_space(2.0);
    match kind {
        LayerEffectKind::GaussianBlur { radius } => {
            let r = with_crimson_slider(ui, sw, |ui| {
                ui.add(
                    egui::Slider::new(radius, 0.0..=40.0)
                        .suffix(" px")
                        .text("Radio"),
                )
            });
            tracker.continuous(&r);
        }
        LayerEffectKind::ChromaKey {
            key_color,
            similarity,
            smoothness,
            spill,
        } => {
            ui.horizontal(|ui| {
                let mut col = Color32::from_rgb(
                    (key_color[0].clamp(0.0, 1.0) * 255.0) as u8,
                    (key_color[1].clamp(0.0, 1.0) * 255.0) as u8,
                    (key_color[2].clamp(0.0, 1.0) * 255.0) as u8,
                );
                if ui.color_edit_button_srgba(&mut col).changed() {
                    *key_color = [
                        col.r() as f32 / 255.0,
                        col.g() as f32 / 255.0,
                        col.b() as f32 / 255.0,
                    ];
                    tracker.discrete();
                }
                ui.label(RichText::new("Color clave").size(11.0).color(theme::TEXT_SECONDARY));
            });
            let r = with_crimson_slider(ui, sw, |ui| {
                ui.add(egui::Slider::new(similarity, 0.02..=0.8).text("Tolerancia"))
            });
            tracker.continuous(&r);
            let r = with_crimson_slider(ui, sw, |ui| {
                ui.add(egui::Slider::new(smoothness, 0.01..=0.5).text("Suavizado"))
            });
            tracker.continuous(&r);
            let r = with_crimson_slider(ui, sw, |ui| {
                ui.add(egui::Slider::new(spill, 0.0..=1.0).text("Antirebote"))
            });
            tracker.continuous(&r);
        }
        LayerEffectKind::BrightnessContrast {
            brightness,
            contrast,
        } => {
            let r = with_crimson_slider(ui, sw, |ui| {
                ui.add(egui::Slider::new(brightness, -0.5..=0.5).text("Brillo"))
            });
            tracker.continuous(&r);
            let r = with_crimson_slider(ui, sw, |ui| {
                ui.add(egui::Slider::new(contrast, 0.2..=2.0).text("Contraste"))
            });
            tracker.continuous(&r);
        }
        LayerEffectKind::Sharpen { amount } => {
            let r = with_crimson_slider(ui, sw, |ui| {
                ui.add(egui::Slider::new(amount, 0.0..=1.5).text("Nitidez"))
            });
            tracker.continuous(&r);
        }
        LayerEffectKind::HueSaturation {
            hue_deg,
            saturation,
        } => {
            let r = with_crimson_slider(ui, sw, |ui| {
                ui.add(
                    egui::Slider::new(hue_deg, -180.0..=180.0)
                        .suffix("°")
                        .text("Tono"),
                )
            });
            tracker.continuous(&r);
            let r = with_crimson_slider(ui, sw, |ui| {
                ui.add(egui::Slider::new(saturation, 0.0..=2.0).text("Saturación"))
            });
            tracker.continuous(&r);
        }
        LayerEffectKind::Grayscale { intensity }
        | LayerEffectKind::Invert { intensity } => {
            let r = with_crimson_slider(ui, sw, |ui| {
                ui.add(
                    egui::Slider::new(intensity, 0.0..=1.0)
                        .custom_formatter(|v, _| format!("{:.0}%", v * 100.0))
                        .text("Intensidad"),
                )
            });
            tracker.continuous(&r);
        }
        LayerEffectKind::Tint { color, intensity } => {
            ui.horizontal(|ui| {
                let mut col = Color32::from_rgb(
                    (color[0].clamp(0.0, 1.0) * 255.0) as u8,
                    (color[1].clamp(0.0, 1.0) * 255.0) as u8,
                    (color[2].clamp(0.0, 1.0) * 255.0) as u8,
                );
                if ui.color_edit_button_srgba(&mut col).changed() {
                    *color = [
                        col.r() as f32 / 255.0,
                        col.g() as f32 / 255.0,
                        col.b() as f32 / 255.0,
                    ];
                    tracker.discrete();
                }
                ui.label(RichText::new("Color de tinte").size(11.0).color(theme::TEXT_SECONDARY));
            });
            let r = with_crimson_slider(ui, sw, |ui| {
                ui.add(
                    egui::Slider::new(intensity, 0.0..=1.0)
                        .custom_formatter(|v, _| format!("{:.0}%", v * 100.0))
                        .text("Intensidad"),
                )
            });
            tracker.continuous(&r);
        }
        LayerEffectKind::Pixelate { block_size } => {
            let r = with_crimson_slider(ui, sw, |ui| {
                ui.add(
                    egui::Slider::new(block_size, 2.0..=64.0)
                        .suffix(" px")
                        .text("Bloque"),
                )
            });
            tracker.continuous(&r);
        }
    }
}

impl StudioUiState {
    fn draw_save_preset_popover(
        &mut self,
        ctx: &egui::Context,
        folders: &[String],
        effects: Vec<zlive_core::LayerEffect>,
    ) -> Option<(String, Option<String>, Vec<zlive_core::LayerEffect>)> {
        let mut saved = None;
        let mut close_popover = false;
        let popover_w = 256.0;
        let screen = ctx.content_rect().shrink(12.0);
        let fallback = self
            .last_pane_rects
            .get(&StudioPane::Inspector)
            .map(|r| Rect::from_min_size(pos2(r.left() + 12.0, r.bottom() - 120.0), vec2(22.0, 22.0)))
            .unwrap_or_else(|| Rect::from_center_size(screen.center(), vec2(22.0, 22.0)));
        let trigger = self.save_preset_anchor.unwrap_or(fallback);
        let (pivot, anchor) = smart_popover_placement(screen, trigger, popover_w, 210.0, false);

        let area_resp = egui::Area::new(egui::Id::unique("popover_save_preset"))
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
                        ui.spacing_mut().item_spacing.y = 6.0;

                        ui.horizontal(|ui| {
                            ui.label(theme::semibold("Guardar preset", 12.5, theme::TEXT_PRIMARY));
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

                        ui.label(
                            RichText::new("Nombre")
                                .size(11.0)
                                .color(theme::TEXT_MUTED),
                        );
                        let name_resp = ui.add(
                            egui::TextEdit::singleline(&mut self.new_preset_name)
                                .hint_text("Nombre del preset")
                                .desired_width(ui.available_width()),
                        );

                        ui.label(
                            RichText::new("Carpeta")
                                .size(11.0)
                                .color(theme::TEXT_MUTED),
                        );
                        let selected_label = self
                            .save_preset_folder
                            .as_deref()
                            .unwrap_or("Sin carpeta");
                        egui::ComboBox::from_id_salt("save_preset_folder_combo")
                            .selected_text(selected_label)
                            .width(ui.available_width())
                            .show_ui(ui, |ui| {
                                ui.selectable_value(
                                    &mut self.save_preset_folder,
                                    None,
                                    "Sin carpeta",
                                );
                                for f in folders {
                                    ui.selectable_value(
                                        &mut self.save_preset_folder,
                                        Some(f.clone()),
                                        f,
                                    );
                                }
                            });

                        ui.add(
                            egui::TextEdit::singleline(&mut self.save_preset_new_folder)
                                .hint_text("O crear carpeta nueva...")
                                .desired_width(ui.available_width()),
                        );

                        let can_save = !self.new_preset_name.trim().is_empty();
                        let enter = name_resp.lost_focus()
                            && ui.input(|i| i.key_pressed(egui::Key::Enter));
                        if ui
                            .add_enabled(
                                can_save,
                                egui::Button::new(
                                    RichText::new("Guardar preset")
                                        .size(11.5)
                                        .color(Color32::WHITE),
                                )
                                .fill(theme::ACCENT)
                                .min_size(vec2(ui.available_width(), 28.0)),
                            )
                            .clicked()
                            || (enter && can_save)
                        {
                            let new_f = self.save_preset_new_folder.trim();
                            let chosen_folder = if !new_f.is_empty() {
                                Some(new_f.to_string())
                            } else {
                                self.save_preset_folder.clone()
                            };
                            saved = Some((
                                self.new_preset_name.trim().to_string(),
                                chosen_folder,
                                effects,
                            ));
                            self.new_preset_name.clear();
                            self.save_preset_new_folder.clear();
                            close_popover = true;
                        }
                    });
            });

        if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            close_popover = true;
        }
        if !self.save_preset_opened_this_frame {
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
        self.save_preset_opened_this_frame = false;

        if close_popover {
            self.show_save_preset_popover = false;
        }
        saved
    }
}

fn draw_preset_row(
    ui: &mut egui::Ui,
    preset: &zlive_core::EffectPreset,
    folders: &[String],
    t: &mut zlive_core::LayerTransform,
    tracker: &mut InspectorTracker,
    pending_move: &mut Option<(String, Option<String>)>,
    pending_delete: &mut Option<String>,
) {
    ui.horizontal(|ui| {
        let apply_w = (ui.available_width() - 56.0).max(70.0);
        if ui
            .add_sized(
                vec2(apply_w, 26.0),
                egui::Button::new(
                    RichText::new(&preset.name)
                        .size(11.5)
                        .color(theme::TEXT_PRIMARY),
                )
                .fill(theme::BG_ELEVATED),
            )
            .on_hover_text("Aplicar preset a esta capa")
            .clicked()
        {
            t.effects = preset
                .effects
                .iter()
                .map(|fx| zlive_core::LayerEffect::new(fx.kind.clone()))
                .collect();
            tracker.discrete();
        }

        let mut target_folder = preset.folder.clone();
        let folder_combo = egui::ComboBox::from_id_salt(("move_preset", &preset.id))
            .selected_text("📁")
            .width(24.0)
            .show_ui(ui, |ui| {
                ui.selectable_value(&mut target_folder, None, "Sin carpeta");
                for f in folders {
                    ui.selectable_value(&mut target_folder, Some(f.clone()), f);
                }
            });
        folder_combo.response.on_hover_text("Mover a carpeta");
        if target_folder != preset.folder {
            *pending_move = Some((preset.id.clone(), target_folder));
        }

        if icon_button(
            ui,
            IconKind::Close,
            vec2(20.0, 20.0),
            theme::TEXT_MUTED,
            theme::LIVE_RED,
            Color32::TRANSPARENT,
            theme::LIVE_BG,
            Stroke::NONE,
            "Eliminar preset",
        )
        .clicked()
        {
            *pending_delete = Some(preset.id.clone());
        }
    });
    ui.add_space(3.0);
}
