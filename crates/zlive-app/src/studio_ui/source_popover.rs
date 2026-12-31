use super::widgets::*;
use super::*;

impl StudioUiState {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn draw_add_source_modal(
        &mut self,
        ctx: &egui::Context,
        config: &mut StudioConfig,
        history: &mut UndoStack<StudioConfig>,
        displays: &[DisplayInfo],
        windows: &[WindowInfo],
        webcams: &[WebcamInfo],
        spouts: &[String],
        signals: &mut UiSignals,
    ) {
        let mut added_layer: Option<Layer> = None;
        let mut close_popover = false;

        let popover_w = 296.0;
        let screen = ctx.content_rect().shrink(12.0);
        let default_anchor = self
            .last_pane_rects
            .get(&StudioPane::Sources)
            .map(|r| pos2(r.right() + 8.0, r.top() + 6.0))
            .unwrap_or_else(|| pos2(screen.left() + 260.0, screen.top() + 220.0));
        let raw_anchor = self.add_source_anchor.unwrap_or(default_anchor);
        let max_x = (screen.right() - popover_w).max(screen.left());
        let est_h = 370.0;
        let max_y = (screen.bottom() - est_h).max(screen.top());
        let anchor = pos2(
            raw_anchor.x.clamp(screen.left(), max_x),
            raw_anchor.y.clamp(screen.top(), max_y),
        );

        let area_resp = egui::Area::new(egui::Id::unique("popover_add_source"))
            .order(egui::Order::Foreground)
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

                        match self.add_source_submenu {
                            None => {
                                if add_source_menu_row(
                                    ui,
                                    IconKind::Camera,
                                    "Cámara",
                                    "Conecta una webcam o capturadora de video.",
                                    true,
                                )
                                .clicked()
                                {
                                    signals.refresh_capture_sources = true;
                                    self.add_source_submenu = Some(AddSourceSubmenu::Webcams);
                                }
                                if add_source_menu_row(
                                    ui,
                                    IconKind::Monitor,
                                    "Captura de pantalla",
                                    "Captura un monitor completo en tiempo real.",
                                    true,
                                )
                                .clicked()
                                {
                                    signals.refresh_capture_sources = true;
                                    self.add_source_submenu = Some(AddSourceSubmenu::Displays);
                                }
                                if add_source_menu_row(
                                    ui,
                                    IconKind::Gamepad,
                                    "Ventana o juego",
                                    "Captura un juego o ventana sin inyección.",
                                    true,
                                )
                                .clicked()
                                {
                                    signals.refresh_capture_sources = true;
                                    self.window_group_exe_input.clear();
                                    self.add_source_submenu = Some(AddSourceSubmenu::Windows);
                                }
                                if add_source_menu_row(
                                    ui,
                                    IconKind::Gamepad,
                                    "Grupo de apps",
                                    "Una sola fuente que captura automáticamente cualquiera de tus apps o juegos.",
                                    true,
                                )
                                .clicked()
                                {
                                    signals.refresh_capture_sources = true;
                                    self.window_group_draft_exes.clear();
                                    self.window_group_exe_input.clear();
                                    self.add_source_submenu = Some(AddSourceSubmenu::WindowGroup);
                                }
                                if add_source_menu_row(
                                    ui,
                                    IconKind::Broadcast,
                                    "Spout2 (VTuber / GPU)",
                                    "Recibe video con alfa nativo desde VeadoTube Mini, VSeeFace, etc.",
                                    true,
                                )
                                .clicked()
                                {
                                    signals.refresh_capture_sources = true;
                                    self.add_source_submenu = Some(AddSourceSubmenu::Spouts);
                                }
                                if add_source_menu_row(
                                    ui,
                                    IconKind::Image,
                                    "Imagen",
                                    "Añade un logo, overlay PNG o fondo.",
                                    false,
                                )
                                .clicked()
                                {
                                    if self.pending_image_pick.is_none() {
                                        let (tx, rx) = std::sync::mpsc::sync_channel(1);
                                        self.pending_image_pick = Some(rx);
                                        let _ = std::thread::Builder::new()
                                            .name("zlive-rfd-image".to_string())
                                            .spawn(move || {
                                                let picked = rfd::FileDialog::new()
                                                    .add_filter(
                                                        "Imágenes",
                                                        &["png", "jpg", "jpeg", "webp"],
                                                    )
                                                    .pick_file()
                                                    .map(|path| {
                                                        let dims = probe_image_dimensions(&path);
                                                        (path, dims)
                                                    });
                                                let _ = tx.send(picked);
                                            });
                                    }
                                    close_popover = true;
                                }
                                if add_source_menu_row(
                                    ui,
                                    IconKind::TypeText,
                                    "Texto",
                                    "Añade un título, etiqueta o rótulo en pantalla.",
                                    false,
                                )
                                .clicked()
                                {
                                    let mut layer = Layer::new(
                                        "Texto",
                                        SourceKind::Text {
                                            content: "ZLive Studio".to_string(),
                                            font_size: 56,
                                            color: [244, 244, 246, 255],
                                            bg_color: [17, 17, 20, 180],
                                            bold: true,
                                        },
                                    );
                                    layer.horizontal.width = 420.0;
                                    layer.horizontal.height = 96.0;
                                    layer.horizontal.center_on(CanvasKind::Horizontal);
                                    layer.vertical.width = 420.0;
                                    layer.vertical.height = 96.0;
                                    layer.vertical.center_on(CanvasKind::Vertical);
                                    added_layer = Some(layer);
                                }
                                if add_source_menu_row(
                                    ui,
                                    IconKind::Rectangle,
                                    "Rectángulo",
                                    "Añade un bloque de color sólido o fondo.",
                                    false,
                                )
                                .clicked()
                                {
                                    added_layer = Some(Layer::new(
                                        "Fondo oscuro",
                                        SourceKind::SolidColor {
                                            color: [0.04, 0.04, 0.05, 1.0],
                                        },
                                    ));
                                }
                            }
                            Some(sub) => {
                                let sub_title = match sub {
                                    AddSourceSubmenu::Displays => "Captura de pantalla",
                                    AddSourceSubmenu::Windows => "Ventana o juego",
                                    AddSourceSubmenu::WindowGroup => "Grupo de apps",
                                    AddSourceSubmenu::Webcams => "Cámara",
                                    AddSourceSubmenu::Spouts => "Spout2 (VTuber / GPU)",
                                };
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
                                        self.add_source_submenu = None;
                                    }
                                    ui.label(theme::semibold(
                                        sub_title,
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
                                                "Actualizar lista",
                                            )
                                            .clicked()
                                            {
                                                signals.refresh_capture_sources = true;
                                            }
                                        },
                                    );
                                });
                                ui.add_space(4.0);
                                let sep_y = ui.cursor().top();
                                ui.painter().line_segment(
                                    [
                                        pos2(ui.min_rect().left(), sep_y),
                                        pos2(ui.min_rect().right(), sep_y),
                                    ],
                                    Stroke::new(1.0, theme::BORDER_SUBTLE),
                                );
                                ui.add_space(6.0);

                                match sub {
                                    AddSourceSubmenu::Displays => {
                                        if displays.is_empty() {
                                            ui.label(
                                                RichText::new("No se detectaron monitores.")
                                                    .size(11.5)
                                                    .color(theme::TEXT_MUTED),
                                            );
                                        } else {
                                            for disp in displays {
                                                if icon_label_button(
                                                    ui,
                                                    IconKind::Monitor,
                                                    &disp.label,
                                                    theme::TEXT_SECONDARY,
                                                    theme::TEXT_PRIMARY,
                                                    Color32::TRANSPARENT,
                                                    theme::BG_HOVER,
                                                    Stroke::NONE,
                                                    vec2(ui.available_width(), 30.0),
                                                )
                                                .clicked()
                                                {
                                                    let mut layer = Layer::new(
                                                        disp.label.clone(),
                                                        SourceKind::Display {
                                                            device_name: disp.device_name.clone(),
                                                            label: disp.label.clone(),
                                                        },
                                                    );
                                                    let (sw, sh) = (
                                                        disp.width.max(1) as f32,
                                                        disp.height.max(1) as f32,
                                                    );
                                                    layer
                                                        .horizontal
                                                        .fit_to_canvas(CanvasKind::Horizontal, sw, sh);
                                                    layer
                                                        .vertical
                                                        .fit_to_canvas(CanvasKind::Vertical, sw, sh);
                                                    added_layer = Some(layer);
                                                }
                                            }
                                        }
                                    }
                                    AddSourceSubmenu::Windows => {
                                        ui.add(
                                            egui::TextEdit::singleline(
                                                &mut self.window_group_exe_input,
                                            )
                                            .hint_text("Buscar ventana o app...")
                                            .desired_width(ui.available_width()),
                                        );
                                        ui.add_space(4.0);
                                        let needle = self
                                            .window_group_exe_input
                                            .trim()
                                            .to_ascii_lowercase();
                                        let filtered: Vec<&WindowInfo> = windows
                                            .iter()
                                            .filter(|w| window_matches_query(w, &needle))
                                            .collect();
                                        if filtered.is_empty() {
                                            let msg = if needle.is_empty() {
                                                "No se detectaron ventanas activas.".to_string()
                                            } else {
                                                format!(
                                                    "No se encuentra «{}» activa.",
                                                    self.window_group_exe_input.trim()
                                                )
                                            };
                                            ui.label(
                                                RichText::new(msg)
                                                    .size(11.0)
                                                    .color(theme::TEXT_MUTED),
                                            );
                                        } else {
                                            egui::ScrollArea::vertical()
                                                .id_salt("popover_add_source_windows")
                                                .max_height(240.0)
                                                .show(ui, |ui| {
                                                    ui.spacing_mut().item_spacing.y = 2.0;
                                                    for win in filtered {
                                                        let clean = clean_window_title(&win.title);
                                                        let label = if clean.is_empty() {
                                                            win.exe_name.clone()
                                                        } else if win.exe_name.is_empty() {
                                                            clean
                                                        } else {
                                                            format!("{clean} [{}]", win.exe_name)
                                                        };
                                                        if icon_label_button(
                                                            ui,
                                                            IconKind::Window,
                                                            &truncate(&label, 36),
                                                            theme::TEXT_SECONDARY,
                                                            theme::TEXT_PRIMARY,
                                                            Color32::TRANSPARENT,
                                                            theme::BG_HOVER,
                                                            Stroke::NONE,
                                                            vec2(ui.available_width(), 28.0),
                                                        )
                                                        .clicked()
                                                        {
                                                            let mut layer = Layer::new(
                                                                win.title.clone(),
                                                                SourceKind::Window {
                                                                    title: win.title.clone(),
                                                                    exe_name: win.exe_name.clone(),
                                                                    hwnd_hint: win.hwnd,
                                                                    use_alpha: false,
                                                                },
                                                            );
                                                            let (sw, sh) = (
                                                                win.width.max(1) as f32,
                                                                win.height.max(1) as f32,
                                                            );
                                                            layer.horizontal.fit_to_canvas(
                                                                CanvasKind::Horizontal,
                                                                sw,
                                                                sh,
                                                            );
                                                            layer.vertical.fit_to_canvas(
                                                                CanvasKind::Vertical,
                                                                sw,
                                                                sh,
                                                            );
                                                            added_layer = Some(layer);
                                                        }
                                                    }
                                                });
                                        }
                                    }
                                    AddSourceSubmenu::WindowGroup => {
                                        draw_window_group_checklist(
                                            ui,
                                            &mut self.window_group_exe_input,
                                            &mut self.window_group_draft_exes,
                                            windows,
                                            "popover_add_source_window_group",
                                        );
                                        ui.add_space(8.0);
                                        let count = self.window_group_draft_exes.len();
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
                                            let (sw, sh) = self
                                                .window_group_draft_exes
                                                .iter()
                                                .find_map(|exe| {
                                                    windows.iter().find(|w| {
                                                        w.exe_name.eq_ignore_ascii_case(exe)
                                                    })
                                                })
                                                .map(|w| {
                                                    (w.width.max(1) as f32, w.height.max(1) as f32)
                                                })
                                                .unwrap_or((1920.0, 1080.0));
                                            let mut layer = Layer::new(
                                                "Grupo de apps".to_string(),
                                                SourceKind::WindowGroup {
                                                    exe_names: std::mem::take(
                                                        &mut self.window_group_draft_exes,
                                                    ),
                                                    use_alpha: false,
                                                },
                                            );
                                            layer.horizontal.fit_to_canvas(
                                                CanvasKind::Horizontal,
                                                sw,
                                                sh,
                                            );
                                            layer.vertical.fit_to_canvas(
                                                CanvasKind::Vertical,
                                                sw,
                                                sh,
                                            );
                                            added_layer = Some(layer);
                                        }
                                    }
                                    AddSourceSubmenu::Webcams => {
                                        if webcams.is_empty() {
                                            ui.label(
                                                RichText::new(
                                                    "No se detectaron cámaras conectadas.",
                                                )
                                                .size(11.5)
                                                .color(theme::TEXT_MUTED),
                                            );
                                        } else {
                                            for cam in webcams {
                                                if icon_label_button(
                                                    ui,
                                                    IconKind::Camera,
                                                    &cam.label,
                                                    theme::TEXT_SECONDARY,
                                                    theme::TEXT_PRIMARY,
                                                    Color32::TRANSPARENT,
                                                    theme::BG_HOVER,
                                                    Stroke::NONE,
                                                    vec2(ui.available_width(), 30.0),
                                                )
                                                .clicked()
                                                {
                                                    let mut layer = Layer::new(
                                                        cam.label.clone(),
                                                        SourceKind::Webcam {
                                                            device_id: cam.device_id.clone(),
                                                            label: cam.label.clone(),
                                                            mirror_x: true,
                                                        },
                                                    );
                                                    layer.horizontal.width = 480.0;
                                                    layer.horizontal.height = 270.0;
                                                    layer.horizontal.x = 1920.0 - 480.0 - 40.0;
                                                    layer.horizontal.y = 1080.0 - 270.0 - 40.0;
                                                    layer.vertical.fit_to_canvas(
                                                        CanvasKind::Vertical,
                                                        1280.0,
                                                        720.0,
                                                    );
                                                    added_layer = Some(layer);
                                                }
                                            }
                                        }
                                    }
                                    AddSourceSubmenu::Spouts => {
                                        if spouts.is_empty() {
                                            ui.label(
                                                RichText::new(
                                                    "No se detectaron emisores Spout2 activos.",
                                                )
                                                .size(11.5)
                                                .color(theme::TEXT_MUTED),
                                            );
                                        } else {
                                            for sender in spouts {
                                                if icon_label_button(
                                                    ui,
                                                    IconKind::Broadcast,
                                                    sender,
                                                    theme::TEXT_SECONDARY,
                                                    theme::TEXT_PRIMARY,
                                                    Color32::TRANSPARENT,
                                                    theme::BG_HOVER,
                                                    Stroke::NONE,
                                                    vec2(ui.available_width(), 30.0),
                                                )
                                                .clicked()
                                                {
                                                    added_layer = Some(Layer::new(
                                                        sender.clone(),
                                                        SourceKind::Spout2 {
                                                            sender_name: sender.clone(),
                                                            use_alpha: true,
                                                        },
                                                    ));
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    });
            });

        if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            if self.add_source_submenu.is_some() {
                self.add_source_submenu = None;
            } else {
                close_popover = true;
            }
        }

        if !self.add_source_opened_this_frame {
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
        self.add_source_opened_this_frame = false;

        if let Some(layer) = added_layer {
            history.push_snapshot(config.clone());
            let new_id = layer.id.clone();
            if let Some(scene) = config.active_scene_mut() {
                scene.layers.push(layer);
            }
            self.selected_layer_id = Some(new_id);
            signals.config_dirty = true;
            self.show_add_source_modal = false;
            self.add_source_submenu = None;
        } else if close_popover {
            self.show_add_source_modal = false;
            self.add_source_submenu = None;
        }
    }

    pub(super) fn draw_edit_window_group_popover(
        &mut self,
        ctx: &egui::Context,
        config: &mut StudioConfig,
        history: &mut UndoStack<StudioConfig>,
        windows: &[WindowInfo],
        signals: &mut UiSignals,
    ) {
        let Some(target_id) = self.editing_window_group_layer_id.clone() else {
            return;
        };
        let Some(current_exes) = config
            .active_scene()
            .and_then(|s| s.layer(&target_id))
            .and_then(|l| match &l.kind {
                SourceKind::WindowGroup { exe_names, .. } => Some(exe_names.clone()),
                _ => None,
            })
        else {
            self.editing_window_group_layer_id = None;
            return;
        };

        let popover_w = 296.0;
        let screen = ctx.content_rect().shrink(12.0);
        let fallback = self
            .last_pane_rects
            .get(&StudioPane::Sources)
            .map(|r| Rect::from_min_size(pos2(r.right() - 32.0, r.top() + 36.0), vec2(22.0, 22.0)))
            .unwrap_or_else(|| Rect::from_center_size(screen.center(), vec2(22.0, 22.0)));
        let trigger = self.editing_window_group_anchor.unwrap_or(fallback);
        let (pivot, anchor) = smart_popover_placement(screen, trigger, popover_w, 330.0, true);

        let mut next_exes = current_exes.clone();
        let mut close_popover = false;

        let area_resp = egui::Area::new(egui::Id::unique("popover_edit_window_group"))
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

                        ui.horizontal(|ui| {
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
                                        IconKind::Close,
                                        vec2(22.0, 22.0),
                                        theme::TEXT_SECONDARY,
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
                                    if icon_button(
                                        ui,
                                        IconKind::Refresh,
                                        vec2(22.0, 22.0),
                                        theme::TEXT_SECONDARY,
                                        theme::TEXT_PRIMARY,
                                        Color32::TRANSPARENT,
                                        theme::BG_HOVER,
                                        Stroke::NONE,
                                        "Actualizar lista",
                                    )
                                    .clicked()
                                    {
                                        signals.refresh_capture_sources = true;
                                    }
                                },
                            );
                        });
                        ui.add_space(4.0);
                        let sep_y = ui.cursor().top();
                        ui.painter().line_segment(
                            [
                                pos2(ui.min_rect().left(), sep_y),
                                pos2(ui.min_rect().right(), sep_y),
                            ],
                            Stroke::new(1.0, theme::BORDER_SUBTLE),
                        );
                        ui.add_space(6.0);

                        draw_window_group_checklist(
                            ui,
                            &mut self.window_group_exe_input,
                            &mut next_exes,
                            windows,
                            "popover_edit_window_group_list",
                        );
                    });
            });

        if next_exes != current_exes {
            history.push_snapshot(config.clone());
            if let Some(layer) = config
                .active_scene_mut()
                .and_then(|s| s.layer_mut(&target_id))
                && let SourceKind::WindowGroup { exe_names, .. } = &mut layer.kind
            {
                *exe_names = next_exes;
                signals.config_dirty = true;
            }
        }

        if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            close_popover = true;
        }
        if !self.editing_window_group_opened_this_frame {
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
        self.editing_window_group_opened_this_frame = false;

        if close_popover {
            self.editing_window_group_layer_id = None;
            self.editing_window_group_anchor = None;
        }
    }
}

fn draw_window_group_checklist(
    ui: &mut egui::Ui,
    search_input: &mut String,
    selected_exes: &mut Vec<String>,
    windows: &[WindowInfo],
    scroll_id: &str,
) {
    let mut unique_windows: Vec<&WindowInfo> = Vec::new();
    for w in windows {
        if w.exe_name.is_empty()
            || unique_windows
                .iter()
                .any(|u| u.exe_name.eq_ignore_ascii_case(&w.exe_name))
        {
            continue;
        }
        unique_windows.push(w);
    }

    let resp = ui.add(
        egui::TextEdit::singleline(search_input)
            .hint_text("Buscar app o añadir .exe (ej. eldenring)")
            .desired_width(ui.available_width()),
    );
    let query_raw = search_input.trim().to_string();
    let needle = query_raw.to_ascii_lowercase();
    let enter_add =
        resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) && !query_raw.is_empty();
    ui.add_space(4.0);

    let filtered_windows: Vec<&WindowInfo> = unique_windows
        .iter()
        .copied()
        .filter(|w| window_matches_query(w, &needle))
        .collect();
    let filtered_pending: Vec<String> = selected_exes
        .iter()
        .filter(|exe| {
            let is_live = unique_windows
                .iter()
                .any(|w| w.exe_name.eq_ignore_ascii_case(exe));
            !is_live && (needle.is_empty() || exe.to_ascii_lowercase().contains(&needle))
        })
        .cloned()
        .collect();

    let mut toggle_exe: Option<String> = None;
    let mut add_closed_clicked = false;
    let row_w = ui.available_width();
    egui::ScrollArea::vertical()
        .id_salt(scroll_id)
        .max_height(210.0)
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 3.0;
            for exe in &filtered_pending {
                if draw_window_group_pick_row(ui, row_w, exe, Some("Pendiente"), true).clicked() {
                    toggle_exe = Some(exe.clone());
                }
            }
            for w in &filtered_windows {
                let selected = selected_exes
                    .iter()
                    .any(|e| e.eq_ignore_ascii_case(&w.exe_name));
                let clean_title = clean_window_title(&w.title);
                let primary = if clean_title.is_empty() {
                    w.exe_name.as_str()
                } else {
                    clean_title.as_str()
                };
                let secondary = if clean_title.is_empty() {
                    None
                } else {
                    Some(w.exe_name.as_str())
                };
                if draw_window_group_pick_row(ui, row_w, primary, secondary, selected).clicked() {
                    toggle_exe = Some(w.exe_name.clone());
                }
            }
            if filtered_windows.is_empty() && filtered_pending.is_empty() {
                if needle.is_empty() {
                    ui.label(
                        RichText::new("No se detectaron ventanas activas.")
                            .size(11.0)
                            .color(theme::TEXT_MUTED),
                    );
                } else {
                    ui.label(
                        RichText::new(format!("No se encuentra «{query_raw}» activa."))
                            .size(11.0)
                            .color(theme::TEXT_MUTED),
                    );
                    ui.add_space(4.0);
                    let candidate = normalize_exe_name(&query_raw);
                    if ui
                        .add_sized(
                            vec2(ui.available_width(), 28.0),
                            egui::Button::new(
                                RichText::new(format!("+ Añadir «{candidate}» como app cerrada"))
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
        if let Some(pos) = selected_exes
            .iter()
            .position(|e| e.eq_ignore_ascii_case(&exe))
        {
            selected_exes.remove(pos);
        } else {
            selected_exes.push(exe);
        }
    }
    if (enter_add || add_closed_clicked) && !query_raw.is_empty() {
        let candidate = normalize_exe_name(&query_raw);
        if !selected_exes
            .iter()
            .any(|e| e.eq_ignore_ascii_case(&candidate))
        {
            selected_exes.push(candidate);
        }
        search_input.clear();
    }
}

pub(super) fn clean_window_title(raw: &str) -> String {
    raw.chars()
        .filter(|&c| !matches!(c, '\u{FE0E}' | '\u{FE0F}' | '\u{200D}' | '\u{200B}'))
        .collect::<String>()
        .trim()
        .to_string()
}

pub(super) fn window_matches_query(w: &WindowInfo, needle_lower: &str) -> bool {
    needle_lower.is_empty()
        || w.title.to_ascii_lowercase().contains(needle_lower)
        || w.exe_name.to_ascii_lowercase().contains(needle_lower)
}

pub(super) fn normalize_exe_name(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.to_ascii_lowercase().ends_with(".exe") {
        trimmed.to_string()
    } else {
        format!("{trimmed}.exe")
    }
}

pub(super) fn draw_window_group_pick_row(
    ui: &mut egui::Ui,
    width: f32,
    primary: &str,
    secondary: Option<&str>,
    selected: bool,
) -> egui::Response {
    let row_h = if secondary.is_some() { 38.0 } else { 32.0 };
    let (rect, resp) = ui.allocate_exact_size(vec2(width, row_h), Sense::click());
    let bg = if selected {
        theme::ACCENT_SOFT
    } else if resp.hovered() {
        theme::BG_HOVER
    } else {
        Color32::TRANSPARENT
    };
    let stroke = if selected {
        Stroke::new(1.0, theme::ACCENT)
    } else {
        Stroke::NONE
    };
    ui.painter().rect(
        rect,
        CornerRadius::same(6),
        bg,
        stroke,
        egui::StrokeKind::Inside,
    );

    let box_rect = Rect::from_center_size(
        pos2(rect.left() + 16.0, rect.center().y),
        Vec2::splat(15.0),
    );
    ui.painter().rect(
        box_rect,
        CornerRadius::same(4),
        if selected {
            theme::ACCENT
        } else {
            theme::BG_ELEVATED
        },
        if selected {
            Stroke::NONE
        } else {
            Stroke::new(1.0, theme::BORDER_STRONG)
        },
        egui::StrokeKind::Inside,
    );
    if selected {
        let p1 = pos2(box_rect.left() + 3.5, box_rect.center().y + 0.5);
        let p2 = pos2(box_rect.center().x - 0.8, box_rect.bottom() - 3.8);
        let p3 = pos2(box_rect.right() - 3.2, box_rect.top() + 4.0);
        ui.painter()
            .line_segment([p1, p2], Stroke::new(1.7, Color32::WHITE));
        ui.painter()
            .line_segment([p2, p3], Stroke::new(1.7, Color32::WHITE));
    }

    let text_x = rect.left() + 32.0;
    let max_chars = 30;
    if let Some(sub) = secondary {
        ui.painter().text(
            pos2(text_x, rect.top() + 12.5),
            egui::Align2::LEFT_CENTER,
            truncate(primary, max_chars),
            egui::FontId::proportional(11.5),
            theme::TEXT_PRIMARY,
        );
        ui.painter().text(
            pos2(text_x, rect.top() + 26.5),
            egui::Align2::LEFT_CENTER,
            truncate(sub, max_chars + 4),
            egui::FontId::proportional(10.0),
            theme::TEXT_MUTED,
        );
    } else {
        ui.painter().text(
            pos2(text_x, rect.center().y),
            egui::Align2::LEFT_CENTER,
            truncate(primary, max_chars),
            egui::FontId::proportional(11.5),
            theme::TEXT_PRIMARY,
        );
    }

    resp
}
