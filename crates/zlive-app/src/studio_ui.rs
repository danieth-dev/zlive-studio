use std::collections::HashMap;
use std::sync::mpsc;

use egui::{Color32, CornerRadius, Margin, Rect, RichText, Sense, Stroke, StrokeKind, Vec2, pos2, vec2};
use egui_dock::{DockArea, DockState, TabViewer};
use uuid::Uuid;
use zlive_audio::{AudioAppInfo, AudioDeviceInfo, AudioEngine};
use zlive_capture::{DisplayInfo, WebcamInfo, WindowInfo, probe_image_dimensions};
use zlive_core::{
    AudioChannelConfig, AudioFilterConfig, AudioSourceKind, CanvasKind, CropRect,
    DestinationConfig, EngineTelemetry, HotkeyAction, HotkeyBinding, HotkeysConfig, Layer,
    PlatformKind, RecordMode, Scene, SourceKind, StudioConfig, TransitionKind, UndoStack,
    VideoCodec, ViewportMode,
};
use zlive_encode::{RecordingStats, ReplayBufferStats};
use zlive_stream::{
    DestinationConnectionState, ParsedRtmpUrl, PublishMetadata, RtmpClient, StreamStats,
};

use crate::canvas_view::CanvasInteractionState;
use crate::dock::{
    StudioPane, default_dock_state, is_pane_open, load_dock_state, obsidian_dock_style,
    toggle_pane,
};
use crate::icons::{IconKind, icon_button, icon_label_button, paint_icon};
use crate::theme;

#[derive(Default)]
pub struct UiSignals {
    pub config_dirty: bool,
    pub audio_channels_dirty: bool,
    pub hotkeys_dirty: bool,
    pub scene_switched_fade_ms: Option<u32>,
    pub refresh_capture_sources: bool,
    pub refresh_audio_apps: bool,
    pub refresh_audio_devices: bool,
    pub toggle_recording: bool,
    pub toggle_replay_buffer: bool,
    pub save_replay_clip: bool,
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
    Style,
    Crop,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingsTab {
    General,
    Audio,
    Stream,
    Recording,
    Hotkeys,
}

impl SettingsTab {
    pub const ALL: [Self; 5] = [
        Self::General,
        Self::Audio,
        Self::Stream,
        Self::Recording,
        Self::Hotkeys,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            Self::General => "General y GPU",
            Self::Audio => "Audio",
            Self::Stream => "Emisión",
            Self::Recording => "Grabación",
            Self::Hotkeys => "Atajos",
        }
    }

    pub const fn icon(self) -> IconKind {
        match self {
            Self::General => IconKind::Monitor,
            Self::Audio => IconKind::Mic,
            Self::Stream => IconKind::Broadcast,
            Self::Recording => IconKind::RecordDot,
            Self::Hotkeys => IconKind::Sliders,
        }
    }
}

pub struct StudioUiState {
    pub active_canvas: CanvasKind,
    pub selected_layer_id: Option<String>,
    pub dock_state: DockState<StudioPane>,
    pub last_pane_rects: HashMap<StudioPane, Rect>,
    pub last_settings_modal_rect: Option<Rect>,
    pub inspector_tab: InspectorTab,
    pub settings_tab: SettingsTab,
    pub audio_mixer_vertical: bool,
    pub show_settings: bool,
    pub show_add_source_modal: bool,
    pub show_add_audio_app_modal: bool,
    pub audio_app_search: String,
    pub editing_audio_fx_id: Option<String>,
    pub editing_dest_id: Option<String>,
    pub capturing_hotkey: Option<HotkeyAction>,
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
            last_settings_modal_rect: None,
            inspector_tab: InspectorTab::Style,
            settings_tab: SettingsTab::General,
            audio_mixer_vertical: false,
            show_settings: false,
            show_add_source_modal: false,
            show_add_audio_app_modal: false,
            audio_app_search: String::new(),
            editing_audio_fx_id: None,
            editing_dest_id: None,
            capturing_hotkey: None,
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
        webcams: &[WebcamInfo],
        layer_sizes: &HashMap<String, [f32; 2]>,
        audio_engine: &AudioEngine,
        audio_apps: &[AudioAppInfo],
        microphones: &[AudioDeviceInfo],
        recording_stats: &RecordingStats,
        replay_stats: &ReplayBufferStats,
        stream_stats: &StreamStats,
        telemetry: &EngineTelemetry,
    ) -> UiSignals {
        let mut signals = UiSignals::default();
        self.last_settings_modal_rect = None;

        let modal_open = self.show_add_source_modal
            || self.show_add_audio_app_modal
            || self.editing_audio_fx_id.is_some()
            || self.editing_dest_id.is_some()
            || self.show_settings
            || self.show_close_confirm;

        self.handle_keyboard_shortcuts(ui, config, history, modal_open, &mut signals);

        // 1. Top Broadcast Command Bar (46 px)
        egui::Panel::top("zlive_top_bar")
            .exact_size(46.0)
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
                    replay_stats,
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
        let mut dock_state = std::mem::replace(&mut self.dock_state, DockState::new(vec![]));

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
                    replay_stats,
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
                    .show_leaf_close_all_buttons(false)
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

        // 3. Native egui::Modal overlays (Obsidian Crimson card strictly ABOVE backdrop)
        if self.show_add_source_modal {
            self.draw_add_source_modal(
                ui.ctx(),
                config,
                history,
                displays,
                windows,
                webcams,
                &mut signals,
            );
        }
        if self.show_add_audio_app_modal {
            self.draw_add_audio_app_modal(ui.ctx(), config, audio_apps, &mut signals);
        }
        if self.editing_audio_fx_id.is_some() {
            self.draw_audio_fx_modal(ui.ctx(), config, history, &mut signals);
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
        replay_stats: &ReplayBufferStats,
        stream_stats: &StreamStats,
        telemetry: &EngineTelemetry,
        signals: &mut UiSignals,
    ) {
        ui.horizontal_centered(|ui| {
            ui.spacing_mut().item_spacing.x = 7.0;

            // Left: Paneles menu button with painted vector Menu icon
            let mb = ui.menu_button(
                RichText::new("     Paneles").size(12.0).color(theme::TEXT_PRIMARY),
                |ui| {
                    ui.set_min_width(220.0);
                    ui.label(theme::semibold("Paneles acoplables", 11.5, theme::TEXT_MUTED));
                    ui.add_space(2.0);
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
            let menu_icon_r = Rect::from_center_size(
                pos2(mb.response.rect.left() + 14.0, mb.response.rect.center().y),
                Vec2::splat(13.0),
            );
            paint_icon(ui.painter(), menu_icon_r, IconKind::Menu, theme::TEXT_SECONDARY);

            // Brand / Active Scene Pill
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
                        ui.spacing_mut().item_spacing.x = 5.0;
                        let (z_r, _) = ui.allocate_exact_size(Vec2::splat(14.0), Sense::hover());
                        ui.painter()
                            .rect_filled(z_r, CornerRadius::same(3), theme::ACCENT);
                        paint_icon(ui.painter(), z_r.shrink(2.0), IconKind::BrandZ, Color32::WHITE);
                        ui.label(theme::semibold("ZLive", 12.0, theme::TEXT_PRIMARY));
                        ui.label(RichText::new("/").size(12.0).color(theme::TEXT_MUTED));
                        ui.label(
                            RichText::new(truncate(scene_name, 18))
                                .size(12.0)
                                .color(theme::TEXT_SECONDARY),
                        );
                    });
                });

            ui.add_space(4.0);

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
                            let btn = egui::Button::new(if active {
                                theme::semibold(label, 11.5, theme::TEXT_PRIMARY)
                            } else {
                                RichText::new(label).size(11.5).color(theme::TEXT_SECONDARY)
                            })
                            .fill(if active {
                                theme::BG_SEGMENT_ACTIVE
                            } else {
                                Color32::TRANSPARENT
                            })
                            .stroke(if active {
                                Stroke::new(1.0, theme::BORDER_STRONG)
                            } else {
                                Stroke::NONE
                            })
                            .min_size(Vec2::new(0.0, 22.0));
                            let resp = ui.add(btn);
                            if active {
                                let r = resp.rect;
                                ui.painter().rect_filled(
                                    Rect::from_min_max(
                                        pos2(r.left() + 6.0, r.bottom() - 2.0),
                                        pos2(r.right() - 6.0, r.bottom()),
                                    ),
                                    CornerRadius::same(1),
                                    theme::ACCENT,
                                );
                            }
                            if resp.clicked() {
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

            // Gaming Mode Toggle with Gamepad vector icon
            let gm_active = config.game_mode;
            if icon_label_button(
                ui,
                IconKind::Gamepad,
                if gm_active { "Juego ON" } else { "Modo Juego" },
                if gm_active {
                    theme::BG_CANVAS
                } else {
                    theme::TEXT_SECONDARY
                },
                if gm_active {
                    theme::BG_CANVAS
                } else {
                    theme::TEXT_SECONDARY
                },
                if gm_active {
                    theme::GAME_CYAN
                } else {
                    theme::BG_ELEVATED
                },
                if gm_active {
                    theme::GAME_CYAN
                } else {
                    theme::BG_HOVER
                },
                Stroke::new(
                    1.0,
                    if gm_active {
                        theme::GAME_CYAN
                    } else {
                        theme::BORDER_SUBTLE
                    },
                ),
                vec2(0.0, 26.0),
            )
            .on_hover_text("Pausa el preview (< 1% GPU 3D) manteniendo la grabación a 60 fps")
            .clicked()
            {
                config.game_mode = !config.game_mode;
                signals.config_dirty = true;
            }

            // On-Air & Recording tally badges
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
                    (theme::LIVE_BG, theme::LIVE_RED, theme::LIVE_RED)
                } else {
                    (theme::WARN_BG, theme::WARN_AMBER, theme::WARN_AMBER)
                };
                egui::Frame::new()
                    .fill(bg)
                    .stroke(Stroke::new(1.0, border))
                    .corner_radius(CornerRadius::same(6))
                    .inner_margin(Margin::symmetric(8, 3))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 5.0;
                            let (dot_r, _) =
                                ui.allocate_exact_size(Vec2::splat(7.0), Sense::hover());
                            ui.painter().circle_filled(dot_r.center(), 3.3, text_col);
                            let label = if any_live {
                                format!(
                                    "LIVE {} · {}/{} · {}",
                                    format_duration(stream_stats.elapsed_secs),
                                    stream_stats.live_count,
                                    stream_stats.total_count,
                                    format_kbps(stream_stats.total_kbps)
                                )
                            } else {
                                format!(
                                    "CONECTANDO {}/{}",
                                    stream_stats.live_count, stream_stats.total_count
                                )
                            };
                            ui.label(theme::semibold(label, 11.0, text_col));
                        });
                    });
            }

            if recording_stats.active {
                egui::Frame::new()
                    .fill(theme::LIVE_BG)
                    .stroke(Stroke::new(1.0, theme::LIVE_RED))
                    .corner_radius(CornerRadius::same(6))
                    .inner_margin(Margin::symmetric(8, 3))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 5.0;
                            let (dot_r, _) =
                                ui.allocate_exact_size(Vec2::splat(7.0), Sense::hover());
                            ui.painter()
                                .circle_filled(dot_r.center(), 3.3, theme::LIVE_RED);
                            ui.label(theme::semibold(
                                format!(
                                    "REC {} · {:.0} MB",
                                    format_duration(recording_stats.elapsed_secs),
                                    recording_stats.bytes_written as f64 / (1024.0 * 1024.0)
                                ),
                                11.0,
                                theme::LIVE_RED,
                            ));
                        });
                    });
            }

            // Right: Ajustes + Lock + Undo/Redo + Telemetry Pill
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 6.0;

                if icon_label_button(
                    ui,
                    IconKind::Settings,
                    "Ajustes",
                    theme::TEXT_SECONDARY,
                    theme::TEXT_PRIMARY,
                    theme::BG_ELEVATED,
                    theme::BG_HOVER,
                    Stroke::new(1.0, theme::BORDER_STRONG),
                    vec2(0.0, 26.0),
                )
                .clicked()
                {
                    self.show_settings = true;
                    signals.refresh_audio_devices = true;
                }

                let locked = config.dock_locked;
                if icon_label_button(
                    ui,
                    if locked {
                        IconKind::Lock
                    } else {
                        IconKind::Unlock
                    },
                    if locked { "Fijo" } else { "Libre" },
                    if locked {
                        theme::WARN_AMBER
                    } else {
                        theme::TEXT_SECONDARY
                    },
                    if locked {
                        theme::WARN_AMBER
                    } else {
                        theme::TEXT_SECONDARY
                    },
                    if locked {
                        theme::WARN_BG
                    } else {
                        theme::BG_ELEVATED
                    },
                    if locked {
                        theme::WARN_BG
                    } else {
                        theme::BG_HOVER
                    },
                    Stroke::new(
                        1.0,
                        if locked {
                            theme::WARN_AMBER
                        } else {
                            theme::BORDER_SUBTLE
                        },
                    ),
                    vec2(0.0, 26.0),
                )
                .on_hover_text("Bloquear o desbloquear el movimiento/redimensionamiento de paneles")
                .clicked()
                {
                    config.dock_locked = !config.dock_locked;
                    signals.config_dirty = true;
                }

                if ui
                    .add_enabled_ui(history.can_redo(), |ui| {
                        icon_button(
                            ui,
                            IconKind::Redo,
                            vec2(26.0, 26.0),
                            theme::TEXT_SECONDARY,
                            theme::TEXT_PRIMARY,
                            theme::BG_ELEVATED,
                            theme::BG_HOVER,
                            Stroke::new(1.0, theme::BORDER_SUBTLE),
                            "Rehacer (Ctrl+Y)",
                        )
                    })
                    .inner
                    .clicked()
                    && history.redo(config)
                {
                    signals.config_dirty = true;
                }
                if ui
                    .add_enabled_ui(history.can_undo(), |ui| {
                        icon_button(
                            ui,
                            IconKind::Undo,
                            vec2(26.0, 26.0),
                            theme::TEXT_SECONDARY,
                            theme::TEXT_PRIMARY,
                            theme::BG_ELEVATED,
                            theme::BG_HOVER,
                            Stroke::new(1.0, theme::BORDER_SUBTLE),
                            "Deshacer (Ctrl+Z)",
                        )
                    })
                    .inner
                    .clicked()
                    && history.undo(config)
                {
                    signals.config_dirty = true;
                }

                // Clickable Telemetry Health Pill -> "Salud y Encoders" live popover
                if ui.available_width() > 220.0 {
                    let has_error = stream_stats
                        .destinations
                        .iter()
                        .any(|d| d.state == DestinationConnectionState::Error)
                        || recording_stats.last_error.is_some();
                    let has_warning = telemetry.dropped_frames > 0
                        || stream_stats
                            .destinations
                            .iter()
                            .any(|d| d.state == DestinationConnectionState::Reconnecting);
                    let (health_label, health_col) = if has_error {
                        ("Error", theme::LIVE_RED)
                    } else if has_warning {
                        ("Atención", theme::WARN_AMBER)
                    } else {
                        ("Óptimo", theme::OK_GREEN)
                    };

                    let mut telem = format!(
                        "{:.0} fps | {:.2} ms | {:.0} MB",
                        telemetry.compositor_fps,
                        telemetry.gpu_frame_ms,
                        telemetry.process_ram_mb,
                    );
                    if telemetry.dropped_frames > 0 {
                        telem.push_str(&format!(" | {} drop", telemetry.dropped_frames));
                    }
                    if ui.available_width() > 110.0 {
                        telem.push_str(&format!(" | {}", short_gpu_name(&telemetry.gpu_name)));
                    }

                    let mb = ui.menu_button(
                        theme::mono(
                            format!("    {telem}"),
                            10.5,
                            if has_error {
                                theme::LIVE_RED
                            } else if has_warning {
                                theme::WARN_AMBER
                            } else {
                                theme::TEXT_SECONDARY
                            },
                        ),
                        |ui| {
                            ui.set_min_width(310.0);
                            ui.horizontal(|ui| {
                                ui.label(theme::semibold(
                                    "Salud y Encoders",
                                    12.5,
                                    theme::TEXT_PRIMARY,
                                ));
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        ui.label(theme::semibold(health_label, 11.0, health_col));
                                        let (dr, _) = ui
                                            .allocate_exact_size(Vec2::splat(8.0), Sense::hover());
                                        ui.painter().circle_filled(dr.center(), 3.5, health_col);
                                    },
                                );
                            });
                            ui.separator();

                            // GPU & Compositor stats
                            egui::Grid::new("health_gpu_grid")
                                .num_columns(2)
                                .spacing([12.0, 3.0])
                                .show(ui, |ui| {
                                    ui.label(
                                        RichText::new("GPU").size(11.0).color(theme::TEXT_MUTED),
                                    );
                                    ui.label(theme::mono(
                                        format!(
                                            "{} ({} MB VRAM)",
                                            short_gpu_name(&telemetry.gpu_name),
                                            telemetry.gpu_vram_mb
                                        ),
                                        10.5,
                                        theme::TEXT_PRIMARY,
                                    ));
                                    ui.end_row();

                                    ui.label(
                                        RichText::new("Compositor")
                                            .size(11.0)
                                            .color(theme::TEXT_MUTED),
                                    );
                                    ui.label(theme::mono(
                                        format!(
                                            "{:.1} fps · {:.2} ms GPU · {:.0} MB RAM",
                                            telemetry.compositor_fps,
                                            telemetry.gpu_frame_ms,
                                            telemetry.process_ram_mb
                                        ),
                                        10.5,
                                        theme::TEXT_PRIMARY,
                                    ));
                                    ui.end_row();

                                    ui.label(
                                        RichText::new("Sesiones NVENC")
                                            .size(11.0)
                                            .color(theme::TEXT_MUTED),
                                    );
                                    ui.label(theme::mono(
                                        format!(
                                            "{} activas · {} frames perdidos",
                                            telemetry.active_nvenc_sessions,
                                            telemetry.dropped_frames
                                        ),
                                        10.5,
                                        if telemetry.dropped_frames > 0 {
                                            theme::WARN_AMBER
                                        } else {
                                            theme::OK_GREEN
                                        },
                                    ));
                                    ui.end_row();
                                });

                            ui.add_space(4.0);
                            ui.separator();

                            // Recording & Replay Buffer
                            ui.label(theme::semibold(
                                "Grabación y Búfer",
                                11.0,
                                theme::TEXT_SECONDARY,
                            ));
                            if recording_stats.active {
                                let mb = recording_stats.bytes_written as f64 / (1024.0 * 1024.0);
                                ui.label(theme::mono(
                                    format!(
                                        "REC · {} · {:.1} MB · {}",
                                        format_duration(recording_stats.elapsed_secs),
                                        mb,
                                        format_kbps(telemetry.record_kbps)
                                    ),
                                    10.5,
                                    theme::LIVE_RED,
                                ));
                            } else {
                                ui.label(
                                    RichText::new("Grabación: en reposo")
                                        .size(10.5)
                                        .color(theme::TEXT_MUTED),
                                );
                            }
                            if replay_stats.active {
                                let rmb = replay_stats.ram_bytes as f64 / (1024.0 * 1024.0);
                                ui.label(theme::mono(
                                    format!(
                                        "Búfer RAM · {:.0}s/{}s · {:.1} MB · {} clips",
                                        replay_stats.buffered_secs,
                                        replay_stats.target_secs,
                                        rmb,
                                        replay_stats.clips_saved
                                    ),
                                    10.5,
                                    theme::OK_GREEN,
                                ));
                            } else {
                                ui.label(
                                    RichText::new("Replay Buffer: inactivo")
                                        .size(10.5)
                                        .color(theme::TEXT_MUTED),
                                );
                            }

                            ui.add_space(4.0);
                            ui.separator();

                            // Active Multistreams breakdown
                            ui.label(theme::semibold(
                                "Salidas Multistream",
                                11.0,
                                theme::TEXT_SECONDARY,
                            ));
                            if stream_stats.active && !stream_stats.destinations.is_empty() {
                                for d in &stream_stats.destinations {
                                    let (st_txt, st_col) = match d.state {
                                        DestinationConnectionState::Live => {
                                            ("Vivo", theme::OK_GREEN)
                                        }
                                        DestinationConnectionState::Connecting => {
                                            ("Conectando", theme::GAME_CYAN)
                                        }
                                        DestinationConnectionState::Reconnecting => {
                                            ("Reintento", theme::WARN_AMBER)
                                        }
                                        DestinationConnectionState::Error => {
                                            ("Error", theme::LIVE_RED)
                                        }
                                        DestinationConnectionState::Idle => {
                                            ("Detenido", theme::TEXT_MUTED)
                                        }
                                    };
                                    ui.horizontal(|ui| {
                                        ui.label(theme::semibold(
                                            truncate(&d.name, 14),
                                            10.5,
                                            theme::TEXT_PRIMARY,
                                        ));
                                        ui.with_layout(
                                            egui::Layout::right_to_left(egui::Align::Center),
                                            |ui| {
                                                ui.label(theme::mono(
                                                    format!(
                                                        "{st_txt} · {} · {} drop",
                                                        format_kbps(d.bitrate_kbps),
                                                        d.dropped_frames
                                                    ),
                                                    10.0,
                                                    st_col,
                                                ));
                                            },
                                        );
                                    });
                                }
                            } else {
                                ui.label(
                                    RichText::new("Sin emisiones activas (0 sesiones RTMP)")
                                        .size(10.5)
                                        .color(theme::TEXT_MUTED),
                                );
                            }
                        },
                    );
                    ui.painter().circle_filled(
                        pos2(mb.response.rect.left() + 11.0, mb.response.rect.center().y),
                        3.2,
                        health_col,
                    );
                    mb.response
                        .on_hover_text("Clic para abrir Salud y Encoders en vivo");
                }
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
                if icon_label_button(
                    ui,
                    IconKind::Plus,
                    "Nueva",
                    theme::ACCENT,
                    theme::TEXT_PRIMARY,
                    theme::BG_ELEVATED,
                    theme::BG_HOVER,
                    Stroke::new(1.0, theme::BORDER_STRONG),
                    vec2(0.0, 22.0),
                )
                .on_hover_text("Crear nueva escena")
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
        let mut commit_scene_rename: Option<(String, String)> = None;
        let mut cancel_scene_rename = false;
        let scroll_h = (ui.available_height() - 32.0).max(40.0);

        egui::ScrollArea::vertical()
            .id_salt("dock_scenes_scroll")
            .max_height(scroll_h)
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 4.0;
                for scene in &config.scenes {
                    let is_active = scene.id == config.active_scene_id;
                    let is_renaming =
                        self.renaming_scene_id.as_deref() == Some(scene.id.as_str());

                    if is_renaming {
                        egui::Frame::new()
                            .fill(theme::ACCENT_SOFT)
                            .stroke(Stroke::new(1.0, theme::ACCENT))
                            .corner_radius(CornerRadius::same(6))
                            .inner_margin(Margin::symmetric(6, 4))
                            .show(ui, |ui| {
                                ui.horizontal(|ui| {
                                    ui.spacing_mut().item_spacing.x = 4.0;
                                    let edit_w = (ui.available_width() - 50.0).max(60.0);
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
                                    if icon_button(
                                        ui,
                                        IconKind::Check,
                                        vec2(20.0, 20.0),
                                        theme::OK_GREEN,
                                        theme::OK_GREEN,
                                        theme::OK_BG,
                                        theme::OK_BG,
                                        Stroke::NONE,
                                        "Guardar nombre",
                                    )
                                    .clicked()
                                        || enter
                                    {
                                        commit_scene_rename = Some((
                                            scene.id.clone(),
                                            self.rename_buffer.trim().to_string(),
                                        ));
                                    } else if icon_button(
                                        ui,
                                        IconKind::Close,
                                        vec2(20.0, 20.0),
                                        theme::TEXT_SECONDARY,
                                        theme::LIVE_RED,
                                        Color32::TRANSPARENT,
                                        theme::LIVE_BG,
                                        Stroke::NONE,
                                        "Cancelar",
                                    )
                                    .clicked()
                                        || esc
                                    {
                                        cancel_scene_rename = true;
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
                    let row_hovered = ui.rect_contains_pointer(row_rect);
                    let show_actions = is_active || row_hovered;
                    let bg_fill = if is_active {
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
                    if is_active {
                        let rail = Rect::from_min_max(
                            row_rect.left_top() + vec2(0.0, 5.0),
                            pos2(row_rect.left() + 2.5, row_rect.bottom() - 5.0),
                        );
                        ui.painter()
                            .rect_filled(rail, CornerRadius::same(2), theme::ACCENT);
                    }

                    let inner = row_rect.shrink2(vec2(9.0, 3.0));
                    ui.scope_builder(egui::UiBuilder::new().max_rect(inner), |ui| {
                        ui.horizontal_centered(|ui| {
                            ui.spacing_mut().item_spacing.x = 4.0;
                            let actions_w = if show_actions {
                                (if is_active { 22.0 } else { 0.0 })
                                    + (if scenes_len > 1 { 22.0 } else { 0.0 })
                            } else {
                                0.0
                            };
                            let click_w = (ui.available_width() - actions_w - 4.0).max(50.0);
                            let (click_r, click_resp) =
                                ui.allocate_exact_size(vec2(click_w, 22.0), Sense::click());
                            if click_resp.clicked() && !is_active {
                                switch_to = Some(scene.id.clone());
                            }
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
                            let text_max_w = (click_r.width() - 36.0).max(20.0);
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
                            ui.painter().galley(
                                text_pos,
                                galley,
                                if is_active {
                                    theme::TEXT_PRIMARY
                                } else {
                                    theme::TEXT_SECONDARY
                                },
                            );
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

                            if show_actions {
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        ui.spacing_mut().item_spacing.x = 2.0;
                                        if scenes_len > 1
                                            && icon_button(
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
                                        if is_active
                                            && icon_button(
                                                ui,
                                                IconKind::Edit,
                                                vec2(20.0, 20.0),
                                                theme::TEXT_SECONDARY,
                                                theme::TEXT_PRIMARY,
                                                Color32::TRANSPARENT,
                                                theme::BG_HOVER,
                                                Stroke::NONE,
                                                "Renombrar escena",
                                            )
                                            .clicked()
                                        {
                                            self.renaming_scene_id = Some(scene.id.clone());
                                            self.renaming_layer_id = None;
                                            self.rename_buffer = scene.name.clone();
                                            self.rename_needs_focus = true;
                                        }
                                    },
                                );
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

    fn draw_sources_pane(
        &mut self,
        ui: &mut egui::Ui,
        config: &mut StudioConfig,
        history: &mut UndoStack<StudioConfig>,
        signals: &mut UiSignals,
    ) {
        let canvas = self.active_canvas;
        // Contextual mini-toolbar: active canvas scope badge + Refresh + +Fuente
        ui.horizontal(|ui| {
            let scope_label = match canvas {
                CanvasKind::Horizontal => "16:9",
                CanvasKind::Vertical => "9:16",
            };
            egui::Frame::new()
                .fill(theme::BG_ELEVATED)
                .stroke(Stroke::new(1.0, theme::BORDER_STRONG))
                .corner_radius(CornerRadius::same(4))
                .inner_margin(Margin::symmetric(6, 2))
                .show(ui, |ui| {
                    ui.label(theme::mono(scope_label, 10.0, theme::TEXT_SECONDARY));
                });

            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                if icon_label_button(
                    ui,
                    IconKind::Plus,
                    "Fuente",
                    theme::ACCENT,
                    theme::TEXT_PRIMARY,
                    theme::BG_ELEVATED,
                    theme::BG_HOVER,
                    Stroke::new(1.0, theme::BORDER_STRONG),
                    vec2(0.0, 22.0),
                )
                .on_hover_text("Añadir pantalla, juego, imagen o fondo")
                .clicked()
                {
                    signals.refresh_capture_sources = true;
                    self.show_add_source_modal = true;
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
        let mut commit_layer_rename: Option<(String, String)> = None;
        let mut cancel_layer_rename = false;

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
                                "Sin fuentes activas.\nPulsa «+ Fuente» para capturar\nun juego, pantalla o overlay.",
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
                        SourceKind::Image { .. } => IconKind::Image,
                        SourceKind::SolidColor { .. } => IconKind::ColorSwatch,
                        SourceKind::Webcam { .. } => IconKind::Monitor,
                        SourceKind::Text { .. } => IconKind::Edit,
                    };
                    let is_selected = self.selected_layer_id.as_deref() == Some(layer_id.as_str());
                    let is_renaming =
                        self.renaming_layer_id.as_deref() == Some(layer_id.as_str());
                    let t = layer.transform_mut(canvas);

                    if is_renaming {
                        egui::Frame::new()
                            .fill(theme::ACCENT_SOFT)
                            .stroke(Stroke::new(1.0, theme::ACCENT))
                            .corner_radius(CornerRadius::same(6))
                            .inner_margin(Margin::symmetric(6, 4))
                            .show(ui, |ui| {
                                ui.horizontal(|ui| {
                                    ui.spacing_mut().item_spacing.x = 4.0;
                                    let edit_w = (ui.available_width() - 50.0).max(60.0);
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
                                    if icon_button(
                                        ui,
                                        IconKind::Check,
                                        vec2(20.0, 20.0),
                                        theme::OK_GREEN,
                                        theme::OK_GREEN,
                                        theme::OK_BG,
                                        theme::OK_BG,
                                        Stroke::NONE,
                                        "Guardar nombre",
                                    )
                                    .clicked()
                                        || enter
                                    {
                                        commit_layer_rename = Some((
                                            layer_id.clone(),
                                            self.rename_buffer.trim().to_string(),
                                        ));
                                    } else if icon_button(
                                        ui,
                                        IconKind::Close,
                                        vec2(20.0, 20.0),
                                        theme::TEXT_SECONDARY,
                                        theme::LIVE_RED,
                                        Color32::TRANSPARENT,
                                        theme::LIVE_BG,
                                        Stroke::NONE,
                                        "Cancelar",
                                    )
                                    .clicked()
                                        || esc
                                    {
                                        cancel_layer_rename = true;
                                    }
                                });
                            });
                        continue;
                    }

                    let row_w = ui.available_width();
                    let row_h = 30.0;
                    let (row_rect, _) =
                        ui.allocate_exact_size(vec2(row_w, row_h), Sense::hover());
                    let row_hovered = ui.rect_contains_pointer(row_rect);
                    let show_hover_tools = is_selected || row_hovered;
                    let bg_fill = if is_selected {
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
                    if is_selected {
                        let rail = Rect::from_min_max(
                            row_rect.left_top() + vec2(0.0, 5.0),
                            pos2(row_rect.left() + 2.5, row_rect.bottom() - 5.0),
                        );
                        ui.painter()
                            .rect_filled(rail, CornerRadius::same(2), theme::ACCENT);
                    }

                    let inner = row_rect.shrink2(vec2(7.0, 3.0));
                    ui.scope_builder(egui::UiBuilder::new().max_rect(inner), |ui| {
                        ui.horizontal_centered(|ui| {
                            ui.spacing_mut().item_spacing.x = 2.0;
                            let btn_sz = vec2(18.0, 20.0);
                            let visible_btn_count = if show_hover_tools {
                                if is_selected { 6.0 } else { 5.0 }
                            } else if t.locked {
                                2.0
                            } else {
                                1.0
                            };
                            let reserved = visible_btn_count * (btn_sz.x + 2.0) + 4.0;
                            let click_w = (ui.available_width() - reserved).max(38.0);

                            let (click_r, click_resp) =
                                ui.allocate_exact_size(vec2(click_w, 22.0), Sense::click());
                            if click_resp.clicked() {
                                self.selected_layer_id = Some(layer_id.clone());
                            }
                            let icon_r = Rect::from_center_size(
                                pos2(click_r.left() + 8.0, click_r.center().y),
                                Vec2::splat(13.0),
                            );
                            let icon_col = if !t.visible {
                                theme::TEXT_MUTED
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
                            let galley = egui::WidgetText::from(text_rt).into_galley(
                                ui,
                                Some(egui::TextWrapMode::Truncate),
                                (click_r.width() - 20.0).max(16.0),
                                egui::TextStyle::Body,
                            );
                            let text_pos = pos2(
                                icon_r.right() + 5.0,
                                click_r.center().y - galley.size().y * 0.5,
                            );
                            ui.painter().galley(text_pos, galley, text_col);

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
                                        if is_selected
                                            && icon_button(
                                                ui,
                                                IconKind::Edit,
                                                btn_sz,
                                                theme::TEXT_SECONDARY,
                                                theme::TEXT_PRIMARY,
                                                Color32::TRANSPARENT,
                                                theme::BG_HOVER,
                                                Stroke::NONE,
                                                "Renombrar capa",
                                            )
                                            .clicked()
                                        {
                                            self.renaming_layer_id = Some(layer_id.clone());
                                            self.renaming_scene_id = None;
                                            self.rename_buffer = layer_name.clone();
                                            self.rename_needs_focus = true;
                                        }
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
        signals: &mut UiSignals,
    ) {
        if self.selected_layer_id.is_none() {
            ui.centered_and_justified(|ui| {
                ui.vertical_centered(|ui| {
                    let (ir, _) = ui.allocate_exact_size(Vec2::splat(30.0), Sense::hover());
                    paint_icon(ui.painter(), ir, IconKind::Sliders, theme::TEXT_MUTED);
                    ui.add_space(6.0);
                    ui.label(theme::semibold("Sin capa seleccionada", 12.0, theme::TEXT_SECONDARY));
                    ui.add_space(4.0);
                    ui.label(
                        RichText::new(
                            "Haz clic en una capa del lienzo o en\n«Fuentes» para ajustar imagen,\nnitidez, bordes, color o recorte.",
                        )
                        .size(11.0)
                        .color(theme::TEXT_MUTED),
                    );
                });
            });
            return;
        }
        ui.spacing_mut().slider_width = (ui.available_width() - 108.0).max(66.0);
        self.draw_layer_inspector(ui, config, history, signals);
    }

    fn draw_audio_module(
        &mut self,
        ui: &mut egui::Ui,
        config: &mut StudioConfig,
        audio_engine: &AudioEngine,
        signals: &mut UiSignals,
    ) {
        // Contextual mini-toolbar: specs + Horizontal/Vertical OBS 31 toggle + +App WASAPI
        ui.horizontal(|ui| {
            ui.label(theme::mono("48 kHz", 10.5, theme::TEXT_SECONDARY));
            ui.label(
                RichText::new("· LIVE = Directo · 1–4 = MP4")
                    .size(10.5)
                    .color(theme::TEXT_MUTED),
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                if icon_label_button(
                    ui,
                    IconKind::Plus,
                    "App WASAPI",
                    theme::ACCENT,
                    theme::TEXT_PRIMARY,
                    theme::BG_ELEVATED,
                    theme::BG_HOVER,
                    Stroke::new(1.0, theme::BORDER_STRONG),
                    vec2(0.0, 22.0),
                )
                .on_hover_text("Capturar audio WASAPI solo de un juego, Discord o Spotify")
                .clicked()
                {
                    signals.refresh_audio_apps = true;
                    self.audio_app_search.clear();
                    self.show_add_audio_app_modal = true;
                }
                if icon_button(
                    ui,
                    if self.audio_mixer_vertical {
                        IconKind::LayoutHorizontal
                    } else {
                        IconKind::LayoutVertical
                    },
                    vec2(22.0, 22.0),
                    theme::TEXT_SECONDARY,
                    theme::TEXT_PRIMARY,
                    theme::BG_ELEVATED,
                    theme::BG_HOVER,
                    Stroke::new(1.0, theme::BORDER_SUBTLE),
                    if self.audio_mixer_vertical {
                        "Vista horizontal de canales"
                    } else {
                        "Vista vertical de consola (OBS 31)"
                    },
                )
                .clicked()
                {
                    self.audio_mixer_vertical = !self.audio_mixer_vertical;
                }
            });
        });
        ui.add_space(6.0);

        let mut remove_idx: Option<usize> = None;

        if self.audio_mixer_vertical {
            let strip_h = (ui.available_height() - 4.0).max(140.0);
            egui::ScrollArea::horizontal()
                .id_salt("audio_console_vscroll")
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;
                        for (idx, ch) in config.audio_channels.iter_mut().enumerate() {
                            let is_app = matches!(ch.kind, AudioSourceKind::Application { .. });
                            let ch_icon = match ch.kind {
                                AudioSourceKind::Microphone { .. } => {
                                    if ch.muted {
                                        IconKind::MicOff
                                    } else {
                                        IconKind::Mic
                                    }
                                }
                                AudioSourceKind::SystemAudio { .. } => {
                                    if ch.muted {
                                        IconKind::SpeakerOff
                                    } else {
                                        IconKind::Speaker
                                    }
                                }
                                AudioSourceKind::Application { .. } => IconKind::AppAudio,
                            };

                            let frame_resp = egui::Frame::new()
                                .fill(theme::BG_ELEVATED)
                                .stroke(Stroke::new(
                                    1.0,
                                    if ch.muted {
                                        theme::LIVE_RED.linear_multiply(0.55)
                                    } else {
                                        theme::BORDER_SUBTLE
                                    },
                                ))
                                .corner_radius(CornerRadius::same(6))
                                .inner_margin(Margin::symmetric(7, 6))
                                .show(ui, |ui| {
                                    ui.set_width(114.0);
                                    ui.set_min_height((strip_h - 14.0).max(126.0));
                                    ui.vertical(|ui| {
                                        ui.spacing_mut().item_spacing.y = 4.0;
                                        ui.horizontal(|ui| {
                                            ui.spacing_mut().item_spacing.x = 4.0;
                                            let (ir, _) = ui.allocate_exact_size(
                                                Vec2::splat(12.0),
                                                Sense::hover(),
                                            );
                                            paint_icon(
                                                ui.painter(),
                                                ir,
                                                ch_icon,
                                                if ch.muted {
                                                    theme::LIVE_RED
                                                } else {
                                                    theme::TEXT_SECONDARY
                                                },
                                            );
                                            ui.add(
                                                egui::Label::new(theme::semibold(
                                                    truncate(&ch.name, 11),
                                                    10.5,
                                                    if ch.muted {
                                                        theme::TEXT_MUTED
                                                    } else {
                                                        theme::TEXT_PRIMARY
                                                    },
                                                ))
                                                .truncate(),
                                            );
                                            if is_app {
                                                ui.with_layout(
                                                    egui::Layout::right_to_left(
                                                        egui::Align::Center,
                                                    ),
                                                    |ui| {
                                                        if icon_button(
                                                            ui,
                                                            IconKind::Close,
                                                            vec2(14.0, 14.0),
                                                            theme::TEXT_MUTED,
                                                            theme::LIVE_RED,
                                                            Color32::TRANSPARENT,
                                                            theme::LIVE_BG,
                                                            Stroke::NONE,
                                                            "Quitar aplicación",
                                                        )
                                                        .clicked()
                                                        {
                                                            remove_idx = Some(idx);
                                                        }
                                                    },
                                                );
                                            }
                                        });

                                        if let Some(fx_txt) = active_fx_summary(&ch.filters) {
                                            ui.add(
                                                egui::Label::new(
                                                    RichText::new(fx_txt)
                                                        .size(9.0)
                                                        .color(theme::ACCENT_TEXT),
                                                )
                                                .truncate(),
                                            );
                                        }

                                        // Vertical stereo VU + vertical precision fader side-by-side
                                        let fx_extra = if ch.filters.any_enabled() { 13.0 } else { 0.0 };
                                        let fader_h = (strip_h - 92.0 - fx_extra).clamp(44.0, 120.0);
                                        let meter = audio_engine.channel_meter(&ch.id);
                                        ui.horizontal(|ui| {
                                            ui.add_space(10.0);
                                            draw_stereo_vu_bar_vertical(
                                                ui,
                                                if ch.muted { 0.0 } else { meter.peak_l },
                                                if ch.muted { 0.0 } else { meter.peak_r },
                                                fader_h,
                                            );
                                            ui.add_space(8.0);
                                            if draw_studio_fader(
                                                ui,
                                                &mut ch.gain_db,
                                                ch.muted,
                                                true,
                                                vec2(20.0, fader_h),
                                            ) {
                                                signals.config_dirty = true;
                                                signals.audio_channels_dirty = true;
                                            }
                                            ui.add_space(4.0);
                                            ui.vertical(|ui| {
                                                ui.spacing_mut().item_spacing.y = 4.0;
                                                let db_text = if ch.muted {
                                                    "MUTE".to_string()
                                                } else {
                                                    format!("{:+.1}", ch.gain_db)
                                                };
                                                ui.label(theme::mono(
                                                    db_text,
                                                    9.5,
                                                    if ch.muted {
                                                        theme::LIVE_RED
                                                    } else {
                                                        theme::TEXT_SECONDARY
                                                    },
                                                ));
                                                let mute_btn = egui::Button::new(theme::semibold(
                                                    if ch.muted { "M" } else { "ON" },
                                                    9.0,
                                                    if ch.muted {
                                                        Color32::WHITE
                                                    } else {
                                                        theme::TEXT_SECONDARY
                                                    },
                                                ))
                                                .fill(if ch.muted {
                                                    theme::LIVE_RED
                                                } else {
                                                    theme::BG_CARD
                                                })
                                                .stroke(Stroke::new(
                                                    1.0,
                                                    if ch.muted {
                                                        theme::LIVE_RED
                                                    } else {
                                                        theme::BORDER_SUBTLE
                                                    },
                                                ))
                                                .min_size(vec2(28.0, 18.0));
                                                if ui
                                                    .add(mute_btn)
                                                    .on_hover_text("Silenciar / Activar")
                                                    .clicked()
                                                {
                                                    ch.muted = !ch.muted;
                                                    signals.config_dirty = true;
                                                    signals.audio_channels_dirty = true;
                                                }
                                                let fx_on = ch.filters.any_enabled();
                                                let fx_btn = egui::Button::new(theme::semibold(
                                                    "FX",
                                                    8.5,
                                                    if fx_on {
                                                        theme::ACCENT_TEXT
                                                    } else {
                                                        theme::TEXT_SECONDARY
                                                    },
                                                ))
                                                .fill(if fx_on {
                                                    theme::ACCENT_SOFT
                                                } else {
                                                    theme::BG_CARD
                                                })
                                                .stroke(Stroke::new(
                                                    1.0,
                                                    if fx_on {
                                                        theme::ACCENT
                                                    } else {
                                                        theme::BORDER_SUBTLE
                                                    },
                                                ))
                                                .min_size(vec2(28.0, 17.0));
                                                if ui
                                                    .add(fx_btn)
                                                    .on_hover_text("Filtros de audio (Puerta de ruido, Compresor, Ducking)")
                                                    .clicked()
                                                {
                                                    self.editing_audio_fx_id = Some(ch.id.clone());
                                                }
                                                let cue_btn = egui::Button::new(theme::semibold(
                                                    "CUE",
                                                    8.0,
                                                    if ch.monitor_cue {
                                                        theme::GAME_CYAN
                                                    } else {
                                                        theme::TEXT_MUTED
                                                    },
                                                ))
                                                .fill(theme::BG_CARD)
                                                .stroke(Stroke::new(
                                                    1.0,
                                                    if ch.monitor_cue {
                                                        theme::GAME_CYAN
                                                    } else {
                                                        theme::BORDER_SUBTLE
                                                    },
                                                ))
                                                .min_size(vec2(28.0, 17.0));
                                                let cue_tip = if matches!(
                                                    ch.kind,
                                                    AudioSourceKind::SystemAudio { .. }
                                                ) {
                                                    "Escuchar canal en tus audífonos (cuidado: Audio del sistema ya suena en tu PC)"
                                                } else {
                                                    "Escuchar este canal procesado en tus audífonos (CUE)"
                                                };
                                                if ui.add(cue_btn).on_hover_text(cue_tip).clicked() {
                                                    ch.monitor_cue = !ch.monitor_cue;
                                                    signals.config_dirty = true;
                                                    signals.audio_channels_dirty = true;
                                                }
                                            });
                                        });

                                        // Bottom compact LIVE + tracks row
                                        ui.horizontal(|ui| {
                                            ui.spacing_mut().item_spacing.x = 2.0;
                                            let live_btn = egui::Button::new(theme::semibold(
                                                "LIVE",
                                                8.0,
                                                if ch.stream_enabled {
                                                    theme::OK_GREEN
                                                } else {
                                                    theme::TEXT_MUTED
                                                },
                                            ))
                                            .fill(if ch.stream_enabled {
                                                theme::OK_BG
                                            } else {
                                                theme::BG_CANVAS
                                            })
                                            .stroke(Stroke::new(
                                                1.0,
                                                if ch.stream_enabled {
                                                    theme::OK_GREEN
                                                } else {
                                                    theme::BORDER_SUBTLE
                                                },
                                            ))
                                            .min_size(vec2(28.0, 17.0));
                                            if ui.add(live_btn).clicked() {
                                                ch.stream_enabled = !ch.stream_enabled;
                                                signals.config_dirty = true;
                                                signals.audio_channels_dirty = true;
                                            }
                                            for trk in 0..4u8 {
                                                let on = ch.has_track(trk);
                                                let pill = egui::Button::new(theme::mono(
                                                    format!("{}", trk + 1),
                                                    8.5,
                                                    if on {
                                                        theme::TEXT_PRIMARY
                                                    } else {
                                                        theme::TEXT_MUTED
                                                    },
                                                ))
                                                .fill(if on {
                                                    theme::BG_SEGMENT_ACTIVE
                                                } else {
                                                    theme::BG_CANVAS
                                                })
                                                .stroke(Stroke::new(
                                                    1.0,
                                                    if on {
                                                        theme::BORDER_STRONG
                                                    } else {
                                                        theme::BORDER_SUBTLE
                                                    },
                                                ))
                                                .min_size(vec2(17.0, 17.0));
                                                let p_resp = ui.add(pill);
                                                if on {
                                                    let pr = p_resp.rect;
                                                    ui.painter().rect_filled(
                                                        Rect::from_min_max(
                                                            pos2(pr.left() + 3.0, pr.bottom() - 2.0),
                                                            pos2(pr.right() - 3.0, pr.bottom()),
                                                        ),
                                                        CornerRadius::same(1),
                                                        theme::ACCENT,
                                                    );
                                                }
                                                if p_resp.clicked() {
                                                    ch.toggle_track(trk);
                                                    signals.config_dirty = true;
                                                    signals.audio_channels_dirty = true;
                                                }
                                            }
                                        });
                                    });
                                });

                            if ch.muted {
                                let r = frame_resp.response.rect;
                                ui.painter().rect_filled(
                                    Rect::from_min_max(
                                        r.left_top() + vec2(4.0, 0.0),
                                        pos2(r.right() - 4.0, r.top() + 2.5),
                                    ),
                                    CornerRadius::same(1),
                                    theme::LIVE_RED,
                                );
                            }
                        }
                    });
                });
        } else {
            egui::ScrollArea::vertical()
                .id_salt("audio_console_scroll")
                .show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 5.0;
                    for (idx, ch) in config.audio_channels.iter_mut().enumerate() {
                        let is_app = matches!(ch.kind, AudioSourceKind::Application { .. });
                        let ch_icon = match ch.kind {
                            AudioSourceKind::Microphone { .. } => {
                                if ch.muted {
                                    IconKind::MicOff
                                } else {
                                    IconKind::Mic
                                }
                            }
                            AudioSourceKind::SystemAudio { .. } => {
                                if ch.muted {
                                    IconKind::SpeakerOff
                                } else {
                                    IconKind::Speaker
                                }
                            }
                            AudioSourceKind::Application { .. } => IconKind::AppAudio,
                        };

                        let frame = egui::Frame::new()
                            .fill(theme::BG_ELEVATED)
                            .stroke(Stroke::new(
                                1.0,
                                if ch.muted {
                                    theme::LIVE_RED.linear_multiply(0.55)
                                } else {
                                    theme::BORDER_SUBTLE
                                },
                            ))
                            .corner_radius(CornerRadius::same(6))
                            .inner_margin(Margin::symmetric(9, 6));

                        let inner_resp = frame.show(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 6.0;
                                let (ir, _) =
                                    ui.allocate_exact_size(Vec2::splat(13.0), Sense::hover());
                                paint_icon(
                                    ui.painter(),
                                    ir,
                                    ch_icon,
                                    if ch.muted {
                                        theme::LIVE_RED
                                    } else {
                                        theme::TEXT_SECONDARY
                                    },
                                );
                                ui.label(theme::semibold(
                                    truncate(&ch.name, 26),
                                    11.5,
                                    if ch.muted {
                                        theme::TEXT_MUTED
                                    } else {
                                        theme::TEXT_PRIMARY
                                    },
                                ));
                                if let Some(fx_txt) = active_fx_summary(&ch.filters) {
                                    ui.add(
                                        egui::Label::new(
                                            RichText::new(fx_txt)
                                                .size(10.0)
                                                .color(theme::ACCENT_TEXT),
                                        )
                                        .truncate(),
                                    );
                                }

                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        ui.spacing_mut().item_spacing.x = 6.0;
                                        if is_app
                                            && icon_button(
                                                ui,
                                                IconKind::Close,
                                                vec2(18.0, 18.0),
                                                theme::TEXT_MUTED,
                                                theme::LIVE_RED,
                                                Color32::TRANSPARENT,
                                                theme::LIVE_BG,
                                                Stroke::NONE,
                                                "Quitar aplicación",
                                            )
                                            .clicked()
                                        {
                                            remove_idx = Some(idx);
                                        }
                                        let db_text = if ch.muted {
                                            "MUTE".to_string()
                                        } else {
                                            format!("{:+.1} dB", ch.gain_db)
                                        };
                                        ui.label(theme::mono(
                                            db_text,
                                            10.5,
                                            if ch.muted {
                                                theme::LIVE_RED
                                            } else {
                                                theme::TEXT_SECONDARY
                                            },
                                        ));
                                        if idx == 0 {
                                            ui.label(theme::mono(
                                                "-48  -24  -12  -6  0 dB",
                                                9.5,
                                                theme::TEXT_MUTED,
                                            ));
                                        }
                                    },
                                );
                            });

                            ui.add_space(2.0);
                            let meter = audio_engine.channel_meter(&ch.id);
                            draw_stereo_vu_bar(
                                ui,
                                if ch.muted { 0.0 } else { meter.peak_l },
                                if ch.muted { 0.0 } else { meter.peak_r },
                            );
                            ui.add_space(3.0);

                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 5.0;
                                ui.spacing_mut().button_padding = Vec2::new(3.0, 1.0);
                                let mute_btn = egui::Button::new(theme::semibold(
                                    if ch.muted { "MUTE" } else { "ON" },
                                    9.5,
                                    if ch.muted {
                                        Color32::WHITE
                                    } else {
                                        theme::TEXT_SECONDARY
                                    },
                                ))
                                .fill(if ch.muted {
                                    theme::LIVE_RED
                                } else {
                                    theme::BG_CARD
                                })
                                .stroke(Stroke::new(
                                    1.0,
                                    if ch.muted {
                                        theme::LIVE_RED
                                    } else {
                                        theme::BORDER_SUBTLE
                                    },
                                ))
                                .min_size(Vec2::new(40.0, 20.0));
                                if ui.add(mute_btn).clicked() {
                                    ch.muted = !ch.muted;
                                    signals.config_dirty = true;
                                    signals.audio_channels_dirty = true;
                                }

                                // Reserve exact room for FX (28px) + CUE (32px) + LIVE (36px) + 4 track pills + spacing
                                let controls_reserve = 204.0;
                                let fader_w = (ui.available_width() - controls_reserve).max(44.0);
                                if draw_studio_fader(
                                    ui,
                                    &mut ch.gain_db,
                                    ch.muted,
                                    false,
                                    vec2(fader_w, 18.0),
                                ) {
                                    signals.config_dirty = true;
                                    signals.audio_channels_dirty = true;
                                }

                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        ui.spacing_mut().item_spacing.x = 3.0;
                                        for trk in (0..4u8).rev() {
                                            let on = ch.has_track(trk);
                                            let pill = egui::Button::new(theme::mono(
                                                format!("{}", trk + 1),
                                                10.0,
                                                if on {
                                                    theme::TEXT_PRIMARY
                                                } else {
                                                    theme::TEXT_MUTED
                                                },
                                            ))
                                            .fill(if on {
                                                theme::BG_SEGMENT_ACTIVE
                                            } else {
                                                theme::BG_CANVAS
                                            })
                                            .stroke(Stroke::new(
                                                1.0,
                                                if on {
                                                    theme::BORDER_STRONG
                                                } else {
                                                    theme::BORDER_SUBTLE
                                                },
                                            ))
                                            .min_size(Vec2::new(19.0, 19.0));
                                            let p_resp = ui.add(pill);
                                            if on {
                                                let pr = p_resp.rect;
                                                ui.painter().rect_filled(
                                                    Rect::from_min_max(
                                                        pos2(pr.left() + 4.0, pr.bottom() - 2.0),
                                                        pos2(pr.right() - 4.0, pr.bottom()),
                                                    ),
                                                    CornerRadius::same(1),
                                                    theme::ACCENT,
                                                );
                                            }
                                            if p_resp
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

                                        let live_btn = egui::Button::new(theme::semibold(
                                            "LIVE",
                                            9.0,
                                            if ch.stream_enabled {
                                                theme::OK_GREEN
                                            } else {
                                                theme::TEXT_MUTED
                                            },
                                        ))
                                        .fill(if ch.stream_enabled {
                                            theme::OK_BG
                                        } else {
                                            theme::BG_CANVAS
                                        })
                                        .stroke(Stroke::new(
                                            1.0,
                                            if ch.stream_enabled {
                                                theme::OK_GREEN
                                            } else {
                                                theme::BORDER_SUBTLE
                                            },
                                        ))
                                        .min_size(Vec2::new(36.0, 19.0));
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

                                        let cue_btn = egui::Button::new(theme::semibold(
                                            "CUE",
                                            9.0,
                                            if ch.monitor_cue {
                                                theme::GAME_CYAN
                                            } else {
                                                theme::TEXT_MUTED
                                            },
                                        ))
                                        .fill(theme::BG_CANVAS)
                                        .stroke(Stroke::new(
                                            1.0,
                                            if ch.monitor_cue {
                                                theme::GAME_CYAN
                                            } else {
                                                theme::BORDER_SUBTLE
                                            },
                                        ))
                                        .min_size(Vec2::new(30.0, 19.0));
                                        let cue_tip = if matches!(
                                            ch.kind,
                                            AudioSourceKind::SystemAudio { .. }
                                        ) {
                                            "Monitoreo CUE en audífonos (aviso: Audio del sistema ya suena en tu PC)"
                                        } else {
                                            "Monitoreo CUE: escucha este canal procesado en tus audífonos"
                                        };
                                        if ui.add(cue_btn).on_hover_text(cue_tip).clicked() {
                                            ch.monitor_cue = !ch.monitor_cue;
                                            signals.config_dirty = true;
                                            signals.audio_channels_dirty = true;
                                        }

                                        let fx_on = ch.filters.any_enabled();
                                        let fx_btn = egui::Button::new(theme::semibold(
                                            "FX",
                                            9.0,
                                            if fx_on {
                                                theme::ACCENT_TEXT
                                            } else {
                                                theme::TEXT_SECONDARY
                                            },
                                        ))
                                        .fill(if fx_on {
                                            theme::ACCENT_SOFT
                                        } else {
                                            theme::BG_CANVAS
                                        })
                                        .stroke(Stroke::new(
                                            1.0,
                                            if fx_on {
                                                theme::ACCENT
                                            } else {
                                                theme::BORDER_SUBTLE
                                            },
                                        ))
                                        .min_size(Vec2::new(26.0, 19.0));
                                        if ui
                                            .add(fx_btn)
                                            .on_hover_text(
                                                "Filtros de audio (Puerta de ruido, Compresor, Ducking)",
                                            )
                                            .clicked()
                                        {
                                            self.editing_audio_fx_id = Some(ch.id.clone());
                                        }
                                    },
                                );
                            });
                        });

                        if ch.muted {
                            let r = inner_resp.response.rect;
                            let rail = Rect::from_min_max(
                                r.left_top() + vec2(0.0, 4.0),
                                pos2(r.left() + 3.0, r.bottom() - 4.0),
                            );
                            ui.painter()
                                .rect_filled(rail, CornerRadius::same(2), theme::LIVE_RED);
                        }
                    }
                });
        }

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
                let add_resp = ui.add_enabled_ui(!stream_stats.active, |ui| {
                    let mb = ui.menu_button(
                        RichText::new("     Añadir")
                            .size(11.5)
                            .color(theme::TEXT_PRIMARY),
                        |ui| {
                            ui.set_min_width(200.0);
                            ui.label(theme::semibold(
                                "Añadir plataforma",
                                11.0,
                                theme::TEXT_MUTED,
                            ));
                            ui.add_space(3.0);
                            ui.with_layout(
                                egui::Layout::top_down_justified(egui::Align::LEFT),
                                |ui| {
                                    ui.spacing_mut().item_spacing.y = 2.0;
                                    for platform in PlatformKind::ALL {
                                        let canvas = platform.default_canvas();
                                        let aspect = match canvas {
                                            CanvasKind::Horizontal => "16:9",
                                            CanvasKind::Vertical => "9:16",
                                        };
                                        let [r, g, b] = platform.accent_rgb();
                                        let dot_col = Color32::from_rgb(r, g, b);
                                        let btn = ui.add(
                                            egui::Button::new(
                                                RichText::new(format!(
                                                    "    {}  ·  {aspect}",
                                                    platform.label()
                                                ))
                                                .size(12.0)
                                                .color(theme::TEXT_PRIMARY),
                                            )
                                            .fill(Color32::TRANSPARENT)
                                            .stroke(Stroke::NONE),
                                        );
                                        ui.painter().circle_filled(
                                            pos2(btn.rect.left() + 11.0, btn.rect.center().y),
                                            3.5,
                                            dot_col,
                                        );
                                        if btn.clicked() {
                                            let dest = DestinationConfig {
                                                id: Uuid::new_v4().to_string(),
                                                name: platform.label().to_string(),
                                                platform,
                                                canvas,
                                                enabled: false,
                                                server_url: platform
                                                    .default_rtmp_url()
                                                    .to_string(),
                                                stream_key: String::new(),
                                                twitch_bandwidth_test: false,
                                            };
                                            self.editing_dest_id = Some(dest.id.clone());
                                            self.dest_show_key = false;
                                            self.dest_test_state = None;
                                            config.destinations.push(dest);
                                            signals.config_dirty = true;
                                            ui.close();
                                        }
                                    }
                                },
                            );
                        },
                    );
                    let plus_r = Rect::from_center_size(
                        pos2(mb.response.rect.left() + 13.0, mb.response.rect.center().y),
                        Vec2::splat(11.0),
                    );
                    paint_icon(
                        ui.painter(),
                        plus_r,
                        IconKind::Plus,
                        if stream_stats.active {
                            theme::TEXT_MUTED
                        } else {
                            theme::TEXT_SECONDARY
                        },
                    );
                    mb.response
                });
                add_resp
                    .inner
                    .on_disabled_hover_text("Detén el directo para añadir o quitar multistreams");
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
                    RichText::new("Usa «+ Añadir» para agregar Twitch, YouTube, TikTok, Kick o RTMP.")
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
                    let [r, g, b] = dest.platform.accent_rgb();
                    let brand_col = Color32::from_rgb(r, g, b);

                    let frame_resp = egui::Frame::new()
                        .fill(row_fill)
                        .stroke(row_stroke)
                        .corner_radius(CornerRadius::same(6))
                        .inner_margin(Margin::symmetric(10, 5))
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui.vertical(|ui| {
                                    ui.spacing_mut().item_spacing.y = 1.0;
                                    ui.horizontal(|ui| {
                                        ui.spacing_mut().item_spacing.x = 5.0;
                                        if ui
                                            .link(theme::semibold(
                                                truncate(&dest.name, 14),
                                                12.0,
                                                theme::TEXT_PRIMARY,
                                            ))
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
                                                ("16:9", theme::BG_CARD, theme::TEXT_MUTED)
                                            }
                                        };
                                        egui::Frame::new()
                                            .fill(badge_bg)
                                            .corner_radius(CornerRadius::same(4))
                                            .inner_margin(Margin::symmetric(4, 1))
                                            .show(ui, |ui| {
                                                ui.label(theme::mono(badge_txt, 9.0, badge_fg));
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
                                                            "Vivo · {}{drop_s}",
                                                            format_kbps(live.bitrate_kbps)
                                                        ),
                                                        theme::OK_GREEN,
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
                                        ui.add_enabled_ui(!stream_stats.active, |ui| {
                                            if draw_toggle_switch(ui, &mut dest.enabled) {
                                                signals.config_dirty = true;
                                            }
                                        })
                                        .response
                                        .on_disabled_hover_text(
                                            "Detén el directo para cambiar multistreams activos",
                                        );

                                        if icon_button(
                                            ui,
                                            IconKind::Settings,
                                            vec2(22.0, 22.0),
                                            theme::TEXT_MUTED,
                                            theme::TEXT_PRIMARY,
                                            Color32::TRANSPARENT,
                                            theme::BG_HOVER,
                                            Stroke::NONE,
                                            "Configurar URL y clave",
                                        )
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
                                    },
                                );
                            });
                        });

                    // Subtle 3px left platform identity accent bar
                    let fr = frame_resp.response.rect;
                    let rail = Rect::from_min_max(
                        fr.left_top() + vec2(0.0, 5.0),
                        pos2(fr.left() + 3.0, fr.bottom() - 5.0),
                    );
                    ui.painter()
                        .rect_filled(rail, CornerRadius::same(2), brand_col);
                }
            });
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_control_room_module(
        &mut self,
        ui: &mut egui::Ui,
        config: &mut StudioConfig,
        recording_stats: &RecordingStats,
        replay_stats: &ReplayBufferStats,
        stream_stats: &StreamStats,
        telemetry: &EngineTelemetry,
        signals: &mut UiSignals,
    ) {
        let is_rec = recording_stats.active;
        let is_live = stream_stats.active;
        let is_replay = replay_stats.active;
        let active_dests = config.enabled_destination_count();

        // Contextual mini-toolbar: NVENC badge + Carpeta button
        ui.horizontal(|ui| {
            let badge = if telemetry.active_nvenc_sessions > 0 {
                format!("NVENC ×{}", telemetry.active_nvenc_sessions)
            } else {
                "NVENC DX11".to_string()
            };
            let (led_r, _) = ui.allocate_exact_size(Vec2::splat(7.0), Sense::hover());
            ui.painter().circle_filled(
                led_r.center(),
                3.2,
                if is_live || is_rec {
                    theme::LIVE_RED
                } else {
                    theme::OK_GREEN
                },
            );
            ui.label(theme::mono(badge, 10.5, theme::TEXT_SECONDARY));

            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if icon_label_button(
                    ui,
                    IconKind::Folder,
                    "Carpeta",
                    theme::TEXT_SECONDARY,
                    theme::TEXT_PRIMARY,
                    theme::BG_ELEVATED,
                    theme::BG_HOVER,
                    Stroke::new(1.0, theme::BORDER_SUBTLE),
                    vec2(0.0, 22.0),
                )
                .on_hover_text(&config.record_profile.output_dir)
                .clicked()
                {
                    signals.open_recordings_folder = true;
                }
            });
        });
        ui.add_space(6.0);

        let half_w = ((ui.available_width() - 8.0) * 0.5).max(80.0);

        // Two spacious 58px primary broadcast CTAs
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;

            let (stream_icon, stream_icon_col, stream_title, stream_sub, stream_fill, stream_stroke, stream_fg) =
                if is_live {
                    (
                        IconKind::StopSquare,
                        Color32::WHITE,
                        "Detener Directo".to_string(),
                        format!(
                            "{} · {}/{}",
                            format_duration(stream_stats.elapsed_secs),
                            stream_stats.live_count,
                            stream_stats.total_count
                        ),
                        theme::LIVE_RED,
                        Stroke::new(1.0, theme::LIVE_RED),
                        Color32::WHITE,
                    )
                } else if active_dests == 0 {
                    (
                        IconKind::Broadcast,
                        theme::ACCENT,
                        "Directo".to_string(),
                        "Sin multistreams".to_string(),
                        theme::BG_ELEVATED,
                        Stroke::new(1.0, theme::BORDER_STRONG),
                        theme::TEXT_PRIMARY,
                    )
                } else {
                    (
                        IconKind::Broadcast,
                        Color32::WHITE,
                        "Iniciar Directo".to_string(),
                        format!("{active_dests} multistream(s)"),
                        theme::ACCENT,
                        Stroke::new(1.0, theme::ACCENT_HOVER),
                        Color32::WHITE,
                    )
                };
            if draw_control_cta_with_icon_color(
                ui,
                vec2(half_w, 50.0),
                stream_icon,
                stream_icon_col,
                &stream_title,
                &stream_sub,
                stream_fg,
                stream_fill,
                stream_stroke,
            )
            .clicked()
            {
                signals.toggle_streaming = true;
            }

            let codec_tag = match config.record_profile.codec {
                VideoCodec::H264 => "H.264",
                VideoCodec::Hevc => "HEVC",
            };
            let (rec_icon, rec_icon_col, rec_title, rec_sub, rec_fill, rec_stroke, rec_fg) =
                if is_rec {
                    (
                        IconKind::StopSquare,
                        Color32::WHITE,
                        "Detener Grab.".to_string(),
                        format_duration(recording_stats.elapsed_secs),
                        theme::LIVE_RED,
                        Stroke::new(1.0, theme::LIVE_RED),
                        Color32::WHITE,
                    )
                } else {
                    (
                        IconKind::RecordDot,
                        theme::LIVE_RED,
                        "Grabar".to_string(),
                        format!("{codec_tag} · CQP {}", config.record_profile.cqp),
                        theme::BG_ELEVATED,
                        Stroke::new(1.0, theme::BORDER_STRONG),
                        theme::TEXT_PRIMARY,
                    )
                };
            if draw_control_cta_with_icon_color(
                ui,
                vec2(half_w, 50.0),
                rec_icon,
                rec_icon_col,
                &rec_title,
                &rec_sub,
                rec_fg,
                rec_fill,
                rec_stroke,
            )
            .clicked()
            {
                signals.toggle_recording = true;
            }
        });

        ui.add_space(6.0);

        // Compact Replay Buffer row: toggle RAM buffer + instant Save Clip
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            let ram_mb = replay_stats.ram_bytes as f64 / (1024.0 * 1024.0);
            let target_s = config.record_profile.replay_buffer_secs.clamp(15, 120);
            let buf_label = if is_replay {
                format!("Búfer · {:.0}s · {:.0} MB", replay_stats.buffered_secs, ram_mb)
            } else {
                format!("Búfer · {target_s}s")
            };
            let (buf_fill, buf_stroke, buf_fg) = if is_replay {
                (
                    theme::OK_BG,
                    Stroke::new(1.0, theme::OK_GREEN),
                    theme::OK_GREEN,
                )
            } else {
                (
                    theme::BG_ELEVATED,
                    Stroke::new(1.0, theme::BORDER_SUBTLE),
                    theme::TEXT_SECONDARY,
                )
            };
            if ui
                .add_sized(
                    vec2(half_w, 28.0),
                    egui::Button::new(theme::semibold(&buf_label, 11.0, buf_fg))
                        .fill(buf_fill)
                        .stroke(buf_stroke)
                        .corner_radius(CornerRadius::same(6)),
                )
                .on_hover_text(if is_replay {
                    "Detener Replay Buffer en RAM"
                } else {
                    "Activar Replay Buffer en RAM para guardar clips al instante"
                })
                .clicked()
            {
                signals.toggle_replay_buffer = true;
            }

            let can_clip = is_replay && replay_stats.buffered_secs >= 1.5 && !replay_stats.saving;
            let clip_label = if replay_stats.saving {
                "Guardando clip..."
            } else {
                "Guardar Clip"
            };
            if ui
                .add_enabled(
                    can_clip,
                    egui::Button::new(theme::semibold(
                        clip_label,
                        11.0,
                        if can_clip {
                            theme::TEXT_PRIMARY
                        } else {
                            theme::TEXT_MUTED
                        },
                    ))
                    .min_size(vec2(half_w, 28.0))
                    .fill(if can_clip {
                        theme::ACCENT_SOFT
                    } else {
                        theme::BG_CARD
                    })
                    .stroke(Stroke::new(
                        1.0,
                        if can_clip {
                            theme::ACCENT
                        } else {
                            theme::BORDER_SUBTLE
                        },
                    ))
                    .corner_radius(CornerRadius::same(6)),
                )
                .on_disabled_hover_text("Activa el Búfer primero para guardar clips")
                .clicked()
            {
                signals.save_replay_clip = true;
            }
        });

        ui.add_space(6.0);

        // Session Telemetry Strip
        egui::Frame::new()
            .fill(theme::BG_CARD)
            .stroke(Stroke::new(1.0, theme::BORDER_SUBTLE))
            .corner_radius(CornerRadius::same(6))
            .inner_margin(Margin::symmetric(9, 6))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    let (status_text, status_color) = if is_live && is_rec {
                        let mb = recording_stats.bytes_written as f64 / (1024.0 * 1024.0);
                        (
                            format!(
                                "↑ {} · REC {:.1} MB · {} drop",
                                format_kbps(stream_stats.total_kbps),
                                mb,
                                stream_stats.total_dropped_frames
                            ),
                            if stream_stats.total_dropped_frames > 0 {
                                theme::WARN_AMBER
                            } else {
                                theme::OK_GREEN
                            },
                        )
                    } else if is_live {
                        (
                            format!(
                                "↑ {} · {} frames drop",
                                format_kbps(stream_stats.total_kbps),
                                stream_stats.total_dropped_frames
                            ),
                            if stream_stats.total_dropped_frames > 0 {
                                theme::WARN_AMBER
                            } else {
                                theme::OK_GREEN
                            },
                        )
                    } else if is_rec {
                        let mb = recording_stats.bytes_written as f64 / (1024.0 * 1024.0);
                        (
                            format!("{:.1} MB · {} frames", mb, recording_stats.video_frames),
                            theme::OK_GREEN,
                        )
                    } else if let Some(summary) = &replay_stats.last_clip_summary {
                        (summary.clone(), theme::OK_GREEN)
                    } else if let Some(msg) = &self.status_banner {
                        (msg.clone(), theme::GAME_CYAN)
                    } else {
                        let summary = match config.record_profile.mode {
                            RecordMode::IndependentCqp => format!(
                                "{} pistas fMP4 listo",
                                if config.record_profile.multi_track_audio {
                                    4
                                } else {
                                    1
                                }
                            ),
                            RecordMode::SharedStreamEco => "Modo Eco fMP4 listo".to_string(),
                        };
                        (summary, theme::TEXT_SECONDARY)
                    };

                    ui.add(
                        egui::Label::new(theme::mono(&status_text, 10.5, status_color)).truncate(),
                    )
                    .on_hover_text(&status_text);
                });
            });

        ui.add_space(5.0);

        // Quick-Status 3-Chip Deck (fills full width evenly flush with telemetry strip above)
        let gap = 6.0;
        let total_w = ui.available_width();
        let chip_w = ((total_w - gap * 2.0) / 3.0).max(52.0);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = gap;
            let vista = match config.viewport_mode {
                ViewportMode::Dual => "Doble",
                ViewportMode::HorizontalOnly => "16:9",
                ViewportMode::VerticalOnly => "9:16",
            };
            for (k, v) in [
                ("FPS", format!("{}", config.stream_profile.fps)),
                ("AUDIO", "48 kHz".to_string()),
                ("VISTA", vista.to_string()),
            ] {
                let (chip_r, _) = ui.allocate_exact_size(vec2(chip_w, 36.0), Sense::hover());
                ui.painter().rect(
                    chip_r,
                    CornerRadius::same(5),
                    theme::BG_ELEVATED,
                    Stroke::new(1.0, theme::BORDER_SUBTLE),
                    StrokeKind::Inside,
                );
                let inner = chip_r.shrink2(vec2(8.0, 4.0));
                ui.scope_builder(egui::UiBuilder::new().max_rect(inner), |ui| {
                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = 1.0;
                        ui.label(RichText::new(k).size(9.0).color(theme::TEXT_MUTED));
                        ui.label(theme::mono(v, 10.5, theme::TEXT_PRIMARY));
                    });
                });
            }
        });

        let active_err = recording_stats
            .last_error
            .as_deref()
            .or(replay_stats.last_error.as_deref())
            .or_else(|| {
                stream_stats
                    .destinations
                    .iter()
                    .find_map(|d| d.last_error.as_deref())
            });
        if let Some(err) = active_err {
            ui.add_space(4.0);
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
            ui.label(theme::semibold(
                truncate(&layer_name, 22),
                13.0,
                theme::TEXT_PRIMARY,
            ));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                egui::Frame::new()
                    .fill(theme::ACCENT_SOFT)
                    .stroke(Stroke::new(1.0, theme::ACCENT))
                    .corner_radius(CornerRadius::same(4))
                    .inner_margin(Margin::symmetric(5, 1))
                    .show(ui, |ui| {
                        ui.label(theme::mono(
                            match canvas {
                                CanvasKind::Horizontal => "16:9",
                                CanvasKind::Vertical => "9:16",
                            },
                            9.5,
                            theme::ACCENT_TEXT,
                        ));
                    });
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
            });
        });
        ui.add_space(6.0);

        // Clean 2-tab segmented switcher (Imagen / Recorte)
        egui::Frame::new()
            .fill(theme::BG_CANVAS)
            .stroke(Stroke::new(1.0, theme::BORDER_SUBTLE))
            .corner_radius(CornerRadius::same(7))
            .inner_margin(Margin::symmetric(3, 3))
            .show(ui, |ui| {
                let tab_w = ((ui.available_width() - 3.0) / 2.0).max(60.0);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 3.0;
                    for (tab, label) in [
                        (InspectorTab::Style, "Imagen"),
                        (InspectorTab::Crop, "Recorte"),
                    ] {
                        let on = self.inspector_tab == tab;
                        let btn = egui::Button::new(if on {
                            theme::semibold(label, 11.0, theme::TEXT_PRIMARY)
                        } else {
                            RichText::new(label).size(11.0).color(theme::TEXT_SECONDARY)
                        })
                        .fill(if on {
                            theme::BG_SEGMENT_ACTIVE
                        } else {
                            Color32::TRANSPARENT
                        })
                        .stroke(if on {
                            Stroke::new(1.0, theme::BORDER_STRONG)
                        } else {
                            Stroke::NONE
                        })
                        .min_size(Vec2::new(tab_w, 24.0));
                        let resp = ui.add(btn);
                        if on {
                            let r = resp.rect;
                            ui.painter().rect_filled(
                                Rect::from_min_max(
                                    pos2(r.left() + 8.0, r.bottom() - 2.0),
                                    pos2(r.right() - 8.0, r.bottom()),
                                ),
                                CornerRadius::same(1),
                                theme::ACCENT,
                            );
                        }
                        if resp.clicked() {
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
                        InspectorTab::Style => {
                            // Contextual source properties (Text / Webcam) right at the top of Imagen
                            match &mut layer.kind {
                                SourceKind::Text {
                                    content,
                                    font_size,
                                    color,
                                    bg_color,
                                    bold,
                                } => {
                                    egui::Frame::new()
                                        .fill(theme::BG_ELEVATED)
                                        .stroke(Stroke::new(1.0, theme::BORDER_SUBTLE))
                                        .corner_radius(CornerRadius::same(6))
                                        .inner_margin(Margin::symmetric(8, 8))
                                        .show(ui, |ui| {
                                            ui.label(theme::semibold(
                                                "Texto",
                                                11.0,
                                                theme::TEXT_SECONDARY,
                                            ));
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
                                                tracker.continuous(&r, history, &snapshot_before);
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
                                        });
                                    ui.add_space(6.0);
                                }
                                SourceKind::Webcam { mirror_x, .. } => {
                                    egui::Frame::new()
                                        .fill(theme::BG_ELEVATED)
                                        .stroke(Stroke::new(1.0, theme::BORDER_SUBTLE))
                                        .corner_radius(CornerRadius::same(6))
                                        .inner_margin(Margin::symmetric(8, 8))
                                        .show(ui, |ui| {
                                            ui.label(theme::semibold(
                                                "Cámara",
                                                11.0,
                                                theme::TEXT_SECONDARY,
                                            ));
                                            ui.add_space(3.0);
                                            if ui
                                                .checkbox(mirror_x, "Espejo horizontal")
                                                .changed()
                                            {
                                                tracker.discrete();
                                            }
                                        });
                                    ui.add_space(6.0);
                                }
                                _ => {}
                            }
                            let t = layer.transform_mut(canvas);
                            egui::Frame::new()
                                .fill(theme::BG_ELEVATED)
                                .stroke(Stroke::new(1.0, theme::BORDER_SUBTLE))
                                .corner_radius(CornerRadius::same(6))
                                .inner_margin(Margin::symmetric(8, 8))
                                .show(ui, |ui| {
                                    ui.label(theme::semibold(
                                        "Claridad y marco",
                                        11.0,
                                        theme::TEXT_SECONDARY,
                                    ));
                                    ui.add_space(3.0);
                                    let sw = (ui.available_width() - 126.0).max(66.0);
                                    let r = with_crimson_slider(ui, sw, |ui| {
                                        ui.add(
                                            egui::Slider::new(&mut t.style.sharpness, 0.0..=1.0)
                                                .text("Nitidez"),
                                        )
                                        .on_hover_text(
                                            "Filtro de nitidez en GPU (Contrast Adaptive Sharpening)",
                                        )
                                    });
                                    tracker.continuous(&r, history, &snapshot_before);
                                    let r = with_crimson_slider(ui, sw, |ui| {
                                        ui.add(
                                            egui::Slider::new(&mut t.style.corner_radius, 0.0..=120.0)
                                                .text("Esquinas"),
                                        )
                                    });
                                    tracker.continuous(&r, history, &snapshot_before);
                                    let r = with_crimson_slider(ui, sw, |ui| {
                                        ui.add(
                                            egui::Slider::new(&mut t.style.border_width, 0.0..=20.0)
                                                .text("Borde px"),
                                        )
                                    });
                                    tracker.continuous(&r, history, &snapshot_before);
                                    let r = with_crimson_slider(ui, sw, |ui| {
                                        ui.add(
                                            egui::Slider::new(&mut t.style.shadow_strength, 0.0..=1.0)
                                                .text("Sombra"),
                                        )
                                    });
                                    tracker.continuous(&r, history, &snapshot_before);
                                    let r = with_crimson_slider(ui, sw, |ui| {
                                        ui.add(
                                            egui::Slider::new(&mut t.style.opacity, 0.0..=1.0)
                                                .text("Opacidad"),
                                        )
                                    });
                                    tracker.continuous(&r, history, &snapshot_before);
                                });

                            ui.add_space(6.0);
                            egui::Frame::new()
                                .fill(theme::BG_ELEVATED)
                                .stroke(Stroke::new(1.0, theme::BORDER_SUBTLE))
                                .corner_radius(CornerRadius::same(6))
                                .inner_margin(Margin::symmetric(8, 8))
                                .show(ui, |ui| {
                                    ui.label(theme::semibold("Color", 11.0, theme::TEXT_SECONDARY));
                                    ui.add_space(3.0);
                                    let sw = (ui.available_width() - 126.0).max(66.0);
                                    let r = with_crimson_slider(ui, sw, |ui| {
                                        ui.add(
                                            egui::Slider::new(&mut t.style.contrast, 0.5..=1.6)
                                                .text("Contraste"),
                                        )
                                    });
                                    tracker.continuous(&r, history, &snapshot_before);
                                    let r = with_crimson_slider(ui, sw, |ui| {
                                        ui.add(
                                            egui::Slider::new(&mut t.style.saturation, 0.0..=1.8)
                                                .text("Saturación"),
                                        )
                                    });
                                    tracker.continuous(&r, history, &snapshot_before);
                                    let r = with_crimson_slider(ui, sw, |ui| {
                                        ui.add(
                                            egui::Slider::new(&mut t.style.brightness, -0.35..=0.35)
                                                .text("Brillo"),
                                        )
                                    });
                                    tracker.continuous(&r, history, &snapshot_before);
                                });

                            ui.add_space(6.0);
                            if ui
                                .add(
                                    egui::Button::new("Restablecer estilo")
                                        .fill(theme::BG_ELEVATED),
                                )
                                .clicked()
                            {
                                t.style = zlive_core::LayerStyle::default();
                                tracker.discrete();
                            }
                        }
                        InspectorTab::Crop => {
                            let t = layer.transform_mut(canvas);
                            egui::Frame::new()
                                .fill(theme::BG_ELEVATED)
                                .stroke(Stroke::new(1.0, theme::BORDER_SUBTLE))
                                .corner_radius(CornerRadius::same(6))
                                .inner_margin(Margin::symmetric(8, 8))
                                .show(ui, |ui| {
                                    ui.label(theme::semibold(
                                        "Recorte por borde",
                                        11.0,
                                        theme::TEXT_SECONDARY,
                                    ));
                                    ui.add_space(3.0);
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
                                        tracker.continuous(&r, history, &snapshot_before);
                                    }
                                    t.crop = t.crop.clamped();
                                });
                            ui.add_space(6.0);
                            if ui
                                .add(
                                    egui::Button::new("Restablecer recorte")
                                        .fill(theme::BG_ELEVATED),
                                )
                                .clicked()
                            {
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

    #[allow(clippy::too_many_arguments)]
    fn draw_add_source_modal(
        &mut self,
        ctx: &egui::Context,
        config: &mut StudioConfig,
        history: &mut UndoStack<StudioConfig>,
        displays: &[DisplayInfo],
        windows: &[WindowInfo],
        webcams: &[WebcamInfo],
        signals: &mut UiSignals,
    ) {
        let mut added_layer: Option<Layer> = None;

        let (should_close, _) = show_studio_modal(
            ctx,
            "modal_add_source",
            "Añadir fuente a la escena",
            470.0,
            |ui| {
                ui.label(theme::semibold("Pantallas (WGC zero-copy)", 12.0, theme::TEXT_PRIMARY));
                ui.add_space(3.0);
                for disp in displays {
                    if icon_label_button(
                        ui,
                        IconKind::Monitor,
                        &disp.label,
                        theme::ACCENT_TEXT,
                        theme::TEXT_PRIMARY,
                        theme::BG_ELEVATED,
                        theme::BG_HOVER,
                        Stroke::new(1.0, theme::BORDER_SUBTLE),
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
                        let (sw, sh) = (disp.width.max(1) as f32, disp.height.max(1) as f32);
                        layer.horizontal.fit_to_canvas(CanvasKind::Horizontal, sw, sh);
                        layer.vertical.fit_to_canvas(CanvasKind::Vertical, sw, sh);
                        added_layer = Some(layer);
                    }
                }

                ui.add_space(10.0);
                ui.horizontal(|ui| {
                    ui.label(theme::semibold(
                        "Ventanas y juegos (0 riesgo anti-cheat)",
                        12.0,
                        theme::TEXT_PRIMARY,
                    ));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if icon_label_button(
                            ui,
                            IconKind::Refresh,
                            "Actualizar",
                            theme::TEXT_SECONDARY,
                            theme::TEXT_SECONDARY,
                            theme::BG_ELEVATED,
                            theme::BG_HOVER,
                            Stroke::new(1.0, theme::BORDER_SUBTLE),
                            vec2(0.0, 22.0),
                        )
                        .clicked()
                        {
                            signals.refresh_capture_sources = true;
                        }
                    });
                });
                ui.add_space(3.0);

                egui::ScrollArea::vertical()
                    .max_height(190.0)
                    .show(ui, |ui| {
                        ui.spacing_mut().item_spacing.y = 3.0;
                        for win in windows {
                            if icon_label_button(
                                ui,
                                IconKind::Window,
                                &truncate(&win.display_label(), 52),
                                theme::TEXT_SECONDARY,
                                theme::TEXT_PRIMARY,
                                theme::BG_ELEVATED,
                                theme::BG_HOVER,
                                Stroke::new(1.0, theme::BORDER_SUBTLE),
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
                ui.label(theme::semibold("Cámaras / Webcam", 12.0, theme::TEXT_PRIMARY));
                ui.add_space(3.0);
                if webcams.is_empty() {
                    ui.label(
                        RichText::new("No se detectaron cámaras conectadas.")
                            .size(11.0)
                            .color(theme::TEXT_MUTED),
                    );
                } else {
                    for cam in webcams {
                        if icon_label_button(
                            ui,
                            IconKind::Monitor,
                            &cam.label,
                            theme::ACCENT_TEXT,
                            theme::TEXT_PRIMARY,
                            theme::BG_ELEVATED,
                            theme::BG_HOVER,
                            Stroke::new(1.0, theme::BORDER_SUBTLE),
                            vec2(ui.available_width(), 28.0),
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
                            layer.vertical.fit_to_canvas(CanvasKind::Vertical, 1280.0, 720.0);
                            added_layer = Some(layer);
                        }
                    }
                }

                ui.add_space(10.0);
                ui.label(theme::semibold("Texto, overlays y fondos", 12.0, theme::TEXT_PRIMARY));
                ui.add_space(3.0);
                ui.horizontal(|ui| {
                    if icon_label_button(
                        ui,
                        IconKind::Edit,
                        "Texto",
                        theme::ACCENT_TEXT,
                        theme::TEXT_PRIMARY,
                        theme::BG_ELEVATED,
                        theme::BG_HOVER,
                        Stroke::new(1.0, theme::BORDER_SUBTLE),
                        vec2(0.0, 28.0),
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
                    if icon_label_button(
                        ui,
                        IconKind::Image,
                        "Imagen / Overlay PNG...",
                        theme::ACCENT_TEXT,
                        theme::TEXT_PRIMARY,
                        theme::BG_ELEVATED,
                        theme::BG_HOVER,
                        Stroke::new(1.0, theme::BORDER_SUBTLE),
                        vec2(0.0, 28.0),
                    )
                    .clicked()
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
                    if icon_label_button(
                        ui,
                        IconKind::ColorSwatch,
                        "Fondo sólido",
                        theme::TEXT_SECONDARY,
                        theme::TEXT_PRIMARY,
                        theme::BG_ELEVATED,
                        theme::BG_HOVER,
                        Stroke::new(1.0, theme::BORDER_SUBTLE),
                        vec2(0.0, 28.0),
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

        let (should_close, _) = show_studio_modal(
            ctx,
            "modal_add_audio_app",
            "Capturar audio por aplicación (WASAPI)",
            450.0,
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
                            .desired_width(ui.available_width() - 34.0),
                    );
                    if icon_button(
                        ui,
                        IconKind::Refresh,
                        vec2(26.0, 26.0),
                        theme::TEXT_SECONDARY,
                        theme::TEXT_PRIMARY,
                        theme::BG_ELEVATED,
                        theme::BG_HOVER,
                        Stroke::new(1.0, theme::BORDER_SUBTLE),
                        "Actualizar apps",
                    )
                    .clicked()
                    {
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
                                RichText::new("No se encontraron apps reproduciendo audio con ese filtro.\nAbre tu juego, Discord o Spotify y pulsa actualizar.")
                                    .size(11.5)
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
                                            ui.label(theme::semibold(
                                                truncate(&app.display_name, 30),
                                                12.0,
                                                theme::TEXT_PRIMARY,
                                            ));
                                            ui.label(theme::mono(
                                                truncate(&app.exe_name, 38),
                                                10.0,
                                                theme::TEXT_MUTED,
                                            ));
                                        });
                                        ui.with_layout(
                                            egui::Layout::right_to_left(egui::Align::Center),
                                            |ui| {
                                                let btn = egui::Button::new(theme::semibold(
                                                    if already_added {
                                                        "Añadida"
                                                    } else {
                                                        "+ Añadir"
                                                    },
                                                    11.0,
                                                    if already_added {
                                                        theme::OK_GREEN
                                                    } else {
                                                        theme::ACCENT_TEXT
                                                    },
                                                ))
                                                .fill(if already_added {
                                                    theme::OK_BG
                                                } else {
                                                    theme::ACCENT_SOFT
                                                })
                                                .stroke(Stroke::new(
                                                    1.0,
                                                    if already_added {
                                                        theme::OK_GREEN
                                                    } else {
                                                        theme::ACCENT
                                                    },
                                                ));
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
                filters: AudioFilterConfig::default(),
                monitor_cue: false,
            });
            signals.config_dirty = true;
            signals.audio_channels_dirty = true;
            self.show_add_audio_app_modal = false;
        } else if should_close {
            self.show_add_audio_app_modal = false;
        }
    }

    fn draw_audio_fx_modal(
        &mut self,
        ctx: &egui::Context,
        config: &mut StudioConfig,
        history: &mut UndoStack<StudioConfig>,
        signals: &mut UiSignals,
    ) {
        let Some(ch_id) = self.editing_audio_fx_id.clone() else {
            return;
        };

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
        let title = format!("Filtros de Audio · {}", truncate(&ch_name, 26));

        let (should_close, _) = show_studio_modal(ctx, "modal_audio_fx", &title, 470.0, |ui| {
            let Some(ch) = config.audio_channels.iter_mut().find(|c| c.id == ch_id) else {
                return;
            };

            // 1-click studio presets
            ui.horizontal(|ui| {
                ui.label(theme::semibold("Presets:", 11.0, theme::TEXT_SECONDARY));
                if ui
                    .button("Voz Streaming")
                    .on_hover_text("Activa Puerta de ruido (-44 dB) + Compresor 3:1 para voz limpia")
                    .clicked()
                {
                    ch.filters = AudioFilterConfig::preset_voice_streaming();
                    changed = true;
                }
                if ui
                    .button("Bajar con mi voz")
                    .on_hover_text("Activa Ducking (-10 dB) disparado por tu micrófono")
                    .clicked()
                {
                    ch.filters = AudioFilterConfig::preset_duck_with_voice(default_mic_id.clone());
                    changed = true;
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button("Restablecer").clicked() {
                        ch.filters = AudioFilterConfig::default();
                        changed = true;
                    }
                });
            });
            ui.add_space(6.0);

            // 1. Noise Gate
            egui::Frame::new()
                .fill(theme::BG_ELEVATED)
                .stroke(Stroke::new(1.0, theme::BORDER_SUBTLE))
                .corner_radius(CornerRadius::same(7))
                .inner_margin(Margin::symmetric(12, 8))
                .show(ui, |ui| {
                    changed |= ui
                        .checkbox(
                            &mut ch.filters.gate_enabled,
                            theme::semibold("Puerta de ruido (Noise Gate)", 11.5, theme::TEXT_PRIMARY),
                        )
                        .changed();
                    if ch.filters.gate_enabled {
                        ui.add_space(3.0);
                        changed |= with_crimson_slider(ui, 180.0, |ui| {
                            ui.add(
                                egui::Slider::new(&mut ch.filters.gate_threshold_db, -70.0..=-20.0)
                                    .suffix(" dB")
                                    .text("Umbral de apertura"),
                            )
                        })
                        .changed();
                        changed |= with_crimson_slider(ui, 180.0, |ui| {
                            ui.add(
                                egui::Slider::new(&mut ch.filters.gate_release_ms, 30.0..=500.0)
                                    .suffix(" ms")
                                    .text("Cierre suave"),
                            )
                        })
                        .changed();
                    }
                });

            ui.add_space(6.0);

            // 2. Compressor
            egui::Frame::new()
                .fill(theme::BG_ELEVATED)
                .stroke(Stroke::new(1.0, theme::BORDER_SUBTLE))
                .corner_radius(CornerRadius::same(7))
                .inner_margin(Margin::symmetric(12, 8))
                .show(ui, |ui| {
                    changed |= ui
                        .checkbox(
                            &mut ch.filters.comp_enabled,
                            theme::semibold("Compresor dinámico", 11.5, theme::TEXT_PRIMARY),
                        )
                        .changed();
                    if ch.filters.comp_enabled {
                        ui.add_space(3.0);
                        changed |= with_crimson_slider(ui, 180.0, |ui| {
                            ui.add(
                                egui::Slider::new(&mut ch.filters.comp_threshold_db, -36.0..=-6.0)
                                    .suffix(" dB")
                                    .text("Umbral"),
                            )
                        })
                        .changed();
                        changed |= with_crimson_slider(ui, 180.0, |ui| {
                            ui.add(
                                egui::Slider::new(&mut ch.filters.comp_ratio, 1.5..=8.0)
                                    .suffix(":1")
                                    .text("Ratio"),
                            )
                        })
                        .changed();
                        changed |= with_crimson_slider(ui, 180.0, |ui| {
                            ui.add(
                                egui::Slider::new(&mut ch.filters.comp_makeup_db, 0.0..=12.0)
                                    .suffix(" dB")
                                    .text("Ganancia"),
                            )
                        })
                        .changed();
                    }
                });

            ui.add_space(6.0);

            // 3. Sidechain Ducking
            egui::Frame::new()
                .fill(theme::BG_ELEVATED)
                .stroke(Stroke::new(1.0, theme::BORDER_SUBTLE))
                .corner_radius(CornerRadius::same(7))
                .inner_margin(Margin::symmetric(12, 8))
                .show(ui, |ui| {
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
                        let selected_trigger_name = ch
                            .filters
                            .duck_trigger_channel_id
                            .as_deref()
                            .and_then(|tid| {
                                other_channels
                                    .iter()
                                    .find(|(id, _)| id == tid)
                                    .map(|(_, n)| n.as_str())
                            })
                            .unwrap_or("Micrófono (automático)");
                        ui.horizontal(|ui| {
                            ui.label("Disparador:");
                            egui::ComboBox::from_id_salt("duck_trigger_combo")
                                .selected_text(selected_trigger_name)
                                .width(220.0)
                                .show_ui(ui, |ui| {
                                    if ui
                                        .selectable_value(
                                            &mut ch.filters.duck_trigger_channel_id,
                                            None,
                                            "Micrófono (automático)",
                                        )
                                        .changed()
                                    {
                                        changed = true;
                                    }
                                    for (oid, oname) in &other_channels {
                                        if ui
                                            .selectable_value(
                                                &mut ch.filters.duck_trigger_channel_id,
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
                        ui.add_space(3.0);
                        changed |= with_crimson_slider(ui, 180.0, |ui| {
                            ui.add(
                                egui::Slider::new(&mut ch.filters.duck_amount_db, -24.0..=-2.0)
                                    .suffix(" dB")
                                    .text("Reducción"),
                            )
                        })
                        .changed();
                        changed |= with_crimson_slider(ui, 180.0, |ui| {
                            ui.add(
                                egui::Slider::new(&mut ch.filters.duck_release_ms, 80.0..=1000.0)
                                    .suffix(" ms")
                                    .text("Recuperación"),
                            )
                        })
                        .changed();
                    }
                });
        });

        if changed {
            history.push_snapshot(snapshot);
            signals.config_dirty = true;
            signals.audio_channels_dirty = true;
        }
        if should_close {
            self.editing_audio_fx_id = None;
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

        let (should_close, _) = show_studio_modal(
            ctx,
            "modal_edit_dest",
            "Configurar multistream (RTMP / RTMPS)",
            480.0,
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

                    ui.add_space(6.0);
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

                    ui.add_space(10.0);
                    ui.separator();
                    ui.add_space(6.0);

                    ui.horizontal(|ui| {
                        let probe_btn = ui
                            .add_enabled(
                                !stream_active && !is_testing,
                                egui::Button::new(if is_testing {
                                    "Probando..."
                                } else {
                                    "Probar conexión"
                                })
                                .fill(theme::ACCENT_SOFT)
                                .stroke(Stroke::new(1.0, theme::ACCENT)),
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

                        ui.with_layout(
                            egui::Layout::right_to_left(egui::Align::Center),
                            |ui| {
                                if ui
                                    .add_enabled(
                                        !stream_active,
                                        egui::Button::new(
                                            RichText::new("Eliminar")
                                                .color(theme::LIVE_RED),
                                        ),
                                    )
                                    .on_disabled_hover_text(
                                        "Detén el directo antes de eliminar un multistream",
                                    )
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

        let (should_close, _) = show_studio_modal(
            ctx,
            "modal_close_confirm",
            "¿Detener y cerrar ZLive?",
            410.0,
            |ui| {
                ui.label(
                    RichText::new(format!(
                        "Actualmente {what}. Si cierras la ventana ahora, se detendrán de forma ordenada y se guardará el archivo fMP4."
                    ))
                    .size(12.0)
                    .color(theme::TEXT_SECONDARY),
                );
                ui.add_space(16.0);
                ui.horizontal(|ui| {
                    if ui
                        .add(
                            egui::Button::new(theme::semibold(
                                "Seguir en ZLive",
                                12.0,
                                theme::TEXT_PRIMARY,
                            ))
                            .fill(theme::BG_ELEVATED)
                            .stroke(Stroke::new(1.0, theme::BORDER_STRONG))
                            .min_size(Vec2::new(156.0, 34.0)),
                        )
                        .clicked()
                    {
                        close_modal = true;
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui
                            .add(
                                egui::Button::new(theme::semibold(
                                    "Detener y cerrar",
                                    12.0,
                                    Color32::WHITE,
                                ))
                                .fill(theme::LIVE_RED)
                                .stroke(Stroke::NONE)
                                .min_size(Vec2::new(156.0, 34.0)),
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
                            if on {
                                let rail = Rect::from_min_max(
                                    tab_r.left_top() + vec2(0.0, 5.0),
                                    pos2(tab_r.left() + 3.0, tab_r.bottom() - 5.0),
                                );
                                ui.painter()
                                    .rect_filled(rail, CornerRadius::same(2), theme::ACCENT);
                            }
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
                                ui.add_space(6.0);
                                egui::Frame::new()
                                    .fill(theme::BG_ELEVATED)
                                    .stroke(Stroke::new(1.0, theme::BORDER_SUBTLE))
                                    .corner_radius(CornerRadius::same(7))
                                    .inner_margin(Margin::symmetric(12, 10))
                                    .show(ui, |ui| {
                                        ui.horizontal(|ui| {
                                            ui.label(theme::semibold(
                                                "GPU activa",
                                                11.5,
                                                theme::TEXT_SECONDARY,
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
                                        ui.add_space(4.0);
                                        ui.label(theme::semibold(
                                            &telemetry.gpu_name,
                                            13.0,
                                            theme::TEXT_PRIMARY,
                                        ));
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
                                    });

                                ui.add_space(10.0);
                                egui::Frame::new()
                                    .fill(theme::BG_ELEVATED)
                                    .stroke(Stroke::new(1.0, theme::BORDER_SUBTLE))
                                    .corner_radius(CornerRadius::same(7))
                                    .inner_margin(Margin::symmetric(12, 10))
                                    .show(ui, |ui| {
                                        ui.label(theme::semibold(
                                            "Diagnóstico y registro",
                                            11.5,
                                            theme::TEXT_SECONDARY,
                                        ));
                                        ui.add_space(4.0);
                                        ui.label(
                                            RichText::new(
                                                "Los registros se guardan localmente con rotación automática (5 MB). Las claves de emisión nunca se escriben en disco.",
                                            )
                                            .size(11.0)
                                            .color(theme::TEXT_MUTED),
                                        );
                                        ui.add_space(8.0);
                                        if icon_label_button(
                                            ui,
                                            IconKind::Folder,
                                            "Abrir carpeta de logs",
                                            theme::ACCENT_TEXT,
                                            theme::TEXT_PRIMARY,
                                            theme::BG_CARD,
                                            theme::BG_HOVER,
                                            Stroke::new(1.0, theme::BORDER_STRONG),
                                            vec2(0.0, 26.0),
                                        )
                                        .on_hover_text("Abre %APPDATA%\\ZLive\\ZLive\\config\\logs")
                                        .clicked()
                                        {
                                            signals.open_logs_folder = true;
                                        }
                                    });
                            }
                            SettingsTab::Audio => {
                                ui.label(theme::semibold(
                                    "Audio y Micrófono (WASAPI 48 kHz)",
                                    13.5,
                                    theme::TEXT_PRIMARY,
                                ));
                                ui.add_space(6.0);
                                egui::Frame::new()
                                    .fill(theme::BG_ELEVATED)
                                    .stroke(Stroke::new(1.0, theme::BORDER_SUBTLE))
                                    .corner_radius(CornerRadius::same(7))
                                    .inner_margin(Margin::symmetric(12, 10))
                                    .show(ui, |ui| {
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

                                ui.add_space(10.0);
                                egui::Frame::new()
                                    .fill(theme::BG_ELEVATED)
                                    .stroke(Stroke::new(1.0, theme::BORDER_SUBTLE))
                                    .corner_radius(CornerRadius::same(7))
                                    .inner_margin(Margin::symmetric(12, 10))
                                    .show(ui, |ui| {
                                        ui.label(theme::semibold(
                                            "Bitrate de audio AAC (directo)",
                                            11.5,
                                            theme::TEXT_SECONDARY,
                                        ));
                                        ui.add_space(6.0);
                                        ui.horizontal(|ui| {
                                            for kbps in [128u32, 160, 192] {
                                                changed |= ui
                                                    .selectable_value(
                                                        &mut config
                                                            .stream_profile
                                                            .audio_bitrate_kbps,
                                                        kbps,
                                                        format!("{kbps} kbps"),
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
                                ui.add_space(6.0);
                                egui::Frame::new()
                                    .fill(theme::BG_ELEVATED)
                                    .stroke(Stroke::new(1.0, theme::BORDER_SUBTLE))
                                    .corner_radius(CornerRadius::same(7))
                                    .inner_margin(Margin::symmetric(12, 10))
                                    .show(ui, |ui| {
                                        ui.label(theme::semibold(
                                            "Códec de vídeo",
                                            11.5,
                                            theme::TEXT_SECONDARY,
                                        ));
                                        ui.add_space(4.0);
                                        ui.horizontal(|ui| {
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
                                        ui.add_space(3.0);
                                        ui.label(
                                            RichText::new(
                                                "H.264: compatibilidad universal (Twitch/Kick/TikTok) · HEVC: Enhanced RTMP (YouTube)",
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
                                            ui.label("FPS:");
                                            changed |= ui
                                                .selectable_value(
                                                    &mut config.stream_profile.fps,
                                                    60,
                                                    "60 fps",
                                                )
                                                .changed();
                                            changed |= ui
                                                .selectable_value(
                                                    &mut config.stream_profile.fps,
                                                    30,
                                                    "30 fps",
                                                )
                                                .changed();
                                            ui.add_space(16.0);
                                            ui.label("Keyframe:");
                                            changed |= ui
                                                .selectable_value(
                                                    &mut config
                                                        .stream_profile
                                                        .keyframe_interval_secs,
                                                    2,
                                                    "2 s",
                                                )
                                                .changed();
                                            changed |= ui
                                                .selectable_value(
                                                    &mut config
                                                        .stream_profile
                                                        .keyframe_interval_secs,
                                                    1,
                                                    "1 s",
                                                )
                                                .changed();
                                        });
                                    });
                            }
                            SettingsTab::Recording => {
                                ui.label(theme::semibold(
                                    "Grabación Local y Replay Buffer (Hybrid MP4)",
                                    13.5,
                                    theme::TEXT_PRIMARY,
                                ));
                                ui.add_space(4.0);
                                egui::Frame::new()
                                    .fill(theme::BG_ELEVATED)
                                    .stroke(Stroke::new(1.0, theme::BORDER_SUBTLE))
                                    .corner_radius(CornerRadius::same(7))
                                    .inner_margin(Margin::symmetric(12, 8))
                                    .show(ui, |ui| {
                                        ui.label(theme::semibold(
                                            "Modo de codificación",
                                            11.5,
                                            theme::TEXT_SECONDARY,
                                        ));
                                        ui.add_space(3.0);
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
                                            ui.add_space(4.0);
                                            ui.horizontal(|ui| {
                                                ui.label("Códec:");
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
                                        }
                                    });

                                ui.add_space(5.0);
                                egui::Frame::new()
                                    .fill(theme::BG_ELEVATED)
                                    .stroke(Stroke::new(1.0, theme::BORDER_SUBTLE))
                                    .corner_radius(CornerRadius::same(7))
                                    .inner_margin(Margin::symmetric(12, 8))
                                    .show(ui, |ui| {
                                        changed |= ui
                                            .checkbox(
                                                &mut config.record_profile.multi_track_audio,
                                                "4 pistas de audio separadas (Master / Juego / Mic / Apps)",
                                            )
                                            .changed();
                                        ui.add_space(4.0);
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
                                            if ui.button("Elegir...").clicked()
                                                && let Some(dir) =
                                                    rfd::FileDialog::new().pick_folder()
                                            {
                                                config.record_profile.output_dir =
                                                    dir.to_string_lossy().into_owned();
                                                changed = true;
                                            }
                                        });
                                    });

                                ui.add_space(5.0);
                                egui::Frame::new()
                                    .fill(theme::BG_ELEVATED)
                                    .stroke(Stroke::new(1.0, theme::BORDER_SUBTLE))
                                    .corner_radius(CornerRadius::same(7))
                                    .inner_margin(Margin::symmetric(12, 8))
                                    .show(ui, |ui| {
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
                                        ui.add_space(3.0);
                                        ui.horizontal(|ui| {
                                            ui.label("Duración:");
                                            for secs in [15u32, 30, 60, 90, 120] {
                                                changed |= ui
                                                    .selectable_value(
                                                        &mut config
                                                            .record_profile
                                                            .replay_buffer_secs,
                                                        secs,
                                                        format!("{secs} s"),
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
                        format!("ZLive Studio v{}", env!("CARGO_PKG_VERSION")),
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

/// Renders an Obsidian Crimson studio modal using `egui::Modal` (`Order::Foreground`),
/// guaranteeing the dimmed backdrop stays BEHIND the modal, `ComboBox` popups stay on top,
/// and `Escape`, clicking outside, or clicking `×` closes the dialog cleanly.
fn show_studio_modal(
    ctx: &egui::Context,
    id_salt: &str,
    title: &str,
    width: f32,
    body: impl FnOnce(&mut egui::Ui),
) -> (bool, Rect) {
    let mut closed_by_x = false;
    let modal_id = egui::Id::unique(id_salt);
    let modal_resp = egui::Modal::new(modal_id)
        .area(egui::Modal::default_area(modal_id).fade_in(false))
        .backdrop_color(Color32::from_rgba_unmultiplied(4, 4, 6, 192))
        .frame(
            egui::Frame::new()
                .fill(theme::BG_MODAL)
                .stroke(Stroke::new(1.0, theme::BORDER_STRONG))
                .corner_radius(CornerRadius::same(10))
                .inner_margin(Margin::symmetric(18, 14)),
        )
        .show(ctx, |ui| {
            ui.set_width(width);

            ui.horizontal(|ui| {
                ui.label(theme::semibold(title, 14.5, theme::TEXT_PRIMARY));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if icon_button(
                        ui,
                        IconKind::Close,
                        vec2(24.0, 24.0),
                        theme::TEXT_SECONDARY,
                        theme::LIVE_RED,
                        Color32::TRANSPARENT,
                        theme::LIVE_BG,
                        Stroke::NONE,
                        "Cerrar (Esc)",
                    )
                    .clicked()
                    {
                        closed_by_x = true;
                    }
                });
            });
            ui.add_space(4.0);
            ui.separator();
            ui.add_space(8.0);
            body(ui);
        });

    let rect = modal_resp.response.rect;
    let should_close = closed_by_x || (!modal_resp.any_popup_open && modal_resp.should_close());
    (should_close, rect)
}

#[allow(clippy::too_many_arguments)]
fn draw_control_cta_with_icon_color(
    ui: &mut egui::Ui,
    size: Vec2,
    icon: IconKind,
    icon_col: Color32,
    title: &str,
    subtitle: &str,
    fg: Color32,
    fill: Color32,
    stroke: Stroke,
) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    let eff_fill = if resp.hovered() {
        if fill == theme::ACCENT {
            theme::ACCENT_HOVER
        } else if fill == theme::ACCENT_SOFT {
            theme::ACCENT_SOFT_HOVER
        } else if fill == theme::BG_ELEVATED {
            theme::BG_HOVER
        } else {
            fill
        }
    } else {
        fill
    };
    ui.painter()
        .rect(rect, CornerRadius::same(7), eff_fill, stroke, StrokeKind::Inside);

    let title_galley = egui::WidgetText::from(theme::semibold(title, 12.0, fg)).into_galley(
        ui,
        Some(egui::TextWrapMode::Truncate),
        (rect.width() - 34.0).max(20.0),
        egui::TextStyle::Button,
    );
    let sub_col = if fg == Color32::WHITE {
        Color32::from_rgba_unmultiplied(255, 255, 255, 215)
    } else {
        theme::TEXT_MUTED
    };
    let sub_galley = egui::WidgetText::from(theme::mono(subtitle, 10.0, sub_col)).into_galley(
        ui,
        Some(egui::TextWrapMode::Truncate),
        (rect.width() - 16.0).max(20.0),
        egui::TextStyle::Body,
    );

    let row_w = 14.0 + 6.0 + title_galley.size().x;
    let top_y = rect.center().y - (title_galley.size().y + 2.0 + sub_galley.size().y) * 0.5;
    let icon_r = Rect::from_center_size(
        pos2(
            rect.center().x - row_w * 0.5 + 7.0,
            top_y + title_galley.size().y * 0.5,
        ),
        Vec2::splat(13.0),
    );
    paint_icon(ui.painter(), icon_r, icon, icon_col);
    ui.painter().galley(
        pos2(icon_r.right() + 6.0, top_y),
        title_galley,
        fg,
    );
    let sub_y = top_y + 18.0;
    ui.painter().galley(
        pos2(rect.center().x - sub_galley.size().x * 0.5, sub_y),
        sub_galley,
        sub_col,
    );
    resp
}

fn active_fx_summary(f: &AudioFilterConfig) -> Option<String> {
    let mut parts: Vec<&'static str> = Vec::with_capacity(3);
    if f.gate_enabled {
        parts.push("Puerta");
    }
    if f.comp_enabled {
        parts.push("Compresor");
    }
    if f.duck_enabled {
        parts.push("Ducking");
    }
    if parts.is_empty() {
        None
    } else {
        Some(parts.join(" · "))
    }
}

fn egui_key_to_vk(key: egui::Key) -> Option<u32> {
    use egui::Key;
    Some(match key {
        Key::A => 0x41,
        Key::B => 0x42,
        Key::C => 0x43,
        Key::D => 0x44,
        Key::E => 0x45,
        Key::F => 0x46,
        Key::G => 0x47,
        Key::H => 0x48,
        Key::I => 0x49,
        Key::J => 0x4A,
        Key::K => 0x4B,
        Key::L => 0x4C,
        Key::M => 0x4D,
        Key::N => 0x4E,
        Key::O => 0x4F,
        Key::P => 0x50,
        Key::Q => 0x51,
        Key::R => 0x52,
        Key::S => 0x53,
        Key::T => 0x54,
        Key::U => 0x55,
        Key::V => 0x56,
        Key::W => 0x57,
        Key::X => 0x58,
        Key::Y => 0x59,
        Key::Z => 0x5A,
        Key::Num0 => 0x30,
        Key::Num1 => 0x31,
        Key::Num2 => 0x32,
        Key::Num3 => 0x33,
        Key::Num4 => 0x34,
        Key::Num5 => 0x35,
        Key::Num6 => 0x36,
        Key::Num7 => 0x37,
        Key::Num8 => 0x38,
        Key::Num9 => 0x39,
        Key::F1 => 0x70,
        Key::F2 => 0x71,
        Key::F3 => 0x72,
        Key::F4 => 0x73,
        Key::F5 => 0x74,
        Key::F6 => 0x75,
        Key::F7 => 0x76,
        Key::F8 => 0x77,
        Key::F9 => 0x78,
        Key::F10 => 0x79,
        Key::F11 => 0x7A,
        Key::F12 => 0x7B,
        Key::Space => 0x20,
        Key::PageUp => 0x21,
        Key::PageDown => 0x22,
        Key::End => 0x23,
        Key::Home => 0x24,
        Key::Insert => 0x2D,
        Key::Delete => 0x2E,
        _ => return None,
    })
}

fn with_crimson_slider(
    ui: &mut egui::Ui,
    slider_width: f32,
    add: impl FnOnce(&mut egui::Ui) -> egui::Response,
) -> egui::Response {
    ui.scope(|ui| {
        let s = ui.style_mut();
        s.spacing.slider_width = slider_width;
        s.visuals.slider_trailing_fill = true;
        s.visuals.selection.bg_fill = theme::ACCENT;
        s.visuals.selection.stroke = Stroke::new(1.0, theme::ACCENT_HOVER);
        s.visuals.widgets.inactive.bg_fill = theme::BG_CANVAS;
        s.visuals.widgets.inactive.weak_bg_fill = theme::BG_CANVAS;
        s.visuals.widgets.inactive.bg_stroke = Stroke::new(1.0, theme::BORDER_STRONG);
        s.visuals.widgets.inactive.fg_stroke = Stroke::new(1.5, theme::TEXT_PRIMARY);
        s.visuals.widgets.hovered.bg_fill = theme::BG_CARD;
        s.visuals.widgets.hovered.bg_stroke = Stroke::new(1.0, theme::ACCENT);
        s.visuals.widgets.hovered.fg_stroke = Stroke::new(1.5, Color32::WHITE);
        s.visuals.widgets.active.bg_fill = theme::BG_CARD;
        s.visuals.widgets.active.bg_stroke = Stroke::new(1.0, theme::ACCENT_HOVER);
        s.visuals.widgets.active.fg_stroke = Stroke::new(1.5, Color32::WHITE);
        add(ui)
    })
    .inner
}

/// Precision broadcast audio fader mapping `-48.0..=12.0` dB with a crisp `0 dB` Unity tick mark.
fn draw_studio_fader(
    ui: &mut egui::Ui,
    gain_db: &mut f32,
    muted: bool,
    vertical: bool,
    size: Vec2,
) -> bool {
    let (rect, mut resp) = ui.allocate_exact_size(size, Sense::click_and_drag());
    let min_db = -48.0f32;
    let max_db = 12.0f32;
    let pad = 7.0f32;

    if (resp.clicked() || resp.dragged())
        && let Some(pointer) = resp.interact_pointer_pos()
    {
        let norm = if vertical {
            let span = (rect.height() - pad * 2.0).max(1.0);
            ((rect.bottom() - pad - pointer.y) / span).clamp(0.0, 1.0)
        } else {
            let span = (rect.width() - pad * 2.0).max(1.0);
            ((pointer.x - (rect.left() + pad)) / span).clamp(0.0, 1.0)
        };
        let next_db = (min_db + norm * (max_db - min_db)).clamp(min_db, max_db);
        if (next_db - *gain_db).abs() > 0.01 {
            *gain_db = next_db;
            resp.mark_changed();
        }
    }

    let painter = ui.painter();
    let norm = ((*gain_db - min_db) / (max_db - min_db)).clamp(0.0, 1.0);
    let unity_norm = (0.0 - min_db) / (max_db - min_db);
    let active_col = if muted { theme::TEXT_MUTED } else { theme::ACCENT };
    let hovered = resp.hovered() || resp.dragged();

    if vertical {
        let cx = rect.center().x;
        let top_y = rect.top() + pad;
        let bot_y = rect.bottom() - pad;
        let track = Rect::from_min_max(pos2(cx - 2.0, top_y), pos2(cx + 2.0, bot_y));
        painter.rect(
            track,
            CornerRadius::same(2),
            theme::BG_CANVAS,
            Stroke::new(1.0, theme::BORDER_SUBTLE),
            StrokeKind::Inside,
        );
        let unity_y = bot_y - unity_norm * (bot_y - top_y);
        painter.line_segment(
            [pos2(cx - 7.0, unity_y), pos2(cx - 3.5, unity_y)],
            Stroke::new(1.0, theme::TEXT_MUTED),
        );
        painter.line_segment(
            [pos2(cx + 3.5, unity_y), pos2(cx + 7.0, unity_y)],
            Stroke::new(1.0, theme::TEXT_MUTED),
        );
        let thumb_y = bot_y - norm * (bot_y - top_y);
        let fill_rect = Rect::from_min_max(pos2(cx - 2.0, thumb_y), pos2(cx + 2.0, bot_y));
        painter.rect_filled(fill_rect, CornerRadius::same(2), active_col);
        let thumb = Rect::from_center_size(pos2(cx, thumb_y), vec2(14.0, 10.0));
        painter.rect(
            thumb,
            CornerRadius::same(3),
            if hovered { Color32::WHITE } else { theme::TEXT_PRIMARY },
            Stroke::new(1.2, if hovered { theme::ACCENT } else { theme::BORDER_STRONG }),
            StrokeKind::Inside,
        );
    } else {
        let cy = rect.center().y;
        let left_x = rect.left() + pad;
        let right_x = rect.right() - pad;
        let track = Rect::from_min_max(pos2(left_x, cy - 2.0), pos2(right_x, cy + 2.0));
        painter.rect(
            track,
            CornerRadius::same(2),
            theme::BG_CANVAS,
            Stroke::new(1.0, theme::BORDER_SUBTLE),
            StrokeKind::Inside,
        );
        let unity_x = left_x + unity_norm * (right_x - left_x);
        painter.line_segment(
            [pos2(unity_x, cy - 6.5), pos2(unity_x, cy - 3.5)],
            Stroke::new(1.0, theme::TEXT_MUTED),
        );
        painter.line_segment(
            [pos2(unity_x, cy + 3.5), pos2(unity_x, cy + 6.5)],
            Stroke::new(1.0, theme::TEXT_MUTED),
        );
        let thumb_x = left_x + norm * (right_x - left_x);
        let fill_rect = Rect::from_min_max(pos2(left_x, cy - 2.0), pos2(thumb_x, cy + 2.0));
        painter.rect_filled(fill_rect, CornerRadius::same(2), active_col);
        let thumb = Rect::from_center_size(pos2(thumb_x, cy), vec2(10.0, 14.0));
        painter.rect(
            thumb,
            CornerRadius::same(3),
            if hovered { Color32::WHITE } else { theme::TEXT_PRIMARY },
            Stroke::new(1.2, if hovered { theme::ACCENT } else { theme::BORDER_STRONG }),
            StrokeKind::Inside,
        );
    }

    resp.changed()
}

/// Vertical 18-segment dual-channel stereo VU meter (OBS 31 console style).
fn draw_stereo_vu_bar_vertical(ui: &mut egui::Ui, peak_l: f32, peak_r: f32, height: f32) {
    let (rect, _) = ui.allocate_exact_size(vec2(12.0, height), Sense::hover());
    let painter = ui.painter();
    let segments = 18usize;
    let gap_x = 2.0;
    let gap_y = 2.0;
    let bar_w = ((rect.width() - gap_x) * 0.5).max(3.0);
    let seg_h = ((rect.height() - gap_y * (segments as f32 - 1.0)) / segments as f32).max(1.5);

    let to_norm = |peak: f32| -> f32 {
        let level = peak.clamp(0.0, 1.0);
        if level <= 0.001 {
            0.0
        } else {
            let db = 20.0 * level.log10();
            ((db + 54.0) / 54.0).clamp(0.0, 1.0)
        }
    };
    let norm_l = to_norm(peak_l);
    let norm_r = to_norm(peak_r);

    for (col_idx, norm) in [(0usize, norm_l), (1usize, norm_r)] {
        let x = rect.left() + col_idx as f32 * (bar_w + gap_x);
        for i in 0..segments {
            let frac = (i + 1) as f32 / segments as f32;
            let lit = norm >= (i as f32 + 0.35) / segments as f32;
            let col = if lit {
                if frac > 0.88 {
                    theme::LIVE_RED
                } else if frac > 0.70 {
                    theme::WARN_AMBER
                } else {
                    theme::OK_GREEN
                }
            } else {
                theme::BG_CARD
            };
            let y = rect.bottom() - (i + 1) as f32 * seg_h - i as f32 * gap_y;
            painter.rect_filled(
                Rect::from_min_size(pos2(x, y), vec2(bar_w, seg_h)),
                CornerRadius::same(1),
                col,
            );
        }
    }
}

/// Broadcast-grade 24-segment dual-channel stereo VU meter (L / R).
fn draw_stereo_vu_bar(ui: &mut egui::Ui, peak_l: f32, peak_r: f32) {
    let w = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(Vec2::new(w, 10.0), Sense::hover());
    let painter = ui.painter();

    let segments = 24usize;
    let gap_x = 2.0;
    let gap_y = 2.0;
    let bar_h = ((rect.height() - gap_y) * 0.5).max(3.0);
    let seg_w = ((rect.width() - gap_x * (segments as f32 - 1.0)) / segments as f32).max(2.0);

    let to_norm = |peak: f32| -> f32 {
        let level = peak.clamp(0.0, 1.0);
        if level <= 0.001 {
            0.0
        } else {
            let db = 20.0 * level.log10();
            ((db + 54.0) / 54.0).clamp(0.0, 1.0)
        }
    };
    let norm_l = to_norm(peak_l);
    let norm_r = to_norm(peak_r);

    for (row, norm) in [(0usize, norm_l), (1usize, norm_r)] {
        let y = rect.top() + row as f32 * (bar_h + gap_y);
        for i in 0..segments {
            let frac = (i + 1) as f32 / segments as f32;
            let lit = norm >= (i as f32 + 0.35) / segments as f32;
            let col = if lit {
                if frac > 0.88 {
                    theme::LIVE_RED
                } else if frac > 0.70 {
                    theme::WARN_AMBER
                } else {
                    theme::OK_GREEN
                }
            } else {
                theme::BG_CARD
            };
            let x = rect.left() + i as f32 * (seg_w + gap_x);
            let sr = Rect::from_min_size(pos2(x, y), vec2(seg_w, bar_h));
            painter.rect_filled(sr, CornerRadius::same(1), col);
        }
    }
}

struct StudioTabViewer<'a> {
    state: &'a mut StudioUiState,
    config: &'a mut StudioConfig,
    history: &'a mut UndoStack<StudioConfig>,
    layer_sizes: &'a HashMap<String, [f32; 2]>,
    audio_engine: &'a AudioEngine,
    recording_stats: &'a RecordingStats,
    replay_stats: &'a ReplayBufferStats,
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
                ui.painter()
                    .rect_filled(rect, CornerRadius::ZERO, theme::BG_CANVAS);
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
                    self.replay_stats,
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
    let desired = Vec2::new(34.0, 18.0);
    let (rect, mut resp) = ui.allocate_exact_size(desired, Sense::click());
    if resp.clicked() {
        *on = !*on;
        resp.mark_changed();
    }
    let painter = ui.painter();
    let radius = rect.height() * 0.5;
    let (bg, stroke, knob_col) = if *on {
        (
            theme::ACCENT,
            Stroke::new(1.0, theme::ACCENT_HOVER),
            Color32::WHITE,
        )
    } else {
        (
            theme::BG_CANVAS,
            Stroke::new(1.0, theme::BORDER_STRONG),
            theme::TEXT_MUTED,
        )
    };
    painter.rect(
        rect,
        CornerRadius::same(radius as u8),
        bg,
        stroke,
        StrokeKind::Inside,
    );
    let knob_x = if *on {
        rect.right() - radius
    } else {
        rect.left() + radius
    };
    painter.circle_filled(pos2(knob_x, rect.center().y), radius - 3.0, knob_col);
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

    #[allow(clippy::too_many_arguments)]
    fn run_frame_with_stats(
        ctx: &egui::Context,
        size: Vec2,
        events: Vec<egui::Event>,
        ui_state: &mut StudioUiState,
        cfg: &mut StudioConfig,
        hist: &mut UndoStack<StudioConfig>,
        audio: &AudioEngine,
        rec_stats: &RecordingStats,
        stream_stats: &StreamStats,
    ) {
        let raw_input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, size)),
            events,
            ..Default::default()
        };
        let layer_sizes = HashMap::new();
        let telem = EngineTelemetry {
            gpu_name: "Test GPU".to_string(),
            compositor_fps: 60.0,
            ..Default::default()
        };
        let replay_stats = ReplayBufferStats::default();
        let mut out = ctx.run_ui(raw_input, |ui| {
            let _ = ui_state.render(
                ui,
                cfg,
                hist,
                &[],
                &[],
                &[],
                &layer_sizes,
                audio,
                &[],
                &[],
                rec_stats,
                &replay_stats,
                stream_stats,
                &telem,
            );
        });
        out.textures_delta.clear();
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
        run_frame_with_stats(
            ctx,
            size,
            events,
            ui_state,
            cfg,
            hist,
            audio,
            &RecordingStats::default(),
            &StreamStats::default(),
        );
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
        theme::apply_studio_theme(&ctx);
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
        theme::apply_studio_theme(&ctx);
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
        theme::apply_studio_theme(&ctx);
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
        theme::apply_studio_theme(&ctx);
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

        // Read the exact rendered screen rect from CanvasInteractionState directly!
        let canvas_rect = ui_state.canvas_interaction.last_canvas_rects[&CanvasKind::Horizontal];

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

        let layer_center = egui::pos2(
            canvas_rect.left()
                + ((after_resize.x + after_resize.width * 0.5) / 1920.0) * canvas_rect.width(),
            canvas_rect.top()
                + ((after_resize.y + after_resize.height * 0.5) / 1080.0) * canvas_rect.height(),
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
            theme::apply_studio_theme(&ctx);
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

    #[test]
    fn hud_bar_never_overlaps_canvas_bottom_handles() {
        let (mut cfg, mut hist, mut ui_state, audio) = test_fixture();
        let ctx = egui::Context::default();
        theme::apply_studio_theme(&ctx);
        let size = Vec2::new(1600.0, 900.0);

        ui_state.selected_layer_id = cfg
            .active_scene()
            .and_then(|s| s.layers.last())
            .map(|l| l.id.clone());

        for mode in [
            ViewportMode::Dual,
            ViewportMode::HorizontalOnly,
            ViewportMode::VerticalOnly,
        ] {
            cfg.viewport_mode = mode;
            for _ in 0..2 {
                run_frame(&ctx, size, vec![], &mut ui_state, &mut cfg, &mut hist, &audio);
            }
            let hud = ui_state
                .canvas_interaction
                .last_hud_rect
                .expect("Stage bottom bar must be rendered");
            for (kind, canvas_rect) in &ui_state.canvas_interaction.last_canvas_rects {
                let handle_bottom = canvas_rect.bottom() + 4.0;
                assert!(
                    handle_bottom <= hud.top() + 0.5,
                    "Mode {mode:?} canvas {kind:?} bottom handle ({handle_bottom}) must sit above Stage Bar top ({})",
                    hud.top()
                );
                assert!(
                    !canvas_rect.intersects(hud),
                    "Mode {mode:?} canvas {kind:?} must never overlap Stage Bar"
                );
            }
        }
    }

    #[test]
    fn settings_modal_tabs_switch_cleanly_and_fit_without_clipping() {
        let (mut cfg, mut hist, mut ui_state, audio) = test_fixture();
        let ctx = egui::Context::default();
        theme::apply_studio_theme(&ctx);
        let size = Vec2::new(1440.0, 860.0);
        let screen = Rect::from_min_size(egui::Pos2::ZERO, size);

        ui_state.show_settings = true;
        for tab in SettingsTab::ALL {
            ui_state.settings_tab = tab;
            for _ in 0..2 {
                run_frame(&ctx, size, vec![], &mut ui_state, &mut cfg, &mut hist, &audio);
            }
            let mr = ui_state
                .last_settings_modal_rect
                .expect("Settings modal rect must be recorded");
            assert!(
                mr.left() >= screen.left()
                    && mr.top() >= screen.top()
                    && mr.right() <= screen.right()
                    && mr.bottom() <= screen.bottom(),
                "Settings tab {tab:?} overflows viewport {screen:?}: {mr:?}"
            );
            assert!(
                mr.height() <= 560.0,
                "Settings tab {tab:?} unexpectedly tall ({:.1} px)",
                mr.height()
            );
        }
    }

    #[test]
    fn live_and_recording_states_render_within_bounds() {
        let (mut cfg, mut hist, mut ui_state, audio) = test_fixture();
        let ctx = egui::Context::default();
        theme::apply_studio_theme(&ctx);
        let size = Vec2::new(1440.0, 860.0);
        let screen = Rect::from_min_size(egui::Pos2::ZERO, size);

        let rec = RecordingStats {
            active: true,
            elapsed_secs: 862.0,
            bytes_written: 883_425_280,
            video_frames: 51_720,
            ..Default::default()
        };
        let mut dests = Vec::new();
        for (i, d) in cfg.destinations.iter_mut().enumerate() {
            if i < 2 {
                d.enabled = true;
                d.stream_key = "test_key".to_string();
                dests.push(zlive_stream::DestinationRuntimeStats {
                    id: d.id.clone(),
                    name: d.name.clone(),
                    canvas: d.canvas,
                    state: DestinationConnectionState::Live,
                    bitrate_kbps: if i == 0 { 6000 } else { 4500 },
                    dropped_frames: 0,
                    uptime_secs: 862.0,
                    reconnect_attempts: 0,
                    next_retry_secs: 0.0,
                    last_error: None,
                });
            }
        }
        let stream = StreamStats {
            active: true,
            elapsed_secs: 862.0,
            live_count: 2,
            total_count: 2,
            total_kbps: 10500,
            total_dropped_frames: 0,
            destinations: dests,
        };

        for _ in 0..3 {
            run_frame_with_stats(
                &ctx,
                size,
                vec![],
                &mut ui_state,
                &mut cfg,
                &mut hist,
                &audio,
                &rec,
                &stream,
            );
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
            let r = ui_state.last_pane_rects[&pane];
            assert!(
                r.right() <= screen.right() + 2.0 && r.bottom() <= screen.bottom() + 2.0,
                "Active LIVE+REC pane {pane:?} overflows {screen:?}: {r:?}"
            );
        }
    }

    #[test]
    fn audio_mixer_vertical_mode_renders_cleanly_within_bounds() {
        for (w, h) in [(1440.0, 860.0), (1600.0, 900.0)] {
            let (mut cfg, mut hist, mut ui_state, audio) = test_fixture();
            let ctx = egui::Context::default();
            theme::apply_studio_theme(&ctx);
            let size = Vec2::new(w, h);
            let screen = Rect::from_min_size(egui::Pos2::ZERO, size);
            ui_state.audio_mixer_vertical = true;

            for _ in 0..3 {
                run_frame(&ctx, size, vec![], &mut ui_state, &mut cfg, &mut hist, &audio);
            }
            let r = ui_state.last_pane_rects[&StudioPane::AudioMixer];
            assert!(
                r.width() >= 200.0 && r.height() >= 140.0,
                "Vertical AudioMixer too small at {w}x{h}: {r:?}"
            );
            assert!(
                r.right() <= screen.right() + 2.0 && r.bottom() <= screen.bottom() + 2.0,
                "Vertical AudioMixer overflows {screen:?}: {r:?}"
            );
        }
    }
}
