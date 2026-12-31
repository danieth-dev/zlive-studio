mod audio_mixer;
mod audio_popovers;
mod chat_sidebar;
mod control_room;
mod inspector;
mod multistream;
mod scenes_sources;
mod settings_modal;
mod source_popover;
#[cfg(test)]
mod tests;
mod top_bar;
mod widgets;
use std::collections::{HashMap, HashSet};
use std::sync::mpsc;

use egui::{Color32, CornerRadius, Margin, Rect, RichText, Sense, Stroke, StrokeKind, Vec2, pos2, vec2};
use egui_dock::{DockArea, DockState, TabViewer};
use uuid::Uuid;
use zlive_audio::{AudioAppInfo, AudioDeviceInfo, AudioEngine, TtsVoiceInfo};
use zlive_capture::{DisplayInfo, WebcamInfo, WindowInfo, probe_image_dimensions};
use zlive_core::{
    AudioChannelConfig, AudioFilterConfig, AudioSourceKind, CanvasKind, CropRect,
    DestinationConfig, EngineTelemetry, HotkeyAction, HotkeyBinding, HotkeysConfig, Layer,
    PlatformKind, RecordCanvasMode, RecordMode, Scene, SourceKind, StudioConfig, TransitionKind,
    TtsMode,
    UndoStack, VideoCodec, ViewportMode,
};
use zlive_encode::{RecordingStats, ReplayBufferStats};
use zlive_stream::{
    DestinationConnectionState, ParsedRtmpUrl, PublishMetadata, RtmpClient, StreamStats,
};

use crate::canvas_view::CanvasInteractionState;
use crate::dock::{
    StudioPane, default_dock_state, horizontal_dock_state, is_pane_open,
    load_dock_state_for_mode, obsidian_dock_style, toggle_pane, vertical_dock_state,
};
use crate::icons::{IconKind, icon_button, icon_label_button, paint_icon, paint_platform_icon};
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
    pub sync_stream_destinations: bool,
    pub reconnect_dest_id: Option<String>,
    pub open_recordings_folder: bool,
    pub open_logs_folder: bool,
    pub confirm_force_close: bool,
    pub skip_tts: bool,
    pub test_tts: Option<String>,
}

pub enum DestTestState {
    Running {
        rx: mpsc::Receiver<Result<std::time::Duration, String>>,
    },
    Ok(std::time::Duration),
    Err(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum RightSidebarTab {
    Inspector,
    Chat,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum InspectorBottomTab {
    Presets,
    Effects,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum AudioFxKind {
    Gate,
    Compressor,
    Ducking,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AddSourceSubmenu {
    Displays,
    Windows,
    WindowGroup,
    Webcams,
    Spouts,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AddAudioSubmenu {
    Apps,
    GameGroup,
    Microphones,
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

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ToastTone {
    Info,
    Success,
    Warning,
}

#[derive(Clone)]
pub struct StudioToast {
    pub id: u64,
    pub message: String,
    pub tone: ToastTone,
    pub created_at: std::time::Instant,
    pub duration: std::time::Duration,
    pub allow_undo: bool,
}

pub struct StudioUiState {
    pub active_canvas: CanvasKind,
    pub selected_layer_id: Option<String>,
    pub dock_state: DockState<StudioPane>,
    pub last_pane_rects: HashMap<StudioPane, Rect>,
    pub last_audio_strip_rects: Vec<Rect>,
    pub last_settings_modal_rect: Option<Rect>,
    pub settings_tab: SettingsTab,
    pub audio_mixer_vertical: bool,
    pub show_settings: bool,
    pub show_add_source_modal: bool,
    add_source_anchor: Option<egui::Pos2>,
    add_source_submenu: Option<AddSourceSubmenu>,
    add_source_opened_this_frame: bool,
    show_add_dest_popover: bool,
    add_dest_anchor: Option<egui::Rect>,
    add_dest_opened_this_frame: bool,
    pub show_add_audio_app_modal: bool,
    add_audio_anchor: Option<egui::Rect>,
    add_audio_submenu: Option<AddAudioSubmenu>,
    add_audio_opened_this_frame: bool,
    add_fx_popover_channel_id: Option<String>,
    add_fx_anchor: Option<egui::Rect>,
    add_fx_opened_this_frame: bool,
    dragging_audio_channel_idx: Option<usize>,
    dragging_scene_idx: Option<usize>,
    dragging_layer_idx: Option<usize>,
    pub audio_app_search: String,
    pub editing_audio_fx_id: Option<String>,
    editing_audio_fx_kind: Option<AudioFxKind>,
    audio_fx_anchor: Option<egui::Rect>,
    audio_fx_opened_this_frame: bool,
    audio_source_picker_channel_id: Option<String>,
    audio_source_picker_anchor: Option<egui::Rect>,
    audio_source_picker_opened_this_frame: bool,
    audio_source_picker_search: String,
    pub editing_dest_id: Option<String>,
    dest_popover_anchor: Option<egui::Rect>,
    dest_popover_opened_this_frame: bool,
    pub capturing_hotkey: Option<HotkeyAction>,
    pub show_close_confirm: bool,
    pub toasts: Vec<StudioToast>,
    next_toast_id: u64,
    pub canvas_interaction: CanvasInteractionState,
    pub inspector_open: bool,
    pub(super) right_sidebar_tab: Option<RightSidebarTab>,
    inspector_bottom_tab: InspectorBottomTab,
    show_add_layer_fx_popover: bool,
    add_layer_fx_anchor: Option<egui::Rect>,
    add_layer_fx_search: String,
    add_layer_fx_opened_this_frame: bool,
    new_preset_name: String,
    show_save_preset_popover: bool,
    save_preset_anchor: Option<egui::Rect>,
    save_preset_opened_this_frame: bool,
    save_preset_folder: Option<String>,
    save_preset_new_folder: String,
    show_new_preset_folder_bar: bool,
    new_preset_folder_input: String,
    inspector_pin_synced: bool,
    inspector_dragging: bool,
    chat_filter: Option<PlatformKind>,
    chat_show_setup: bool,
    chat_auto_scroll: bool,
    pub tts_voices: Vec<TtsVoiceInfo>,
    chat_show_tts_popover: bool,
    chat_tts_anchor: Option<egui::Rect>,
    chat_tts_opened_this_frame: bool,
    last_nudge_at: Option<std::time::Instant>,
    last_nudge_target: Option<(String, CanvasKind)>,
    dest_show_key: bool,
    dest_edit_dirty: bool,
    dest_test_state: Option<DestTestState>,
    window_group_exe_input: String,
    window_group_draft_exes: Vec<String>,
    editing_window_group_layer_id: Option<String>,
    editing_window_group_anchor: Option<egui::Rect>,
    editing_window_group_opened_this_frame: bool,
    audio_group_exe_input: String,
    audio_group_draft_exes: Vec<String>,
    renaming_scene_id: Option<String>,
    renaming_layer_id: Option<String>,
    renaming_audio_id: Option<String>,
    rename_buffer: String,
    rename_original: String,
    rename_needs_focus: bool,
    rename_saved_badge: Option<(String, std::time::Instant)>,
    dock_layout_dirty: bool,
    last_dock_fingerprint: u64,
    cached_dock_style: Option<egui_dock::Style>,
    cached_dual_dock: Option<DockState<StudioPane>>,
    cached_horizontal_dock: Option<DockState<StudioPane>>,
    cached_vertical_dock: Option<DockState<StudioPane>>,
    pending_image_pick: Option<std::sync::mpsc::Receiver<ImagePickResult>>,
    pending_output_dir_pick: Option<std::sync::mpsc::Receiver<Option<std::path::PathBuf>>>,
}

type ImagePickResult = Option<(std::path::PathBuf, Option<(u32, u32)>)>;

impl Default for StudioUiState {
    fn default() -> Self {
        let dock_state = default_dock_state();
        let last_dock_fingerprint = crate::dock::dock_layout_fingerprint(&dock_state);
        Self {
            active_canvas: CanvasKind::Horizontal,
            selected_layer_id: None,
            dock_state,
            last_pane_rects: HashMap::new(),
            last_audio_strip_rects: Vec::new(),
            last_settings_modal_rect: None,
            settings_tab: SettingsTab::General,
            audio_mixer_vertical: false,
            show_settings: false,
            show_add_source_modal: false,
            add_source_anchor: None,
            add_source_submenu: None,
            add_source_opened_this_frame: false,
            show_add_dest_popover: false,
            add_dest_anchor: None,
            add_dest_opened_this_frame: false,
            show_add_audio_app_modal: false,
            add_audio_anchor: None,
            add_audio_submenu: None,
            add_audio_opened_this_frame: false,
            add_fx_popover_channel_id: None,
            add_fx_anchor: None,
            add_fx_opened_this_frame: false,
            dragging_audio_channel_idx: None,
            dragging_scene_idx: None,
            dragging_layer_idx: None,
            audio_app_search: String::new(),
            editing_audio_fx_id: None,
            editing_audio_fx_kind: None,
            audio_fx_anchor: None,
            audio_fx_opened_this_frame: false,
            audio_source_picker_channel_id: None,
            audio_source_picker_anchor: None,
            audio_source_picker_opened_this_frame: false,
            audio_source_picker_search: String::new(),
            editing_dest_id: None,
            dest_popover_anchor: None,
            dest_popover_opened_this_frame: false,
            capturing_hotkey: None,
            show_close_confirm: false,
            toasts: Vec::new(),
            next_toast_id: 1,
            canvas_interaction: CanvasInteractionState::default(),
            inspector_open: false,
            right_sidebar_tab: None,
            inspector_bottom_tab: InspectorBottomTab::Effects,
            show_add_layer_fx_popover: false,
            add_layer_fx_anchor: None,
            add_layer_fx_search: String::new(),
            add_layer_fx_opened_this_frame: false,
            new_preset_name: String::new(),
            show_save_preset_popover: false,
            save_preset_anchor: None,
            save_preset_opened_this_frame: false,
            save_preset_folder: None,
            save_preset_new_folder: String::new(),
            show_new_preset_folder_bar: false,
            new_preset_folder_input: String::new(),
            inspector_pin_synced: false,
            inspector_dragging: false,
            chat_filter: None,
            chat_show_setup: false,
            chat_auto_scroll: true,
            tts_voices: Vec::new(),
            chat_show_tts_popover: false,
            chat_tts_anchor: None,
            chat_tts_opened_this_frame: false,
            last_nudge_at: None,
            last_nudge_target: None,
            dest_show_key: false,
            dest_edit_dirty: false,
            dest_test_state: None,
            window_group_exe_input: String::new(),
            window_group_draft_exes: Vec::new(),
            editing_window_group_layer_id: None,
            editing_window_group_anchor: None,
            editing_window_group_opened_this_frame: false,
            audio_group_exe_input: String::new(),
            audio_group_draft_exes: Vec::new(),
            renaming_scene_id: None,
            renaming_layer_id: None,
            renaming_audio_id: None,
            rename_buffer: String::new(),
            rename_original: String::new(),
            rename_needs_focus: false,
            rename_saved_badge: None,
            dock_layout_dirty: false,
            last_dock_fingerprint,
            cached_dock_style: None,
            cached_dual_dock: None,
            cached_horizontal_dock: None,
            cached_vertical_dock: None,
            pending_image_pick: None,
            pending_output_dir_pick: None,
        }
    }
}

impl StudioUiState {
    pub fn from_config(config: &StudioConfig) -> Self {
        let dock_state = load_dock_state_for_mode(config, config.viewport_mode);
        let last_dock_fingerprint = crate::dock::dock_layout_fingerprint(&dock_state);
        Self {
            dock_state,
            last_dock_fingerprint,
            audio_mixer_vertical: config.audio_mixer_vertical,
            ..Self::default()
        }
    }

    fn poll_pending_file_dialogs(
        &mut self,
        config: &mut StudioConfig,
        history: &mut UndoStack<StudioConfig>,
        signals: &mut UiSignals,
    ) {
        if let Some(rx) = &self.pending_image_pick {
            match rx.try_recv() {
                Ok(Some((path, dims))) => {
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
                    if let Some((iw, ih)) = dims {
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
                    history.push_snapshot(config.clone());
                    let new_id = layer.id.clone();
                    if let Some(scene) = config.active_scene_mut() {
                        scene.layers.push(layer);
                    }
                    self.selected_layer_id = Some(new_id);
                    signals.config_dirty = true;
                    self.pending_image_pick = None;
                }
                Ok(None) | Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    self.pending_image_pick = None;
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {}
            }
        }

        if let Some(rx) = &self.pending_output_dir_pick {
            match rx.try_recv() {
                Ok(Some(dir)) => {
                    config.record_profile.output_dir = dir.to_string_lossy().into_owned();
                    signals.config_dirty = true;
                    self.pending_output_dir_pick = None;
                }
                Ok(None) | Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    self.pending_output_dir_pick = None;
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {}
            }
        }
    }

    fn is_rename_saved_recent(&self, ctx: &egui::Context, id: &str) -> bool {
        if let Some((saved_id, ts)) = &self.rename_saved_badge
            && saved_id == id
            && ts.elapsed() < std::time::Duration::from_millis(1500)
        {
            ctx.request_repaint_after(std::time::Duration::from_millis(120));
            return true;
        }
        false
    }

    pub fn push_toast(&mut self, message: impl Into<String>, tone: ToastTone, allow_undo: bool) {
        let id = self.next_toast_id;
        self.next_toast_id = self.next_toast_id.wrapping_add(1);
        let duration = if allow_undo {
            std::time::Duration::from_millis(4500)
        } else {
            std::time::Duration::from_millis(3500)
        };
        self.toasts.push(StudioToast {
            id,
            message: message.into(),
            tone,
            created_at: std::time::Instant::now(),
            duration,
            allow_undo,
        });
        if self.toasts.len() > 3 {
            let overflow = self.toasts.len() - 3;
            self.toasts.drain(0..overflow);
        }
    }

    #[cfg(test)]
    pub fn reset_dock_layout(&mut self) {
        self.reset_dock_layout_for_mode(ViewportMode::Dual);
    }

    pub(super) fn dock_cache_slot_mut(
        &mut self,
        mode: ViewportMode,
    ) -> &mut Option<DockState<StudioPane>> {
        match mode {
            ViewportMode::Dual => &mut self.cached_dual_dock,
            ViewportMode::HorizontalOnly => &mut self.cached_horizontal_dock,
            ViewportMode::VerticalOnly => &mut self.cached_vertical_dock,
        }
    }

    pub fn reset_dock_layout_for_mode(&mut self, mode: ViewportMode) {
        self.dock_state = match mode {
            ViewportMode::Dual => default_dock_state(),
            ViewportMode::HorizontalOnly => horizontal_dock_state(),
            ViewportMode::VerticalOnly => vertical_dock_state(),
        };
        *self.dock_cache_slot_mut(mode) = None;
        self.audio_mixer_vertical = true;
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
        spouts: &[String],
        layer_sizes: &HashMap<String, [f32; 2]>,
        offline_layer_ids: &HashSet<String>,
        audio_engine: &AudioEngine,
        audio_apps: &[AudioAppInfo],
        microphones: &[AudioDeviceInfo],
        recording_stats: &RecordingStats,
        replay_stats: &ReplayBufferStats,
        stream_stats: &StreamStats,
        telemetry: &EngineTelemetry,
        chat: &mut zlive_chat::ChatManager,
    ) -> UiSignals {
        let mut signals = UiSignals::default();
        if !self.inspector_pin_synced {
            self.inspector_pin_synced = true;
            if config.chat_sidebar_open {
                self.right_sidebar_tab = Some(RightSidebarTab::Chat);
            } else if config.inspector_pinned {
                self.inspector_open = true;
                self.right_sidebar_tab = Some(RightSidebarTab::Inspector);
            }
        }
        if self.inspector_open && self.right_sidebar_tab.is_none() {
            self.right_sidebar_tab = Some(RightSidebarTab::Inspector);
        } else if !self.inspector_open && self.right_sidebar_tab == Some(RightSidebarTab::Inspector)
        {
            self.right_sidebar_tab = None;
        }
        self.last_settings_modal_rect = None;
        self.poll_pending_file_dialogs(config, history, &mut signals);

        let modal_open = self.show_add_source_modal
            || self.editing_window_group_layer_id.is_some()
            || self.show_add_dest_popover
            || self.show_add_audio_app_modal
            || self.add_fx_popover_channel_id.is_some()
            || self.editing_audio_fx_id.is_some()
            || self.editing_dest_id.is_some()
            || self.show_settings
            || self.show_close_confirm;

        self.handle_keyboard_shortcuts(ui, config, history, modal_open, &mut signals);

        // 1. Floating Top Broadcast Command Bar (60 px including outer margin)
        egui::Panel::top("zlive_top_bar")
            .exact_size(60.0)
            .show_separator_line(false)
            .frame(
                egui::Frame::new()
                    .fill(theme::BG_CANVAS)
                    .inner_margin(Margin {
                        left: 10,
                        right: 10,
                        top: 8,
                        bottom: 4,
                    }),
            )
            .show(ui, |ui| {
                egui::Frame::new()
                    .fill(theme::BG_PANEL)
                    .stroke(Stroke::NONE)
                    .corner_radius(CornerRadius::same(12))
                    .inner_margin(Margin::symmetric(14, 7))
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
            });

        // 2. Right collapsible Sidebar (Inspector + Chat) & OBS-Style Dockable Workspace
        self.draw_right_sidebar(
            ui,
            config,
            history,
            layer_sizes,
            windows,
            chat,
            &mut signals,
        );

        if !self.inspector_open && self.inspector_dragging {
            history.commit_transaction(config);
            self.inspector_dragging = false;
        }

        let dock_style = self
            .cached_dock_style
            .get_or_insert_with(|| obsidian_dock_style(ui.style()))
            .clone();
        let pointer_released = ui.input(|i| i.pointer.any_released());
        let mut dock_state = std::mem::replace(&mut self.dock_state, DockState::new(vec![]));

        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(theme::BG_CANVAS))
            .show(ui, |ui| {
                let dock_bounds = ui.max_rect();
                crate::dock::clamp_dock_splits(&mut dock_state, dock_bounds);
                let mut viewer = StudioTabViewer {
                    state: self,
                    config,
                    history,
                    layer_sizes,
                    windows,
                    offline_layer_ids,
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
                    .show_close_buttons(false)
                    .show_leaf_collapse_buttons(false)
                    .show_leaf_close_all_buttons(false)
                    .tab_context_menus(!viewer.config.dock_locked)
                    .window_bounds(dock_bounds)
                    .show_inside(ui, &mut viewer);
                crate::dock::clamp_dock_splits(&mut dock_state, dock_bounds);
            });

        self.dock_state = dock_state;

        // Persist dock layout only when its structural fingerprint actually changed or was dirtied.
        if self.dock_layout_dirty || pointer_released {
            let fp = crate::dock::dock_layout_fingerprint(&self.dock_state);
            if self.dock_layout_dirty || fp != self.last_dock_fingerprint {
                self.last_dock_fingerprint = fp;
                self.dock_layout_dirty = false;
                if let Ok(serialized) = serde_json::to_value(&self.dock_state) {
                    let slot = match config.viewport_mode {
                        ViewportMode::Dual => &mut config.dock_layout,
                        ViewportMode::HorizontalOnly => &mut config.horizontal_dock_layout,
                        ViewportMode::VerticalOnly => &mut config.vertical_dock_layout,
                    };
                    if slot.as_ref() != Some(&serialized) {
                        *slot = Some(serialized);
                        signals.config_dirty = true;
                    }
                }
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
                spouts,
                &mut signals,
            );
        }
        if self.editing_window_group_layer_id.is_some() {
            self.draw_edit_window_group_popover(ui.ctx(), config, history, windows, &mut signals);
        }
        if self.show_add_dest_popover {
            self.draw_add_dest_popover(ui.ctx(), config, &mut signals);
        }
        if self.show_add_audio_app_modal {
            self.draw_add_audio_app_modal(
                ui.ctx(),
                config,
                audio_apps,
                microphones,
                &mut signals,
            );
        }
        if self.add_fx_popover_channel_id.is_some() {
            self.draw_add_fx_popover(ui.ctx(), config, &mut signals);
        }
        if self.editing_audio_fx_id.is_some() {
            self.draw_audio_fx_modal(ui.ctx(), config, history, audio_apps, audio_engine, &mut signals);
        }
        if self.audio_source_picker_channel_id.is_some() {
            self.draw_audio_source_picker_popover(
                ui.ctx(),
                config,
                history,
                audio_apps,
                microphones,
                &mut signals,
            );
        }
        if self.editing_dest_id.is_some() {
            self.draw_destination_modal(ui.ctx(), config, history, stream_stats.active, &mut signals);
        }
        if self.chat_show_tts_popover {
            self.draw_chat_tts_popover(ui.ctx(), config, &mut signals);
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

        // 4. Floating Obsidian Crimson Toasts (always visible, even while LIVE/REC)
        self.draw_toasts(ui.ctx(), config, history, &mut signals);

        signals
    }

    fn draw_toasts(
        &mut self,
        ctx: &egui::Context,
        config: &mut StudioConfig,
        history: &mut UndoStack<StudioConfig>,
        signals: &mut UiSignals,
    ) {
        self.toasts.retain(|t| t.created_at.elapsed() < t.duration);
        if self.toasts.is_empty() {
            return;
        }
        ctx.request_repaint_after(std::time::Duration::from_millis(120));

        let screen = ctx.content_rect();
        let anchor = pos2(screen.right() - 18.0, screen.top() + 66.0);
        let mut dismiss_id: Option<u64> = None;
        let mut trigger_undo_id: Option<u64> = None;

        egui::Area::new(egui::Id::unique("zlive_floating_toasts"))
            .order(egui::Order::Foreground)
            .anchor(egui::Align2::RIGHT_TOP, vec2(-(screen.right() - anchor.x), anchor.y - screen.top()))
            .interactable(true)
            .show(ctx, |ui| {
                ui.spacing_mut().item_spacing.y = 6.0;
                for toast in self.toasts.iter().rev() {
                    let dot_color = match toast.tone {
                        ToastTone::Info => theme::GAME_CYAN,
                        ToastTone::Success => theme::OK_GREEN,
                        ToastTone::Warning => theme::WARN_AMBER,
                    };
                    egui::Frame::new()
                        .fill(theme::BG_MODAL)
                        .stroke(Stroke::new(1.0, theme::BORDER_STRONG))
                        .corner_radius(CornerRadius::same(8))
                        .inner_margin(Margin::symmetric(12, 8))
                        .shadow(egui::Shadow {
                            offset: [0, 4],
                            blur: 14,
                            spread: 0,
                            color: Color32::from_black_alpha(130),
                        })
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 8.0;
                                let (dot_r, _) =
                                    ui.allocate_exact_size(Vec2::splat(8.0), Sense::hover());
                                ui.painter().circle_filled(dot_r.center(), 3.5, dot_color);
                                ui.label(
                                    RichText::new(&toast.message)
                                        .size(11.5)
                                        .color(theme::TEXT_PRIMARY),
                                );
                                if toast.allow_undo && history.can_undo() {
                                    let undo_btn = egui::Button::new(theme::semibold(
                                        "Deshacer",
                                        11.0,
                                        theme::ACCENT_TEXT,
                                    ))
                                    .fill(theme::ACCENT_SOFT)
                                    .stroke(Stroke::new(1.0, theme::ACCENT))
                                    .corner_radius(CornerRadius::same(5))
                                    .min_size(vec2(0.0, 22.0));
                                    if ui.add(undo_btn).clicked() {
                                        trigger_undo_id = Some(toast.id);
                                    }
                                }
                                if icon_button(
                                    ui,
                                    IconKind::Close,
                                    vec2(18.0, 18.0),
                                    theme::TEXT_MUTED,
                                    theme::TEXT_PRIMARY,
                                    Color32::TRANSPARENT,
                                    theme::BG_HOVER,
                                    Stroke::NONE,
                                    "Cerrar aviso",
                                )
                                .clicked()
                                {
                                    dismiss_id = Some(toast.id);
                                }
                            });
                        });
                }
            });

        if let Some(id) = trigger_undo_id {
            if history.undo(config) {
                signals.config_dirty = true;
            }
            self.toasts.retain(|t| t.id != id);
        } else if let Some(id) = dismiss_id {
            self.toasts.retain(|t| t.id != id);
        }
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
        let mut deleted_layer_name: Option<String> = None;
        ui.input_mut(|i| {
            let ctrl = egui::Modifiers::CTRL;
            let ctrl_shift = egui::Modifiers::CTRL | egui::Modifiers::SHIFT;
            let shift = egui::Modifiers::SHIFT;
            let none = egui::Modifiers::NONE;

            if i.consume_key(ctrl_shift, egui::Key::Z) || i.consume_key(ctrl, egui::Key::Y) {
                if history.redo(config) {
                    signals.config_dirty = true;
                }
            } else if i.consume_key(ctrl, egui::Key::Z) {
                if history.undo(config) {
                    signals.config_dirty = true;
                }
            } else if i.consume_key(ctrl, egui::Key::Num0) {
                self.canvas_interaction.reset_view();
            } else if i.consume_key(ctrl, egui::Key::I) {
                let next = self.right_sidebar_tab != Some(RightSidebarTab::Inspector);
                self.set_inspector_open(next, config, signals);
            } else if i.consume_key(none, egui::Key::Escape) {
                if self.right_sidebar_tab == Some(RightSidebarTab::Inspector) {
                    self.set_inspector_open(false, config, signals);
                } else if self.selected_layer_id.is_some() {
                    self.selected_layer_id = None;
                } else if self.canvas_interaction.is_zoomed_or_panned() {
                    self.canvas_interaction.reset_view();
                }
            } else if i.consume_key(none, egui::Key::Delete)
                && let Some(sel_id) = self.selected_layer_id.clone()
            {
                history.push_snapshot(config.clone());
                if let Some(scene) = config.active_scene_mut() {
                    if let Some(pos) = scene.layers.iter().position(|l| l.id == sel_id) {
                        let removed = scene.layers.remove(pos);
                        deleted_layer_name = Some(removed.name);
                    }
                    self.selected_layer_id = None;
                    signals.config_dirty = true;
                }
            } else if let Some(sel_id) = self.selected_layer_id.clone() {
                let mut dx = 0.0;
                let mut dy = 0.0;
                if i.consume_key(shift, egui::Key::ArrowLeft) {
                    dx -= 10.0;
                } else if i.consume_key(none, egui::Key::ArrowLeft) {
                    dx -= 1.0;
                }
                if i.consume_key(shift, egui::Key::ArrowRight) {
                    dx += 10.0;
                } else if i.consume_key(none, egui::Key::ArrowRight) {
                    dx += 1.0;
                }
                if i.consume_key(shift, egui::Key::ArrowUp) {
                    dy -= 10.0;
                } else if i.consume_key(none, egui::Key::ArrowUp) {
                    dy -= 1.0;
                }
                if i.consume_key(shift, egui::Key::ArrowDown) {
                    dy += 10.0;
                } else if i.consume_key(none, egui::Key::ArrowDown) {
                    dy += 1.0;
                }
                if (dx != 0.0 || dy != 0.0)
                    && let Some(locked) = config
                        .active_scene()
                        .and_then(|s| s.layer(&sel_id))
                        .map(|l| l.transform(self.active_canvas).locked)
                    && !locked
                {
                    let now = std::time::Instant::now();
                    let target = (sel_id.clone(), self.active_canvas);
                    let same_burst = self.last_nudge_target.as_ref() == Some(&target)
                        && self
                            .last_nudge_at
                            .is_some_and(|t| now.duration_since(t) < std::time::Duration::from_millis(500));
                    if !same_burst {
                        history.push_snapshot(config.clone());
                    }
                    self.last_nudge_at = Some(now);
                    self.last_nudge_target = Some(target);
                    if let Some(layer) = config.active_scene_mut().and_then(|s| s.layer_mut(&sel_id)) {
                        let t = layer.transform_mut(self.active_canvas);
                        t.x += dx;
                        t.y += dy;
                        signals.config_dirty = true;
                    }
                }
            }
        });
        if let Some(name) = deleted_layer_name {
            self.push_toast(format!("Fuente «{name}» eliminada"), ToastTone::Info, true);
        }
    }
}

struct StudioTabViewer<'a> {
    state: &'a mut StudioUiState,
    config: &'a mut StudioConfig,
    history: &'a mut UndoStack<StudioConfig>,
    layer_sizes: &'a HashMap<String, [f32; 2]>,
    windows: &'a [WindowInfo],
    offline_layer_ids: &'a HashSet<String>,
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
                self.state.last_pane_rects.insert(StudioPane::Viewport, rect);
                let res = self.state.canvas_interaction.show_viewport(
                    ui,
                    self.config,
                    self.history,
                    &mut self.state.active_canvas,
                    &mut self.state.selected_layer_id,
                    self.layer_sizes,
                    &self.telemetry.gpu_name,
                    self.modal_open,
                );
                if res.open_inspector {
                    self.state.set_inspector_open(true, self.config, self.signals);
                } else if res.deselected && !self.config.inspector_pinned {
                    self.state.set_inspector_open(false, self.config, self.signals);
                }
                self.signals.config_dirty |= res.dirty;
                if let Some(name) = res.deleted_layer_name {
                    self.state.push_toast(
                        format!("Fuente «{name}» eliminada"),
                        ToastTone::Info,
                        true,
                    );
                }
            }
            StudioPane::Scenes => {
                self.state
                    .draw_scenes_pane(ui, self.config, self.history, self.signals);
            }
            StudioPane::Sources => {
                self.state.draw_sources_pane(
                    ui,
                    self.config,
                    self.history,
                    self.offline_layer_ids,
                    self.signals,
                );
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
                    self.layer_sizes,
                    self.windows,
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
