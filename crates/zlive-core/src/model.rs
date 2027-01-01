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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum ScaleFilter {
    /// Uses Catmull-Rom 9-tap Bicubic when downscaling (>4%), fast Bilinear otherwise.
    #[default]
    AutoBicubic,
    /// Fast 1-tap hardware bilinear filtering.
    Bilinear,
    /// Sharp 16-tap Lanczos2 when downscaling (>4%), Bilinear otherwise.
    Lanczos,
}

impl ScaleFilter {
    pub const ALL: [Self; 3] = [Self::AutoBicubic, Self::Bilinear, Self::Lanczos];

    pub const fn label(self) -> &'static str {
        match self {
            Self::AutoBicubic => "Bicúbico auto (1440p/4K)",
            Self::Bilinear => "Bilineal rápido",
            Self::Lanczos => "Lanczos (máx. nitidez)",
        }
    }

    pub const fn shader_id(self) -> u32 {
        match self {
            Self::Bilinear => 0,
            Self::AutoBicubic => 1,
            Self::Lanczos => 2,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum PreviewRefreshMode {
    /// 60 Hz when focused, ~25 Hz when unfocused (e.g. gaming on another monitor).
    #[default]
    Adaptive,
    /// Constant 60 Hz while visible.
    Full60,
    /// Constant 30 Hz while visible (engine continues at full native FPS).
    Eco30,
}

impl PreviewRefreshMode {
    pub const ALL: [Self; 3] = [Self::Adaptive, Self::Full60, Self::Eco30];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Adaptive => "Automático (60/25 Hz)",
            Self::Full60 => "Fluido (60 Hz)",
            Self::Eco30 => "Ahorro (30 Hz)",
        }
    }

    pub const fn ui_interval_ms(self, game_mode: bool, window_focused: bool) -> u64 {
        if game_mode {
            125 // ~8 Hz while Game Mode hides preview
        } else {
            match self {
                Self::Adaptive => {
                    if window_focused {
                        16
                    } else {
                        40
                    }
                }
                Self::Full60 => 16,
                Self::Eco30 => 33,
            }
        }
    }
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
        #[serde(default)]
        use_alpha: bool,
    },
    WindowGroup {
        #[serde(default)]
        exe_names: Vec<String>,
        #[serde(default)]
        use_alpha: bool,
    },
    Spout2 {
        sender_name: String,
        #[serde(default = "default_true")]
        use_alpha: bool,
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
            Self::WindowGroup { .. } => "Grupo de apps",
            Self::Spout2 { .. } => "Spout2",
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

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum LayerEffectKind {
    GaussianBlur {
        radius: f32,
    },
    ChromaKey {
        key_color: [f32; 3],
        similarity: f32,
        smoothness: f32,
        spill: f32,
    },
    BrightnessContrast {
        brightness: f32,
        contrast: f32,
    },
    Sharpen {
        amount: f32,
    },
    HueSaturation {
        hue_deg: f32,
        saturation: f32,
    },
    Grayscale {
        intensity: f32,
    },
    Tint {
        color: [f32; 3],
        intensity: f32,
    },
    Invert {
        intensity: f32,
    },
    Pixelate {
        block_size: f32,
    },
}

impl LayerEffectKind {
    pub const ALL_NAMES: [&'static str; 9] = [
        "Gaussian Blur",
        "Chroma Key",
        "Brillo y Contraste",
        "Nitidez (Sharpen)",
        "Tono y Saturación",
        "Blanco y negro",
        "Tinte",
        "Invertir colores",
        "Pixelado",
    ];

    pub fn label(&self) -> &'static str {
        match self {
            Self::GaussianBlur { .. } => "Gaussian Blur",
            Self::ChromaKey { .. } => "Chroma Key",
            Self::BrightnessContrast { .. } => "Brillo y Contraste",
            Self::Sharpen { .. } => "Nitidez (Sharpen)",
            Self::HueSaturation { .. } => "Tono y Saturación",
            Self::Grayscale { .. } => "Blanco y negro",
            Self::Tint { .. } => "Tinte",
            Self::Invert { .. } => "Invertir colores",
            Self::Pixelate { .. } => "Pixelado",
        }
    }

    pub fn default_for_index(idx: usize) -> Self {
        match idx {
            0 => Self::GaussianBlur { radius: 8.0 },
            1 => Self::ChromaKey {
                key_color: [0.0, 1.0, 0.0],
                similarity: 0.28,
                smoothness: 0.12,
                spill: 0.5,
            },
            2 => Self::BrightnessContrast {
                brightness: 0.0,
                contrast: 1.0,
            },
            3 => Self::Sharpen { amount: 0.45 },
            4 => Self::HueSaturation {
                hue_deg: 0.0,
                saturation: 1.0,
            },
            5 => Self::Grayscale { intensity: 1.0 },
            6 => Self::Tint {
                color: [0.88, 0.11, 0.22],
                intensity: 0.5,
            },
            7 => Self::Invert { intensity: 1.0 },
            _ => Self::Pixelate { block_size: 12.0 },
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LayerEffect {
    pub id: String,
    pub enabled: bool,
    pub kind: LayerEffectKind,
}

impl LayerEffect {
    pub fn new(kind: LayerEffectKind) -> Self {
        Self {
            id: Uuid::new_v4().to_string(),
            enabled: true,
            kind,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EffectPreset {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub folder: Option<String>,
    pub effects: Vec<LayerEffect>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LayerTransform {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
    pub crop: CropRect,
    pub style: LayerStyle,
    #[serde(default)]
    pub effects: Vec<LayerEffect>,
    pub visible: bool,
    pub locked: bool,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct SnapGuides {
    pub vertical_x: Option<f32>,
    pub horizontal_y: Option<f32>,
    pub snap_points: Vec<[f32; 2]>,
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
            effects: Vec::new(),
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
        self.snap_move(canvas, &[], threshold)
    }

    /// Snaps `(self.x, self.y)` against canvas and other layer edges/centers when moving.
    pub fn snap_move(
        &mut self,
        canvas: CanvasKind,
        others: &[LayerTransform],
        threshold: f32,
    ) -> SnapGuides {
        let (cw, ch) = canvas.dimensions_f32();
        let mut targets_x = Vec::with_capacity(3 + others.len() * 3);
        targets_x.extend_from_slice(&[0.0, cw * 0.5, cw]);
        let mut targets_y = Vec::with_capacity(3 + others.len() * 3);
        targets_y.extend_from_slice(&[0.0, ch * 0.5, ch]);
        for o in others {
            targets_x.extend_from_slice(&[o.x, o.x + o.width * 0.5, o.x + o.width]);
            targets_y.extend_from_slice(&[o.y, o.y + o.height * 0.5, o.y + o.height]);
        }

        let mut best_dx: Option<(f32, f32, f32)> = None; // (abs_dist, new_x, guide_x)
        for &tx in &targets_x {
            let candidates = [
                (self.x, tx),
                (self.x + self.width, tx - self.width),
                (self.x + self.width * 0.5, tx - self.width * 0.5),
            ];
            for (val, new_x) in candidates {
                let d = (val - tx).abs();
                if d <= threshold && best_dx.is_none_or(|(bd, _, _)| d < bd) {
                    best_dx = Some((d, new_x, tx));
                }
            }
        }
        let vertical_x = best_dx.map(|(_, new_x, gx)| {
            self.x = new_x;
            gx
        });

        let mut best_dy: Option<(f32, f32, f32)> = None;
        for &ty in &targets_y {
            let candidates = [
                (self.y, ty),
                (self.y + self.height, ty - self.height),
                (self.y + self.height * 0.5, ty - self.height * 0.5),
            ];
            for (val, new_y) in candidates {
                let d = (val - ty).abs();
                if d <= threshold && best_dy.is_none_or(|(bd, _, _)| d < bd) {
                    best_dy = Some((d, new_y, ty));
                }
            }
        }
        let horizontal_y = best_dy.map(|(_, new_y, gy)| {
            self.y = new_y;
            gy
        });

        let snap_points = build_snap_points(self, vertical_x, horizontal_y);
        SnapGuides {
            vertical_x,
            horizontal_y,
            snap_points,
        }
    }

    /// Snaps dragged edges against canvas and other layer edges/centers when resizing.
    #[allow(clippy::too_many_arguments)]
    pub fn snap_resize(
        &mut self,
        canvas: CanvasKind,
        others: &[LayerTransform],
        snap_left: bool,
        snap_right: bool,
        snap_top: bool,
        snap_bottom: bool,
        threshold: f32,
    ) -> SnapGuides {
        const MIN_SIZE: f32 = 32.0;
        let (cw, ch) = canvas.dimensions_f32();
        let mut targets_x = Vec::with_capacity(3 + others.len() * 3);
        targets_x.extend_from_slice(&[0.0, cw * 0.5, cw]);
        let mut targets_y = Vec::with_capacity(3 + others.len() * 3);
        targets_y.extend_from_slice(&[0.0, ch * 0.5, ch]);
        for o in others {
            targets_x.extend_from_slice(&[o.x, o.x + o.width * 0.5, o.x + o.width]);
            targets_y.extend_from_slice(&[o.y, o.y + o.height * 0.5, o.y + o.height]);
        }

        let mut left = self.x;
        let mut right = self.x + self.width;
        let mut top = self.y;
        let mut bottom = self.y + self.height;
        let mut vertical_x = None;
        let mut horizontal_y = None;

        if snap_left
            && let Some(tx) = nearest_target(left, &targets_x, threshold)
            && right - tx >= MIN_SIZE
        {
            left = tx;
            vertical_x = Some(tx);
        }
        if snap_right
            && let Some(tx) = nearest_target(right, &targets_x, threshold)
            && tx - left >= MIN_SIZE
        {
            right = tx;
            vertical_x = Some(tx);
        }
        if snap_top
            && let Some(ty) = nearest_target(top, &targets_y, threshold)
            && bottom - ty >= MIN_SIZE
        {
            top = ty;
            horizontal_y = Some(ty);
        }
        if snap_bottom
            && let Some(ty) = nearest_target(bottom, &targets_y, threshold)
            && ty - top >= MIN_SIZE
        {
            bottom = ty;
            horizontal_y = Some(ty);
        }

        self.x = left;
        self.width = (right - left).max(MIN_SIZE);
        self.y = top;
        self.height = (bottom - top).max(MIN_SIZE);

        let snap_points = build_snap_points(self, vertical_x, horizontal_y);
        SnapGuides {
            vertical_x,
            horizontal_y,
            snap_points,
        }
    }
}

fn nearest_target(val: f32, targets: &[f32], threshold: f32) -> Option<f32> {
    let mut best: Option<(f32, f32)> = None;
    for &t in targets {
        let d = (val - t).abs();
        if d <= threshold && best.is_none_or(|(bd, _)| d < bd) {
            best = Some((d, t));
        }
    }
    best.map(|(_, t)| t)
}

fn build_snap_points(
    t: &LayerTransform,
    vertical_x: Option<f32>,
    horizontal_y: Option<f32>,
) -> Vec<[f32; 2]> {
    let mut pts = Vec::new();
    let mid_x = t.x + t.width * 0.5;
    let mid_y = t.y + t.height * 0.5;
    if let Some(vx) = vertical_x {
        pts.push([vx, t.y]);
        pts.push([vx, mid_y]);
        pts.push([vx, t.y + t.height]);
    }
    if let Some(hy) = horizontal_y {
        for x in [t.x, mid_x, t.x + t.width] {
            if !pts
                .iter()
                .any(|p| (p[0] - x).abs() < 0.5 && (p[1] - hy).abs() < 0.5)
            {
                pts.push([x, hy]);
            }
        }
    }
    pts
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
            SourceKind::Display { .. }
            | SourceKind::Window { .. }
            | SourceKind::WindowGroup { .. } => {
                horizontal.fit_to_canvas(CanvasKind::Horizontal, 1920.0, 1080.0);
                vertical.fit_to_canvas(CanvasKind::Vertical, 1920.0, 1080.0);
            }
            SourceKind::Image { .. }
            | SourceKind::Webcam { .. }
            | SourceKind::Text { .. }
            | SourceKind::Spout2 { .. } => {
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
    GameGroup {
        #[serde(default)]
        exe_names: Vec<String>,
    },
    Tts,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum TtsMode {
    #[default]
    CommandOnly,
    AllMessages,
}

fn default_tts_rate() -> f32 {
    1.0
}

fn default_tts_prefix() -> String {
    "!tts".to_string()
}

fn default_tts_cooldown_secs() -> u32 {
    3
}

fn default_tts_max_chars() -> usize {
    180
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TtsConfig {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub voice_id: Option<String>,
    #[serde(default = "default_tts_rate")]
    pub rate: f32,
    #[serde(default)]
    pub mode: TtsMode,
    #[serde(default = "default_tts_prefix")]
    pub command_prefix: String,
    #[serde(default = "default_true")]
    pub read_author: bool,
    #[serde(default = "default_tts_cooldown_secs")]
    pub cooldown_secs: u32,
    #[serde(default = "default_tts_max_chars")]
    pub max_chars: usize,
    #[serde(default = "default_true")]
    pub ignore_links: bool,
    #[serde(default = "default_true")]
    pub ignore_bots: bool,
}

impl Default for TtsConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            voice_id: None,
            rate: 1.0,
            mode: TtsMode::CommandOnly,
            command_prefix: "!tts".to_string(),
            read_author: true,
            cooldown_secs: 3,
            max_chars: 180,
            ignore_links: true,
            ignore_bots: true,
        }
    }
}

fn default_hpf_freq_hz() -> f32 {
    85.0
}
fn default_rnnoise_mix() -> f32 {
    1.0
}
fn default_gate_threshold_db() -> f32 {
    -45.0
}
fn default_gate_hold_ms() -> f32 {
    80.0
}
fn default_gate_release_ms() -> f32 {
    120.0
}
fn default_eq_mid_freq_hz() -> f32 {
    1000.0
}
fn default_deesser_freq_hz() -> f32 {
    6500.0
}
fn default_deesser_threshold_db() -> f32 {
    -24.0
}
fn default_deesser_amount_db() -> f32 {
    6.0
}
fn default_comp_threshold_db() -> f32 {
    -18.0
}
fn default_comp_ratio() -> f32 {
    3.0
}
fn default_comp_attack_ms() -> f32 {
    8.0
}
fn default_comp_release_ms() -> f32 {
    90.0
}
fn default_comp_knee_db() -> f32 {
    6.0
}
fn default_comp_makeup_db() -> f32 {
    2.0
}
fn default_limiter_ceiling_db() -> f32 {
    -1.0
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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum MicInputRouting {
    /// 1 channel -> Dual-Mono (L+R); 2+ channels -> Stereo (L/R).
    #[default]
    Auto,
    /// Takes Input 1 (Left / Ch 0) and duplicates to L+R.
    Input1,
    /// Takes Input 2 (Right / Ch 1, falls back to Ch 0 if mono) and duplicates to L+R.
    Input2,
    /// Sums available input channels to Mono and outputs Dual-Mono (L+R).
    MonoSum,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AudioFilterConfig {
    /// Pre-FX input trim in dB (`-12.0..=+24.0`) applied before Noise Gate / Compressor.
    #[serde(default)]
    pub input_gain_db: f32,
    #[serde(default)]
    pub input_routing: MicInputRouting,
    #[serde(default)]
    pub hpf_enabled: bool,
    #[serde(default = "default_hpf_freq_hz")]
    pub hpf_freq_hz: f32,
    #[serde(default)]
    pub rnnoise_enabled: bool,
    #[serde(default = "default_rnnoise_mix")]
    pub rnnoise_mix: f32,
    #[serde(default)]
    pub gate_enabled: bool,
    #[serde(default = "default_gate_threshold_db")]
    pub gate_threshold_db: f32,
    #[serde(default = "default_gate_hold_ms")]
    pub gate_hold_ms: f32,
    #[serde(default = "default_gate_release_ms")]
    pub gate_release_ms: f32,
    #[serde(default)]
    pub eq_enabled: bool,
    #[serde(default)]
    pub eq_low_gain_db: f32,
    #[serde(default = "default_eq_mid_freq_hz")]
    pub eq_mid_freq_hz: f32,
    #[serde(default)]
    pub eq_mid_gain_db: f32,
    #[serde(default)]
    pub eq_high_gain_db: f32,
    #[serde(default)]
    pub deesser_enabled: bool,
    #[serde(default = "default_deesser_freq_hz")]
    pub deesser_freq_hz: f32,
    #[serde(default = "default_deesser_threshold_db")]
    pub deesser_threshold_db: f32,
    #[serde(default = "default_deesser_amount_db")]
    pub deesser_amount_db: f32,
    #[serde(default)]
    pub sync_offset_ms: f32,
    #[serde(default)]
    pub comp_enabled: bool,
    #[serde(default = "default_comp_threshold_db")]
    pub comp_threshold_db: f32,
    #[serde(default = "default_comp_ratio")]
    pub comp_ratio: f32,
    #[serde(default = "default_comp_attack_ms")]
    pub comp_attack_ms: f32,
    #[serde(default = "default_comp_release_ms")]
    pub comp_release_ms: f32,
    #[serde(default = "default_comp_knee_db")]
    pub comp_knee_db: f32,
    #[serde(default = "default_comp_makeup_db")]
    pub comp_makeup_db: f32,
    #[serde(default)]
    pub limiter_enabled: bool,
    #[serde(default = "default_limiter_ceiling_db")]
    pub limiter_ceiling_db: f32,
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
            input_gain_db: 0.0,
            input_routing: MicInputRouting::Auto,
            hpf_enabled: false,
            hpf_freq_hz: default_hpf_freq_hz(),
            rnnoise_enabled: false,
            rnnoise_mix: default_rnnoise_mix(),
            gate_enabled: false,
            gate_threshold_db: default_gate_threshold_db(),
            gate_hold_ms: default_gate_hold_ms(),
            gate_release_ms: default_gate_release_ms(),
            eq_enabled: false,
            eq_low_gain_db: 0.0,
            eq_mid_freq_hz: default_eq_mid_freq_hz(),
            eq_mid_gain_db: 0.0,
            eq_high_gain_db: 0.0,
            deesser_enabled: false,
            deesser_freq_hz: default_deesser_freq_hz(),
            deesser_threshold_db: default_deesser_threshold_db(),
            deesser_amount_db: default_deesser_amount_db(),
            sync_offset_ms: 0.0,
            comp_enabled: false,
            comp_threshold_db: default_comp_threshold_db(),
            comp_ratio: default_comp_ratio(),
            comp_attack_ms: default_comp_attack_ms(),
            comp_release_ms: default_comp_release_ms(),
            comp_knee_db: default_comp_knee_db(),
            comp_makeup_db: default_comp_makeup_db(),
            limiter_enabled: false,
            limiter_ceiling_db: default_limiter_ceiling_db(),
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
        self.hpf_enabled
            || self.rnnoise_enabled
            || self.gate_enabled
            || self.eq_enabled
            || self.deesser_enabled
            || self.comp_enabled
            || self.limiter_enabled
            || self.duck_enabled
            || self.input_gain_db.abs() > 0.05
            || self.sync_offset_ms > 0.5
    }

    pub fn preset_voice_streaming() -> Self {
        Self {
            hpf_enabled: true,
            hpf_freq_hz: 85.0,
            rnnoise_enabled: true,
            rnnoise_mix: 0.70,
            gate_enabled: true,
            gate_threshold_db: -44.0,
            gate_hold_ms: 80.0,
            gate_release_ms: 140.0,
            comp_enabled: true,
            comp_threshold_db: -18.0,
            comp_ratio: 3.0,
            comp_makeup_db: 2.5,
            limiter_enabled: true,
            limiter_ceiling_db: -1.0,
            ..Self::default()
        }
    }

    pub fn preset_voice_dynamic() -> Self {
        Self {
            input_gain_db: 12.0,
            hpf_enabled: true,
            hpf_freq_hz: 95.0,
            gate_enabled: true,
            gate_threshold_db: -48.0,
            gate_hold_ms: 100.0,
            gate_release_ms: 160.0,
            eq_enabled: true,
            eq_low_gain_db: -1.5,
            eq_mid_freq_hz: 3000.0,
            eq_mid_gain_db: 2.0,
            eq_high_gain_db: 2.0,
            comp_enabled: true,
            comp_threshold_db: -20.0,
            comp_ratio: 3.5,
            comp_makeup_db: 3.0,
            limiter_enabled: true,
            limiter_ceiling_db: -1.0,
            ..Self::default()
        }
    }

    pub fn preset_voice_podcast() -> Self {
        Self {
            hpf_enabled: true,
            hpf_freq_hz: 80.0,
            rnnoise_enabled: true,
            rnnoise_mix: 1.0,
            gate_enabled: true,
            gate_threshold_db: -42.0,
            gate_hold_ms: 110.0,
            gate_release_ms: 150.0,
            eq_enabled: true,
            eq_low_gain_db: 1.5,
            eq_mid_freq_hz: 350.0,
            eq_mid_gain_db: -1.5,
            eq_high_gain_db: 2.0,
            comp_enabled: true,
            comp_threshold_db: -18.0,
            comp_ratio: 4.0,
            comp_makeup_db: 3.0,
            limiter_enabled: true,
            limiter_ceiling_db: -1.0,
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
    #[serde(default)]
    pub vod_excluded: bool,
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
            Self::Custom => "RTMP / SRT Personalizado",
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
    pub chat_channel: String,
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
    Av1,
}

impl VideoCodec {
    pub const fn label(self) -> &'static str {
        match self {
            Self::H264 => "H.264 (NVENC)",
            Self::Hevc => "HEVC / H.265 (NVENC)",
            Self::Av1 => "AV1 (NVENC)",
        }
    }

    pub const fn short_label(self) -> &'static str {
        match self {
            Self::H264 => "H.264",
            Self::Hevc => "HEVC",
            Self::Av1 => "AV1",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum EncoderQualityPreset {
    /// Preset P5 + Quarter-Resolution Two-Pass (0% CUDA).
    #[default]
    Balanced,
    /// Preset P6 + Full-Resolution Two-Pass (maximum visual quality, 0% CUDA).
    MaxQuality,
}

impl EncoderQualityPreset {
    pub const ALL: [Self; 2] = [Self::Balanced, Self::MaxQuality];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Balanced => "Equilibrado (P5)",
            Self::MaxQuality => "Máxima calidad (P6 2-Pass)",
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
    #[serde(default)]
    pub quality_preset: EncoderQualityPreset,
    #[serde(default)]
    pub ten_bit: bool,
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
            quality_preset: EncoderQualityPreset::Balanced,
            ten_bit: false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum RecordCanvasMode {
    #[default]
    #[serde(alias = "FollowViewport")]
    Horizontal,
    Vertical,
    Both,
}

impl RecordCanvasMode {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Horizontal => "Horizontal (16:9)",
            Self::Vertical => "Vertical (9:16)",
            Self::Both => "Ambos (16:9 + 9:16)",
        }
    }

    pub const fn short_label(self) -> &'static str {
        match self {
            Self::Horizontal => "16:9",
            Self::Vertical => "9:16",
            Self::Both => "Ambos",
        }
    }

    pub const fn canvases(self, viewport: ViewportMode) -> &'static [CanvasKind] {
        match viewport {
            ViewportMode::HorizontalOnly => &[CanvasKind::Horizontal],
            ViewportMode::VerticalOnly => &[CanvasKind::Vertical],
            ViewportMode::Dual => match self {
                Self::Horizontal => &[CanvasKind::Horizontal],
                Self::Vertical => &[CanvasKind::Vertical],
                Self::Both => &[CanvasKind::Horizontal, CanvasKind::Vertical],
            },
        }
    }

    pub const fn resolve_replay(self, viewport: ViewportMode) -> CanvasKind {
        match viewport {
            ViewportMode::HorizontalOnly => CanvasKind::Horizontal,
            ViewportMode::VerticalOnly => CanvasKind::Vertical,
            ViewportMode::Dual => match self {
                Self::Vertical => CanvasKind::Vertical,
                Self::Horizontal | Self::Both => CanvasKind::Horizontal,
            },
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
    #[serde(default)]
    pub canvas_mode: RecordCanvasMode,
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
    #[serde(default)]
    pub quality_preset: EncoderQualityPreset,
    #[serde(default)]
    pub ten_bit: bool,
}

impl Default for RecordEncoderConfig {
    fn default() -> Self {
        let output_dir = directories::UserDirs::new()
            .and_then(|u| u.video_dir().map(|p| p.join("ZLive")))
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_else(|| "Videos\\ZLive".to_string());
        Self {
            mode: RecordMode::IndependentCqp,
            canvas_mode: RecordCanvasMode::Horizontal,
            codec: VideoCodec::Hevc,
            cqp: 19,
            output_dir,
            multi_track_audio: true,
            replay_buffer_secs: default_replay_buffer_secs(),
            replay_auto_on_stream: false,
            quality_preset: EncoderQualityPreset::Balanced,
            ten_bit: false,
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

pub const DEFAULT_MCP_PORT: u16 = 4848;
pub const DEFAULT_OBS_WS_PORT: u16 = 4455;

fn default_mcp_port() -> u16 {
    DEFAULT_MCP_PORT
}

fn default_obs_ws_port() -> u16 {
    DEFAULT_OBS_WS_PORT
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
    pub audio_mixer_vertical: bool,
    #[serde(default)]
    pub inspector_pinned: bool,
    #[serde(default)]
    pub chat_sidebar_open: bool,
    #[serde(default)]
    pub effect_presets: Vec<EffectPreset>,
    #[serde(default)]
    pub effect_preset_folders: Vec<String>,
    #[serde(default)]
    pub dock_layout: Option<serde_json::Value>,
    #[serde(default)]
    pub horizontal_dock_layout: Option<serde_json::Value>,
    #[serde(default)]
    pub vertical_dock_layout: Option<serde_json::Value>,
    #[serde(default)]
    pub mcp_enabled: bool,
    #[serde(default = "default_mcp_port")]
    pub mcp_port: u16,
    #[serde(default = "default_true")]
    pub obs_ws_enabled: bool,
    #[serde(default = "default_obs_ws_port")]
    pub obs_ws_port: u16,
    #[serde(default)]
    pub tts: TtsConfig,
    #[serde(default)]
    pub minimize_to_tray: bool,
    #[serde(default = "default_true")]
    pub close_to_tray_when_active: bool,
    #[serde(default)]
    pub preview_refresh: PreviewRefreshMode,
    #[serde(default)]
    pub scale_filter: ScaleFilter,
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
                vod_excluded: false,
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
                vod_excluded: false,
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
                chat_channel: String::new(),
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
                chat_channel: String::new(),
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
                chat_channel: String::new(),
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
            audio_mixer_vertical: false,
            inspector_pinned: false,
            chat_sidebar_open: false,
            effect_presets: Vec::new(),
            effect_preset_folders: Vec::new(),
            dock_layout: None,
            horizontal_dock_layout: None,
            vertical_dock_layout: None,
            mcp_enabled: false,
            mcp_port: DEFAULT_MCP_PORT,
            obs_ws_enabled: true,
            obs_ws_port: DEFAULT_OBS_WS_PORT,
            tts: TtsConfig::default(),
            minimize_to_tray: false,
            close_to_tray_when_active: true,
            preview_refresh: PreviewRefreshMode::Adaptive,
            scale_filter: ScaleFilter::AutoBicubic,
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
            effects: Vec::new(),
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

    #[test]
    fn record_canvas_mode_resolves_viewport_modes() {
        assert_eq!(
            RecordCanvasMode::Both.canvases(ViewportMode::HorizontalOnly),
            &[CanvasKind::Horizontal]
        );
        assert_eq!(
            RecordCanvasMode::Horizontal.canvases(ViewportMode::VerticalOnly),
            &[CanvasKind::Vertical]
        );
        assert_eq!(
            RecordCanvasMode::Both.canvases(ViewportMode::Dual),
            &[CanvasKind::Horizontal, CanvasKind::Vertical]
        );
        assert_eq!(
            RecordCanvasMode::Both.resolve_replay(ViewportMode::Dual),
            CanvasKind::Horizontal
        );
        assert_eq!(
            RecordCanvasMode::Vertical.resolve_replay(ViewportMode::Dual),
            CanvasKind::Vertical
        );
    }

    #[test]
    fn preview_refresh_mode_intervals_and_default() {
        assert_eq!(PreviewRefreshMode::default(), PreviewRefreshMode::Adaptive);
        assert_eq!(PreviewRefreshMode::Adaptive.ui_interval_ms(false, true), 16);
        assert_eq!(PreviewRefreshMode::Adaptive.ui_interval_ms(false, false), 40);
        assert_eq!(PreviewRefreshMode::Full60.ui_interval_ms(false, false), 16);
        assert_eq!(PreviewRefreshMode::Eco30.ui_interval_ms(false, true), 33);
        assert_eq!(PreviewRefreshMode::Full60.ui_interval_ms(true, true), 125);

        let cfg = StudioConfig::default_studio(r"\\.\DISPLAY1", "Monitor 1 (1920x1080)");
        let mut val = serde_json::to_value(&cfg).unwrap();
        val.as_object_mut().unwrap().remove("preview_refresh");
        let parsed: StudioConfig = serde_json::from_value(val).unwrap();
        assert_eq!(parsed.preview_refresh, PreviewRefreshMode::Adaptive);
    }

    #[test]
    fn scale_filter_defaults_and_shader_ids() {
        assert_eq!(ScaleFilter::default(), ScaleFilter::AutoBicubic);
        assert_eq!(ScaleFilter::Bilinear.shader_id(), 0);
        assert_eq!(ScaleFilter::AutoBicubic.shader_id(), 1);
        assert_eq!(ScaleFilter::Lanczos.shader_id(), 2);

        let cfg = StudioConfig::default_studio(r"\\.\DISPLAY1", "Monitor 1 (1920x1080)");
        let mut val = serde_json::to_value(&cfg).unwrap();
        val.as_object_mut().unwrap().remove("scale_filter");
        let parsed: StudioConfig = serde_json::from_value(val).unwrap();
        assert_eq!(parsed.scale_filter, ScaleFilter::AutoBicubic);
    }
}
