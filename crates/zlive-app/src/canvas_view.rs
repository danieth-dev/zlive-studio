use std::collections::HashMap;

use egui::{Color32, CornerRadius, CursorIcon, Margin, Pos2, Rect, RichText, Sense, Stroke, StrokeKind, Vec2};
use zlive_core::{
    CanvasKind, CropRect, Layer, LayerTransform, SnapGuides, SourceKind, StudioConfig, UndoStack,
    ViewportMode,
};
use zlive_gpu::{TEXTURE_ID_HORIZONTAL, TEXTURE_ID_VERTICAL};

use crate::theme;

pub(crate) fn source_size_for_layer(
    layer: &Layer,
    canvas: CanvasKind,
    layer_sizes: &HashMap<String, [f32; 2]>,
) -> (f32, f32) {
    if let Some(&[w, h]) = layer_sizes.get(&layer.id)
        && w > 1.0
        && h > 1.0
    {
        return (w, h);
    }
    match layer.kind {
        SourceKind::SolidColor { .. } => canvas.dimensions_f32(),
        _ => (1920.0, 1080.0),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DragHandle {
    Move,
    NorthWest,
    North,
    NorthEast,
    East,
    SouthEast,
    South,
    SouthWest,
    West,
}

#[derive(Debug, Clone)]
struct ActiveDrag {
    canvas: CanvasKind,
    layer_id: String,
    handle: DragHandle,
    is_crop: bool,
    start_pointer_canvas: Pos2,
    start_transform: LayerTransform,
}

#[derive(Default)]
pub struct CanvasInteractionState {
    active_drag: Option<ActiveDrag>,
    snap_guides: Option<(CanvasKind, SnapGuides)>,
}

pub struct CanvasAction {
    pub dirty: bool,
}

impl CanvasInteractionState {
    #[allow(clippy::too_many_arguments)]
    pub fn show_viewport(
        &mut self,
        ui: &mut egui::Ui,
        config: &mut StudioConfig,
        history: &mut UndoStack<StudioConfig>,
        active_canvas: &mut CanvasKind,
        selected_layer_id: &mut Option<String>,
        layer_sizes: &HashMap<String, [f32; 2]>,
        modal_open: bool,
    ) -> CanvasAction {
        let mut dirty = false;

        let stage_rect = ui.available_rect_before_wrap();
        paint_subtle_stage_dots(ui.painter(), stage_rect);

        if config.game_mode {
            dirty |= self.show_game_mode_banner(ui, config);
            return CanvasAction { dirty };
        }

        let avail = stage_rect.shrink2(egui::vec2(18.0, 14.0));
        if avail.width() < 60.0 || avail.height() < 60.0 {
            return CanvasAction { dirty };
        }

        let active_rect: Option<Rect> = match config.viewport_mode {
            ViewportMode::Dual => {
                let gap = 20.0;
                let header_h = 22.0;
                let max_h = (avail.height() - header_h).max(40.0);
                let ar_h = CanvasKind::Horizontal.aspect_ratio();
                let ar_v = CanvasKind::Vertical.aspect_ratio();
                let total_ar = ar_h + ar_v;

                let height_by_width = ((avail.width() - gap) / total_ar).max(40.0);
                let canvas_h = max_h.min(height_by_width);
                let h_w = canvas_h * ar_h;
                let v_w = canvas_h * ar_v;
                let total_w = h_w + gap + v_w;
                let start_x = avail.center().x - total_w * 0.5;
                let start_y = avail.center().y - (canvas_h + header_h) * 0.5;

                let h_rect = Rect::from_min_size(Pos2::new(start_x, start_y + header_h), Vec2::new(h_w, canvas_h));
                let v_rect = Rect::from_min_size(
                    Pos2::new(start_x + h_w + gap, start_y + header_h),
                    Vec2::new(v_w, canvas_h),
                );

                dirty |= self.draw_single_canvas(
                    ui,
                    config,
                    history,
                    CanvasKind::Horizontal,
                    h_rect,
                    active_canvas,
                    selected_layer_id,
                    layer_sizes,
                );
                dirty |= self.draw_single_canvas(
                    ui,
                    config,
                    history,
                    CanvasKind::Vertical,
                    v_rect,
                    active_canvas,
                    selected_layer_id,
                    layer_sizes,
                );
                Some(if *active_canvas == CanvasKind::Horizontal {
                    h_rect
                } else {
                    v_rect
                })
            }
            ViewportMode::HorizontalOnly => {
                let rect = fit_rect_inside(avail, CanvasKind::Horizontal.aspect_ratio(), 22.0);
                dirty |= self.draw_single_canvas(
                    ui,
                    config,
                    history,
                    CanvasKind::Horizontal,
                    rect,
                    active_canvas,
                    selected_layer_id,
                    layer_sizes,
                );
                Some(rect)
            }
            ViewportMode::VerticalOnly => {
                let rect = fit_rect_inside(avail, CanvasKind::Vertical.aspect_ratio(), 22.0);
                dirty |= self.draw_single_canvas(
                    ui,
                    config,
                    history,
                    CanvasKind::Vertical,
                    rect,
                    active_canvas,
                    selected_layer_id,
                    layer_sizes,
                );
                Some(rect)
            }
        };

        // Contextual floating action HUD pill at bottom-center of active canvas when a layer is selected
        if !modal_open
            && let (Some(canvas_rect), Some(sel_id)) = (active_rect, selected_layer_id.clone())
            && canvas_rect.width() > 260.0
        {
            dirty |= self.show_floating_layer_hud(
                ui.ctx(),
                config,
                history,
                *active_canvas,
                &sel_id,
                canvas_rect,
                layer_sizes,
            );
        }

        CanvasAction { dirty }
    }

    #[allow(clippy::too_many_arguments)]
    fn show_floating_layer_hud(
        &self,
        ctx: &egui::Context,
        config: &mut StudioConfig,
        history: &mut UndoStack<StudioConfig>,
        canvas: CanvasKind,
        layer_id: &str,
        canvas_rect: Rect,
        layer_sizes: &HashMap<String, [f32; 2]>,
    ) -> bool {
        let mut dirty = false;
        let Some((layer_name, cur_sharpness)) = config
            .active_scene()
            .and_then(|s| s.layer(layer_id))
            .map(|l| (l.name.clone(), l.transform(canvas).style.sharpness))
        else {
            return false;
        };

        let anchor_pos = Pos2::new(canvas_rect.center().x, canvas_rect.bottom() - 12.0);
        egui::Area::new(egui::Id::unique("zlive_floating_layer_hud"))
            .order(egui::Order::Middle)
            .pivot(egui::Align2::CENTER_BOTTOM)
            .fixed_pos(anchor_pos)
            .show(ctx, |ui| {
                egui::Frame::new()
                    .fill(Color32::from_rgba_unmultiplied(12, 14, 21, 232))
                    .stroke(Stroke::new(1.0, theme::BORDER_STRONG))
                    .corner_radius(CornerRadius::same(20))
                    .inner_margin(Margin::symmetric(10, 4))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 4.0;
                            let short_name: String = if layer_name.chars().count() > 20 {
                                format!("{}…", layer_name.chars().take(19).collect::<String>())
                            } else {
                                layer_name.clone()
                            };
                            ui.label(RichText::new(short_name).size(11.0).color(theme::TEXT_SECONDARY));
                            ui.label(RichText::new("|").size(11.0).color(theme::BORDER_STRONG));

                            if hud_pill_btn(ui, "Ajustar", false).clicked() {
                                history.push_snapshot(config.clone());
                                if let Some(l) =
                                    config.active_scene_mut().and_then(|s| s.layer_mut(layer_id))
                                {
                                    let (sw, sh) = source_size_for_layer(l, canvas, layer_sizes);
                                    l.transform_mut(canvas).fit_to_canvas(canvas, sw, sh);
                                    dirty = true;
                                }
                            }
                            if hud_pill_btn(ui, "Rellenar", false).clicked() {
                                history.push_snapshot(config.clone());
                                if let Some(l) =
                                    config.active_scene_mut().and_then(|s| s.layer_mut(layer_id))
                                {
                                    let (sw, sh) = source_size_for_layer(l, canvas, layer_sizes);
                                    l.transform_mut(canvas).fill_canvas(canvas, sw, sh);
                                    dirty = true;
                                }
                            }
                            if hud_pill_btn(ui, "Centrar", false).clicked() {
                                history.push_snapshot(config.clone());
                                if let Some(l) =
                                    config.active_scene_mut().and_then(|s| s.layer_mut(layer_id))
                                {
                                    l.transform_mut(canvas).center_on(canvas);
                                    dirty = true;
                                }
                            }
                            let cas_on = cur_sharpness > 0.05;
                            let cas_label = if cas_on {
                                format!("CAS {:.0}%", cur_sharpness * 100.0)
                            } else {
                                "CAS Off".to_string()
                            };
                            if hud_pill_btn(ui, &cas_label, cas_on).clicked() {
                                history.push_snapshot(config.clone());
                                if let Some(l) =
                                    config.active_scene_mut().and_then(|s| s.layer_mut(layer_id))
                                {
                                    l.transform_mut(canvas).style.sharpness =
                                        if cas_on { 0.0 } else { 0.35 };
                                    dirty = true;
                                }
                            }
                            if hud_pill_btn(ui, "Reset Crop", false).clicked() {
                                history.push_snapshot(config.clone());
                                if let Some(l) =
                                    config.active_scene_mut().and_then(|s| s.layer_mut(layer_id))
                                {
                                    l.transform_mut(canvas).crop = CropRect::default();
                                    dirty = true;
                                }
                            }
                        });
                    });
            });

        dirty
    }

    fn show_game_mode_banner(&self, ui: &mut egui::Ui, config: &mut StudioConfig) -> bool {
        let mut dirty = false;
        let avail = ui.available_rect_before_wrap();
        ui.scope_builder(egui::UiBuilder::new().max_rect(avail), |ui| {
            ui.centered_and_justified(|ui| {
                egui::Frame::new()
                    .fill(theme::BG_PANEL)
                    .stroke(Stroke::new(1.0, theme::GAME_CYAN))
                    .corner_radius(CornerRadius::same(12))
                    .inner_margin(Margin::symmetric(28, 22))
                    .show(ui, |ui| {
                        ui.vertical_centered(|ui| {
                            ui.label(
                                RichText::new("MODO JUEGO ACTIVO")
                                    .size(16.0)
                                    .strong()
                                    .color(theme::GAME_CYAN),
                            );
                            ui.add_space(6.0);
                            ui.label(
                                RichText::new(
                                    "Preview pausado para dejar tu RTX 2060 libre para el juego.\nEl hilo dedicado zlive-engine sigue grabando a 60.00 fps exactos.",
                                )
                                .color(theme::TEXT_SECONDARY),
                            );
                            ui.add_space(12.0);
                            if ui
                                .add(
                                    egui::Button::new(
                                        RichText::new("Reactivar preview 1:1").color(theme::TEXT_PRIMARY),
                                    )
                                    .fill(theme::BG_ELEVATED),
                                )
                                .clicked()
                            {
                                config.game_mode = false;
                                dirty = true;
                            }
                        });
                    });
            });
        });
        dirty
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_single_canvas(
        &mut self,
        ui: &mut egui::Ui,
        config: &mut StudioConfig,
        history: &mut UndoStack<StudioConfig>,
        canvas: CanvasKind,
        rect: Rect,
        active_canvas: &mut CanvasKind,
        selected_layer_id: &mut Option<String>,
        layer_sizes: &HashMap<String, [f32; 2]>,
    ) -> bool {
        let mut dirty = false;
        let is_active = *active_canvas == canvas;
        let (cw, ch) = canvas.dimensions_f32();
        let tex_id = match canvas {
            CanvasKind::Horizontal => TEXTURE_ID_HORIZONTAL,
            CanvasKind::Vertical => TEXTURE_ID_VERTICAL,
        };

        let painter = ui.painter();
        let dot_pos = Pos2::new(rect.left() + 5.0, rect.top() - 11.0);
        painter.circle_filled(
            dot_pos,
            3.5,
            if is_active {
                theme::ACCENT
            } else {
                theme::TEXT_MUTED
            },
        );
        let caption = match canvas {
            CanvasKind::Horizontal => "Horizontal · 1920×1080",
            CanvasKind::Vertical => "Vertical · 1080×1920",
        };
        painter.text(
            Pos2::new(rect.left() + 14.0, rect.top() - 11.0),
            egui::Align2::LEFT_CENTER,
            caption,
            egui::FontId::proportional(11.5),
            if is_active {
                theme::TEXT_PRIMARY
            } else {
                theme::TEXT_SECONDARY
            },
        );

        let uv = Rect::from_min_max(Pos2::new(0.0, 0.0), Pos2::new(1.0, 1.0));
        painter.image(tex_id, rect, uv, Color32::WHITE);

        painter.rect_stroke(
            rect.expand(1.0),
            CornerRadius::same(5),
            Stroke::new(
                if is_active { 1.5 } else { 1.0 },
                if is_active {
                    theme::ACCENT
                } else {
                    theme::BORDER_SUBTLE
                },
            ),
            StrokeKind::Outside,
        );

        let response = ui.interact(
            rect.expand(10.0),
            ui.scope_id().with(("canvas_viewport", canvas)),
            Sense::click_and_drag(),
        );

        let to_screen = |cx: f32, cy: f32| -> Pos2 {
            Pos2::new(
                rect.left() + (cx / cw) * rect.width(),
                rect.top() + (cy / ch) * rect.height(),
            )
        };
        let to_canvas = |pos: Pos2| -> Pos2 {
            Pos2::new(
                ((pos.x - rect.left()) / rect.width()) * cw,
                ((pos.y - rect.top()) / rect.height()) * ch,
            )
        };

        let selected_rect_screen = selected_layer_id.as_ref().and_then(|sel_id| {
            config.active_scene().and_then(|scene| {
                scene.layer(sel_id).and_then(|layer| {
                    let t = layer.transform(canvas);
                    if !t.visible {
                        return None;
                    }
                    let min = to_screen(t.x, t.y);
                    let max = to_screen(t.x + t.width, t.y + t.height);
                    Some((Rect::from_min_max(min, max), t.locked))
                })
            })
        });

        let hovered_handle = response.hover_pos().and_then(|hp| {
            selected_rect_screen.and_then(|(srect, locked)| {
                if locked {
                    None
                } else {
                    hit_test_handle(srect, hp)
                }
            })
        });

        if let Some(handle) = hovered_handle {
            ui.ctx().set_cursor_icon(handle_cursor(handle));
        }

        if response.drag_started_by(egui::PointerButton::Primary)
            || response.clicked_by(egui::PointerButton::Primary)
        {
            *active_canvas = canvas;
            // Use the pointer's press origin so fast drags (>9 px on the first move frame)
            // still grab the exact resize handle the user clicked on!
            let press_pos = ui
                .input(|i| i.pointer.press_origin())
                .or_else(|| response.interact_pointer_pos());
            if let Some(pointer) = press_pos {
                let mut started_handle = None;
                if let (Some(sel_id), Some((srect, locked))) =
                    (selected_layer_id.as_ref(), selected_rect_screen)
                    && !locked
                    && let Some(h) = hit_test_handle(srect, pointer)
                {
                    started_handle = Some((sel_id.clone(), h));
                }

                let p_canvas = to_canvas(pointer);
                let picked = started_handle.or_else(|| {
                    config
                        .active_scene()
                        .and_then(|s| s.hit_test(canvas, p_canvas.x, p_canvas.y))
                        .map(|id| (id, DragHandle::Move))
                });

                if let Some((layer_id, handle)) = picked {
                    *selected_layer_id = Some(layer_id.clone());
                    if response.drag_started_by(egui::PointerButton::Primary)
                        && let Some(start_transform) = config
                            .active_scene()
                            .and_then(|s| s.layer(&layer_id))
                            .map(|l| *l.transform(canvas))
                    {
                        history.begin_transaction(config);
                        let is_crop = ui.input(|i| i.modifiers.alt) && handle != DragHandle::Move;
                        self.active_drag = Some(ActiveDrag {
                            canvas,
                            layer_id,
                            handle,
                            is_crop,
                            start_pointer_canvas: p_canvas,
                            start_transform,
                        });
                    }
                } else if response.clicked_by(egui::PointerButton::Primary) {
                    *selected_layer_id = None;
                }
            }
        }

        if let Some(drag) = self.active_drag.clone()
            && drag.canvas == canvas
        {
            if response.dragged_by(egui::PointerButton::Primary) {
                if let Some(pointer) = response.interact_pointer_pos() {
                    let cur = to_canvas(pointer);
                    let delta = cur - drag.start_pointer_canvas;
                    let shift = ui.input(|i| i.modifiers.shift);
                    if let Some(layer) = config
                        .active_scene_mut()
                        .and_then(|s| s.layer_mut(&drag.layer_id))
                    {
                        let t = layer.transform_mut(canvas);
                        *t = drag.start_transform;
                        if drag.is_crop {
                            apply_crop_drag(t, drag.handle, delta);
                            self.snap_guides = None;
                        } else if drag.handle == DragHandle::Move {
                            t.x = (drag.start_transform.x + delta.x).round();
                            t.y = (drag.start_transform.y + delta.y).round();
                            let guides = if !shift {
                                t.snap_to_canvas(canvas, 16.0)
                            } else {
                                SnapGuides {
                                    vertical_x: None,
                                    horizontal_y: None,
                                }
                            };
                            self.snap_guides = Some((canvas, guides));
                        } else {
                            apply_resize_drag(t, drag.handle, delta, !shift);
                            self.snap_guides = None;
                        }
                        dirty = true;
                    }
                }
            } else {
                history.commit_transaction(config);
                self.active_drag = None;
                self.snap_guides = None;
            }
        }

        let clipped_painter = ui.painter().with_clip_rect(rect.expand(8.0));
        if let Some((srect, locked)) = selected_rect_screen {
            let is_cropping = self
                .active_drag
                .as_ref()
                .is_some_and(|d| d.canvas == canvas && d.is_crop);
            let box_color = if is_cropping {
                theme::WARN_AMBER
            } else if locked {
                theme::TEXT_MUTED
            } else if is_active {
                theme::ACCENT
            } else {
                theme::ACCENT_TEXT
            };

            clipped_painter.rect_stroke(
                srect,
                CornerRadius::ZERO,
                Stroke::new(1.5, box_color),
                StrokeKind::Outside,
            );

            if !locked && is_active {
                for (_, pos) in handle_positions(srect) {
                    let hrect = Rect::from_center_size(pos, Vec2::splat(8.0));
                    clipped_painter.rect_filled(hrect, CornerRadius::same(2), theme::BG_CANVAS);
                    clipped_painter.rect_stroke(
                        hrect,
                        CornerRadius::same(2),
                        Stroke::new(1.5, box_color),
                        StrokeKind::Outside,
                    );
                }
            }
        }

        if let Some((guide_canvas, guides)) = self.snap_guides
            && guide_canvas == canvas
        {
            if let Some(vx) = guides.vertical_x {
                let sx = to_screen(vx, 0.0).x;
                painter.line_segment(
                    [Pos2::new(sx, rect.top()), Pos2::new(sx, rect.bottom())],
                    Stroke::new(1.0, theme::GAME_CYAN),
                );
            }
            if let Some(hy) = guides.horizontal_y {
                let sy = to_screen(0.0, hy).y;
                painter.line_segment(
                    [Pos2::new(rect.left(), sy), Pos2::new(rect.right(), sy)],
                    Stroke::new(1.0, theme::GAME_CYAN),
                );
            }
        }

        response.context_menu(|ui| {
            *active_canvas = canvas;
            if let Some(sel_id) = selected_layer_id.clone() {
                ui.label(RichText::new(canvas.label()).small().color(theme::TEXT_MUTED));
                ui.separator();
                if ui.button("Ajustar al lienzo (Fit)").clicked() {
                    history.push_snapshot(config.clone());
                    if let Some(layer) = config.active_scene_mut().and_then(|s| s.layer_mut(&sel_id))
                    {
                        let (sw, sh) = source_size_for_layer(layer, canvas, layer_sizes);
                        layer.transform_mut(canvas).fit_to_canvas(canvas, sw, sh);
                        dirty = true;
                    }
                    ui.close();
                }
                if ui.button("Rellenar lienzo (Cover / Fill)").clicked() {
                    history.push_snapshot(config.clone());
                    if let Some(layer) = config.active_scene_mut().and_then(|s| s.layer_mut(&sel_id))
                    {
                        let (sw, sh) = source_size_for_layer(layer, canvas, layer_sizes);
                        layer.transform_mut(canvas).fill_canvas(canvas, sw, sh);
                        dirty = true;
                    }
                    ui.close();
                }
                if ui.button("Centrar capa").clicked() {
                    history.push_snapshot(config.clone());
                    if let Some(layer) = config.active_scene_mut().and_then(|s| s.layer_mut(&sel_id))
                    {
                        layer.transform_mut(canvas).center_on(canvas);
                        dirty = true;
                    }
                    ui.close();
                }
                if ui.button("Restablecer recorte (Crop)").clicked() {
                    history.push_snapshot(config.clone());
                    if let Some(layer) = config.active_scene_mut().and_then(|s| s.layer_mut(&sel_id))
                    {
                        layer.transform_mut(canvas).crop = CropRect::default();
                        dirty = true;
                    }
                    ui.close();
                }
            } else {
                ui.label(
                    RichText::new("Haz clic en una capa para editarla\n(Alt + tirador para recortar)")
                        .small()
                        .color(theme::TEXT_SECONDARY),
                );
            }
        });

        dirty
    }
}

fn hud_pill_btn(ui: &mut egui::Ui, label: &str, active: bool) -> egui::Response {
    ui.add(
        egui::Button::new(
            RichText::new(label).size(11.0).color(if active {
                theme::ACCENT_TEXT
            } else {
                theme::TEXT_PRIMARY
            }),
        )
        .fill(if active {
            theme::ACCENT_SOFT
        } else {
            Color32::TRANSPARENT
        })
        .stroke(Stroke::NONE)
        .corner_radius(CornerRadius::same(12)),
    )
}

fn paint_subtle_stage_dots(painter: &egui::Painter, rect: Rect) {
    let step = 22.0;
    let dot_col = Color32::from_rgba_unmultiplied(255, 255, 255, 10);
    let mut y = rect.top() + 11.0;
    while y < rect.bottom() {
        let mut x = rect.left() + 11.0;
        while x < rect.right() {
            painter.circle_filled(Pos2::new(x, y), 0.9, dot_col);
            x += step;
        }
        y += step;
    }
}

fn fit_rect_inside(avail: Rect, aspect: f32, header_h: f32) -> Rect {
    let max_h = (avail.height() - header_h).max(40.0);
    let max_w = avail.width().max(40.0);
    let (w, h) = if max_w / max_h > aspect {
        (max_h * aspect, max_h)
    } else {
        (max_w, max_w / aspect)
    };
    let top_left = Pos2::new(
        avail.center().x - w * 0.5,
        avail.center().y - (h + header_h) * 0.5 + header_h,
    );
    Rect::from_min_size(top_left, Vec2::new(w, h))
}

fn handle_positions(r: Rect) -> [(DragHandle, Pos2); 8] {
    [
        (DragHandle::NorthWest, r.left_top()),
        (DragHandle::North, Pos2::new(r.center().x, r.top())),
        (DragHandle::NorthEast, r.right_top()),
        (DragHandle::East, Pos2::new(r.right(), r.center().y)),
        (DragHandle::SouthEast, r.right_bottom()),
        (DragHandle::South, Pos2::new(r.center().x, r.bottom())),
        (DragHandle::SouthWest, r.left_bottom()),
        (DragHandle::West, Pos2::new(r.left(), r.center().y)),
    ]
}

fn hit_test_handle(r: Rect, pointer: Pos2) -> Option<DragHandle> {
    let radius = 9.0;
    for (handle, pos) in handle_positions(r) {
        if pointer.distance(pos) <= radius {
            return Some(handle);
        }
    }
    None
}

fn handle_cursor(handle: DragHandle) -> CursorIcon {
    match handle {
        DragHandle::Move => CursorIcon::Grab,
        DragHandle::NorthWest | DragHandle::SouthEast => CursorIcon::ResizeNwSe,
        DragHandle::NorthEast | DragHandle::SouthWest => CursorIcon::ResizeNeSw,
        DragHandle::North | DragHandle::South => CursorIcon::ResizeVertical,
        DragHandle::East | DragHandle::West => CursorIcon::ResizeHorizontal,
    }
}

fn apply_resize_drag(t: &mut LayerTransform, handle: DragHandle, delta: Vec2, keep_aspect: bool) {
    let min_size = 32.0;
    let orig_w = t.width.max(min_size);
    let orig_h = t.height.max(min_size);
    let aspect = orig_w / orig_h;

    let mut left = t.x;
    let mut right = t.x + orig_w;
    let mut top = t.y;
    let mut bottom = t.y + orig_h;

    match handle {
        DragHandle::East => right = (right + delta.x).max(left + min_size),
        DragHandle::West => left = (left + delta.x).min(right - min_size),
        DragHandle::South => bottom = (bottom + delta.y).max(top + min_size),
        DragHandle::North => top = (top + delta.y).min(bottom - min_size),
        DragHandle::SouthEast => {
            right = (right + delta.x).max(left + min_size);
            bottom = if keep_aspect {
                top + (right - left) / aspect
            } else {
                (bottom + delta.y).max(top + min_size)
            };
        }
        DragHandle::NorthWest => {
            left = (left + delta.x).min(right - min_size);
            top = if keep_aspect {
                bottom - (right - left) / aspect
            } else {
                (top + delta.y).min(bottom - min_size)
            };
        }
        DragHandle::NorthEast => {
            right = (right + delta.x).max(left + min_size);
            top = if keep_aspect {
                bottom - (right - left) / aspect
            } else {
                (top + delta.y).min(bottom - min_size)
            };
        }
        DragHandle::SouthWest => {
            left = (left + delta.x).min(right - min_size);
            bottom = if keep_aspect {
                top + (right - left) / aspect
            } else {
                (bottom + delta.y).max(top + min_size)
            };
        }
        DragHandle::Move => {}
    }

    t.x = left.round();
    t.y = top.round();
    t.width = (right - left).max(min_size).round();
    t.height = (bottom - top).max(min_size).round();
}

fn apply_crop_drag(t: &mut LayerTransform, handle: DragHandle, delta: Vec2) {
    let w = t.width.max(32.0);
    let h = t.height.max(32.0);
    let dx_norm = delta.x / w;
    let dy_norm = delta.y / h;

    match handle {
        DragHandle::West | DragHandle::NorthWest | DragHandle::SouthWest => {
            let next_left = (t.crop.left + dx_norm).clamp(0.0, (0.9 - t.crop.right).max(0.0));
            let shift_px = (next_left - t.crop.left) * w;
            t.crop.left = next_left;
            t.x += shift_px;
            t.width = (t.width - shift_px).max(32.0);
        }
        DragHandle::East | DragHandle::NorthEast | DragHandle::SouthEast => {
            let next_right = (t.crop.right - dx_norm).clamp(0.0, (0.9 - t.crop.left).max(0.0));
            let shrink_px = (next_right - t.crop.right) * w;
            t.crop.right = next_right;
            t.width = (t.width - shrink_px).max(32.0);
        }
        _ => {}
    }

    match handle {
        DragHandle::North | DragHandle::NorthWest | DragHandle::NorthEast => {
            let next_top = (t.crop.top + dy_norm).clamp(0.0, (0.9 - t.crop.bottom).max(0.0));
            let shift_px = (next_top - t.crop.top) * h;
            t.crop.top = next_top;
            t.y += shift_px;
            t.height = (t.height - shift_px).max(32.0);
        }
        DragHandle::South | DragHandle::SouthWest | DragHandle::SouthEast => {
            let next_bottom = (t.crop.bottom - dy_norm).clamp(0.0, (0.9 - t.crop.top).max(0.0));
            let shrink_px = (next_bottom - t.crop.bottom) * h;
            t.crop.bottom = next_bottom;
            t.height = (t.height - shrink_px).max(32.0);
        }
        _ => {}
    }
    t.crop = t.crop.clamped();
}
