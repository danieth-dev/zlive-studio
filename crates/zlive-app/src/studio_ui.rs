use std::collections::HashMap;
use std::sync::mpsc;

use egui::{Color32, CornerRadius, Margin, Rect, RichText, Stroke, Vec2};
use egui_dock::{DockArea, DockState, TabViewer};
use uuid::Uuid;
use zlive_audio::{AudioAppInfo, AudioDeviceInfo, AudioEngine};
use zlive_capture::{DisplayInfo, WindowInfo, probe_image_dimensions};
use zlive_core::{
    AudioChannelConfig, AudioSourceKind, CanvasKind, CropRect, DestinationConfig, EngineTelemetry,
    Layer, PlatformKind, RecordMode, Scene, SourceKind, StudioConfig, TransitionKind, UndoStack,
    VideoCodec, ViewportMode,
};
use zlive_encode::RecordingStats;
use zlive_stream::{
    DestinationConnectionState, ParsedRtmpUrl, PublishMetadata, RtmpClient, StreamStats,
};

use crate::canvas_view::CanvasInteractionState;
use crate::dock::{
    StudioPane, default_dock_state, is_pane_open, load_dock_state, obsidian_dock_style,
    toggle_pane,
};
use crate::theme;

#[derive(Default)]
pub struct UiSignals {
    pub config_dirty: bool,
    pub audio_channels_dirty: bool,
    pub scene_switched_fade_ms: Option<u32>,
    pub refresh_capture_sources: bool,
    pub refresh_audio_apps: bool,
    pub refresh_audio_devices: bool,
    pub toggle_recording: bool,
    pub toggle_streaming: bool,
    pub open_recordings_folder: bool,
    pub open_logs_folder: bool,
    pub confirm_force_close: bool,
}

pub enum DestTestState {
    Running {
        rx: mpsc::Receiver<Result<std::time::Duration, String>>,
    },
    Ok(std::time::Duration),
    Err(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InspectorTab {
    Transform,
    Style,
    Crop,
}

pub struct StudioUiState {
    pub active_canvas: CanvasKind,
    pub selected_layer_id: Option<String>,
    pub dock_state: DockState<StudioPane>,
    pub last_pane_rects: HashMap<StudioPane, Rect>,
    pub inspector_tab: InspectorTab,
    pub show_settings: bool,
    pub show_add_source_modal: bool,
    pub show_add_audio_app_modal: bool,
    pub audio_app_search: String,
    pub editing_dest_id: Option<String>,
    pub show_close_confirm: bool,
    pub status_banner: Option<String>,
    pub canvas_interaction: CanvasInteractionState,
    inspector_dragging: bool,
    dest_show_key: bool,
    dest_test_state: Option<DestTestState>,
    renaming_scene_id: Option<String>,
    renaming_layer_id: Option<String>,
    rename_buffer: String,
    rename_needs_focus: bool,
    dock_layout_dirty: bool,
}

impl Default for StudioUiState {
    fn default() -> Self {
        Self {
            active_canvas: CanvasKind::Horizontal,
            selected_layer_id: None,
            dock_state: default_dock_state(),
            last_pane_rects: HashMap::new(),
            inspector_tab: InspectorTab::Transform,
            show_settings: false,
            show_add_source_modal: false,
            show_add_audio_app_modal: false,
            audio_app_search: String::new(),
            editing_dest_id: None,
            show_close_confirm: false,
            status_banner: None,
            canvas_interaction: CanvasInteractionState::default(),
            inspector_dragging: false,
            dest_show_key: false,
            dest_test_state: None,
            renaming_scene_id: None,
            renaming_layer_id: None,
            rename_buffer: String::new(),
            rename_needs_focus: false,
            dock_layout_dirty: false,
        }
    }
}

impl StudioUiState {
    pub fn from_config(config: &StudioConfig) -> Self {
        Self {
            dock_state: load_dock_state(config),
            ..Self::default()
        }
    }

    pub fn reset_dock_layout(&mut self) {
        self.dock_state = default_dock_state();
        self.dock_layout_dirty = true;
    }

    #[allow(clippy::too_many_arguments)]
    pub fn render(
        &mut self,
        ui: &mut egui::Ui,
        config: &mut StudioConfig,
        history: &mut UndoStack<StudioConfig>,
        displays: &[DisplayInfo],
        windows: &[WindowInfo],
        layer_sizes: &HashMap<String, [f32; 2]>,
        audio_engine: &AudioEngine,
        audio_apps: &[AudioAppInfo],
        microphones: &[AudioDeviceInfo],
        recording_stats: &RecordingStats,
        stream_stats: &StreamStats,
        telemetry: &EngineTelemetry,
    ) -> UiSignals {
        let mut signals = UiSignals::default();

        let modal_open = self.show_add_source_modal
            || self.show_add_audio_app_modal
            || self.editing_dest_id.is_some()
            || self.show_settings
            || self.show_close_confirm;

        self.handle_keyboard_shortcuts(ui, config, history, modal_open, &mut signals);

        // 1. Top Broadcast Command Bar (44 px)
        egui::Panel::top("zlive_top_bar")
            .exact_size(44.0)
            .frame(
                egui::Frame::new()
                    .fill(theme::BG_PANEL)
                    .stroke(Stroke::new(1.0, theme::BORDER_SUBTLE))
                    .inner_margin(Margin::symmetric(12, 6)),
            )
            .show(ui, |ui| {
                self.draw_top_bar(
                    ui,
                    config,
                    history,
                    recording_stats,
                    stream_stats,
                    telemetry,
                    &mut signals,
                );
            });

        // 2. OBS-Style Dockable, Resizable, Movable & Floatable Workspace
        self.last_pane_rects.clear();
        let inspector_visible = is_pane_open(&self.dock_state, StudioPane::Inspector);
        if !inspector_visible && self.inspector_dragging {
            history.commit_transaction(config);
            self.inspector_dragging = false;
        }

        let dock_style = obsidian_dock_style(ui.style());
        let pointer_released = ui.input(|i| i.pointer.any_released());
        let mut dock_state =
            std::mem::replace(&mut self.dock_state, DockState::new(vec![]));

        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(theme::BG_CANVAS))
            .show(ui, |ui| {
                let dock_bounds = ui.max_rect();
                let mut viewer = StudioTabViewer {
                    state: self,
                    config,
                    history,
                    layer_sizes,
                    audio_engine,
                    recording_stats,
                    stream_stats,
                    telemetry,
                    signals: &mut signals,
                    modal_open,
                };
                DockArea::new(&mut dock_state)
                    .id(egui::Id::unique("zlive_studio_dock"))
                    .style(dock_style)
                    .draggable_tabs(!viewer.config.dock_locked)
                    .draggable_separator_junctions(!viewer.config.dock_locked)
                    .show_close_buttons(!viewer.config.dock_locked)
                    .show_leaf_collapse_buttons(false)
                    .show_leaf_close_all_buttons(!viewer.config.dock_locked)
                    .tab_context_menus(!viewer.config.dock_locked)
                    .window_bounds(dock_bounds)
                    .show_inside(ui, &mut viewer);
            });

        self.dock_state = dock_state;

        // Persist dock layout on menu actions or after releasing any drag/resize gesture.
        if (self.dock_layout_dirty || pointer_released)
            && let Ok(serialized) = serde_json::to_value(&self.dock_state)
        {
            self.dock_layout_dirty = false;
            if config.dock_layout.as_ref() != Some(&serialized) {
                config.dock_layout = Some(serialized);
                signals.config_dirty = true;
            }
        }

        // 6. Native egui::Modal overlays (backdrop stays strictly BEHIND modal card)
        if self.show_add_source_modal {
            self.draw_add_source_modal(ui.ctx(), config, history, displays, windows, &mut signals);
        }
        if self.show_add_audio_app_modal {
            self.draw_add_audio_app_modal(ui.ctx(), config, audio_apps, &mut signals);
        }
        if self.editing_dest_id.is_some() {
            self.draw_destination_modal(ui.ctx(), config, history, stream_stats.active, &mut signals);
        }
        if self.show_settings {
            self.draw_settings_modal(ui.ctx(), config, history, microphones, telemetry, &mut signals);
        }
        if self.show_close_confirm {
            self.draw_close_confirm_modal(
                ui.ctx(),
                stream_stats.active,
                recording_stats.active,
                &mut signals,
            );
        }

        signals
    }

    fn handle_keyboard_shortcuts(
        &mut self,
        ui: &mut egui::Ui,
        config: &mut StudioConfig,
        history: &mut UndoStack<StudioConfig>,
        modal_open: bool,
        signals: &mut UiSignals,
    ) {
        if modal_open || ui.ctx().egui_wants_keyboard_input() {
            return;
        }
        ui.input(|i| {
            let ctrl = i.modifiers.ctrl;
            let shift = i.modifiers.shift;
            if ctrl && i.key_pressed(egui::Key::Z) && !shift {
                if history.undo(config) {
                    signals.config_dirty = true;
                }
            } else if ctrl && (i.key_pressed(egui::Key::Y) || (shift && i.key_pressed(egui::Key::Z)))
            {
                if history.redo(config) {
                    signals.config_dirty = true;
                }
            } else if i.key_pressed(egui::Key::Delete)
                && let Some(sel_id) = self.selected_layer_id.clone()
            {
                history.push_snapshot(config.clone());
                if let Some(scene) = config.active_scene_mut() {
                    scene.layers.retain(|l| l.id != sel_id);
                    self.selected_layer_id = None;
                    signals.config_dirty = true;
                }
            } else if let Some(sel_id) = self.selected_layer_id.clone() {
                let step = if shift { 10.0 } else { 1.0 };
                let mut dx = 0.0;
                let mut dy = 0.0;
                if i.key_pressed(egui::Key::ArrowLeft) {
                    dx -= step;
                }
                if i.key_pressed(egui::Key::ArrowRight) {
                    dx += step;
                }
                if i.key_pressed(egui::Key::ArrowUp) {
                    dy -= step;
                }
                if i.key_pressed(egui::Key::ArrowDown) {
                    dy += step;
                }
                if (dx != 0.0 || dy != 0.0)
                    && let Some(layer) = config.active_scene_mut().and_then(|s| s.layer_mut(&sel_id))
                {
                    let t = layer.transform_mut(self.active_canvas);
                    if !t.locked {
                        t.x += dx;
                        t.y += dy;
                        signals.config_dirty = true;
                    }
                }
            }
        });
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_top_bar(
        &mut self,
        ui: &mut egui::Ui,
        config: &mut StudioConfig,
        history: &mut UndoStack<StudioConfig>,
        recording_stats: &RecordingStats,
        stream_stats: &StreamStats,
        telemetry: &EngineTelemetry,
        signals: &mut UiSignals,
    ) {
        ui.horizontal_centered(|ui| {
            // Left: OBS-style Paneles menu + Active Scene Pill
            ui.menu_button(
                RichText::new("☰ Paneles").size(12.0).color(theme::TEXT_PRIMARY),
                |ui| {
                    ui.set_min_width(210.0);
                    ui.label(
                        RichText::new("Paneles acoplables")
                            .size(11.0)
                            .strong()
                            .color(theme::TEXT_MUTED),
                    );
                    for pane in StudioPane::ALL_DOCKS {
                        let mut open = is_pane_open(&self.dock_state, pane);
                        if ui.checkbox(&mut open, pane.title()).changed() {
                            toggle_pane(&mut self.dock_state, pane);
                            self.dock_layout_dirty = true;
                        }
                    }
                    ui.separator();
                    if ui
                        .checkbox(&mut config.dock_locked, "Bloquear paneles")
                        .on_hover_text(
                            "Impide mover, desacoplar o cerrar paneles accidentalmente durante el directo",
                        )
                        .changed()
                    {
                        signals.config_dirty = true;
                    }
                    if ui.button("Restablecer diseño").clicked() {
                        self.reset_dock_layout();
                        config.dock_locked = false;
                        signals.config_dirty = true;
                        ui.close();
                    }
                },
            );

            let scene_name = config
                .active_scene()
                .map(|s| s.name.as_str())
                .unwrap_or("Sin escena");
            egui::Frame::new()
                .fill(theme::BG_ELEVATED)
                .stroke(Stroke::new(1.0, theme::BORDER_SUBTLE))
                .corner_radius(CornerRadius::same(6))
                .inner_margin(Margin::symmetric(8, 4))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        let (dot_r, _) = ui.allocate_exact_size(Vec2::splat(7.0), egui::Sense::hover());
                        ui.painter()
                            .circle_filled(dot_r.center(), 3.2, theme::ACCENT);
                        ui.label(RichText::new("ZLive").size(12.5).strong().color(theme::TEXT_PRIMARY));
                        ui.label(RichText::new("/").size(12.0).color(theme::TEXT_MUTED));
                        ui.label(RichText::new(scene_name).size(12.0).color(theme::TEXT_SECONDARY));
                    });
                });

            ui.add_space(10.0);

            // Center: Segmented Viewport Switcher
            egui::Frame::new()
                .fill(theme::BG_CANVAS)
                .stroke(Stroke::new(1.0, theme::BORDER_SUBTLE))
                .corner_radius(CornerRadius::same(7))
                .inner_margin(Margin::symmetric(3, 2))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 2.0;
                        for (mode, label) in [
                            (ViewportMode::Dual, "Doble"),
                            (ViewportMode::HorizontalOnly, "16:9"),
                            (ViewportMode::VerticalOnly, "9:16"),
                        ] {
                            let active = config.viewport_mode == mode;
                            let btn = egui::Button::new(
                                RichText::new(label).size(12.0).color(if active {
                                    theme::TEXT_PRIMARY
                                } else {
                                    theme::TEXT_SECONDARY
                                }),
                            )
                            .fill(if active {
                                theme::ACCENT_SOFT
                            } else {
                                Color32::TRANSPARENT
                            })
                            .stroke(if active {
                                Stroke::new(1.0, theme::ACCENT)
                            } else {
                                Stroke::NONE
                            });
                            if ui.add(btn).clicked() {
                                config.viewport_mode = mode;
                                match mode {
                                    ViewportMode::HorizontalOnly => {
                                        self.active_canvas = CanvasKind::Horizontal
                                    }
                                    ViewportMode::VerticalOnly => {
                                        self.active_canvas = CanvasKind::Vertical
                                    }
                                    ViewportMode::Dual => {}
                                }
                                signals.config_dirty = true;
                            }
                        }
                    });
                });

            // Gaming Mode Toggle
            let gm_active = config.game_mode;
            let gm_btn = egui::Button::new(
                RichText::new(if gm_active {
                    "Modo Juego: ON"
                } else {
                    "Modo Juego"
                })
                .size(12.0)
                .color(if gm_active {
                    theme::BG_CANVAS
                } else {
                    theme::TEXT_SECONDARY
                }),
            )
            .fill(if gm_active {
                theme::GAME_CYAN
            } else {
                theme::BG_ELEVATED
            })
            .stroke(Stroke::new(
                1.0,
                if gm_active {
                    theme::GAME_CYAN
                } else {
                    theme::BORDER_SUBTLE
                },
            ));
            if ui
                .add(gm_btn)
                .on_hover_text("Pausa el preview en ventana (< 1% GPU 3D) manteniendo la grabación a 60 fps")
                .clicked()
            {
                config.game_mode = !config.game_mode;
                signals.config_dirty = true;
            }

            if stream_stats.active {
                let any_live = stream_stats.live_count > 0;
                let any_issue = stream_stats.destinations.iter().any(|d| {
                    matches!(
                        d.state,
                        DestinationConnectionState::Reconnecting
                            | DestinationConnectionState::Error
                    )
                });
                let (bg, border, text_col) = if any_live && !any_issue {
                    (Color32::from_rgb(56, 18, 24), theme::LIVE_RED, theme::LIVE_RED)
                } else {
                    (
                        Color32::from_rgb(56, 40, 14),
                        theme::WARN_AMBER,
                        theme::WARN_AMBER,
                    )
                };
                egui::Frame::new()
                    .fill(bg)
                    .stroke(Stroke::new(1.0, border))
                    .corner_radius(CornerRadius::same(6))
                    .inner_margin(Margin::symmetric(8, 3))
                    .show(ui, |ui| {
                        let label = if any_live {
                            format!(
                                "● LIVE {} · {}/{} · {}",
                                format_duration(stream_stats.elapsed_secs),
                                stream_stats.live_count,
                                stream_stats.total_count,
                                format_kbps(stream_stats.total_kbps)
                            )
                        } else {
                            format!(
                                "◌ CONECTANDO {}/{}",
                                stream_stats.live_count, stream_stats.total_count
                            )
                        };
                        ui.label(RichText::new(label).size(11.5).strong().color(text_col));
                    });
            }

            if recording_stats.active {
                egui::Frame::new()
                    .fill(Color32::from_rgb(56, 18, 24))
                    .stroke(Stroke::new(1.0, theme::LIVE_RED))
                    .corner_radius(CornerRadius::same(6))
                    .inner_margin(Margin::symmetric(8, 3))
                    .show(ui, |ui| {
                        ui.label(
                            RichText::new(format!(
                                "● REC {}  ·  {:.1} MB",
                                format_duration(recording_stats.elapsed_secs),
                                recording_stats.bytes_written as f64 / (1024.0 * 1024.0)
                            ))
                            .size(11.5)
                            .strong()
                            .color(theme::LIVE_RED),
                        );
                    });
            }

            // Right: Hardware Telemetry Health Pill + Undo/Redo + Lock + Ajustes
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.button("Ajustes").clicked() {
                    self.show_settings = true;
                    signals.refresh_audio_devices = true;
                }

                let lock_label = if config.dock_locked { "Fijo" } else { "Libre" };
                if ui
                    .add(
                        egui::Button::new(RichText::new(lock_label).size(11.5).color(
                            if config.dock_locked {
                                theme::WARN_AMBER
                            } else {
                                theme::TEXT_SECONDARY
                            },
                        ))
                        .fill(if config.dock_locked {
                            Color32::from_rgb(56, 40, 14)
                        } else {
                            theme::BG_ELEVATED
                        })
                        .stroke(Stroke::new(
                            1.0,
                            if config.dock_locked {
                                theme::WARN_AMBER
                            } else {
                                theme::BORDER_SUBTLE
                            },
                        )),
                    )
                    .on_hover_text("Bloquear o desbloquear el movimiento/redimensionamiento de paneles")
                    .clicked()
                {
                    config.dock_locked = !config.dock_locked;
                    signals.config_dirty = true;
                }

                if ui
                    .add_enabled(history.can_redo(), egui::Button::new("↪"))
                    .on_hover_text("Rehacer (Ctrl+Y)")
                    .clicked()
                    && history.redo(config)
                {
                    signals.config_dirty = true;
                }
                if ui
                    .add_enabled(history.can_undo(), egui::Button::new("↩"))
                    .on_hover_text("Deshacer (Ctrl+Z)")
                    .clicked()
                    && history.undo(config)
                {
                    signals.config_dirty = true;
                }

                egui::Frame::new()
                    .fill(theme::BG_CANVAS)
                    .stroke(Stroke::new(1.0, theme::BORDER_SUBTLE))
                    .corner_radius(CornerRadius::same(6))
                    .inner_margin(Margin::symmetric(9, 4))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 6.0;
                            let has_warning = telemetry.dropped_frames > 0
                                || stream_stats.destinations.iter().any(|d| {
                                    matches!(
                                        d.state,
                                        DestinationConnectionState::Reconnecting
                                            | DestinationConnectionState::Error
                                    )
                                });
                            let (led_r, _) =
                                ui.allocate_exact_size(Vec2::splat(7.0), egui::Sense::hover());
                            ui.painter().circle_filled(
                                led_r.center(),
                                3.2,
                                if has_warning {
                                    theme::WARN_AMBER
                                } else {
                                    theme::OK_GREEN
                                },
                            );
                            let mut telem = format!(
                                "{:.0} fps | {:.2} ms GPU | {:.0} MB",
                                telemetry.compositor_fps,
                                telemetry.gpu_frame_ms,
                                telemetry.process_ram_mb,
                            );
                            if stream_stats.active {
                                telem.push_str(&format!(
                                    " | ↑ {}",
                                    format_kbps(telemetry.stream_kbps)
                                ));
                            }
                            if telemetry.dropped_frames > 0 {
                                telem.push_str(&format!(" | {} drop", telemetry.dropped_frames));
                            }
                            telem.push_str(&format!(" | {}", short_gpu_name(&telemetry.gpu_name)));
                            ui.label(
                                RichText::new(telem)
                                    .size(11.0)
                                    .monospace()
                                    .color(if has_warning {
                                        theme::WARN_AMBER
                                    } else {
                                        theme::TEXT_SECONDARY
                                    }),
                            );
                        });
                    });
            });
        });
    }

    fn draw_scenes_pane(
        &mut self,
        ui: &mut egui::Ui,
        config: &mut StudioConfig,
        history: &mut UndoStack<StudioConfig>,
        signals: &mut UiSignals,
    ) {
        ui.horizontal(|ui| {
            ui.label(RichText::new("ESCENAS").size(10.5).strong().color(theme::TEXT_MUTED));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.small_button("+").on_hover_text("Nueva escena").clicked() {
                    history.push_snapshot(config.clone());
                    let idx = config.scenes.len() + 1;
                    let scene = Scene::new(format!("Escena {idx}"), vec![]);
                    let new_id = scene.id.clone();
                    config.scenes.push(scene);
                    config.active_scene_id = new_id;
                    self.selected_layer_id = None;
                    signals.config_dirty = true;
                }
                if ui
                    .small_button("❐")
                    .on_hover_text("Duplicar escena activa")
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
        ui.add_space(4.0);

        let scenes_len = config.scenes.len();
        let mut switch_to: Option<String> = None;
        let mut delete_scene_id: Option<String> = None;
        let mut commit_scene_rename: Option<(String, String)> = None;
        let mut cancel_scene_rename = false;
        let scroll_h = (ui.available_height() - 28.0).max(40.0);

        egui::ScrollArea::vertical()
            .id_salt("dock_scenes_scroll")
            .max_height(scroll_h)
            .show(ui, |ui| {
                for scene in &config.scenes {
                    let is_active = scene.id == config.active_scene_id;
                    let is_renaming =
                        self.renaming_scene_id.as_deref() == Some(scene.id.as_str());
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 4.0;
                        if is_renaming {
                            let edit_w = (ui.available_width() - 48.0).max(80.0);
                            let resp = ui.add(
                                egui::TextEdit::singleline(&mut self.rename_buffer)
                                    .desired_width(edit_w),
                            );
                            if self.rename_needs_focus {
                                resp.request_focus();
                                self.rename_needs_focus = false;
                            }
                            let enter = resp.lost_focus()
                                && ui.input(|i| i.key_pressed(egui::Key::Enter));
                            let esc = ui.input(|i| i.key_pressed(egui::Key::Escape));
                            if ui.small_button("✓").on_hover_text("Guardar nombre").clicked()
                                || enter
                            {
                                commit_scene_rename =
                                    Some((scene.id.clone(), self.rename_buffer.trim().to_string()));
                            } else if ui.small_button("×").on_hover_text("Cancelar").clicked()
                                || esc
                            {
                                cancel_scene_rename = true;
                            }
                            return;
                        }

                        ui.spacing_mut().item_spacing.x = 2.0;
                        ui.spacing_mut().button_padding = Vec2::new(4.0, 2.0);
                        let micro_w = 18.0;
                        let micro_sz = Vec2::new(micro_w, 22.0);
                        let extra = if is_active { 20.0 } else { 0.0 }
                            + if scenes_len > 1 { 20.0 } else { 0.0 };
                        let btn_w = (ui.available_width() - extra - 6.0).max(60.0);
                        let label_text = format!(
                            "{} {} ({})",
                            if is_active { "●" } else { "○" },
                            truncate(&scene.name, 14),
                            scene.layers.len()
                        );
                        let btn = egui::Button::new(
                            RichText::new(label_text).size(11.5).color(if is_active {
                                theme::TEXT_PRIMARY
                            } else {
                                theme::TEXT_SECONDARY
                            }),
                        )
                        .fill(if is_active {
                            theme::ACCENT_SOFT
                        } else {
                            theme::BG_ELEVATED
                        })
                        .stroke(if is_active {
                            Stroke::new(1.0, theme::ACCENT)
                        } else {
                            Stroke::NONE
                        })
                        .min_size(Vec2::new(btn_w, 24.0));

                        if ui.add(btn).clicked() && !is_active {
                            switch_to = Some(scene.id.clone());
                        }
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.spacing_mut().item_spacing.x = 2.0;
                            if scenes_len > 1
                                && ui
                                    .add_sized(micro_sz, egui::Button::new("×"))
                                    .on_hover_text("Eliminar escena")
                                    .clicked()
                            {
                                delete_scene_id = Some(scene.id.clone());
                            }
                            if is_active
                                && ui
                                    .add_sized(micro_sz, egui::Button::new("✎"))
                                    .on_hover_text("Renombrar escena")
                                    .clicked()
                            {
                                self.renaming_scene_id = Some(scene.id.clone());
                                self.renaming_layer_id = None;
                                self.rename_buffer = scene.name.clone();
                                self.rename_needs_focus = true;
                            }
                        });
                    });
                }
            });

        if let Some((scene_id, new_name)) = commit_scene_rename {
            if !new_name.is_empty()
                && let Some(scene) = config.scenes.iter().find(|s| s.id == scene_id)
                && scene.name != new_name
            {
                history.push_snapshot(config.clone());
                if let Some(s) = config.scenes.iter_mut().find(|s| s.id == scene_id) {
                    s.name = new_name;
                    signals.config_dirty = true;
                }
            }
            self.renaming_scene_id = None;
        } else if cancel_scene_rename {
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
            history.push_snapshot(config.clone());
            config.scenes.retain(|s| s.id != id);
            if config.active_scene_id == id
                && let Some(first) = config.scenes.first()
            {
                config.active_scene_id = first.id.clone();
            }
            self.selected_layer_id = None;
            signals.config_dirty = true;
        }

        // Transition footer pinned at bottom of Scenes pane
        ui.with_layout(egui::Layout::bottom_up(egui::Align::LEFT), |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new("Transición").size(11.0).color(theme::TEXT_MUTED));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let is_fade = config.transition == TransitionKind::Fade;
                    if ui
                        .small_button(if is_fade {
                            format!("Fade · {}ms", config.transition_ms)
                        } else {
                            "Corte directo".to_string()
                        })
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
        });
    }

    fn draw_sources_pane(
        &mut self,
        ui: &mut egui::Ui,
        config: &mut StudioConfig,
        history: &mut UndoStack<StudioConfig>,
        signals: &mut UiSignals,
    ) {
        ui.horizontal(|ui| {
            ui.label(
                RichText::new("CAPAS / FUENTES")
                    .size(10.5)
                    .strong()
                    .color(theme::TEXT_MUTED),
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let add_btn = egui::Button::new(
                    RichText::new("+ Fuente").size(11.0).color(theme::ACCENT_TEXT),
                )
                .fill(theme::ACCENT_SOFT)
                .stroke(Stroke::new(1.0, theme::ACCENT));
                if ui.add(add_btn).clicked() {
                    signals.refresh_capture_sources = true;
                    self.show_add_source_modal = true;
                }
                if ui
                    .small_button("↻")
                    .on_hover_text("Actualizar monitores y ventanas")
                    .clicked()
                {
                    signals.refresh_capture_sources = true;
                }
            });
        });
        ui.add_space(4.0);

        let canvas = self.active_canvas;
        let mut move_action: Option<(usize, isize)> = None;
        let mut remove_idx: Option<usize> = None;
        let mut commit_layer_rename: Option<(String, String)> = None;
        let mut cancel_layer_rename = false;

        egui::ScrollArea::vertical()
            .id_salt("dock_sources_scroll")
            .show(ui, |ui| {
                let Some(scene) = config.active_scene_mut() else {
                    return;
                };
                if scene.layers.is_empty() {
                    ui.label(
                        RichText::new("Sin fuentes activas.\nPulsa «+ Fuente» para capturar un juego o pantalla.")
                            .size(11.5)
                            .color(theme::TEXT_MUTED),
                    );
                    return;
                }

                let count = scene.layers.len();
                for rev_i in (0..count).rev() {
                    let layer = &mut scene.layers[rev_i];
                    let layer_id = layer.id.clone();
                    let layer_name = layer.name.clone();
                    let tag = match &layer.kind {
                        SourceKind::Display { .. } => "▣",
                        SourceKind::Window { .. } => "◆",
                        SourceKind::Image { .. } => "◧",
                        SourceKind::SolidColor { .. } => "■",
                    };
                    let is_selected = self.selected_layer_id.as_deref() == Some(layer_id.as_str());
                    let is_renaming =
                        self.renaming_layer_id.as_deref() == Some(layer_id.as_str());
                    let t = layer.transform_mut(canvas);

                    egui::Frame::new()
                        .fill(if is_selected {
                            theme::ACCENT_SOFT
                        } else {
                            theme::BG_ELEVATED
                        })
                        .stroke(Stroke::new(
                            1.0,
                            if is_selected {
                                theme::ACCENT
                            } else {
                                theme::BORDER_SUBTLE
                            },
                        ))
                        .corner_radius(CornerRadius::same(6))
                        .inner_margin(Margin::symmetric(6, 4))
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 3.0;
                                if is_renaming {
                                    let edit_w = (ui.available_width() - 48.0).max(70.0);
                                    let resp = ui.add(
                                        egui::TextEdit::singleline(&mut self.rename_buffer)
                                            .desired_width(edit_w),
                                    );
                                    if self.rename_needs_focus {
                                        resp.request_focus();
                                        self.rename_needs_focus = false;
                                    }
                                    let enter = resp.lost_focus()
                                        && ui.input(|i| i.key_pressed(egui::Key::Enter));
                                    let esc = ui.input(|i| i.key_pressed(egui::Key::Escape));
                                    if ui.small_button("✓").on_hover_text("Guardar nombre").clicked()
                                        || enter
                                    {
                                        commit_layer_rename = Some((
                                            layer_id.clone(),
                                            self.rename_buffer.trim().to_string(),
                                        ));
                                    } else if ui.small_button("×").on_hover_text("Cancelar").clicked()
                                        || esc
                                    {
                                        cancel_layer_rename = true;
                                    }
                                    return;
                                }

                                ui.spacing_mut().item_spacing.x = 2.0;
                                ui.spacing_mut().button_padding = Vec2::new(4.0, 2.0);
                                let micro_w = 18.0;
                                let micro_sz = Vec2::new(micro_w, 20.0);
                                let btn_count = if is_selected { 6.0 } else { 5.0 };
                                let reserved = btn_count * (micro_w + 2.0) + 4.0;
                                let label_w = (ui.available_width() - reserved).max(40.0);

                                let name_resp = ui.add(
                                    egui::Button::new(
                                        RichText::new(format!("{tag} {}", truncate(&layer_name, 14)))
                                            .size(11.5)
                                            .color(if t.visible {
                                                theme::TEXT_PRIMARY
                                            } else {
                                                theme::TEXT_MUTED
                                            }),
                                    )
                                    .fill(Color32::TRANSPARENT)
                                    .stroke(Stroke::NONE)
                                    .min_size(Vec2::new(label_w, 20.0)),
                                );
                                if name_resp.clicked() {
                                    self.selected_layer_id = Some(layer_id.clone());
                                }

                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        ui.spacing_mut().item_spacing.x = 2.0;
                                        if ui
                                            .add_sized(micro_sz, egui::Button::new("×"))
                                            .on_hover_text("Eliminar capa")
                                            .clicked()
                                        {
                                            remove_idx = Some(rev_i);
                                        }
                                        if ui
                                            .add_sized(
                                                micro_sz,
                                                egui::Button::new(if t.visible { "V" } else { "-" }),
                                            )
                                            .on_hover_text("Mostrar u ocultar capa")
                                            .clicked()
                                        {
                                            t.visible = !t.visible;
                                            signals.config_dirty = true;
                                        }
                                        if ui
                                            .add_sized(
                                                micro_sz,
                                                egui::Button::new(if t.locked { "L" } else { "·" }),
                                            )
                                            .on_hover_text("Bloquear capa")
                                            .clicked()
                                        {
                                            t.locked = !t.locked;
                                            signals.config_dirty = true;
                                        }
                                        if ui
                                            .add_sized(micro_sz, egui::Button::new("↓"))
                                            .on_hover_text("Bajar capa")
                                            .clicked()
                                            && rev_i > 0
                                        {
                                            move_action = Some((rev_i, -1));
                                        }
                                        if ui
                                            .add_sized(micro_sz, egui::Button::new("↑"))
                                            .on_hover_text("Subir capa")
                                            .clicked()
                                            && rev_i + 1 < count
                                        {
                                            move_action = Some((rev_i, 1));
                                        }
                                        if is_selected
                                            && ui
                                                .add_sized(micro_sz, egui::Button::new("✎"))
                                                .on_hover_text("Renombrar capa")
                                                .clicked()
                                        {
                                            self.renaming_layer_id = Some(layer_id.clone());
                                            self.renaming_scene_id = None;
                                            self.rename_buffer = layer_name.clone();
                                            self.rename_needs_focus = true;
                                        }
                                    },
                                );
                            });
                        });
                }
            });

        if let Some((layer_id, new_name)) = commit_layer_rename {
            if !new_name.is_empty()
                && let Some(scene) = config.active_scene()
                && let Some(layer) = scene.layer(&layer_id)
                && layer.name != new_name
            {
                history.push_snapshot(config.clone());
                if let Some(s) = config.active_scene_mut()
                    && let Some(l) = s.layer_mut(&layer_id)
                {
                    l.name = new_name;
                    signals.config_dirty = true;
                }
            }
            self.renaming_layer_id = None;
        } else if cancel_layer_rename {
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
            if let Some(scene) = config.active_scene_mut() {
                let removed = scene.layers.remove(idx);
                if self.selected_layer_id.as_deref() == Some(removed.id.as_str()) {
                    self.selected_layer_id = None;
                }
                signals.config_dirty = true;
            }
        }
    }

    fn draw_inspector_pane(
        &mut self,
        ui: &mut egui::Ui,
        config: &mut StudioConfig,
        history: &mut UndoStack<StudioConfig>,
        layer_sizes: &HashMap<String, [f32; 2]>,
        signals: &mut UiSignals,
    ) {
        if self.selected_layer_id.is_none() {
            ui.centered_and_justified(|ui| {
                ui.label(
                    RichText::new(
                        "Selecciona una capa en el lienzo o en\n«Capas / Fuentes» para ajustar su posición,\nnitidez CAS, bordes o recorte.",
                    )
                    .size(11.5)
                    .color(theme::TEXT_MUTED),
                );
            });
            return;
        }
        ui.spacing_mut().slider_width = (ui.available_width() - 105.0).max(70.0);
        self.draw_layer_inspector(ui, config, history, layer_sizes, signals);
    }

    fn draw_audio_module(
        &mut self,
        ui: &mut egui::Ui,
        config: &mut StudioConfig,
        audio_engine: &AudioEngine,
        signals: &mut UiSignals,
    ) {
        ui.horizontal(|ui| {
            ui.label(
                RichText::new("MEZCLADOR DE AUDIO · 48 kHz")
                    .size(11.0)
                    .strong()
                    .color(theme::TEXT_MUTED),
            );
            ui.label(
                RichText::new("LIVE = Directo · 1-4 = Pistas MP4")
                    .size(10.0)
                    .color(theme::TEXT_MUTED),
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let btn = egui::Button::new(
                    RichText::new("+ App WASAPI")
                        .size(11.0)
                        .color(theme::ACCENT_TEXT),
                )
                .fill(theme::ACCENT_SOFT)
                .stroke(Stroke::new(1.0, theme::ACCENT));
                if ui
                    .add(btn)
                    .on_hover_text("Capturar audio WASAPI solo de un juego, Discord o Spotify")
                    .clicked()
                {
                    signals.refresh_audio_apps = true;
                    self.audio_app_search.clear();
                    self.show_add_audio_app_modal = true;
                }
            });
        });
        ui.add_space(4.0);

        let mut remove_idx: Option<usize> = None;

        egui::ScrollArea::vertical()
            .id_salt("audio_console_scroll")
            .show(ui, |ui| {
                for (idx, ch) in config.audio_channels.iter_mut().enumerate() {
                    let is_app = matches!(ch.kind, AudioSourceKind::Application { .. });
                    egui::Frame::new()
                        .fill(theme::BG_PANEL)
                        .stroke(Stroke::new(1.0, theme::BORDER_SUBTLE))
                        .corner_radius(CornerRadius::same(6))
                        .inner_margin(Margin::symmetric(8, 5))
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui.label(
                                    RichText::new(truncate(&ch.name, 26))
                                        .size(12.0)
                                        .strong()
                                        .color(theme::TEXT_PRIMARY),
                                );
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        if is_app
                                            && ui
                                                .small_button("×")
                                                .on_hover_text("Quitar aplicación")
                                                .clicked()
                                        {
                                            remove_idx = Some(idx);
                                        }
                                        ui.label(
                                            RichText::new(format!("{:+.1} dB", ch.gain_db))
                                                .size(11.0)
                                                .monospace()
                                                .color(theme::TEXT_SECONDARY),
                                        );
                                        if idx == 0 {
                                            ui.label(
                                                RichText::new("-48   -24   -12   -6   0")
                                                    .size(9.5)
                                                    .monospace()
                                                    .color(theme::TEXT_MUTED),
                                            );
                                        }
                                    },
                                );
                            });

                            let meter = audio_engine.channel_meter(&ch.id);
                            draw_stereo_vu_bar(
                                ui,
                                if ch.muted { 0.0 } else { meter.peak_l },
                                if ch.muted { 0.0 } else { meter.peak_r },
                            );

                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 3.0;
                                ui.spacing_mut().button_padding = Vec2::new(3.0, 1.0);
                                let mute_btn = egui::Button::new(
                                    RichText::new(if ch.muted { "MUTE" } else { "ON" })
                                        .size(10.0)
                                        .color(if ch.muted {
                                            theme::LIVE_RED
                                        } else {
                                            theme::TEXT_SECONDARY
                                        }),
                                )
                                .fill(if ch.muted {
                                    Color32::from_rgb(68, 22, 28)
                                } else {
                                    theme::BG_ELEVATED
                                })
                                .min_size(Vec2::new(36.0, 20.0));
                                if ui.add(mute_btn).clicked() {
                                    ch.muted = !ch.muted;
                                    signals.config_dirty = true;
                                    signals.audio_channels_dirty = true;
                                }

                                // Reserve exact room for LIVE (36px) + 4 track pills (4*21px) + spacing
                                let controls_reserve = 132.0;
                                ui.spacing_mut().slider_width =
                                    (ui.available_width() - controls_reserve).max(48.0);
                                if ui
                                    .add(
                                        egui::Slider::new(&mut ch.gain_db, -48.0..=12.0)
                                            .show_value(false)
                                            .trailing_fill(true),
                                    )
                                    .changed()
                                {
                                    signals.config_dirty = true;
                                    signals.audio_channels_dirty = true;
                                }

                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        ui.spacing_mut().item_spacing.x = 3.0;
                                        for trk in (0..4u8).rev() {
                                            let on = ch.has_track(trk);
                                            let pill = egui::Button::new(
                                                RichText::new(format!("{}", trk + 1)).size(10.0).color(
                                                    if on {
                                                        Color32::WHITE
                                                    } else {
                                                        theme::TEXT_MUTED
                                                    },
                                                ),
                                            )
                                            .fill(if on {
                                                theme::ACCENT_SOFT
                                            } else {
                                                theme::BG_CANVAS
                                            })
                                            .stroke(if on {
                                                Stroke::new(1.0, theme::ACCENT)
                                            } else {
                                                Stroke::NONE
                                            })
                                            .min_size(Vec2::new(18.0, 18.0));
                                            if ui
                                                .add(pill)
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

                                        let live_btn = egui::Button::new(
                                            RichText::new("LIVE").size(9.5).color(
                                                if ch.stream_enabled {
                                                    Color32::WHITE
                                                } else {
                                                    theme::TEXT_MUTED
                                                },
                                            ),
                                        )
                                        .fill(if ch.stream_enabled {
                                            Color32::from_rgb(20, 72, 42)
                                        } else {
                                            theme::BG_CANVAS
                                        })
                                        .stroke(if ch.stream_enabled {
                                            Stroke::new(1.0, theme::OK_GREEN)
                                        } else {
                                            Stroke::NONE
                                        })
                                        .min_size(Vec2::new(34.0, 18.0));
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
                                    },
                                );
                            });
                        });
                    ui.add_space(3.0);
                }
            });

        if let Some(idx) = remove_idx {
            config.audio_channels.remove(idx);
            signals.config_dirty = true;
            signals.audio_channels_dirty = true;
        }
    }

    fn draw_destinations_module(
        &mut self,
        ui: &mut egui::Ui,
        config: &mut StudioConfig,
        stream_stats: &StreamStats,
        signals: &mut UiSignals,
    ) {
        ui.horizontal(|ui| {
            ui.label(RichText::new("DESTINOS").size(11.0).strong().color(theme::TEXT_MUTED));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui
                    .add_enabled(!stream_stats.active, egui::Button::new(RichText::new("+ RTMP").size(11.0)).small())
                    .on_disabled_hover_text("Detén el directo para añadir o quitar destinos")
                    .clicked()
                {
                    let dest = DestinationConfig {
                        id: Uuid::new_v4().to_string(),
                        name: "RTMP Custom".to_string(),
                        platform: PlatformKind::Custom,
                        canvas: CanvasKind::Horizontal,
                        enabled: false,
                        server_url: PlatformKind::Custom.default_rtmp_url().to_string(),
                        stream_key: String::new(),
                        twitch_bandwidth_test: false,
                    };
                    self.editing_dest_id = Some(dest.id.clone());
                    self.dest_show_key = false;
                    self.dest_test_state = None;
                    config.destinations.push(dest);
                    signals.config_dirty = true;
                }
            });
        });
        ui.add_space(4.0);

        egui::ScrollArea::vertical()
            .id_salt("dest_console_scroll")
            .show(ui, |ui| {
                for dest in &mut config.destinations {
                    let rt = stream_stats.destination(&dest.id);
                    let border_col = match rt.map(|r| r.state) {
                        Some(DestinationConnectionState::Live) => theme::OK_GREEN,
                        Some(DestinationConnectionState::Reconnecting) => theme::WARN_AMBER,
                        Some(DestinationConnectionState::Error) => theme::LIVE_RED,
                        _ => theme::BORDER_SUBTLE,
                    };
                    egui::Frame::new()
                        .fill(theme::BG_PANEL)
                        .stroke(Stroke::new(1.0, border_col))
                        .corner_radius(CornerRadius::same(6))
                        .inner_margin(Margin::symmetric(8, 4))
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                let [r, g, b] = dest.platform.accent_rgb();
                                let (dot_rect, _) =
                                    ui.allocate_exact_size(Vec2::splat(8.0), egui::Sense::hover());
                                ui.painter().circle_filled(
                                    dot_rect.center(),
                                    4.0,
                                    Color32::from_rgb(r, g, b),
                                );

                                ui.vertical(|ui| {
                                    ui.spacing_mut().item_spacing.y = 0.0;
                                    ui.horizontal(|ui| {
                                        if ui
                                            .link(
                                                RichText::new(truncate(&dest.name, 14))
                                                    .size(12.0)
                                                    .color(theme::TEXT_PRIMARY),
                                            )
                                            .on_hover_text("Clic para editar URL, lienzo y clave")
                                            .clicked()
                                        {
                                            if self.editing_dest_id.as_deref()
                                                != Some(dest.id.as_str())
                                            {
                                                self.dest_show_key = false;
                                                self.dest_test_state = None;
                                            }
                                            self.editing_dest_id = Some(dest.id.clone());
                                        }
                                        let (badge_txt, badge_bg, badge_fg) = match dest.canvas {
                                            CanvasKind::Vertical => {
                                                ("9:16", theme::ACCENT_SOFT, theme::ACCENT_TEXT)
                                            }
                                            CanvasKind::Horizontal => {
                                                ("16:9", theme::BG_ELEVATED, theme::TEXT_MUTED)
                                            }
                                        };
                                        egui::Frame::new()
                                            .fill(badge_bg)
                                            .corner_radius(CornerRadius::same(4))
                                            .inner_margin(Margin::symmetric(4, 1))
                                            .show(ui, |ui| {
                                                ui.label(
                                                    RichText::new(badge_txt)
                                                        .size(9.0)
                                                        .color(badge_fg),
                                                );
                                            });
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
                                                    let drop_s = if live.dropped_frames > 0 {
                                                        format!(" · {} drop", live.dropped_frames)
                                                    } else {
                                                        String::new()
                                                    };
                                                    (
                                                        format!(
                                                            "● Vivo · {}{drop_s}",
                                                            format_kbps(live.bitrate_kbps)
                                                        ),
                                                        theme::OK_GREEN,
                                                        None,
                                                    )
                                                }
                                                DestinationConnectionState::Reconnecting => (
                                                    format!(
                                                        "↻ Reintento #{} ({:.0}s)",
                                                        live.reconnect_attempts,
                                                        live.next_retry_secs.ceil().max(1.0)
                                                    ),
                                                    theme::WARN_AMBER,
                                                    live.last_error.clone(),
                                                ),
                                                DestinationConnectionState::Error => (
                                                    "✕ Error de conexión".to_string(),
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
                                            ("Listo".to_string(), theme::OK_GREEN, None)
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
                                        ui.add_enabled_ui(!stream_stats.active, |ui| {
                                            if draw_toggle_switch(ui, &mut dest.enabled) {
                                                signals.config_dirty = true;
                                            }
                                        })
                                        .response
                                        .on_disabled_hover_text(
                                            "Detén el directo para cambiar destinos activos",
                                        );
                                    },
                                );
                            });
                        });
                    ui.add_space(2.0);
                }
            });
    }

    fn draw_control_room_module(
        &mut self,
        ui: &mut egui::Ui,
        config: &mut StudioConfig,
        recording_stats: &RecordingStats,
        stream_stats: &StreamStats,
        telemetry: &EngineTelemetry,
        signals: &mut UiSignals,
    ) {
        ui.horizontal(|ui| {
            ui.label(
                RichText::new("CONTROL ROOM")
                    .size(11.0)
                    .strong()
                    .color(theme::TEXT_MUTED),
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui
                    .small_button("Carpeta")
                    .on_hover_text(&config.record_profile.output_dir)
                    .clicked()
                {
                    signals.open_recordings_folder = true;
                }
            });
        });
        ui.add_space(6.0);

        let is_rec = recording_stats.active;
        let is_live = stream_stats.active;
        let active_dests = config.enabled_destination_count();
        let half_w = ((ui.available_width() - 8.0) * 0.5).max(80.0);

        // Two spacious side-by-side primary buttons (Stream + Record)
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;

            let stream_title = if is_live {
                format!(
                    "■ Detener\n{} ({}/{})",
                    format_duration(stream_stats.elapsed_secs),
                    stream_stats.live_count,
                    stream_stats.total_count
                )
            } else if active_dests == 0 {
                "Directo\nSin destinos".to_string()
            } else {
                format!("▶ Directo\n{active_dests} destino(s)")
            };
            let stream_btn = egui::Button::new(
                RichText::new(stream_title)
                    .size(12.0)
                    .strong()
                    .color(Color32::WHITE),
            )
            .fill(if is_live {
                theme::LIVE_RED
            } else {
                theme::ACCENT
            })
            .min_size(Vec2::new(half_w, 54.0));
            if ui.add(stream_btn).clicked() {
                signals.toggle_streaming = true;
            }

            let rec_title = if is_rec {
                format!(
                    "■ Detener\n{}",
                    format_duration(recording_stats.elapsed_secs)
                )
            } else {
                format!(
                    "● Grabar\n{} CQP {}",
                    match config.record_profile.codec {
                        VideoCodec::H264 => "H.264",
                        VideoCodec::Hevc => "HEVC",
                    },
                    config.record_profile.cqp
                )
            };
            let rec_btn = egui::Button::new(
                RichText::new(rec_title)
                    .size(12.0)
                    .strong()
                    .color(if is_rec { Color32::WHITE } else { theme::LIVE_RED }),
            )
            .fill(if is_rec {
                theme::LIVE_RED
            } else {
                theme::BG_ELEVATED
            })
            .stroke(Stroke::new(
                1.0,
                if is_rec {
                    theme::LIVE_RED
                } else {
                    theme::BORDER_STRONG
                },
            ))
            .min_size(Vec2::new(half_w, 54.0));

            if ui.add(rec_btn).clicked() {
                signals.toggle_recording = true;
            }
        });

        ui.add_space(6.0);

        // Clean full-width footer status bar inside Control Room
        egui::Frame::new()
            .fill(theme::BG_PANEL)
            .stroke(Stroke::new(1.0, theme::BORDER_SUBTLE))
            .corner_radius(CornerRadius::same(6))
            .inner_margin(Margin::symmetric(8, 5))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    let badge = if telemetry.active_nvenc_sessions > 0 {
                        format!("NVENC ×{}", telemetry.active_nvenc_sessions)
                    } else {
                        "NVENC DX11".to_string()
                    };
                    let (status_text, status_color, mono) = if is_live {
                        let drop_col = if stream_stats.total_dropped_frames > 0 {
                            theme::WARN_AMBER
                        } else {
                            theme::OK_GREEN
                        };
                        let live_summary = if is_rec {
                            let mb = recording_stats.bytes_written as f64 / (1024.0 * 1024.0);
                            format!(
                                "↑ {} · REC {:.0} MB",
                                format_kbps(stream_stats.total_kbps),
                                mb
                            )
                        } else {
                            format!(
                                "↑ {} · {} drop",
                                format_kbps(stream_stats.total_kbps),
                                stream_stats.total_dropped_frames
                            )
                        };
                        (live_summary, drop_col, true)
                    } else if is_rec {
                        let mb = recording_stats.bytes_written as f64 / (1024.0 * 1024.0);
                        (
                            format!(
                                "{:.1} MB · {} frames",
                                mb, recording_stats.video_frames
                            ),
                            theme::OK_GREEN,
                            true,
                        )
                    } else if let Some(msg) = &self.status_banner {
                        (msg.clone(), theme::GAME_CYAN, false)
                    } else {
                        let summary = match config.record_profile.mode {
                            RecordMode::IndependentCqp => format!(
                                "{} pistas fMP4",
                                if config.record_profile.multi_track_audio {
                                    4
                                } else {
                                    1
                                }
                            ),
                            RecordMode::SharedStreamEco => "Modo Eco fMP4".to_string(),
                        };
                        (summary, theme::TEXT_SECONDARY, false)
                    };

                    let badge_reserve = 82.0;
                    let left_w = (ui.available_width() - badge_reserve).max(40.0);
                    ui.allocate_ui_with_layout(
                        Vec2::new(left_w, 16.0),
                        egui::Layout::left_to_right(egui::Align::Center),
                        |ui| {
                            let mut rich = RichText::new(&status_text).size(11.0).color(status_color);
                            if mono {
                                rich = rich.monospace();
                            }
                            ui.add(egui::Label::new(rich).truncate())
                                .on_hover_text(&status_text);
                        },
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.label(
                            RichText::new(badge)
                                .size(10.5)
                                .strong()
                                .color(theme::OK_GREEN),
                        );
                    });
                });
            });

        let active_err = recording_stats.last_error.as_deref().or_else(|| {
            stream_stats
                .destinations
                .iter()
                .find_map(|d| d.last_error.as_deref())
        });
        if let Some(err) = active_err {
            ui.add_space(3.0);
            ui.add(
                egui::Label::new(RichText::new(err).size(10.5).color(theme::LIVE_RED)).truncate(),
            )
            .on_hover_text(err);
        }
    }

    fn draw_layer_inspector(
        &mut self,
        ui: &mut egui::Ui,
        config: &mut StudioConfig,
        history: &mut UndoStack<StudioConfig>,
        layer_sizes: &HashMap<String, [f32; 2]>,
        signals: &mut UiSignals,
    ) {
        let Some(sel_id) = self.selected_layer_id.clone() else {
            return;
        };
        let canvas = self.active_canvas;

        let Some((layer_name, type_label)) = config
            .active_scene()
            .and_then(|s| s.layer(&sel_id))
            .map(|l| (l.name.clone(), l.kind.short_type_label()))
        else {
            self.selected_layer_id = None;
            return;
        };

        ui.horizontal(|ui| {
            ui.label(
                RichText::new(match canvas {
                    CanvasKind::Horizontal => "INSPECTOR · 16:9",
                    CanvasKind::Vertical => "INSPECTOR · 9:16",
                })
                .size(11.0)
                .strong()
                .color(theme::TEXT_MUTED),
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                egui::Frame::new()
                    .fill(theme::BG_ELEVATED)
                    .corner_radius(CornerRadius::same(4))
                    .inner_margin(Margin::symmetric(6, 2))
                    .show(ui, |ui| {
                        ui.label(RichText::new(type_label).size(10.0).color(theme::TEXT_SECONDARY));
                    });
            });
        });
        ui.label(RichText::new(truncate(&layer_name, 26)).size(13.5).strong());
        ui.add_space(6.0);

        // Clean 3-tab segmented switcher
        egui::Frame::new()
            .fill(theme::BG_CANVAS)
            .stroke(Stroke::new(1.0, theme::BORDER_SUBTLE))
            .corner_radius(CornerRadius::same(7))
            .inner_margin(Margin::symmetric(3, 3))
            .show(ui, |ui| {
                let tab_w = ((ui.available_width() - 6.0) / 3.0).max(50.0);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 3.0;
                    for (tab, label) in [
                        (InspectorTab::Transform, "Posición"),
                        (InspectorTab::Style, "Imagen/CAS"),
                        (InspectorTab::Crop, "Recorte"),
                    ] {
                        let on = self.inspector_tab == tab;
                        let btn = egui::Button::new(
                            RichText::new(label).size(11.0).color(if on {
                                Color32::WHITE
                            } else {
                                theme::TEXT_SECONDARY
                            }),
                        )
                        .fill(if on {
                            theme::ACCENT_SOFT
                        } else {
                            Color32::TRANSPARENT
                        })
                        .stroke(if on {
                            Stroke::new(1.0, theme::ACCENT)
                        } else {
                            Stroke::NONE
                        })
                        .min_size(Vec2::new(tab_w, 24.0));
                        if ui.add(btn).clicked() {
                            self.inspector_tab = tab;
                        }
                    }
                });
            });
        ui.add_space(8.0);

        egui::ScrollArea::vertical()
            .id_salt("inspector_tab_scroll")
            .show(ui, |ui| {
                let snapshot_before = config.clone();
                struct InspectorTracker {
                    discrete_changed: bool,
                    any_changed: bool,
                    any_widget_dragged: bool,
                    dragging_active: bool,
                }
                impl InspectorTracker {
                    fn discrete(&mut self) {
                        self.discrete_changed = true;
                        self.any_changed = true;
                    }
                    fn continuous(
                        &mut self,
                        resp: &egui::Response,
                        hist: &mut UndoStack<StudioConfig>,
                        snapshot: &StudioConfig,
                    ) {
                        if (resp.drag_started() || (resp.changed() && resp.dragged()))
                            && !self.dragging_active
                        {
                            hist.begin_transaction(snapshot);
                            self.dragging_active = true;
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
                let mut tracker = InspectorTracker {
                    discrete_changed: false,
                    any_changed: false,
                    any_widget_dragged: false,
                    dragging_active: self.inspector_dragging,
                };

                if let Some(layer) = config.active_scene_mut().and_then(|s| s.layer_mut(&sel_id)) {
                    match self.inspector_tab {
                        InspectorTab::Transform => {
                            let half_w = ((ui.available_width() - 6.0) * 0.5).max(80.0);
                            egui::Grid::new("insp_actions_grid")
                                .num_columns(2)
                                .spacing([6.0, 6.0])
                                .show(ui, |ui| {
                                    if ui
                                        .add_sized([half_w, 26.0], egui::Button::new("Ajustar"))
                                        .clicked()
                                    {
                                        let (sw, sh) = crate::canvas_view::source_size_for_layer(
                                            layer,
                                            canvas,
                                            layer_sizes,
                                        );
                                        layer.transform_mut(canvas).fit_to_canvas(canvas, sw, sh);
                                        tracker.discrete();
                                    }
                                    if ui
                                        .add_sized([half_w, 26.0], egui::Button::new("Rellenar"))
                                        .clicked()
                                    {
                                        let (sw, sh) = crate::canvas_view::source_size_for_layer(
                                            layer,
                                            canvas,
                                            layer_sizes,
                                        );
                                        layer.transform_mut(canvas).fill_canvas(canvas, sw, sh);
                                        tracker.discrete();
                                    }
                                    ui.end_row();
                                    if ui
                                        .add_sized([half_w, 26.0], egui::Button::new("Centrar"))
                                        .clicked()
                                    {
                                        layer.transform_mut(canvas).center_on(canvas);
                                        tracker.discrete();
                                    }
                                    let copy_label = match canvas {
                                        CanvasKind::Horizontal => "Copiar a 9:16",
                                        CanvasKind::Vertical => "Copiar a 16:9",
                                    };
                                    if ui
                                        .add_sized([half_w, 26.0], egui::Button::new(copy_label))
                                        .clicked()
                                    {
                                        let style_copy = layer.transform(canvas).style;
                                        let other = match canvas {
                                            CanvasKind::Horizontal => CanvasKind::Vertical,
                                            CanvasKind::Vertical => CanvasKind::Horizontal,
                                        };
                                        let (sw, sh) = crate::canvas_view::source_size_for_layer(
                                            layer,
                                            other,
                                            layer_sizes,
                                        );
                                        let ot = layer.transform_mut(other);
                                        ot.style = style_copy;
                                        ot.fit_to_canvas(other, sw, sh);
                                        tracker.discrete();
                                    }
                                    ui.end_row();
                                });

                            ui.add_space(10.0);
                            let t = layer.transform_mut(canvas);
                            ui.label(
                                RichText::new("Coordenadas y escala")
                                    .size(11.5)
                                    .color(theme::TEXT_SECONDARY),
                            );
                            egui::Grid::new("inspector_xywh")
                                .num_columns(2)
                                .spacing([8.0, 6.0])
                                .show(ui, |ui| {
                                    ui.horizontal(|ui| {
                                        ui.label(RichText::new("X").color(theme::TEXT_MUTED));
                                        let r = ui.add(egui::DragValue::new(&mut t.x).speed(1.0));
                                        tracker.continuous(&r, history, &snapshot_before);
                                    });
                                    ui.horizontal(|ui| {
                                        ui.label(RichText::new("Y").color(theme::TEXT_MUTED));
                                        let r = ui.add(egui::DragValue::new(&mut t.y).speed(1.0));
                                        tracker.continuous(&r, history, &snapshot_before);
                                    });
                                    ui.end_row();
                                    ui.horizontal(|ui| {
                                        ui.label(RichText::new("W").color(theme::TEXT_MUTED));
                                        let r = ui.add(
                                            egui::DragValue::new(&mut t.width)
                                                .range(32.0..=7680.0)
                                                .speed(1.0),
                                        );
                                        tracker.continuous(&r, history, &snapshot_before);
                                    });
                                    ui.horizontal(|ui| {
                                        ui.label(RichText::new("H").color(theme::TEXT_MUTED));
                                        let r = ui.add(
                                            egui::DragValue::new(&mut t.height)
                                                .range(32.0..=4320.0)
                                                .speed(1.0),
                                        );
                                        tracker.continuous(&r, history, &snapshot_before);
                                    });
                                    ui.end_row();
                                });

                            ui.add_space(10.0);
                            ui.label(
                                RichText::new("Tip: mantén Alt y arrastra cualquier tirador del lienzo para recortar al instante.")
                                    .size(11.0)
                                    .color(theme::TEXT_MUTED),
                            );
                        }
                        InspectorTab::Style => {
                            let t = layer.transform_mut(canvas);
                            ui.label(
                                RichText::new("Claridad y Bordes")
                                    .size(11.5)
                                    .color(theme::TEXT_SECONDARY),
                            );
                            let r = ui.add(
                                egui::Slider::new(&mut t.style.sharpness, 0.0..=1.0)
                                    .text("Nitidez CAS"),
                            );
                            tracker.continuous(&r, history, &snapshot_before);
                            let r = ui.add(
                                egui::Slider::new(&mut t.style.corner_radius, 0.0..=120.0)
                                    .text("Esquinas"),
                            );
                            tracker.continuous(&r, history, &snapshot_before);
                            let r = ui.add(
                                egui::Slider::new(&mut t.style.border_width, 0.0..=20.0)
                                    .text("Borde px"),
                            );
                            tracker.continuous(&r, history, &snapshot_before);
                            let r = ui.add(
                                egui::Slider::new(&mut t.style.shadow_strength, 0.0..=1.0)
                                    .text("Sombra"),
                            );
                            tracker.continuous(&r, history, &snapshot_before);
                            let r = ui.add(
                                egui::Slider::new(&mut t.style.opacity, 0.0..=1.0)
                                    .text("Opacidad"),
                            );
                            tracker.continuous(&r, history, &snapshot_before);

                            ui.add_space(8.0);
                            ui.label(
                                RichText::new("Corrección de Color")
                                    .size(11.5)
                                    .color(theme::TEXT_SECONDARY),
                            );
                            let r = ui.add(
                                egui::Slider::new(&mut t.style.contrast, 0.5..=1.6)
                                    .text("Contraste"),
                            );
                            tracker.continuous(&r, history, &snapshot_before);
                            let r = ui.add(
                                egui::Slider::new(&mut t.style.saturation, 0.0..=1.8)
                                    .text("Saturación"),
                            );
                            tracker.continuous(&r, history, &snapshot_before);
                            let r = ui.add(
                                egui::Slider::new(&mut t.style.brightness, -0.35..=0.35)
                                    .text("Brillo"),
                            );
                            tracker.continuous(&r, history, &snapshot_before);
                        }
                        InspectorTab::Crop => {
                            let t = layer.transform_mut(canvas);
                            let r = ui.add(egui::Slider::new(&mut t.crop.left, 0.0..=0.8).text("Izquierda"));
                            tracker.continuous(&r, history, &snapshot_before);
                            let r = ui.add(egui::Slider::new(&mut t.crop.right, 0.0..=0.8).text("Derecha"));
                            tracker.continuous(&r, history, &snapshot_before);
                            let r = ui.add(egui::Slider::new(&mut t.crop.top, 0.0..=0.8).text("Arriba"));
                            tracker.continuous(&r, history, &snapshot_before);
                            let r = ui.add(egui::Slider::new(&mut t.crop.bottom, 0.0..=0.8).text("Abajo"));
                            tracker.continuous(&r, history, &snapshot_before);
                            t.crop = t.crop.clamped();
                            ui.add_space(8.0);
                            if ui.button("Restablecer recorte").clicked() {
                                t.crop = CropRect::default();
                                tracker.discrete();
                            }
                        }
                    }
                }

                self.inspector_dragging = tracker.dragging_active;
                if tracker.discrete_changed {
                    if self.inspector_dragging {
                        history.commit_transaction(&snapshot_before);
                        self.inspector_dragging = false;
                    }
                    history.push_snapshot(snapshot_before);
                } else if self.inspector_dragging && !tracker.any_widget_dragged {
                    history.commit_transaction(config);
                    self.inspector_dragging = false;
                }
                if tracker.any_changed {
                    signals.config_dirty = true;
                }
            });
    }

    fn draw_add_source_modal(
        &mut self,
        ctx: &egui::Context,
        config: &mut StudioConfig,
        history: &mut UndoStack<StudioConfig>,
        displays: &[DisplayInfo],
        windows: &[WindowInfo],
        signals: &mut UiSignals,
    ) {
        let mut added_layer: Option<Layer> = None;

        let should_close = show_studio_modal(
            ctx,
            "modal_add_source",
            "Añadir fuente a la escena",
            450.0,
            |ui| {
                ui.label(RichText::new("Pantallas (WGC zero-copy)").strong().size(12.5));
                for disp in displays {
                    if ui.button(format!("▣  {}", disp.label)).clicked() {
                        let mut layer = Layer::new(
                            disp.label.clone(),
                            SourceKind::Display {
                                device_name: disp.device_name.clone(),
                                label: disp.label.clone(),
                            },
                        );
                        let (sw, sh) = (disp.width.max(1) as f32, disp.height.max(1) as f32);
                        layer.horizontal.fit_to_canvas(CanvasKind::Horizontal, sw, sh);
                        layer.vertical.fit_to_canvas(CanvasKind::Vertical, sw, sh);
                        added_layer = Some(layer);
                    }
                }

                ui.add_space(10.0);
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new("Ventanas y juegos (0 riesgo anti-cheat)")
                            .strong()
                            .size(12.5),
                    );
                    if ui.small_button("↻ Actualizar").clicked() {
                        signals.refresh_capture_sources = true;
                    }
                });

                egui::ScrollArea::vertical()
                    .max_height(180.0)
                    .show(ui, |ui| {
                        for win in windows {
                            if ui.button(format!("◆  {}", truncate(&win.display_label(), 50))).clicked()
                            {
                                let mut layer = Layer::new(
                                    win.title.clone(),
                                    SourceKind::Window {
                                        title: win.title.clone(),
                                        exe_name: win.exe_name.clone(),
                                        hwnd_hint: win.hwnd,
                                    },
                                );
                                let (sw, sh) = (win.width.max(1) as f32, win.height.max(1) as f32);
                                layer.horizontal.fit_to_canvas(CanvasKind::Horizontal, sw, sh);
                                layer.vertical.fit_to_canvas(CanvasKind::Vertical, sw, sh);
                                added_layer = Some(layer);
                            }
                        }
                    });

                ui.add_space(10.0);
                ui.label(RichText::new("Overlays y fondos").strong().size(12.5));
                ui.horizontal(|ui| {
                    if ui.button("◧  Imagen / Overlay PNG...").clicked()
                        && let Some(path) = rfd::FileDialog::new()
                            .add_filter("Imágenes", &["png", "jpg", "jpeg", "webp"])
                            .pick_file()
                    {
                        let name = path
                            .file_name()
                            .map(|n| n.to_string_lossy().into_owned())
                            .unwrap_or_else(|| "Imagen".to_string());
                        let mut layer = Layer::new(
                            name,
                            SourceKind::Image {
                                path: path.to_string_lossy().into_owned(),
                            },
                        );
                        if let Some((iw, ih)) = probe_image_dimensions(&path) {
                            let (sw, sh) = (iw as f32, ih as f32);
                            let scale = (540.0 / sw.max(sh)).min(1.0);
                            let w = (sw * scale).round().max(32.0);
                            let h = (sh * scale).round().max(32.0);
                            for (t, c) in [
                                (&mut layer.horizontal, CanvasKind::Horizontal),
                                (&mut layer.vertical, CanvasKind::Vertical),
                            ] {
                                t.width = w;
                                t.height = h;
                                t.center_on(c);
                            }
                        }
                        added_layer = Some(layer);
                    }
                    if ui.button("■  Fondo de color sólido").clicked() {
                        added_layer = Some(Layer::new(
                            "Fondo oscuro",
                            SourceKind::SolidColor {
                                color: [0.06, 0.07, 0.11, 1.0],
                            },
                        ));
                    }
                });
            },
        );

        if let Some(layer) = added_layer {
            history.push_snapshot(config.clone());
            let new_id = layer.id.clone();
            if let Some(scene) = config.active_scene_mut() {
                scene.layers.push(layer);
            }
            self.selected_layer_id = Some(new_id);
            signals.config_dirty = true;
            self.show_add_source_modal = false;
        } else if should_close {
            self.show_add_source_modal = false;
        }
    }

    fn draw_add_audio_app_modal(
        &mut self,
        ctx: &egui::Context,
        config: &mut StudioConfig,
        audio_apps: &[AudioAppInfo],
        signals: &mut UiSignals,
    ) {
        let mut selected_app: Option<AudioAppInfo> = None;

        let should_close = show_studio_modal(
            ctx,
            "modal_add_audio_app",
            "Capturar audio por aplicación (WASAPI)",
            440.0,
            |ui| {
                ui.label(
                    RichText::new("Aísla el juego de Discord o Spotify en pistas separadas.")
                        .size(11.5)
                        .color(theme::TEXT_SECONDARY),
                );
                ui.add_space(6.0);

                ui.horizontal(|ui| {
                    ui.add(
                        egui::TextEdit::singleline(&mut self.audio_app_search)
                            .hint_text("Buscar app (Discord, Valorant, Spotify...)")
                            .desired_width(ui.available_width() - 36.0),
                    );
                    if ui.button("↻").on_hover_text("Actualizar apps").clicked() {
                        signals.refresh_audio_apps = true;
                    }
                });
                ui.add_space(6.0);

                let needle = self.audio_app_search.trim().to_ascii_lowercase();
                egui::ScrollArea::vertical()
                    .max_height(260.0)
                    .show(ui, |ui| {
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
                                RichText::new("No se encontraron apps reproduciendo audio con ese filtro.\nAbre tu juego, Discord o Spotify y pulsa ↻.")
                                    .size(12.0)
                                    .color(theme::TEXT_MUTED),
                            );
                        }

                        for app in filtered {
                            let already_added = config.audio_channels.iter().any(|ch| {
                                matches!(
                                    &ch.kind,
                                    AudioSourceKind::Application { exe_name, .. }
                                    if exe_name.eq_ignore_ascii_case(&app.exe_name)
                                )
                            });
                            egui::Frame::new()
                                .fill(theme::BG_ELEVATED)
                                .stroke(Stroke::new(1.0, theme::BORDER_SUBTLE))
                                .corner_radius(CornerRadius::same(7))
                                .inner_margin(Margin::symmetric(10, 6))
                                .show(ui, |ui| {
                                    ui.horizontal(|ui| {
                                        ui.vertical(|ui| {
                                            ui.spacing_mut().item_spacing.y = 1.0;
                                            ui.label(
                                                RichText::new(truncate(&app.display_name, 30))
                                                    .size(12.5)
                                                    .strong()
                                                    .color(theme::TEXT_PRIMARY),
                                            );
                                            ui.label(
                                                RichText::new(truncate(&app.exe_name, 38))
                                                    .size(10.5)
                                                    .monospace()
                                                    .color(theme::TEXT_MUTED),
                                            );
                                        });
                                        ui.with_layout(
                                            egui::Layout::right_to_left(egui::Align::Center),
                                            |ui| {
                                                let pill_text = if already_added {
                                                    "Añadida"
                                                } else {
                                                    "+ Añadir"
                                                };
                                                let btn = egui::Button::new(
                                                    RichText::new(pill_text).size(11.0).color(
                                                        if already_added {
                                                            theme::OK_GREEN
                                                        } else {
                                                            theme::ACCENT_TEXT
                                                        },
                                                    ),
                                                )
                                                .fill(if already_added {
                                                    Color32::from_rgb(20, 48, 32)
                                                } else {
                                                    theme::ACCENT_SOFT
                                                });
                                                if ui.add(btn).clicked() && !already_added {
                                                    selected_app = Some(app.clone());
                                                }
                                            },
                                        );
                                    });
                                });
                            ui.add_space(3.0);
                        }
                    });
            },
        );

        if let Some(app) = selected_app {
            config.audio_channels.push(AudioChannelConfig {
                id: Uuid::new_v4().to_string(),
                name: app.display_name.clone(),
                kind: AudioSourceKind::Application {
                    exe_name: app.exe_name,
                    display_name: app.display_name,
                    pid_hint: app.pid,
                },
                gain_db: 0.0,
                muted: false,
                stream_enabled: true,
                record_tracks: 0b1001,
            });
            signals.config_dirty = true;
            signals.audio_channels_dirty = true;
            self.show_add_audio_app_modal = false;
        } else if should_close {
            self.show_add_audio_app_modal = false;
        }
    }

    fn draw_destination_modal(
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

        // Poll background connection test if running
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
        let mut delete_dest = false;
        let mut start_probe: Option<(DestinationConfig, PublishMetadata)> = None;
        let is_testing = matches!(self.dest_test_state, Some(DestTestState::Running { .. }));

        let stream_profile = config.stream_profile.clone();

        let should_close = show_studio_modal(
            ctx,
            "modal_edit_dest",
            "Configurar destino RTMP / RTMPS",
            470.0,
            |ui| {
                if let Some(dest) = config.destinations.iter_mut().find(|d| d.id == dest_id) {
                    ui.horizontal(|ui| {
                        ui.label("Nombre:");
                        changed |= ui.text_edit_singleline(&mut dest.name).changed();
                    });
                    ui.horizontal(|ui| {
                        ui.label("Lienzo:");
                        ui.add_enabled_ui(!stream_active, |ui| {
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
                    });

                    ui.add_space(4.0);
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
                    if ui
                        .add(
                            egui::TextEdit::singleline(&mut dest.server_url)
                                .desired_width(f32::INFINITY),
                        )
                        .changed()
                    {
                        self.dest_test_state = None;
                        changed = true;
                    }

                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        ui.label("Clave de emisión (Stream Key):");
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

                    ui.add_space(8.0);
                    ui.separator();
                    ui.add_space(4.0);

                    ui.horizontal(|ui| {
                        let probe_btn = ui
                            .add_enabled(
                                !stream_active && !is_testing,
                                egui::Button::new(if is_testing {
                                    "Probando..."
                                } else {
                                    "Probar conexión"
                                }),
                            )
                            .on_disabled_hover_text(if stream_active {
                                "Detén el directo antes de probar otra conexión"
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
                            };
                            start_probe = Some((dest.clone(), meta));
                        }

                        if dest.platform == PlatformKind::Custom {
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    if ui
                                        .add_enabled(
                                            !stream_active,
                                            egui::Button::new(
                                                RichText::new("Eliminar destino")
                                                    .color(theme::LIVE_RED),
                                            ),
                                        )
                                        .clicked()
                                    {
                                        delete_dest = true;
                                    }
                                },
                            );
                        }
                    });

                    if let Some(st) = &self.dest_test_state {
                        ui.add_space(4.0);
                        match st {
                            DestTestState::Running { .. } => {
                                ui.label(
                                    RichText::new("Probando conexión RTMP/RTMPS...")
                                        .size(11.5)
                                        .color(theme::GAME_CYAN),
                                );
                            }
                            DestTestState::Ok(dur) => {
                                ui.label(
                                    RichText::new(format!(
                                        "✓ Conexión exitosa ({} ms)",
                                        dur.as_millis()
                                    ))
                                    .size(11.5)
                                    .strong()
                                    .color(theme::OK_GREEN),
                                );
                            }
                            DestTestState::Err(err) => {
                                ui.label(
                                    RichText::new(format!("✕ {err}"))
                                        .size(11.0)
                                        .color(theme::LIVE_RED),
                                );
                            }
                        }
                    }
                }
            });

        if let Some((dest_clone, meta)) = start_probe {
            let (tx, rx) = mpsc::channel();
            self.dest_test_state = Some(DestTestState::Running { rx });
            let _ = std::thread::Builder::new()
                .name("zlive-rtmp-probe".to_string())
                .spawn(move || {
                    let res = ParsedRtmpUrl::parse_destination(&dest_clone)
                        .and_then(|url| RtmpClient::test_connection(&url, &meta))
                        .map_err(|e| e.to_string());
                    let _ = tx.send(res);
                });
        }

        if delete_dest {
            history.push_snapshot(snapshot);
            config.destinations.retain(|d| d.id != dest_id);
            signals.config_dirty = true;
            self.editing_dest_id = None;
            self.dest_show_key = false;
            self.dest_test_state = None;
            return;
        }
        if changed {
            history.push_snapshot(snapshot);
            signals.config_dirty = true;
        }
        if should_close {
            self.editing_dest_id = None;
            self.dest_show_key = false;
            self.dest_test_state = None;
        }
    }

    fn draw_close_confirm_modal(
        &mut self,
        ctx: &egui::Context,
        stream_active: bool,
        recording_active: bool,
        signals: &mut UiSignals,
    ) {
        let mut close_modal = false;
        let what = match (stream_active, recording_active) {
            (true, true) => "hay un directo y una grabación activos",
            (true, false) => "hay un directo en vivo activo",
            (false, true) => "hay una grabación en curso",
            (false, false) => "no hay sesiones activas",
        };

        let should_close = show_studio_modal(
            ctx,
            "modal_close_confirm",
            "¿Detener y cerrar ZLive?",
            400.0,
            |ui| {
                ui.label(
                    RichText::new(format!(
                        "Actualmente {what}. Si cierras la ventana ahora, se detendrán de forma ordenada y se guardará el archivo fMP4."
                    ))
                    .size(12.0)
                    .color(theme::TEXT_SECONDARY),
                );
                ui.add_space(14.0);
                ui.horizontal(|ui| {
                    if ui
                        .add(
                            egui::Button::new(
                                RichText::new("Seguir en ZLive")
                                    .strong()
                                    .color(theme::TEXT_PRIMARY),
                            )
                            .fill(theme::BG_ELEVATED)
                            .min_size(Vec2::new(150.0, 32.0)),
                        )
                        .clicked()
                    {
                        close_modal = true;
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui
                            .add(
                                egui::Button::new(
                                    RichText::new("Detener y cerrar")
                                        .strong()
                                        .color(Color32::WHITE),
                                )
                                .fill(theme::LIVE_RED)
                                .min_size(Vec2::new(150.0, 32.0)),
                            )
                            .clicked()
                        {
                            signals.confirm_force_close = true;
                            close_modal = true;
                        }
                    });
                });
            },
        );

        self.show_close_confirm = !(close_modal || should_close);
    }

    fn draw_settings_modal(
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

        let should_close = show_studio_modal(
            ctx,
            "modal_settings",
            "Ajustes de ZLive",
            520.0,
            |ui| {
                ui.spacing_mut().slider_width = 170.0;
                egui::ScrollArea::vertical()
                    .max_height(520.0)
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Hardware y Motor GPU").strong().size(13.0));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui
                            .small_button("Abrir carpeta de logs")
                            .on_hover_text("Abre %APPDATA%\\ZLive\\ZLive\\config\\logs")
                            .clicked()
                        {
                            signals.open_logs_folder = true;
                        }
                    });
                });
                ui.label(
                    RichText::new(format!(
                        "GPU activa: {} ({} MB VRAM) · Direct3D 11 Zero-Copy",
                        telemetry.gpu_name, telemetry.gpu_vram_mb
                    ))
                    .size(12.0)
                    .color(theme::TEXT_SECONDARY),
                );
                ui.separator();

                ui.label(RichText::new("Audio y Micrófono (WASAPI 48 kHz)").strong().size(13.0));
                if let Some(mic_ch) = config
                    .audio_channels
                    .iter_mut()
                    .find(|ch| matches!(ch.kind, AudioSourceKind::Microphone { .. }))
                    && let AudioSourceKind::Microphone { device_id } = &mut mic_ch.kind
                {
                    let selected_label = match device_id.as_deref() {
                        None | Some("") => "Predeterminado de Windows".to_string(),
                        Some(id) => microphones
                            .iter()
                            .find(|m| m.id == id)
                            .map(|m| m.name.clone())
                            .unwrap_or_else(|| "Dispositivo guardado (no conectado)".to_string()),
                    };
                    ui.horizontal(|ui| {
                        ui.label("Micrófono:");
                        egui::ComboBox::from_id_salt("settings_mic_device")
                            .width(300.0)
                            .selected_text(truncate(&selected_label, 38))
                            .show_ui(ui, |ui| {
                                if ui
                                    .selectable_label(device_id.is_none(), "Predeterminado de Windows")
                                    .clicked()
                                {
                                    *device_id = None;
                                    changed = true;
                                    signals.audio_channels_dirty = true;
                                }
                                for mic in microphones {
                                    let is_sel = device_id.as_deref() == Some(mic.id.as_str());
                                    if ui.selectable_label(is_sel, &mic.name).clicked() {
                                        *device_id = Some(mic.id.clone());
                                        changed = true;
                                        signals.audio_channels_dirty = true;
                                    }
                                }
                            });
                        if ui
                            .small_button("↻")
                            .on_hover_text("Actualizar dispositivos de audio")
                            .clicked()
                        {
                            signals.refresh_audio_devices = true;
                        }
                    });
                }
                ui.separator();

                ui.label(RichText::new("Perfil de Emisión (CBR NVENC)").strong().size(13.0));
                ui.horizontal(|ui| {
                    ui.label("Códec:");
                    changed |= ui
                        .selectable_value(
                            &mut config.stream_profile.codec,
                            VideoCodec::H264,
                            VideoCodec::H264.label(),
                        )
                        .changed();
                    changed |= ui
                        .selectable_value(
                            &mut config.stream_profile.codec,
                            VideoCodec::Hevc,
                            VideoCodec::Hevc.label(),
                        )
                        .changed();
                });
                ui.label(
                    RichText::new(
                        "H.264: compatibilidad universal (Twitch/Kick/TikTok/IG) · HEVC: Enhanced RTMP (YouTube)",
                    )
                    .size(10.5)
                    .color(theme::TEXT_MUTED),
                );
                changed |= ui
                    .add(
                        egui::Slider::new(&mut config.stream_profile.bitrate_kbps, 2500..=15000)
                            .text("Bitrate 16:9 (kbps)"),
                    )
                    .changed();
                changed |= ui
                    .add(
                        egui::Slider::new(
                            &mut config.stream_profile.vertical_bitrate_kbps,
                            2500..=15000,
                        )
                        .text("Bitrate 9:16 (kbps)"),
                    )
                    .changed();
                ui.horizontal(|ui| {
                    ui.label("Audio AAC:");
                    for kbps in [128u32, 160, 192] {
                        changed |= ui
                            .selectable_value(
                                &mut config.stream_profile.audio_bitrate_kbps,
                                kbps,
                                format!("{kbps} kbps"),
                            )
                            .changed();
                    }
                });
                ui.horizontal(|ui| {
                    ui.label("FPS:");
                    changed |= ui
                        .selectable_value(&mut config.stream_profile.fps, 60, "60 fps")
                        .changed();
                    changed |= ui
                        .selectable_value(&mut config.stream_profile.fps, 30, "30 fps")
                        .changed();
                    ui.add_space(12.0);
                    ui.label("Keyframe:");
                    changed |= ui
                        .selectable_value(&mut config.stream_profile.keyframe_interval_secs, 2, "2 s")
                        .changed();
                    changed |= ui
                        .selectable_value(&mut config.stream_profile.keyframe_interval_secs, 1, "1 s")
                        .changed();
                });

                ui.separator();
                ui.label(
                    RichText::new("Perfil de Grabación de Gameplays (fMP4 a prueba de cortes)")
                        .strong()
                        .size(13.0),
                );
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

                if config.record_profile.mode == RecordMode::IndependentCqp {
                    ui.horizontal(|ui| {
                        ui.label("Códec grabación:");
                        changed |= ui
                            .selectable_value(
                                &mut config.record_profile.codec,
                                VideoCodec::Hevc,
                                "HEVC (Recomendado)",
                            )
                            .changed();
                        changed |= ui
                            .selectable_value(
                                &mut config.record_profile.codec,
                                VideoCodec::H264,
                                "H.264",
                            )
                            .changed();
                    });
                    changed |= ui
                        .add(
                            egui::Slider::new(&mut config.record_profile.cqp, 14..=26)
                                .text("CQP (menor = más calidad, 18–20 ideal)"),
                        )
                        .changed();
                }

                changed |= ui
                    .checkbox(
                        &mut config.record_profile.multi_track_audio,
                        "Guardar 4 pistas de audio separadas en el MP4 (Master / Juego / Mic / Apps)",
                    )
                    .changed();

                ui.horizontal(|ui| {
                    ui.label("Carpeta:");
                    changed |= ui
                        .text_edit_singleline(&mut config.record_profile.output_dir)
                        .changed();
                    if ui.button("Elegir...").clicked()
                        && let Some(dir) = rfd::FileDialog::new().pick_folder()
                    {
                        config.record_profile.output_dir = dir.to_string_lossy().into_owned();
                        changed = true;
                    }
                });
                });
                ui.add_space(10.0);
                ui.separator();
                ui.add_space(6.0);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui
                        .add(
                            egui::Button::new(RichText::new("Cerrar").color(theme::TEXT_PRIMARY))
                                .fill(theme::BG_ELEVATED)
                                .min_size(Vec2::new(96.0, 28.0)),
                        )
                        .clicked()
                    {
                        close_clicked = true;
                    }
                });
            },
        );

        if changed {
            history.push_snapshot(snapshot);
            signals.config_dirty = true;
        }
        self.show_settings = !(close_clicked || should_close);
    }
}

/// Renders a crisp Obsidian studio modal using `egui::Modal` (`Order::Foreground`),
/// guaranteeing the dimmed backdrop stays BEHIND the modal, `ComboBox` popups stay on top,
/// and `Escape`, clicking outside, or clicking `×` closes the dialog cleanly.
/// Returns `true` when the user requested closing the modal.
fn show_studio_modal(
    ctx: &egui::Context,
    id_salt: &str,
    title: &str,
    width: f32,
    body: impl FnOnce(&mut egui::Ui),
) -> bool {
    let mut closed_by_x = false;
    let modal_id = egui::Id::unique(id_salt);
    let modal_resp = egui::Modal::new(modal_id)
        .area(egui::Modal::default_area(modal_id).fade_in(false))
        .backdrop_color(Color32::from_rgba_unmultiplied(5, 6, 10, 180))
        .frame(
            egui::Frame::new()
                .fill(Color32::from_rgb(19, 22, 32))
                .stroke(Stroke::new(1.0, theme::BORDER_STRONG))
                .corner_radius(CornerRadius::same(12))
                .inner_margin(Margin::symmetric(18, 14)),
        )
        .show(ctx, |ui| {
            ui.set_width(width);
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(title)
                        .size(14.5)
                        .strong()
                        .color(theme::TEXT_PRIMARY),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui
                        .add(
                            egui::Button::new(
                                RichText::new("×").size(13.0).color(theme::TEXT_SECONDARY),
                            )
                            .fill(Color32::TRANSPARENT)
                            .stroke(Stroke::NONE)
                            .min_size(Vec2::new(24.0, 24.0)),
                        )
                        .on_hover_text("Cerrar (Esc)")
                        .clicked()
                    {
                        closed_by_x = true;
                    }
                });
            });
            ui.add_space(4.0);
            ui.separator();
            ui.add_space(6.0);
            body(ui);
        });

    closed_by_x || (!modal_resp.any_popup_open && modal_resp.should_close())
}

fn draw_stereo_vu_bar(ui: &mut egui::Ui, peak_l: f32, peak_r: f32) {
    let w = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(Vec2::new(w, 6.0), egui::Sense::hover());
    let painter = ui.painter();
    painter.rect_filled(rect, CornerRadius::same(2), theme::BG_CANVAS);

    let level = ((peak_l + peak_r) * 0.5).clamp(0.0, 1.0);
    let norm = if level <= 0.001 {
        0.0
    } else {
        let db = 20.0 * level.log10();
        ((db + 54.0) / 54.0).clamp(0.0, 1.0)
    };
    if norm > 0.01 {
        let fill_w = rect.width() * norm;
        let fill_rect = Rect::from_min_size(rect.min, Vec2::new(fill_w, rect.height()));
        let col = if norm > 0.90 {
            theme::LIVE_RED
        } else if norm > 0.72 {
            theme::WARN_AMBER
        } else {
            theme::OK_GREEN
        };
        painter.rect_filled(fill_rect, CornerRadius::same(2), col);
    }
}

struct StudioTabViewer<'a> {
    state: &'a mut StudioUiState,
    config: &'a mut StudioConfig,
    history: &'a mut UndoStack<StudioConfig>,
    layer_sizes: &'a HashMap<String, [f32; 2]>,
    audio_engine: &'a AudioEngine,
    recording_stats: &'a RecordingStats,
    stream_stats: &'a StreamStats,
    telemetry: &'a EngineTelemetry,
    signals: &'a mut UiSignals,
    modal_open: bool,
}

impl TabViewer for StudioTabViewer<'_> {
    type Tab = StudioPane;

    fn id(&mut self, tab: &mut Self::Tab) -> egui::Id {
        egui::Id::unique(("zlive_pane", *tab))
    }

    fn title(&mut self, tab: &mut Self::Tab) -> egui::WidgetText {
        tab.title().into()
    }

    fn ui(&mut self, ui: &mut egui::Ui, tab: &mut Self::Tab) {
        self.state.last_pane_rects.insert(*tab, ui.max_rect());
        match tab {
            StudioPane::Viewport => {
                let rect = ui.max_rect();
                ui.painter().rect_filled(rect, CornerRadius::ZERO, theme::BG_CANVAS);
                let res = self.state.canvas_interaction.show_viewport(
                    ui,
                    self.config,
                    self.history,
                    &mut self.state.active_canvas,
                    &mut self.state.selected_layer_id,
                    self.layer_sizes,
                    self.modal_open,
                );
                self.signals.config_dirty |= res.dirty;
            }
            StudioPane::Scenes => {
                self.state
                    .draw_scenes_pane(ui, self.config, self.history, self.signals);
            }
            StudioPane::Sources => {
                self.state
                    .draw_sources_pane(ui, self.config, self.history, self.signals);
            }
            StudioPane::AudioMixer => {
                self.state
                    .draw_audio_module(ui, self.config, self.audio_engine, self.signals);
            }
            StudioPane::Destinations => {
                self.state
                    .draw_destinations_module(ui, self.config, self.stream_stats, self.signals);
            }
            StudioPane::ControlRoom => {
                self.state.draw_control_room_module(
                    ui,
                    self.config,
                    self.recording_stats,
                    self.stream_stats,
                    self.telemetry,
                    self.signals,
                );
            }
            StudioPane::Inspector => {
                self.state.draw_inspector_pane(
                    ui,
                    self.config,
                    self.history,
                    self.layer_sizes,
                    self.signals,
                );
            }
        }
    }

    fn is_closeable(&self, tab: &Self::Tab) -> bool {
        *tab != StudioPane::Viewport && !self.config.dock_locked
    }

    fn allowed_in_windows(&self, tab: &mut Self::Tab) -> bool {
        *tab != StudioPane::Viewport
    }

    fn scroll_bars(&self, _tab: &Self::Tab) -> [bool; 2] {
        [false, false]
    }
}

fn draw_toggle_switch(ui: &mut egui::Ui, on: &mut bool) -> bool {
    let desired = Vec2::new(32.0, 17.0);
    let (rect, mut resp) = ui.allocate_exact_size(desired, egui::Sense::click());
    if resp.clicked() {
        *on = !*on;
        resp.mark_changed();
    }
    let painter = ui.painter();
    let radius = rect.height() * 0.5;
    let bg = if *on { theme::ACCENT } else { theme::BG_HOVER };
    painter.rect_filled(rect, CornerRadius::same(radius as u8), bg);
    let knob_x = if *on {
        rect.right() - radius
    } else {
        rect.left() + radius
    };
    painter.circle_filled(
        egui::Pos2::new(knob_x, rect.center().y),
        radius - 2.5,
        Color32::WHITE,
    );
    resp.changed()
}

fn format_duration(secs: f32) -> String {
    let total = secs.max(0.0) as u64;
    let h = total / 3600;
    let m = (total % 3600) / 60;
    let s = total % 60;
    if h > 0 {
        format!("{h:02}:{m:02}:{s:02}")
    } else {
        format!("{m:02}:{s:02}")
    }
}

fn truncate(s: &str, max_chars: usize) -> String {
    if s.chars().count() <= max_chars {
        s.to_string()
    } else {
        let mut out: String = s.chars().take(max_chars.saturating_sub(1)).collect();
        out.push('…');
        out
    }
}

fn format_kbps(kbps: u32) -> String {
    if kbps >= 1000 {
        format!("{:.1} Mbps", kbps as f32 / 1000.0)
    } else {
        format!("{kbps} kbps")
    }
}

fn short_gpu_name(name: &str) -> String {
    name.replace("NVIDIA GeForce ", "")
        .replace("AMD Radeon(TM) ", "AMD ")
}

#[cfg(test)]
mod ui_tests {
    use super::*;
    use crate::dock::{StudioPane, float_pane};

    fn test_fixture() -> (StudioConfig, UndoStack<StudioConfig>, StudioUiState, AudioEngine) {
        let cfg = StudioConfig::default_studio(r"\\.\DISPLAY1", "Monitor 1 (1920x1080)");
        let hist = UndoStack::new(32);
        let ui_state = StudioUiState::from_config(&cfg);
        let audio = AudioEngine::start(vec![]);
        (cfg, hist, ui_state, audio)
    }

    fn run_frame(
        ctx: &egui::Context,
        size: Vec2,
        events: Vec<egui::Event>,
        ui_state: &mut StudioUiState,
        cfg: &mut StudioConfig,
        hist: &mut UndoStack<StudioConfig>,
        audio: &AudioEngine,
    ) {
        let raw_input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, size)),
            events,
            ..Default::default()
        };
        let layer_sizes = HashMap::new();
        let rec_stats = RecordingStats::default();
        let stream_stats = StreamStats::default();
        let telem = EngineTelemetry {
            gpu_name: "Test GPU".to_string(),
            compositor_fps: 60.0,
            ..Default::default()
        };
        let mut out = ctx.run_ui(raw_input, |ui| {
            let _ = ui_state.render(
                ui,
                cfg,
                hist,
                &[],
                &[],
                &layer_sizes,
                audio,
                &[],
                &[],
                &rec_stats,
                &stream_stats,
                &telem,
            );
        });
        out.textures_delta.clear();
    }

    fn ptr_move(pos: egui::Pos2) -> egui::Event {
        egui::Event::PointerMoved(pos)
    }

    fn ptr_btn(pos: egui::Pos2, pressed: bool) -> egui::Event {
        egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        }
    }

    #[test]
    fn dock_separator_drag_resizes_scenes_and_viewport() {
        let (mut cfg, mut hist, mut ui_state, audio) = test_fixture();
        let ctx = egui::Context::default();
        let size = Vec2::new(1600.0, 900.0);

        for _ in 0..3 {
            run_frame(&ctx, size, vec![], &mut ui_state, &mut cfg, &mut hist, &audio);
        }

        let scenes_before = ui_state.last_pane_rects[&StudioPane::Scenes];
        let vp_before = ui_state.last_pane_rects[&StudioPane::Viewport];
        let sep_x = (scenes_before.right() + vp_before.left()) * 0.5;
        let sep_y = scenes_before.center().y;

        run_frame(&ctx, size, vec![ptr_move(egui::pos2(sep_x, sep_y))], &mut ui_state, &mut cfg, &mut hist, &audio);
        run_frame(&ctx, size, vec![ptr_btn(egui::pos2(sep_x, sep_y), true)], &mut ui_state, &mut cfg, &mut hist, &audio);
        run_frame(&ctx, size, vec![ptr_move(egui::pos2(sep_x + 60.0, sep_y))], &mut ui_state, &mut cfg, &mut hist, &audio);
        run_frame(&ctx, size, vec![ptr_move(egui::pos2(sep_x + 120.0, sep_y))], &mut ui_state, &mut cfg, &mut hist, &audio);
        run_frame(&ctx, size, vec![ptr_btn(egui::pos2(sep_x + 120.0, sep_y), false)], &mut ui_state, &mut cfg, &mut hist, &audio);
        run_frame(&ctx, size, vec![], &mut ui_state, &mut cfg, &mut hist, &audio);

        let scenes_after = ui_state.last_pane_rects[&StudioPane::Scenes];
        let vp_after = ui_state.last_pane_rects[&StudioPane::Viewport];
        assert!(
            scenes_after.width() > scenes_before.width() + 80.0,
            "Scenes pane must grow when dragging separator right (before={}, after={})",
            scenes_before.width(),
            scenes_after.width()
        );
        assert!(
            vp_after.width() < vp_before.width() - 80.0,
            "Viewport pane must shrink when dragging separator right (before={}, after={})",
            vp_before.width(),
            vp_after.width()
        );
    }

    #[test]
    fn dock_panel_can_undock_float_and_move_as_window() {
        let (mut cfg, mut hist, mut ui_state, audio) = test_fixture();
        let ctx = egui::Context::default();
        let size = Vec2::new(1600.0, 900.0);

        for _ in 0..2 {
            run_frame(&ctx, size, vec![], &mut ui_state, &mut cfg, &mut hist, &audio);
        }

        let start_rect = Rect::from_min_size(egui::pos2(220.0, 140.0), Vec2::new(280.0, 240.0));
        float_pane(&mut ui_state.dock_state, StudioPane::Scenes, start_rect);
        for _ in 0..3 {
            run_frame(&ctx, size, vec![], &mut ui_state, &mut cfg, &mut hist, &audio);
        }
        assert_eq!(
            ui_state.dock_state.surfaces_count(),
            2,
            "Undocked panel must create a floating window surface"
        );
        let scenes_before = ui_state.last_pane_rects[&StudioPane::Scenes];
        let grab = egui::pos2(scenes_before.center().x, scenes_before.top() - 12.0);

        run_frame(&ctx, size, vec![ptr_move(grab)], &mut ui_state, &mut cfg, &mut hist, &audio);
        run_frame(&ctx, size, vec![ptr_btn(grab, true)], &mut ui_state, &mut cfg, &mut hist, &audio);
        run_frame(&ctx, size, vec![ptr_move(grab + Vec2::new(90.0, 55.0))], &mut ui_state, &mut cfg, &mut hist, &audio);
        run_frame(&ctx, size, vec![ptr_move(grab + Vec2::new(180.0, 110.0))], &mut ui_state, &mut cfg, &mut hist, &audio);
        run_frame(&ctx, size, vec![ptr_btn(grab + Vec2::new(180.0, 110.0), false)], &mut ui_state, &mut cfg, &mut hist, &audio);
        run_frame(&ctx, size, vec![], &mut ui_state, &mut cfg, &mut hist, &audio);

        let scenes_after = ui_state.last_pane_rects[&StudioPane::Scenes];
        let dx = scenes_after.min.x - scenes_before.min.x;
        let dy = scenes_after.min.y - scenes_before.min.y;
        assert!(
            dx > 100.0 && dy > 60.0,
            "Floating window must move when dragging its titlebar (dx={dx}, dy={dy})"
        );
    }

    #[test]
    fn dock_layout_persists_to_json_and_resets_cleanly() {
        let (mut cfg, mut hist, mut ui_state, audio) = test_fixture();
        let ctx = egui::Context::default();
        let size = Vec2::new(1600.0, 900.0);

        float_pane(
            &mut ui_state.dock_state,
            StudioPane::Destinations,
            Rect::from_min_size(egui::pos2(360.0, 200.0), Vec2::new(300.0, 240.0)),
        );
        ui_state.dock_layout_dirty = true;
        cfg.dock_locked = true;
        run_frame(&ctx, size, vec![], &mut ui_state, &mut cfg, &mut hist, &audio);
        assert!(cfg.dock_layout.is_some(), "dock_layout JSON must be saved");

        let json = serde_json::to_string(&cfg).expect("serialize StudioConfig");
        let loaded: StudioConfig = serde_json::from_str(&json).expect("deserialize StudioConfig");
        assert!(loaded.dock_locked, "dock_locked must roundtrip");

        let mut restored_ui = StudioUiState::from_config(&loaded);
        assert_eq!(restored_ui.dock_state.surfaces_count(), 2);

        restored_ui.reset_dock_layout();
        assert_eq!(restored_ui.dock_state.surfaces_count(), 1);
        for pane in [
            StudioPane::Viewport,
            StudioPane::Scenes,
            StudioPane::Sources,
            StudioPane::AudioMixer,
            StudioPane::Destinations,
            StudioPane::ControlRoom,
            StudioPane::Inspector,
        ] {
            assert!(
                restored_ui.dock_state.find_tab(&pane).is_some(),
                "pane {pane:?} missing after reset"
            );
        }
    }

    #[test]
    fn canvas_layer_drag_and_edge_handle_resize_work() {
        let (mut cfg, mut hist, mut ui_state, audio) = test_fixture();
        let ctx = egui::Context::default();
        let size = Vec2::new(1600.0, 900.0);
        cfg.viewport_mode = ViewportMode::HorizontalOnly;

        let display_id = cfg
            .active_scene()
            .unwrap()
            .layers
            .last()
            .unwrap()
            .id
            .clone();
        ui_state.active_canvas = CanvasKind::Horizontal;
        ui_state.selected_layer_id = Some(display_id.clone());

        for _ in 0..3 {
            run_frame(&ctx, size, vec![], &mut ui_state, &mut cfg, &mut hist, &audio);
        }

        // Compute the exact screen rect of the 16:9 Horizontal canvas inside Viewport pane
        let vp_rect = ui_state.last_pane_rects[&StudioPane::Viewport];
        let avail = vp_rect.shrink2(egui::vec2(18.0, 14.0));
        let header_h = 22.0;
        let max_h = (avail.height() - header_h).max(40.0);
        let max_w = avail.width().max(40.0);
        let aspect = CanvasKind::Horizontal.aspect_ratio();
        let (cw, ch) = if max_w / max_h > aspect {
            (max_h * aspect, max_h)
        } else {
            (max_w, max_w / aspect)
        };
        let canvas_rect = Rect::from_min_size(
            egui::pos2(avail.center().x - cw * 0.5, avail.center().y - (ch + header_h) * 0.5 + header_h),
            Vec2::new(cw, ch),
        );

        // 1. Grab the bottom-right corner handle (right on the canvas edge!) and shrink inward
        let corner = canvas_rect.right_bottom();
        run_frame(&ctx, size, vec![ptr_move(corner)], &mut ui_state, &mut cfg, &mut hist, &audio);
        run_frame(&ctx, size, vec![ptr_btn(corner, true)], &mut ui_state, &mut cfg, &mut hist, &audio);
        run_frame(&ctx, size, vec![ptr_move(corner - Vec2::new(60.0, 34.0))], &mut ui_state, &mut cfg, &mut hist, &audio);
        run_frame(&ctx, size, vec![ptr_move(corner - Vec2::new(120.0, 68.0))], &mut ui_state, &mut cfg, &mut hist, &audio);
        run_frame(&ctx, size, vec![ptr_btn(corner - Vec2::new(120.0, 68.0), false)], &mut ui_state, &mut cfg, &mut hist, &audio);

        let after_resize = cfg.active_scene().unwrap().layer(&display_id).unwrap().horizontal;
        assert!(
            after_resize.width < 1920.0 && after_resize.height < 1080.0,
            "Bottom-right edge handle must resize full-canvas layer (got {}x{})",
            after_resize.width,
            after_resize.height
        );
        assert!(hist.can_undo(), "Resize must record an Undo snapshot");

        // 2. Now drag the center of the resized layer to move it
        let layer_center = egui::pos2(
            canvas_rect.left() + ((after_resize.x + after_resize.width * 0.5) / 1920.0) * cw,
            canvas_rect.top() + ((after_resize.y + after_resize.height * 0.5) / 1080.0) * ch,
        );
        let x0 = after_resize.x;
        let y0 = after_resize.y;
        run_frame(&ctx, size, vec![ptr_move(layer_center)], &mut ui_state, &mut cfg, &mut hist, &audio);
        run_frame(&ctx, size, vec![ptr_btn(layer_center, true)], &mut ui_state, &mut cfg, &mut hist, &audio);
        run_frame(&ctx, size, vec![ptr_move(layer_center + Vec2::new(40.0, 25.0))], &mut ui_state, &mut cfg, &mut hist, &audio);
        run_frame(&ctx, size, vec![ptr_move(layer_center + Vec2::new(80.0, 50.0))], &mut ui_state, &mut cfg, &mut hist, &audio);
        run_frame(&ctx, size, vec![ptr_btn(layer_center + Vec2::new(80.0, 50.0), false)], &mut ui_state, &mut cfg, &mut hist, &audio);

        let after_move = cfg.active_scene().unwrap().layer(&display_id).unwrap().horizontal;
        assert!(
            after_move.x > x0 + 50.0 && after_move.y > y0 + 30.0,
            "Dragging layer center must move it (before=({x0},{y0}), after=({},{}))",
            after_move.x,
            after_move.y
        );
    }

    #[test]
    fn all_default_docks_fit_inside_viewport_without_overflow() {
        for (w, h) in [(1440.0, 860.0), (1920.0, 1080.0)] {
            let (mut cfg, mut hist, mut ui_state, audio) = test_fixture();
            let ctx = egui::Context::default();
            let size = Vec2::new(w, h);
            let screen = Rect::from_min_size(egui::Pos2::ZERO, size);

            for _ in 0..3 {
                run_frame(&ctx, size, vec![], &mut ui_state, &mut cfg, &mut hist, &audio);
            }

            for pane in [
                StudioPane::Viewport,
                StudioPane::Scenes,
                StudioPane::Sources,
                StudioPane::AudioMixer,
                StudioPane::Destinations,
                StudioPane::ControlRoom,
                StudioPane::Inspector,
            ] {
                let r = ui_state
                    .last_pane_rects
                    .get(&pane)
                    .copied()
                    .unwrap_or_else(|| panic!("pane {pane:?} not rendered at {w}x{h}"));
                assert!(
                    r.width() >= 180.0 && r.height() >= 120.0,
                    "pane {pane:?} too small at {w}x{h}: {r:?}"
                );
                assert!(
                    r.left() >= screen.left() - 2.0
                        && r.top() >= screen.top() - 2.0
                        && r.right() <= screen.right() + 2.0
                        && r.bottom() <= screen.bottom() + 2.0,
                    "pane {pane:?} overflows screen {screen:?}: {r:?}"
                );
            }
        }
    }
}
