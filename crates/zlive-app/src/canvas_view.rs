use std::collections::HashMap;

use egui::{
    Color32, CornerRadius, CursorIcon, Margin, Pos2, Rect, RichText, Sense, Stroke, StrokeKind,
    Vec2,
};
use uuid::Uuid;
use zlive_core::{
    CanvasKind, CropRect, Layer, LayerTransform, SnapGuides, SourceKind, StudioConfig, UndoStack,
    ViewportMode,
};
use zlive_gpu::{TEXTURE_ID_HORIZONTAL, TEXTURE_ID_VERTICAL};

use crate::icons::{IconKind, paint_icon};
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

pub struct CanvasInteractionState {
    active_drag: Option<ActiveDrag>,
    snap_guides: Option<(CanvasKind, SnapGuides)>,
    pub last_canvas_rects: HashMap<CanvasKind, Rect>,
    stage_dots_tex: Option<egui::TextureHandle>,
    zoom: f32,
    pan: Vec2,
    panning: bool,
}

impl Default for CanvasInteractionState {
    fn default() -> Self {
        Self {
            active_drag: None,
            snap_guides: None,
            last_canvas_rects: HashMap::new(),
            stage_dots_tex: None,
            zoom: 1.0,
            pan: Vec2::ZERO,
            panning: false,
        }
    }
}

pub struct CanvasAction {
    pub dirty: bool,
    pub deleted_layer_name: Option<String>,
    pub open_inspector: bool,
    pub deselected: bool,
}

impl CanvasInteractionState {
    pub fn reset_view(&mut self) {
        self.zoom = 1.0;
        self.pan = Vec2::ZERO;
        self.panning = false;
    }

    pub fn is_zoomed_or_panned(&self) -> bool {
        self.zoom > 1.001 || self.pan.length_sq() > 1.0
    }

    #[allow(clippy::too_many_arguments)]
    pub fn show_viewport(
        &mut self,
        ui: &mut egui::Ui,
        config: &mut StudioConfig,
        history: &mut UndoStack<StudioConfig>,
        active_canvas: &mut CanvasKind,
        selected_layer_id: &mut Option<String>,
        layer_sizes: &HashMap<String, [f32; 2]>,
        gpu_name: &str,
        modal_open: bool,
    ) -> CanvasAction {
        let mut dirty = false;
        let mut deleted_layer_name: Option<String> = None;
        let mut open_inspector = false;
        let mut deselected = false;
        self.last_canvas_rects.clear();

        let stage_body = ui.available_rect_before_wrap();

        self.paint_subtle_stage_dots(ui, stage_body);

        if config.game_mode {
            dirty |= self.show_game_mode_banner(ui, config, gpu_name);
            return CanvasAction {
                dirty,
                deleted_layer_name,
                open_inspector: false,
                deselected: false,
            };
        }

        // Interactive zoom (Ctrl + scroll) and pan (Middle mouse or Space + drag)
        if !modal_open {
            let (hover_pos, ctrl_down, space_down, middle_down, primary_down, scroll_y, zoom_delta, delta) =
                ui.input(|i| {
                    (
                        i.pointer.hover_pos(),
                        i.modifiers.ctrl,
                        i.key_down(egui::Key::Space),
                        i.pointer.middle_down(),
                        i.pointer.primary_down(),
                        i.smooth_scroll_delta.y,
                        i.zoom_delta(),
                        i.pointer.delta(),
                    )
                });
            let pointer_in_stage = hover_pos.is_some_and(|p| stage_body.contains(p));
            let zoom_factor = if (zoom_delta - 1.0).abs() > 0.001 {
                zoom_delta
            } else if ctrl_down && scroll_y.abs() > 0.01 {
                (1.0 + scroll_y * 0.002).clamp(0.75, 1.35)
            } else {
                1.0
            };
            if pointer_in_stage && (zoom_factor - 1.0).abs() > 0.001 {
                let prev_zoom = self.zoom;
                self.zoom = (self.zoom * zoom_factor).clamp(1.0, 4.0);
                if self.zoom <= 1.001 {
                    self.zoom = 1.0;
                    self.pan = Vec2::ZERO;
                } else if let Some(p) = hover_pos {
                    let c = stage_body.center();
                    let rel = (p - c - self.pan) / prev_zoom.max(0.01);
                    self.pan = p - c - rel * self.zoom;
                }
            }
            let wants_pan = middle_down || (space_down && primary_down);
            if pointer_in_stage && wants_pan && self.active_drag.is_none() {
                self.panning = true;
            }
            if !wants_pan {
                self.panning = false;
            }
            if self.panning {
                self.pan += delta;
                ui.ctx().set_cursor_icon(CursorIcon::Grabbing);
            } else if pointer_in_stage && space_down {
                ui.ctx().set_cursor_icon(CursorIcon::Grab);
            }
            let max_pan_x = stage_body.width() * (self.zoom * 0.5).max(0.25);
            let max_pan_y = stage_body.height() * (self.zoom * 0.5).max(0.25);
            self.pan.x = self.pan.x.clamp(-max_pan_x, max_pan_x);
            self.pan.y = self.pan.y.clamp(-max_pan_y, max_pan_y);
        } else {
            self.panning = false;
        }

        let suppress_layer_drag = self.panning || ui.input(|i| i.key_down(egui::Key::Space));
        let zoom = self.zoom;
        let pan = self.pan;
        let stage_center = stage_body.center();
        let apply_view = |r: Rect| -> Rect {
            if zoom <= 1.001 && pan.length_sq() <= 0.25 {
                return r;
            }
            Rect::from_min_max(
                stage_center + (r.min - stage_center) * zoom + pan,
                stage_center + (r.max - stage_center) * zoom + pan,
            )
        };

        let avail = stage_body.shrink2(egui::vec2(32.0, 24.0));
        if avail.width() >= 60.0 && avail.height() >= 60.0 {
            ui.scope_builder(egui::UiBuilder::new().max_rect(stage_body), |ui| {
                ui.set_clip_rect(stage_body);
                match config.viewport_mode {
                    ViewportMode::Dual => {
                        let gap = 22.0;
                        let header_h = 20.0;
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

                        let h_rect = apply_view(Rect::from_min_size(
                            Pos2::new(start_x, start_y + header_h),
                            Vec2::new(h_w, canvas_h),
                        ));
                        let v_rect = apply_view(Rect::from_min_size(
                            Pos2::new(start_x + h_w + gap, start_y + header_h),
                            Vec2::new(v_w, canvas_h),
                        ));

                        let (d_h, del_h, insp_h, desel_h) = self.draw_single_canvas(
                            ui,
                            config,
                            history,
                            CanvasKind::Horizontal,
                            h_rect,
                            active_canvas,
                            selected_layer_id,
                            layer_sizes,
                            modal_open || suppress_layer_drag,
                        );
                        let (d_v, del_v, insp_v, desel_v) = self.draw_single_canvas(
                            ui,
                            config,
                            history,
                            CanvasKind::Vertical,
                            v_rect,
                            active_canvas,
                            selected_layer_id,
                            layer_sizes,
                            modal_open || suppress_layer_drag,
                        );
                        dirty |= d_h || d_v;
                        deleted_layer_name = del_h.or(del_v);
                        open_inspector |= insp_h || insp_v;
                        deselected |= desel_h || desel_v;
                        self.last_canvas_rects.insert(CanvasKind::Horizontal, h_rect);
                        self.last_canvas_rects.insert(CanvasKind::Vertical, v_rect);
                    }
                    ViewportMode::HorizontalOnly => {
                        let rect = apply_view(fit_rect_inside(
                            avail,
                            CanvasKind::Horizontal.aspect_ratio(),
                            24.0,
                        ));
                        let (d, del, insp, desel) = self.draw_single_canvas(
                            ui,
                            config,
                            history,
                            CanvasKind::Horizontal,
                            rect,
                            active_canvas,
                            selected_layer_id,
                            layer_sizes,
                            modal_open || suppress_layer_drag,
                        );
                        dirty |= d;
                        deleted_layer_name = del;
                        open_inspector |= insp;
                        deselected |= desel;
                        self.last_canvas_rects.insert(CanvasKind::Horizontal, rect);
                    }
                    ViewportMode::VerticalOnly => {
                        let rect = apply_view(fit_rect_inside(
                            avail,
                            CanvasKind::Vertical.aspect_ratio(),
                            24.0,
                        ));
                        let (d, del, insp, desel) = self.draw_single_canvas(
                            ui,
                            config,
                            history,
                            CanvasKind::Vertical,
                            rect,
                            active_canvas,
                            selected_layer_id,
                            layer_sizes,
                            modal_open || suppress_layer_drag,
                        );
                        dirty |= d;
                        deleted_layer_name = del;
                        open_inspector |= insp;
                        deselected |= desel;
                        self.last_canvas_rects.insert(CanvasKind::Vertical, rect);
                    }
                }
            });
        }

        // Discreet floating Zoom/Pan reset badge (only shown when zoomed or panned)
        if self.is_zoomed_or_panned() {
            let pill_rect = Rect::from_min_size(
                Pos2::new(stage_body.right() - 148.0, stage_body.top() + 10.0),
                Vec2::new(138.0, 26.0),
            );
            ui.scope_builder(egui::UiBuilder::new().max_rect(pill_rect), |ui| {
                egui::Frame::new()
                    .fill(theme::BG_MODAL)
                    .stroke(Stroke::new(1.0, theme::BORDER_STRONG))
                    .corner_radius(CornerRadius::same(6))
                    .inner_margin(Margin::symmetric(8, 3))
                    .show(ui, |ui| {
                        ui.horizontal_centered(|ui| {
                            ui.spacing_mut().item_spacing.x = 6.0;
                            ui.label(theme::mono(
                                format!("{:.0}%", self.zoom * 100.0),
                                10.5,
                                theme::TEXT_SECONDARY,
                            ));
                            if ui
                                .add(
                                    egui::Button::new(
                                        RichText::new("Restablecer")
                                            .size(10.5)
                                            .color(theme::TEXT_PRIMARY),
                                    )
                                    .fill(theme::BG_ELEVATED)
                                    .stroke(Stroke::NONE)
                                    .min_size(Vec2::new(0.0, 18.0)),
                                )
                                .on_hover_text("Restablecer zoom y encuadre (Ctrl+0)")
                                .clicked()
                            {
                                self.reset_view();
                            }
                        });
                    });
            });
        }

        CanvasAction {
            dirty,
            deleted_layer_name,
            open_inspector,
            deselected,
        }
    }

    fn show_game_mode_banner(
        &self,
        ui: &mut egui::Ui,
        config: &mut StudioConfig,
        gpu_name: &str,
    ) -> bool {
        let mut dirty = false;
        let gpu_label = if gpu_name.trim().is_empty() {
            "tu GPU".to_string()
        } else {
            let short = gpu_name
                .replace("NVIDIA GeForce ", "")
                .replace("AMD Radeon(TM) ", "AMD ");
            format!("tu {short}")
        };
        let avail = ui.available_rect_before_wrap();
        ui.scope_builder(egui::UiBuilder::new().max_rect(avail), |ui| {
            ui.centered_and_justified(|ui| {
                egui::Frame::new()
                    .fill(theme::BG_MODAL)
                    .stroke(Stroke::new(1.0, theme::BORDER_STRONG))
                    .corner_radius(CornerRadius::same(12))
                    .inner_margin(Margin::symmetric(32, 24))
                    .show(ui, |ui| {
                        ui.vertical_centered(|ui| {
                            let (icon_r, _) =
                                ui.allocate_exact_size(Vec2::splat(28.0), Sense::hover());
                            paint_icon(ui.painter(), icon_r, IconKind::Gamepad, theme::GAME_CYAN);
                            ui.add_space(6.0);
                            ui.label(theme::semibold("MODO JUEGO ACTIVO", 16.0, theme::GAME_CYAN));
                            ui.add_space(6.0);
                            ui.label(
                                RichText::new(format!(
                                    "Preview pausado para dejar {gpu_label} libre para el juego.\nEl motor dedicado zlive-engine sigue componiendo y grabando a 60.00 fps exactos."
                                ))
                                .size(12.0)
                                .color(theme::TEXT_SECONDARY),
                            );
                            ui.add_space(14.0);
                            if ui
                                .add(
                                    egui::Button::new(theme::semibold(
                                        "Reactivar preview 1:1",
                                        12.0,
                                        Color32::WHITE,
                                    ))
                                    .fill(theme::ACCENT)
                                    .stroke(Stroke::NONE)
                                    .min_size(Vec2::new(190.0, 32.0)),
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
        modal_open: bool,
    ) -> (bool, Option<String>, bool, bool) {
        let mut dirty = false;
        let mut deleted_layer_name: Option<String> = None;
        let mut open_inspector = false;
        let mut deselected = false;
        let is_active = *active_canvas == canvas;
        let (cw, ch) = canvas.dimensions_f32();
        let tex_id = match canvas {
            CanvasKind::Horizontal => TEXTURE_ID_HORIZONTAL,
            CanvasKind::Vertical => TEXTURE_ID_VERTICAL,
        };

        let painter = ui.painter();
        let dot_pos = Pos2::new(rect.left() + 5.0, rect.top() - 12.0);
        painter.circle_filled(
            dot_pos,
            3.5,
            if is_active {
                theme::ACCENT
            } else {
                theme::TEXT_MUTED
            },
        );
        let (title, dims) = match canvas {
            CanvasKind::Horizontal => ("Horizontal", "1920×1080"),
            CanvasKind::Vertical => ("Vertical", "1080×1920"),
        };
        let title_galley = egui::WidgetText::from(theme::semibold(
            title,
            11.5,
            if is_active {
                theme::TEXT_PRIMARY
            } else {
                theme::TEXT_SECONDARY
            },
        ))
        .into_galley(
            ui,
            Some(egui::TextWrapMode::Extend),
            f32::INFINITY,
            egui::TextStyle::Body,
        );
        let title_pos = Pos2::new(rect.left() + 14.0, rect.top() - 12.0 - title_galley.size().y * 0.5);
        let title_w = title_galley.size().x;
        painter.galley(
            title_pos,
            title_galley,
            if is_active {
                theme::TEXT_PRIMARY
            } else {
                theme::TEXT_SECONDARY
            },
        );
        painter.text(
            Pos2::new(rect.left() + 20.0 + title_w, rect.top() - 12.0),
            egui::Align2::LEFT_CENTER,
            dims,
            egui::FontId::monospace(10.5),
            theme::TEXT_MUTED,
        );

        let uv = Rect::from_min_max(Pos2::new(0.0, 0.0), Pos2::new(1.0, 1.0));
        painter.image(tex_id, rect, uv, Color32::WHITE);

        painter.rect_stroke(
            rect.expand(1.0),
            CornerRadius::same(4),
            Stroke::new(
                1.0,
                if is_active {
                    theme::BORDER_STRONG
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

        let hovered_handle = if modal_open {
            None
        } else {
            response.hover_pos().and_then(|hp| {
                selected_rect_screen.and_then(|(srect, locked)| {
                    if locked {
                        None
                    } else {
                        hit_test_handle(srect, hp)
                    }
                })
            })
        };

        if let Some(handle) = hovered_handle {
            ui.ctx().set_cursor_icon(handle_cursor(handle));
        }

        if !modal_open
            && (response.drag_started_by(egui::PointerButton::Primary)
                || response.clicked_by(egui::PointerButton::Primary))
        {
            *active_canvas = canvas;
            // Use the pointer's press origin so fast drags (>9 px on the first move frame)
            // still grab the exact resize handle the user clicked on.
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
                            .map(|l| l.transform(canvas).clone())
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
                    if selected_layer_id.is_some() {
                        deselected = true;
                    }
                    *selected_layer_id = None;
                }
            }
        }

        if !modal_open && response.double_clicked_by(egui::PointerButton::Primary) {
            *active_canvas = canvas;
            let pointer = response
                .interact_pointer_pos()
                .or_else(|| ui.input(|i| i.pointer.hover_pos()));
            if let Some(pointer) = pointer {
                let p_canvas = to_canvas(pointer);
                if let Some(layer_id) = config
                    .active_scene()
                    .and_then(|s| s.hit_test(canvas, p_canvas.x, p_canvas.y))
                {
                    *selected_layer_id = Some(layer_id);
                    open_inspector = true;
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
                    let other_transforms: Vec<LayerTransform> = config
                        .active_scene()
                        .map(|s| {
                            s.layers
                                .iter()
                                .filter(|l| l.id != drag.layer_id && l.transform(canvas).visible)
                                .map(|l| l.transform(canvas).clone())
                                .collect()
                        })
                        .unwrap_or_default();
                    if let Some(layer) = config
                        .active_scene_mut()
                        .and_then(|s| s.layer_mut(&drag.layer_id))
                    {
                        let t = layer.transform_mut(canvas);
                        *t = drag.start_transform.clone();
                        if drag.is_crop {
                            apply_crop_drag(t, drag.handle, delta);
                            self.snap_guides = None;
                        } else if drag.handle == DragHandle::Move {
                            t.x = (drag.start_transform.x + delta.x).round();
                            t.y = (drag.start_transform.y + delta.y).round();
                            let guides = if !shift {
                                t.snap_move(canvas, &other_transforms, 16.0)
                            } else {
                                SnapGuides::default()
                            };
                            self.snap_guides = Some((canvas, guides));
                        } else {
                            apply_resize_drag(t, drag.handle, delta, !shift);
                            let guides = if !shift {
                                let (sl, sr, st, sb) = handle_snap_edges(drag.handle);
                                t.snap_resize(canvas, &other_transforms, sl, sr, st, sb, 16.0)
                            } else {
                                SnapGuides::default()
                            };
                            self.snap_guides = Some((canvas, guides));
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

        if let Some((guide_canvas, guides)) = &self.snap_guides
            && *guide_canvas == canvas
        {
            let guide_stroke = Stroke::new(1.25, theme::GAME_CYAN);
            if let Some(vx) = guides.vertical_x {
                let sx = to_screen(vx, 0.0).x;
                clipped_painter.line_segment(
                    [Pos2::new(sx, rect.top()), Pos2::new(sx, rect.bottom())],
                    guide_stroke,
                );
            }
            if let Some(hy) = guides.horizontal_y {
                let sy = to_screen(0.0, hy).y;
                clipped_painter.line_segment(
                    [Pos2::new(rect.left(), sy), Pos2::new(rect.right(), sy)],
                    guide_stroke,
                );
            }
            let x_stroke = Stroke::new(1.6, theme::GAME_CYAN);
            let r = 4.5;
            for &[px, py] in &guides.snap_points {
                let sp = to_screen(px, py);
                clipped_painter.line_segment(
                    [Pos2::new(sp.x - r, sp.y - r), Pos2::new(sp.x + r, sp.y + r)],
                    x_stroke,
                );
                clipped_painter.line_segment(
                    [Pos2::new(sp.x - r, sp.y + r), Pos2::new(sp.x + r, sp.y - r)],
                    x_stroke,
                );
            }
        }

        if let Some(drag) = &self.active_drag
            && drag.canvas == canvas
            && !drag.is_crop
            && let Some(layer) = config.active_scene().and_then(|s| s.layer(&drag.layer_id))
        {
            let t = layer.transform(canvas);
            let s_min = to_screen(t.x, t.y);
            let s_max = to_screen(t.x + t.width, t.y + t.height);
            let label = format!("{} × {}", t.width.round() as i32, t.height.round() as i32);
            let galley = ui.painter().layout_no_wrap(
                label,
                egui::FontId::monospace(11.0),
                theme::TEXT_PRIMARY,
            );
            let pill_size = galley.size() + Vec2::new(12.0, 6.0);
            let pill_center_x = ((s_min.x + s_max.x) * 0.5).clamp(
                rect.left() + pill_size.x * 0.5,
                (rect.right() - pill_size.x * 0.5).max(rect.left() + pill_size.x * 0.5),
            );
            let pill_top = (s_max.y + 6.0).min(rect.bottom() - pill_size.y - 2.0);
            let pill_rect = Rect::from_min_size(
                Pos2::new(pill_center_x - pill_size.x * 0.5, pill_top),
                pill_size,
            );
            ui.painter().rect(
                pill_rect,
                CornerRadius::same(5),
                theme::BG_MODAL,
                Stroke::new(1.0, theme::GAME_CYAN),
                egui::StrokeKind::Middle,
            );
            ui.painter().galley(
                pill_rect.min + Vec2::new(6.0, 3.0),
                galley,
                theme::TEXT_PRIMARY,
            );
        }

        response.context_menu(|ui| {
            *active_canvas = canvas;
            if let Some(sel_id) = selected_layer_id.clone() {
                ui.label(RichText::new(canvas.label()).small().color(theme::TEXT_MUTED));
                ui.separator();
                if ui.button("Propiedades").clicked() {
                    open_inspector = true;
                    ui.close();
                }
                ui.separator();
                if ui.button("Ajustar al lienzo").clicked() {
                    history.push_snapshot(config.clone());
                    if let Some(layer) = config.active_scene_mut().and_then(|s| s.layer_mut(&sel_id))
                    {
                        let (sw, sh) = source_size_for_layer(layer, canvas, layer_sizes);
                        layer.transform_mut(canvas).fit_to_canvas(canvas, sw, sh);
                        dirty = true;
                    }
                    ui.close();
                }
                if ui.button("Rellenar lienzo").clicked() {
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
                if ui.button("Restablecer recorte").clicked() {
                    history.push_snapshot(config.clone());
                    if let Some(layer) = config.active_scene_mut().and_then(|s| s.layer_mut(&sel_id))
                    {
                        layer.transform_mut(canvas).crop = CropRect::default();
                        dirty = true;
                    }
                    ui.close();
                }
                ui.separator();
                if ui.button("Duplicar capa").clicked() {
                    history.push_snapshot(config.clone());
                    if let Some(scene) = config.active_scene_mut()
                        && let Some(pos) = scene.layers.iter().position(|l| l.id == sel_id)
                    {
                        let mut dup = scene.layers[pos].clone();
                        dup.id = Uuid::new_v4().to_string();
                        dup.name = format!("{} (copia)", dup.name);
                        dup.horizontal.x += 24.0;
                        dup.horizontal.y += 24.0;
                        dup.vertical.x += 24.0;
                        dup.vertical.y += 24.0;
                        let dup_id = dup.id.clone();
                        scene.layers.insert(pos + 1, dup);
                        *selected_layer_id = Some(dup_id);
                        dirty = true;
                    }
                    ui.close();
                }
                let layer_pos_and_len = config.active_scene().and_then(|s| {
                    s.layers
                        .iter()
                        .position(|l| l.id == sel_id)
                        .map(|p| (p, s.layers.len(), s.layers[p].transform(canvas).locked))
                });
                if let Some((pos, len, locked)) = layer_pos_and_len {
                    if ui
                        .add_enabled(pos + 1 < len, egui::Button::new("Subir capa"))
                        .clicked()
                    {
                        history.push_snapshot(config.clone());
                        if let Some(scene) = config.active_scene_mut() {
                            scene.layers.swap(pos, pos + 1);
                            dirty = true;
                        }
                        ui.close();
                    }
                    if ui
                        .add_enabled(pos > 0, egui::Button::new("Bajar capa"))
                        .clicked()
                    {
                        history.push_snapshot(config.clone());
                        if let Some(scene) = config.active_scene_mut() {
                            scene.layers.swap(pos, pos - 1);
                            dirty = true;
                        }
                        ui.close();
                    }
                    if ui
                        .button(if locked {
                            "Desbloquear capa"
                        } else {
                            "Bloquear capa"
                        })
                        .clicked()
                    {
                        history.push_snapshot(config.clone());
                        if let Some(layer) =
                            config.active_scene_mut().and_then(|s| s.layer_mut(&sel_id))
                        {
                            let t = layer.transform_mut(canvas);
                            t.locked = !t.locked;
                            dirty = true;
                        }
                        ui.close();
                    }
                }
                ui.separator();
                if ui
                    .button(RichText::new("Eliminar capa").color(theme::LIVE_RED))
                    .clicked()
                {
                    history.push_snapshot(config.clone());
                    if let Some(scene) = config.active_scene_mut()
                        && let Some(pos) = scene.layers.iter().position(|l| l.id == sel_id)
                    {
                        let removed = scene.layers.remove(pos);
                        deleted_layer_name = Some(removed.name);
                        *selected_layer_id = None;
                        dirty = true;
                    }
                    ui.close();
                }
            } else {
                ui.label(
                    RichText::new("Haz clic en una capa para editarla\n(Alt + tirador para recortar · Ctrl+rueda zoom)")
                        .small()
                        .color(theme::TEXT_SECONDARY),
                );
            }
        });

        (dirty, deleted_layer_name, open_inspector, deselected)
    }
    fn paint_subtle_stage_dots(&mut self, ui: &egui::Ui, rect: Rect) {
        const TILE_PX: usize = 24;
        if rect.width() <= 0.0 || rect.height() <= 0.0 {
            return;
        }
        let tex = self.stage_dots_tex.get_or_insert_with(|| {
            let mut pixels = vec![Color32::TRANSPARENT; TILE_PX * TILE_PX];
            // Soft 2x2 dot centered at (12, 12) inside the 24x24 repeating tile.
            let center_alpha = 8u8;
            let dot = Color32::from_rgba_unmultiplied(255, 255, 255, center_alpha);
            for dy in 11..=12 {
                for dx in 11..=12 {
                    pixels[dy * TILE_PX + dx] = dot;
                }
            }
            let image = egui::ColorImage::new([TILE_PX, TILE_PX], pixels);
            ui.ctx().load_texture(
                "zlive_stage_dots_tile",
                image,
                egui::TextureOptions {
                    magnification: egui::TextureFilter::Linear,
                    minification: egui::TextureFilter::Linear,
                    wrap_mode: egui::TextureWrapMode::Repeat,
                    mipmap_mode: None,
                },
            )
        });
        let uv = Rect::from_min_max(
            Pos2::ZERO,
            Pos2::new(rect.width() / TILE_PX as f32, rect.height() / TILE_PX as f32),
        );
        ui.painter().image(tex.id(), rect, uv, Color32::WHITE);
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

fn handle_snap_edges(handle: DragHandle) -> (bool, bool, bool, bool) {
    match handle {
        DragHandle::Move => (false, false, false, false),
        DragHandle::NorthWest => (true, false, true, false),
        DragHandle::North => (false, false, true, false),
        DragHandle::NorthEast => (false, true, true, false),
        DragHandle::East => (false, true, false, false),
        DragHandle::SouthEast => (false, true, false, true),
        DragHandle::South => (false, false, false, true),
        DragHandle::SouthWest => (true, false, false, true),
        DragHandle::West => (true, false, false, false),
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
