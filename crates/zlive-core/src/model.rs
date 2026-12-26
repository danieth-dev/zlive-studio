use serde::{Deserialize, Serialize};
use uuid::Uuid;

pub const HORIZONTAL_WIDTH: u32 = 1920;
pub const HORIZONTAL_HEIGHT: u32 = 1080;
pub const VERTICAL_WIDTH: u32 = 1080;
pub const VERTICAL_HEIGHT: u32 = 1920;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum CanvasKind {
    Horizontal,
    Vertical,
}

impl CanvasKind {
    pub const fn dimensions(self) -> (u32, u32) {
        match self {
            Self::Horizontal => (HORIZONTAL_WIDTH, HORIZONTAL_HEIGHT),
            Self::Vertical => (VERTICAL_WIDTH, VERTICAL_HEIGHT),
        }
    }

    pub const fn dimensions_f32(self) -> (f32, f32) {
        let (w, h) = self.dimensions();
        (w as f32, h as f32)
    }

    pub const fn aspect_ratio(self) -> f32 {
        let (w, h) = self.dimensions_f32();
        w / h
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Horizontal => "Horizontal (16:9)",
            Self::Vertical => "Vertical (9:16)",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ViewportMode {
    Dual,
    HorizontalOnly,
    VerticalOnly,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TransitionKind {
    Fade,
    Cut,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum SourceKind {
    Display {
        device_name: String,
        label: String,
    },
    Window {
        title: String,
        exe_name: String,
        #[serde(default)]
        hwnd_hint: u64,
    },
    Image {
        path: String,
    },
    SolidColor {
        color: [f32; 4],
    },
    Webcam {
        device_id: String,
        label: String,
        #[serde(default)]
        mirror_x: bool,
    },
    Text {
        content: String,
        font_size: u32,
        /// Straight RGBA text color (`0..=255`).
        color: [u8; 4],
        /// Optional background pill RGBA (`alpha == 0` = transparent).
        #[serde(default)]
        bg_color: [u8; 4],
        #[serde(default = "default_true")]
        bold: bool,
    },
}

impl SourceKind {
    pub fn short_type_label(&self) -> &'static str {
        match self {
            Self::Display { .. } => "Pantalla",
            Self::Window { .. } => "Ventana / Juego",
            Self::Image { .. } => "Imagen",
            Self::SolidColor { .. } => "Color",
            Self::Webcam { .. } => "Cámara",
            Self::Text { .. } => "Texto",
        }
    }
}

/// Normalized crop fractions (`0.0..0.95`) on each edge of the source texture.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct CropRect {
    pub left: f32,
    pub right: f32,
    pub top: f32,
    pub bottom: f32,
}

impl Default for CropRect {
    fn default() -> Self {
        Self {
            left: 0.0,
            right: 0.0,
            top: 0.0,
            bottom: 0.0,
        }
    }
}

impl CropRect {
    pub fn clamped(self) -> Self {
        let left = self.left.clamp(0.0, 0.9);
        let right = self.right.clamp(0.0, (0.95 - left).max(0.0));
        let top = self.top.clamp(0.0, 0.9);
        let bottom = self.bottom.clamp(0.0, (0.95 - top).max(0.0));
        Self {
            left,
            right,
            top,
            bottom,
        }
    }

    /// Returns UV `[u_min, v_min, u_max, v_max]`.
    pub fn uv_bounds(self) -> [f32; 4] {
        let c = self.clamped();
        [c.left, c.top, 1.0 - c.right, 1.0 - c.bottom]
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct LayerStyle {
    pub opacity: f32,
    pub corner_radius: f32,
    pub border_width: f32,
    pub border_color: [f32; 4],
    pub shadow_strength: f32,
    /// FidelityFX-CAS-style lightweight sharpening (`0.0..=1.0`) for crisp gameplay.
    pub sharpness: f32,
    pub brightness: f32,
    pub contrast: f32,
    pub saturation: f32,
}

impl Default for LayerStyle {
    fn default() -> Self {
        Self {
            opacity: 1.0,
            corner_radius: 0.0,
            border_width: 0.0,
            border_color: [0.49, 0.36, 0.98, 1.0],
            shadow_strength: 0.0,
            sharpness: 0.0,
            brightness: 0.0,
            contrast: 1.0,
            saturation: 1.0,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct LayerTransform {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
    pub crop: CropRect,
    pub style: LayerStyle,
    pub visible: bool,
    pub locked: bool,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SnapGuides {
    pub vertical_x: Option<f32>,
    pub horizontal_y: Option<f32>,
}

impl LayerTransform {
    pub fn full_canvas(canvas: CanvasKind) -> Self {
        let (w, h) = canvas.dimensions_f32();
        Self {
            x: 0.0,
            y: 0.0,
            width: w,
            height: h,
            crop: CropRect::default(),
            style: LayerStyle::default(),
            visible: true,
            locked: false,
        }
    }

    /// Effective visible source size after applying `self.crop`, preserving cropped aspect ratio.
    pub fn cropped_source_size(&self, src_w: f32, src_h: f32) -> (f32, f32) {
        let uv = self.crop.uv_bounds();
        let w = (src_w.max(1.0) * (uv[2] - uv[0]).max(0.01)).max(1.0);
        let h = (src_h.max(1.0) * (uv[3] - uv[1]).max(0.01)).max(1.0);
        (w, h)
    }

    /// Fits a source of size `(src_w, src_h)` cleanly inside the canvas while preserving aspect ratio
    /// (respecting any active crop rectangle).
    pub fn fit_to_canvas(&mut self, canvas: CanvasKind, src_w: f32, src_h: f32) {
        let (cw, ch) = canvas.dimensions_f32();
        let (sw, sh) = self.cropped_source_size(src_w, src_h);
        let scale = (cw / sw).min(ch / sh);
        self.width = (sw * scale).round();
        self.height = (sh * scale).round();
        self.x = ((cw - self.width) * 0.5).round();
        self.y = ((ch - self.height) * 0.5).round();
    }

    /// Fills the entire canvas (cover), cropping cleanly via canvas edges—ideal for 16:9 game on 9:16 vertical.
    pub fn fill_canvas(&mut self, canvas: CanvasKind, src_w: f32, src_h: f32) {
        let (cw, ch) = canvas.dimensions_f32();
        let (sw, sh) = self.cropped_source_size(src_w, src_h);
        let scale = (cw / sw).max(ch / sh);
        self.width = (sw * scale).round();
        self.height = (sh * scale).round();
        self.x = ((cw - self.width) * 0.5).round();
        self.y = ((ch - self.height) * 0.5).round();
    }

    pub fn center_on(&mut self, canvas: CanvasKind) {
        let (cw, ch) = canvas.dimensions_f32();
        self.x = ((cw - self.width) * 0.5).round();
        self.y = ((ch - self.height) * 0.5).round();
    }

    pub fn contains_point(&self, px: f32, py: f32) -> bool {
        px >= self.x && px <= self.x + self.width && py >= self.y && py <= self.y + self.height
    }

    /// Snaps `(self.x, self.y)` to canvas edges and center guides when within `threshold` canvas pixels.
    pub fn snap_to_canvas(&mut self, canvas: CanvasKind, threshold: f32) -> SnapGuides {
        let (cw, ch) = canvas.dimensions_f32();
        let mut vertical_x = None;
        let mut horizontal_y = None;

        let cx = self.x + self.width * 0.5;
        let cy = self.y + self.height * 0.5;

        if self.x.abs() <= threshold {
            self.x = 0.0;
            vertical_x = Some(0.0);
        } else if (self.x + self.width - cw).abs() <= threshold {
            self.x = cw - self.width;
            vertical_x = Some(cw);
        } else if (cx - cw * 0.5).abs() <= threshold {
            self.x = cw * 0.5 - self.width * 0.5;
            vertical_x = Some(cw * 0.5);
        }

        if self.y.abs() <= threshold {
            self.y = 0.0;
            horizontal_y = Some(0.0);
        } else if (self.y + self.height - ch).abs() <= threshold {
            self.y = ch - self.height;
            horizontal_y = Some(ch);
        } else if (cy - ch * 0.5).abs() <= threshold {
            self.y = ch * 0.5 - self.height * 0.5;
            horizontal_y = Some(ch * 0.5);
        }

        SnapGuides {
            vertical_x,
            horizontal_y,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Layer {
    pub id: String,
    pub name: String,
    pub kind: SourceKind,
    pub horizontal: LayerTransform,
    pub vertical: LayerTransform,
}

impl Layer {
    pub fn new(name: impl Into<String>, kind: SourceKind) -> Self {
        let mut horizontal = LayerTransform::full_canvas(CanvasKind::Horizontal);
        let mut vertical = LayerTransform::full_canvas(CanvasKind::Vertical);
        // Default 16:9 capture placed nicely centered on Vertical canvas so nothing looks stretched.
        match &kind {
            SourceKind::Display { .. } | SourceKind::Window { .. } => {
                horizontal.fit_to_canvas(CanvasKind::Horizontal, 1920.0, 1080.0);
                vertical.fit_to_canvas(CanvasKind::Vertical, 1920.0, 1080.0);
            }
            SourceKind::Image { .. } | SourceKind::Webcam { .. } | SourceKind::Text { .. } => {
                horizontal.width = 480.0;
                horizontal.height = 270.0;
                horizontal.center_on(CanvasKind::Horizontal);
                vertical.width = 480.0;
                vertical.height = 270.0;
                vertical.center_on(CanvasKind::Vertical);
            }
            SourceKind::SolidColor { .. } => {}
        }
        Self {
            id: Uuid::new_v4().to_string(),
            name: name.into(),
            kind,
            horizontal,
            vertical,
        }
    }

    pub fn transform(&self, canvas: CanvasKind) -> &LayerTransform {
        match canvas {
            CanvasKind::Horizontal => &self.horizontal,
            CanvasKind::Vertical => &self.vertical,
        }
    }

    pub fn transform_mut(&mut self, canvas: CanvasKind) -> &mut LayerTransform {
        match canvas {
            CanvasKind::Horizontal => &mut self.horizontal,
            CanvasKind::Vertical => &mut self.vertical,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Scene {
    pub id: String,
    pub name: String,
    pub layers: Vec<Layer>,
}

impl Scene {
    pub fn new(name: impl Into<String>, layers: Vec<Layer>) -> Self {
        Self {
            id: Uuid::new_v4().to_string(),
            name: name.into(),
            layers,
        }
    }

    pub fn layer(&self, id: &str) -> Option<&Layer> {
        self.layers.iter().find(|l| l.id == id)
    }

    pub fn layer_mut(&mut self, id: &str) -> Option<&mut Layer> {
        self.layers.iter_mut().find(|l| l.id == id)
    }

    /// Topmost unlocked visible layer under canvas coordinate `(px, py)`.
    pub fn hit_test(&self, canvas: CanvasKind, px: f32, py: f32) -> Option<String> {
        self.layers
            .iter()
            .rev()
            .find(|layer| {
                let t = layer.transform(canvas);
                t.visible && !t.locked && t.contains_point(px, py)
            })
            .map(|l| l.id.clone())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum AudioSourceKind {
    Microphone {
        device_id: Option<String>,
    },
    SystemAudio {
        exclude_self: bool,
    },
    Application {
        exe_name: String,
        display_name: String,
        #[serde(default)]
        pid_hint: u32,
    },
}

fn default_gate_threshold_db() -> f32 {
    -45.0
}
fn default_gate_release_ms() -> f32 {
    120.0
}
fn default_comp_threshold_db() -> f32 {
    -18.0
}
fn default_comp_ratio() -> f32 {
    3.0
}
fn default_comp_makeup_db() -> f32 {
    2.0
}
fn default_duck_amount_db() -> f32 {
    -10.0
}
fn default_duck_threshold_db() -> f32 {
    -34.0
}
fn default_duck_release_ms() -> f32 {
    300.0
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AudioFilterConfig {
    #[serde(default)]
    pub gate_enabled: bool,
    #[serde(default = "default_gate_threshold_db")]
    pub gate_threshold_db: f32,
    #[serde(default = "default_gate_release_ms")]
    pub gate_release_ms: f32,
    #[serde(default)]
    pub comp_enabled: bool,
    #[serde(default = "default_comp_threshold_db")]
    pub comp_threshold_db: f32,
    #[serde(default = "default_comp_ratio")]
    pub comp_ratio: f32,
    #[serde(default = "default_comp_makeup_db")]
    pub comp_makeup_db: f32,
    #[serde(default)]
    pub duck_enabled: bool,
    #[serde(default)]
    pub duck_trigger_channel_id: Option<String>,
    #[serde(default = "default_duck_amount_db")]
    pub duck_amount_db: f32,
    #[serde(default = "default_duck_threshold_db")]
    pub duck_threshold_db: f32,
    #[serde(default = "default_duck_release_ms")]
    pub duck_release_ms: f32,
}

impl Default for AudioFilterConfig {
    fn default() -> Self {
        Self {
            gate_enabled: false,
            gate_threshold_db: default_gate_threshold_db(),
            gate_release_ms: default_gate_release_ms(),
            comp_enabled: false,
            comp_threshold_db: default_comp_threshold_db(),
            comp_ratio: default_comp_ratio(),
            comp_makeup_db: default_comp_makeup_db(),
            duck_enabled: false,
            duck_trigger_channel_id: None,
            duck_amount_db: default_duck_amount_db(),
            duck_threshold_db: default_duck_threshold_db(),
            duck_release_ms: default_duck_release_ms(),
        }
    }
}

impl AudioFilterConfig {
    pub fn any_enabled(&self) -> bool {
        self.gate_enabled || self.comp_enabled || self.duck_enabled
    }

    pub fn preset_voice_streaming() -> Self {
        Self {
            gate_enabled: true,
            gate_threshold_db: -44.0,
            gate_release_ms: 140.0,
            comp_enabled: true,
            comp_threshold_db: -18.0,
            comp_ratio: 3.0,
            comp_makeup_db: 2.5,
            ..Self::default()
        }
    }

    pub fn preset_duck_with_voice(trigger_channel_id: Option<String>) -> Self {
        Self {
            duck_enabled: true,
            duck_trigger_channel_id: trigger_channel_id,
            duck_amount_db: -10.0,
            duck_threshold_db: -34.0,
            duck_release_ms: 320.0,
            ..Self::default()
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AudioChannelConfig {
    pub id: String,
    pub name: String,
    pub kind: AudioSourceKind,
    pub gain_db: f32,
    pub muted: bool,
    pub stream_enabled: bool,
    /// Bitmask of recording MP4 audio tracks (`bit 0` = Track 1 Master, `bit 1` = Track 2 Game, etc.).
    pub record_tracks: u8,
    #[serde(default)]
    pub filters: AudioFilterConfig,
    #[serde(default)]
    pub monitor_cue: bool,
}

impl AudioChannelConfig {
    pub fn has_track(&self, track_index_0_based: u8) -> bool {
        (self.record_tracks & (1 << track_index_0_based)) != 0
    }

    pub fn toggle_track(&mut self, track_index_0_based: u8) {
        self.record_tracks ^= 1 << track_index_0_based;
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PlatformKind {
    Twitch,
    YouTube,
    Kick,
    TikTok,
    Instagram,
    Custom,
}

impl PlatformKind {
    pub const ALL: [Self; 6] = [
        Self::Twitch,
        Self::YouTube,
        Self::Kick,
        Self::TikTok,
        Self::Instagram,
        Self::Custom,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Twitch => "Twitch",
            Self::YouTube => "YouTube",
            Self::Kick => "Kick",
            Self::TikTok => "TikTok",
            Self::Instagram => "Instagram",
            Self::Custom => "RTMP Personalizado",
        }
    }

    pub const fn default_rtmp_url(self) -> &'static str {
        match self {
            Self::Twitch => "rtmps://live.twitch.tv/app/",
            Self::YouTube => "rtmps://a.rtmps.youtube.com/live2/",
            Self::Kick => "rtmps://fa723fc1b171.global-contribute.live-video.net/app/",
            Self::TikTok => "rtmp://push.tiktokv.com/live/",
            Self::Instagram => "rtmps://live-upload.instagram.com:443/rtmp/",
            Self::Custom => "rtmp://127.0.0.1:1935/live/",
        }
    }

    pub const fn default_canvas(self) -> CanvasKind {
        match self {
            Self::TikTok | Self::Instagram => CanvasKind::Vertical,
            _ => CanvasKind::Horizontal,
        }
    }

    pub const fn accent_rgb(self) -> [u8; 3] {
        match self {
            Self::Twitch => [145, 70, 255],
            Self::YouTube => [255, 56, 56],
            Self::Kick => [83, 252, 24],
            Self::TikTok => [254, 44, 85],
            Self::Instagram => [225, 48, 108],
            Self::Custom => [96, 165, 250],
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DestinationConfig {
    pub id: String,
    pub name: String,
    pub platform: PlatformKind,
    pub canvas: CanvasKind,
    pub enabled: bool,
    pub server_url: String,
    pub stream_key: String,
    #[serde(default)]
    pub twitch_bandwidth_test: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct WindowState {
    pub width: u32,
    pub height: u32,
    #[serde(default)]
    pub x: Option<i32>,
    #[serde(default)]
    pub y: Option<i32>,
    #[serde(default)]
    pub maximized: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum VideoCodec {
    H264,
    Hevc,
}

impl VideoCodec {
    pub const fn label(self) -> &'static str {
        match self {
            Self::H264 => "H.264 (NVENC)",
            Self::Hevc => "HEVC / H.265 (NVENC)",
        }
    }
}

fn default_vertical_bitrate_kbps() -> u32 {
    6000
}

fn default_audio_bitrate_kbps() -> u32 {
    160
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StreamEncoderConfig {
    pub codec: VideoCodec,
    pub bitrate_kbps: u32,
    #[serde(default = "default_vertical_bitrate_kbps")]
    pub vertical_bitrate_kbps: u32,
    #[serde(default = "default_audio_bitrate_kbps")]
    pub audio_bitrate_kbps: u32,
    pub fps: u32,
    pub keyframe_interval_secs: u32,
}

impl Default for StreamEncoderConfig {
    fn default() -> Self {
        Self {
            codec: VideoCodec::H264,
            bitrate_kbps: 6000,
            vertical_bitrate_kbps: default_vertical_bitrate_kbps(),
            audio_bitrate_kbps: default_audio_bitrate_kbps(),
            fps: 60,
            keyframe_interval_secs: 2,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum RecordMode {
    IndependentCqp,
    SharedStreamEco,
}

impl RecordMode {
    pub const fn label(self) -> &'static str {
        match self {
            Self::IndependentCqp => "Doble NVENC CQP (Máxima calidad)",
            Self::SharedStreamEco => "Modo Eco (Compartido con directo)",
        }
    }
}

fn default_replay_buffer_secs() -> u32 {
    30
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RecordEncoderConfig {
    pub mode: RecordMode,
    pub codec: VideoCodec,
    /// Constant Quantization Parameter (`14..=28`, recommended `18..=20` for visually lossless gameplay).
    pub cqp: u8,
    pub output_dir: String,
    pub multi_track_audio: bool,
    /// Rolling RAM Replay Buffer duration in seconds (`15`, `30`, `60`, `90`, `120`).
    #[serde(default = "default_replay_buffer_secs")]
    pub replay_buffer_secs: u32,
    /// Automatically start the Replay Buffer whenever a live stream starts.
    #[serde(default)]
    pub replay_auto_on_stream: bool,
}

impl Default for RecordEncoderConfig {
    fn default() -> Self {
        let output_dir = directories::UserDirs::new()
            .and_then(|u| u.video_dir().map(|p| p.join("ZLive")))
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_else(|| "Videos\\ZLive".to_string());
        Self {
            mode: RecordMode::IndependentCqp,
            codec: VideoCodec::Hevc,
            cqp: 19,
            output_dir,
            multi_track_audio: true,
            replay_buffer_secs: default_replay_buffer_secs(),
            replay_auto_on_stream: false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum HotkeyAction {
    SaveClip,
    ToggleMuteMic,
    ToggleRecording,
    ToggleStreaming,
    NextScene,
    ToggleReplayBuffer,
}

impl HotkeyAction {
    pub const ALL: [Self; 6] = [
        Self::SaveClip,
        Self::ToggleMuteMic,
        Self::ToggleRecording,
        Self::ToggleStreaming,
        Self::NextScene,
        Self::ToggleReplayBuffer,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            Self::SaveClip => "Guardar Clip (Replay Buffer)",
            Self::ToggleMuteMic => "Silenciar / Activar Micrófono",
            Self::ToggleRecording => "Iniciar / Detener Grabación",
            Self::ToggleStreaming => "Iniciar / Detener Directo",
            Self::NextScene => "Cambiar a Siguiente Escena",
            Self::ToggleReplayBuffer => "Activar / Detener Búfer",
        }
    }

    pub const fn id(self) -> i32 {
        match self {
            Self::SaveClip => 1,
            Self::ToggleMuteMic => 2,
            Self::ToggleRecording => 3,
            Self::ToggleStreaming => 4,
            Self::NextScene => 5,
            Self::ToggleReplayBuffer => 6,
        }
    }

    pub const fn from_id(id: i32) -> Option<Self> {
        match id {
            1 => Some(Self::SaveClip),
            2 => Some(Self::ToggleMuteMic),
            3 => Some(Self::ToggleRecording),
            4 => Some(Self::ToggleStreaming),
            5 => Some(Self::NextScene),
            6 => Some(Self::ToggleReplayBuffer),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct HotkeyBinding {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    /// Win32 Virtual-Key code (e.g., `0x43` for `'C'`, `0x78` for `F9`).
    pub vk: u32,
}

impl HotkeyBinding {
    pub fn display_label(self) -> String {
        let mut parts: Vec<String> = Vec::with_capacity(4);
        if self.ctrl {
            parts.push("Ctrl".to_string());
        }
        if self.alt {
            parts.push("Alt".to_string());
        }
        if self.shift {
            parts.push("Shift".to_string());
        }
        parts.push(vk_display_name(self.vk));
        parts.join(" + ")
    }
}

fn vk_display_name(vk: u32) -> String {
    match vk {
        0x30..=0x39 => format!("{}", (vk as u8) as char),
        0x41..=0x5A => format!("{}", (vk as u8) as char),
        0x70..=0x7B => format!("F{}", vk - 0x6F),
        0x60..=0x69 => format!("Num{}", vk - 0x60),
        0x20 => "Espacio".to_string(),
        0x21 => "RePág".to_string(),
        0x22 => "AvPág".to_string(),
        0x23 => "Fin".to_string(),
        0x24 => "Inicio".to_string(),
        0x2D => "Insert".to_string(),
        0x2E => "Supr".to_string(),
        _ => format!("VK_{vk:02X}"),
    }
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HotkeysConfig {
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default = "default_true")]
    pub sound_feedback: bool,
    #[serde(default)]
    pub save_clip: Option<HotkeyBinding>,
    #[serde(default)]
    pub toggle_mute_mic: Option<HotkeyBinding>,
    #[serde(default)]
    pub toggle_recording: Option<HotkeyBinding>,
    #[serde(default)]
    pub toggle_streaming: Option<HotkeyBinding>,
    #[serde(default)]
    pub next_scene: Option<HotkeyBinding>,
    #[serde(default)]
    pub toggle_replay_buffer: Option<HotkeyBinding>,
}

impl Default for HotkeysConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            sound_feedback: true,
            save_clip: Some(HotkeyBinding {
                ctrl: true,
                alt: true,
                shift: false,
                vk: 0x43, // C
            }),
            toggle_mute_mic: Some(HotkeyBinding {
                ctrl: true,
                alt: true,
                shift: false,
                vk: 0x4D, // M
            }),
            toggle_recording: Some(HotkeyBinding {
                ctrl: true,
                alt: true,
                shift: false,
                vk: 0x52, // R
            }),
            toggle_streaming: Some(HotkeyBinding {
                ctrl: true,
                alt: true,
                shift: false,
                vk: 0x4C, // L
            }),
            next_scene: Some(HotkeyBinding {
                ctrl: true,
                alt: true,
                shift: false,
                vk: 0x4E, // N
            }),
            toggle_replay_buffer: Some(HotkeyBinding {
                ctrl: true,
                alt: true,
                shift: false,
                vk: 0x42, // B
            }),
        }
    }
}

impl HotkeysConfig {
    pub fn get(&self, action: HotkeyAction) -> Option<HotkeyBinding> {
        match action {
            HotkeyAction::SaveClip => self.save_clip,
            HotkeyAction::ToggleMuteMic => self.toggle_mute_mic,
            HotkeyAction::ToggleRecording => self.toggle_recording,
            HotkeyAction::ToggleStreaming => self.toggle_streaming,
            HotkeyAction::NextScene => self.next_scene,
            HotkeyAction::ToggleReplayBuffer => self.toggle_replay_buffer,
        }
    }

    pub fn set(&mut self, action: HotkeyAction, binding: Option<HotkeyBinding>) {
        match action {
            HotkeyAction::SaveClip => self.save_clip = binding,
            HotkeyAction::ToggleMuteMic => self.toggle_mute_mic = binding,
            HotkeyAction::ToggleRecording => self.toggle_recording = binding,
            HotkeyAction::ToggleStreaming => self.toggle_streaming = binding,
            HotkeyAction::NextScene => self.next_scene = binding,
            HotkeyAction::ToggleReplayBuffer => self.toggle_replay_buffer = binding,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StudioConfig {
    pub version: u32,
    pub scenes: Vec<Scene>,
    pub active_scene_id: String,
    pub viewport_mode: ViewportMode,
    pub game_mode: bool,
    pub transition: TransitionKind,
    pub transition_ms: u32,
    pub preferred_gpu_luid: Option<u64>,
    pub audio_channels: Vec<AudioChannelConfig>,
    pub destinations: Vec<DestinationConfig>,
    pub stream_profile: StreamEncoderConfig,
    pub record_profile: RecordEncoderConfig,
    #[serde(default)]
    pub hotkeys: HotkeysConfig,
    #[serde(default)]
    pub window_state: Option<WindowState>,
    #[serde(default)]
    pub dock_locked: bool,
    #[serde(default)]
    pub dock_layout: Option<serde_json::Value>,
}

impl StudioConfig {
    pub const CURRENT_VERSION: u32 = 1;

    pub fn default_studio(primary_display_device: &str, primary_display_label: &str) -> Self {
        let bg = Layer::new(
            "Fondo Studio",
            SourceKind::SolidColor {
                color: [0.055, 0.059, 0.082, 1.0],
            },
        );
        let mut display_layer = Layer::new(
            primary_display_label.to_string(),
            SourceKind::Display {
                device_name: primary_display_device.to_string(),
                label: primary_display_label.to_string(),
            },
        );
        display_layer.horizontal.fit_to_canvas(CanvasKind::Horizontal, 1920.0, 1080.0);
        // On Vertical canvas, keep the gameplay crisp & centered in the middle with gentle rounded corners.
        display_layer.vertical.fit_to_canvas(CanvasKind::Vertical, 1920.0, 1080.0);
        display_layer.vertical.style.corner_radius = 18.0;

        let gameplay_scene = Scene::new("Gameplay", vec![bg, display_layer]);
        let solo_screen_scene = Scene::new(
            "Solo Pantalla",
            vec![Layer::new(
                primary_display_label.to_string(),
                SourceKind::Display {
                    device_name: primary_display_device.to_string(),
                    label: primary_display_label.to_string(),
                },
            )],
        );
        let active_scene_id = gameplay_scene.id.clone();

        let audio_channels = vec![
            AudioChannelConfig {
                id: Uuid::new_v4().to_string(),
                name: "Micrófono".to_string(),
                kind: AudioSourceKind::Microphone { device_id: None },
                gain_db: 0.0,
                muted: false,
                stream_enabled: true,
                // Track 1 (Master) + Track 3 (Mic isolated)
                record_tracks: 0b0101,
                filters: AudioFilterConfig::default(),
                monitor_cue: false,
            },
            AudioChannelConfig {
                id: Uuid::new_v4().to_string(),
                name: "Audio del sistema".to_string(),
                kind: AudioSourceKind::SystemAudio { exclude_self: true },
                gain_db: 0.0,
                muted: false,
                stream_enabled: true,
                // Track 1 (Master) + Track 2 (Desktop/Game)
                record_tracks: 0b0011,
                filters: AudioFilterConfig::default(),
                monitor_cue: false,
            },
        ];

        let destinations = vec![
            DestinationConfig {
                id: Uuid::new_v4().to_string(),
                name: "Twitch".to_string(),
                platform: PlatformKind::Twitch,
                canvas: CanvasKind::Horizontal,
                enabled: false,
                server_url: PlatformKind::Twitch.default_rtmp_url().to_string(),
                stream_key: String::new(),
                twitch_bandwidth_test: false,
            },
            DestinationConfig {
                id: Uuid::new_v4().to_string(),
                name: "YouTube".to_string(),
                platform: PlatformKind::YouTube,
                canvas: CanvasKind::Horizontal,
                enabled: false,
                server_url: PlatformKind::YouTube.default_rtmp_url().to_string(),
                stream_key: String::new(),
                twitch_bandwidth_test: false,
            },
            DestinationConfig {
                id: Uuid::new_v4().to_string(),
                name: "TikTok".to_string(),
                platform: PlatformKind::TikTok,
                canvas: CanvasKind::Vertical,
                enabled: false,
                server_url: PlatformKind::TikTok.default_rtmp_url().to_string(),
                stream_key: String::new(),
                twitch_bandwidth_test: false,
            },
        ];

        Self {
            version: Self::CURRENT_VERSION,
            scenes: vec![gameplay_scene, solo_screen_scene],
            active_scene_id,
            viewport_mode: ViewportMode::Dual,
            game_mode: false,
            transition: TransitionKind::Fade,
            transition_ms: 300,
            preferred_gpu_luid: None,
            audio_channels,
            destinations,
            stream_profile: StreamEncoderConfig::default(),
            record_profile: RecordEncoderConfig::default(),
            hotkeys: HotkeysConfig::default(),
            window_state: None,
            dock_locked: false,
            dock_layout: None,
        }
    }

    pub fn active_scene(&self) -> Option<&Scene> {
        self.scenes
            .iter()
            .find(|s| s.id == self.active_scene_id)
            .or_else(|| self.scenes.first())
    }

    pub fn active_scene_mut(&mut self) -> Option<&mut Scene> {
        let target_id = self.active_scene_id.clone();
        if let Some(idx) = self.scenes.iter().position(|s| s.id == target_id) {
            return self.scenes.get_mut(idx);
        }
        self.scenes.first_mut()
    }

    pub fn enabled_destination_count(&self) -> usize {
        self.destinations.iter().filter(|d| d.enabled).count()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crop_clamps_to_valid_uv_range() {
        let crop = CropRect {
            left: 0.7,
            right: 0.5,
            top: -0.2,
            bottom: 0.99,
        };
        let uv = crop.uv_bounds();
        assert!(uv[0] >= 0.0 && uv[2] <= 1.0 && uv[2] > uv[0]);
        assert!(uv[1] >= 0.0 && uv[3] <= 1.0 && uv[3] > uv[1]);
    }

    #[test]
    fn snap_centers_and_edges_accurately() {
        let mut t = LayerTransform {
            x: 9.0,
            y: 540.0 - 200.0 + 7.0,
            width: 600.0,
            height: 400.0,
            crop: CropRect::default(),
            style: LayerStyle::default(),
            visible: true,
            locked: false,
        };
        let guides = t.snap_to_canvas(CanvasKind::Horizontal, 14.0);
        assert_eq!(t.x, 0.0);
        assert_eq!(guides.vertical_x, Some(0.0));
        assert_eq!(t.y, 340.0);
        assert_eq!(guides.horizontal_y, Some(540.0));
    }

    #[test]
    fn hit_test_respects_z_order_visibility_and_lock() {
        let mut back = Layer::new("Back", SourceKind::SolidColor { color: [0.0; 4] });
        back.horizontal.x = 0.0;
        back.horizontal.y = 0.0;
        back.horizontal.width = 500.0;
        back.horizontal.height = 500.0;

        let mut front = Layer::new("Front", SourceKind::SolidColor { color: [1.0; 4] });
        front.horizontal.x = 100.0;
        front.horizontal.y = 100.0;
        front.horizontal.width = 200.0;
        front.horizontal.height = 200.0;

        let back_id = back.id.clone();
        let front_id = front.id.clone();
        let mut scene = Scene::new("Test", vec![back, front]);

        assert_eq!(
            scene.hit_test(CanvasKind::Horizontal, 150.0, 150.0).as_deref(),
            Some(front_id.as_str())
        );

        scene.layers[1].horizontal.locked = true;
        assert_eq!(
            scene.hit_test(CanvasKind::Horizontal, 150.0, 150.0).as_deref(),
            Some(back_id.as_str())
        );
    }

    #[test]
    fn fit_to_canvas_respects_active_crop_aspect_ratio() {
        let mut t = LayerTransform::full_canvas(CanvasKind::Vertical);
        // Crop a 1920x1080 source horizontally to a 960x1080 (8:9) central slice.
        t.crop = CropRect {
            left: 0.25,
            right: 0.25,
            top: 0.0,
            bottom: 0.0,
        };
        t.fit_to_canvas(CanvasKind::Vertical, 1920.0, 1080.0);
        assert_eq!(t.width, 1080.0);
        assert_eq!(t.height, 1215.0);
    }

    #[test]
    fn default_studio_starts_in_dual_mode_with_independent_layouts() {
        let cfg = StudioConfig::default_studio(r"\\.\DISPLAY1", "Monitor 1 (1920x1080)");
        assert_eq!(cfg.viewport_mode, ViewportMode::Dual);
        assert!(cfg.active_scene().is_some());
        assert_eq!(cfg.record_profile.mode, RecordMode::IndependentCqp);
        assert_eq!(cfg.record_profile.codec, VideoCodec::Hevc);
        let platforms: Vec<PlatformKind> = cfg.destinations.iter().map(|d| d.platform).collect();
        assert_eq!(
            platforms,
            vec![
                PlatformKind::Twitch,
                PlatformKind::YouTube,
                PlatformKind::TikTok,
            ]
        );
    }
}
