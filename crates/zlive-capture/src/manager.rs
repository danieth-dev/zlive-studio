use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::time::{Duration, Instant};

use tracing::warn;
use windows::Win32::Graphics::Direct3D11::ID3D11ShaderResourceView;
use zlive_core::{Layer, SourceKind};
use zlive_gpu::GpuContext;

use crate::enumerate::{DisplayInfo, WindowInfo, enumerate_displays, enumerate_windows};
use crate::image_source::GpuImage;
use crate::text_source::GpuTextTexture;
use crate::webcam::{WebcamCapture, WebcamInfo, enumerate_webcams};
use crate::wgc::WgcCapture;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum CaptureKey {
    Display(String),
    Window(u64),
}

/// Manages active zero-copy WGC sessions and VRAM-cached image overlays for the active scene,
/// automatically stopping unused sessions so idle GPU/CPU overhead stays near zero.
pub struct CaptureManager {
    displays: Vec<DisplayInfo>,
    windows: Vec<WindowInfo>,
    webcams: Vec<WebcamInfo>,
    last_window_refresh: Instant,
    wgc_sessions: HashMap<CaptureKey, WgcCapture>,
    failed_retry_at: HashMap<CaptureKey, Instant>,
    webcam_sessions: HashMap<String, WebcamCapture>,
    failed_webcams: HashMap<String, Instant>,
    images: HashMap<String, GpuImage>,
    failed_images: HashSet<String>,
    text_textures: HashMap<String, GpuTextTexture>,
}

impl CaptureManager {
    pub fn new() -> Self {
        Self {
            displays: enumerate_displays(),
            windows: enumerate_windows(),
            webcams: enumerate_webcams(),
            last_window_refresh: Instant::now(),
            wgc_sessions: HashMap::new(),
            failed_retry_at: HashMap::new(),
            webcam_sessions: HashMap::new(),
            failed_webcams: HashMap::new(),
            images: HashMap::new(),
            failed_images: HashSet::new(),
            text_textures: HashMap::new(),
        }
    }

    pub fn displays(&self) -> &[DisplayInfo] {
        &self.displays
    }

    pub fn windows(&self) -> &[WindowInfo] {
        &self.windows
    }

    pub fn webcams(&self) -> &[WebcamInfo] {
        &self.webcams
    }

    pub fn refresh_sources(&mut self) {
        self.displays = enumerate_displays();
        self.windows = enumerate_windows();
        self.webcams = enumerate_webcams();
        self.last_window_refresh = Instant::now();
        self.failed_retry_at.clear();
        self.failed_webcams.clear();
    }

    pub fn primary_display(&self) -> (&str, &str) {
        if let Some(d) = self.displays.first() {
            (&d.device_name, &d.label)
        } else {
            (r"\\.\DISPLAY1", "Monitor 1 (1920x1080)")
        }
    }

    /// Synchronizes active WGC sessions and static images with `layers`, then polls the newest
    /// VRAM frame for every active capture session.
    pub fn sync_and_poll(&mut self, gpu: &GpuContext, layers: &[Layer]) {
        if self.last_window_refresh.elapsed() >= Duration::from_secs(3) {
            self.windows = enumerate_windows();
            self.last_window_refresh = Instant::now();
        }

        let now = Instant::now();
        let mut needed_keys = HashSet::new();
        let mut needed_webcams = HashSet::new();
        let mut needed_text_sigs = HashSet::new();

        for layer in layers {
            if !layer.horizontal.visible && !layer.vertical.visible {
                continue;
            }
            match &layer.kind {
                SourceKind::Display { device_name, .. } => {
                    let key = CaptureKey::Display(device_name.clone());
                    needed_keys.insert(key.clone());
                    if !self.wgc_sessions.contains_key(&key)
                        && self.failed_retry_at.get(&key).is_none_or(|&t| now >= t)
                        && let Some(disp) = self
                            .displays
                            .iter()
                            .find(|d| d.device_name == *device_name)
                            .or_else(|| self.displays.first())
                    {
                        match WgcCapture::from_monitor(gpu, disp.hmonitor) {
                            Ok(cap) => {
                                self.wgc_sessions.insert(key.clone(), cap);
                                self.failed_retry_at.remove(&key);
                            }
                            Err(err) => {
                                warn!("WGC monitor capture failed for {}: {err:#}", disp.label);
                                self.failed_retry_at
                                    .insert(key, now + Duration::from_secs(2));
                            }
                        }
                    }
                }
                SourceKind::Window {
                    title,
                    exe_name,
                    hwnd_hint,
                } => {
                    let resolved_hwnd = self.resolve_window_hwnd(*hwnd_hint, exe_name, title);
                    if let Some(hwnd) = resolved_hwnd {
                        let key = CaptureKey::Window(hwnd);
                        needed_keys.insert(key.clone());
                        if !self.wgc_sessions.contains_key(&key)
                            && self.failed_retry_at.get(&key).is_none_or(|&t| now >= t)
                        {
                            match WgcCapture::from_window(gpu, hwnd) {
                                Ok(cap) => {
                                    self.wgc_sessions.insert(key.clone(), cap);
                                    self.failed_retry_at.remove(&key);
                                }
                                Err(err) => {
                                    warn!("WGC window capture failed for '{title}': {err:#}");
                                    self.failed_retry_at
                                        .insert(key, now + Duration::from_secs(2));
                                }
                            }
                        }
                    }
                }
                SourceKind::Image { path } => {
                    if !self.images.contains_key(path) && !self.failed_images.contains(path) {
                        match GpuImage::load_from_path(gpu, Path::new(path)) {
                            Ok(img) => {
                                self.images.insert(path.clone(), img);
                            }
                            Err(err) => {
                                warn!("Failed loading image '{}': {err:#}", path);
                                self.failed_images.insert(path.clone());
                            }
                        }
                    }
                }
                SourceKind::SolidColor { .. } => {}
                SourceKind::Webcam {
                    device_id,
                    mirror_x,
                    ..
                } => {
                    needed_webcams.insert(device_id.clone());
                    if let Some(cam) = self.webcam_sessions.get(device_id) {
                        cam.set_mirror_x(*mirror_x);
                    } else if self
                        .failed_webcams
                        .get(device_id)
                        .is_none_or(|&t| now >= t)
                    {
                        match WebcamCapture::start(device_id.clone(), *mirror_x) {
                            Ok(cap) => {
                                self.webcam_sessions.insert(device_id.clone(), cap);
                                self.failed_webcams.remove(device_id);
                            }
                            Err(err) => {
                                warn!("Webcam capture failed for '{device_id}': {err:#}");
                                self.failed_webcams
                                    .insert(device_id.clone(), now + Duration::from_secs(3));
                            }
                        }
                    }
                }
                SourceKind::Text {
                    content,
                    font_size,
                    color,
                    bg_color,
                    bold,
                } => {
                    let sig = text_signature(content, *font_size, *color, *bg_color, *bold);
                    needed_text_sigs.insert(sig.clone());
                    if let std::collections::hash_map::Entry::Vacant(e) =
                        self.text_textures.entry(sig)
                    {
                        match GpuTextTexture::render(
                            gpu,
                            e.key().clone(),
                            content,
                            *font_size,
                            *color,
                            *bg_color,
                            *bold,
                        ) {
                            Ok(tex) => {
                                e.insert(tex);
                            }
                            Err(err) => {
                                warn!("Text source render failed: {err:#}");
                            }
                        }
                    }
                }
            }
        }

        // Stop unused capture sessions immediately so switching scenes frees OS capture resources.
        self.wgc_sessions.retain(|k, _| needed_keys.contains(k));
        self.webcam_sessions
            .retain(|id, _| needed_webcams.contains(id));
        self.text_textures
            .retain(|sig, _| needed_text_sigs.contains(sig));

        for cap in self.wgc_sessions.values_mut() {
            cap.poll_latest_frame(gpu);
        }
        for cam in self.webcam_sessions.values_mut() {
            cam.poll_latest_frame(gpu);
        }
    }

    pub fn resolve_layer_size(&self, kind: &SourceKind) -> Option<[f32; 2]> {
        match kind {
            SourceKind::Display { device_name, .. } => {
                let key = CaptureKey::Display(device_name.clone());
                if let Some(cap) = self.wgc_sessions.get(&key)
                    && cap.srv().is_some()
                {
                    return Some(cap.size_f32());
                }
                self.displays
                    .iter()
                    .find(|d| d.device_name == *device_name)
                    .or_else(|| self.displays.first())
                    .map(|d| [d.width.max(1) as f32, d.height.max(1) as f32])
            }
            SourceKind::Window {
                title,
                exe_name,
                hwnd_hint,
            } => {
                if let Some(hwnd) = self.resolve_window_hwnd(*hwnd_hint, exe_name, title) {
                    if let Some(cap) = self.wgc_sessions.get(&CaptureKey::Window(hwnd))
                        && cap.srv().is_some()
                    {
                        return Some(cap.size_f32());
                    }
                    if let Some(win) = self.windows.iter().find(|w| w.hwnd == hwnd) {
                        return Some([win.width.max(1) as f32, win.height.max(1) as f32]);
                    }
                }
                None
            }
            SourceKind::Image { path } => {
                if let Some(img) = self.images.get(path) {
                    return Some(img.size_f32());
                }
                crate::image_source::probe_image_dimensions(Path::new(path))
                    .map(|(w, h)| [w as f32, h as f32])
            }
            SourceKind::SolidColor { .. } => None,
            SourceKind::Webcam { device_id, .. } => self
                .webcam_sessions
                .get(device_id)
                .and_then(|c| c.latest_srv().map(|(_, sz)| sz))
                .or(Some([1280.0, 720.0])),
            SourceKind::Text {
                content,
                font_size,
                color,
                bg_color,
                bold,
            } => {
                let sig = text_signature(content, *font_size, *color, *bg_color, *bold);
                self.text_textures
                    .get(&sig)
                    .map(|t| [t.width as f32, t.height as f32])
            }
        }
    }

    pub fn resolve_layer_texture(
        &self,
        kind: &SourceKind,
    ) -> (Option<&ID3D11ShaderResourceView>, [f32; 2], bool) {
        let fallback_size = self.resolve_layer_size(kind).unwrap_or([1920.0, 1080.0]);
        match kind {
            SourceKind::Display { device_name, .. } => {
                let key = CaptureKey::Display(device_name.clone());
                if let Some(cap) = self.wgc_sessions.get(&key)
                    && let Some(srv) = cap.srv()
                {
                    (Some(srv), cap.size_f32(), false)
                } else {
                    (None, fallback_size, false)
                }
            }
            SourceKind::Window {
                title,
                exe_name,
                hwnd_hint,
            } => {
                if let Some(hwnd) = self.resolve_window_hwnd(*hwnd_hint, exe_name, title)
                    && let Some(cap) = self.wgc_sessions.get(&CaptureKey::Window(hwnd))
                    && let Some(srv) = cap.srv()
                {
                    return (Some(srv), cap.size_f32(), false);
                }
                (None, fallback_size, false)
            }
            SourceKind::Image { path } => {
                if let Some(img) = self.images.get(path) {
                    (Some(img.srv()), img.size_f32(), true)
                } else {
                    (None, fallback_size, true)
                }
            }
            SourceKind::SolidColor { .. } => (None, [1920.0, 1080.0], false),
            SourceKind::Webcam { device_id, .. } => {
                if let Some(cam) = self.webcam_sessions.get(device_id)
                    && let Some((srv, sz)) = cam.latest_srv()
                {
                    (Some(srv), sz, false)
                } else {
                    (None, [1280.0, 720.0], false)
                }
            }
            SourceKind::Text {
                content,
                font_size,
                color,
                bg_color,
                bold,
            } => {
                let sig = text_signature(content, *font_size, *color, *bg_color, *bold);
                if let Some(tex) = self.text_textures.get(&sig) {
                    (Some(&tex.srv), [tex.width as f32, tex.height as f32], true)
                } else {
                    (None, fallback_size, true)
                }
            }
        }
    }

    fn resolve_window_hwnd(&self, hwnd_hint: u64, exe_name: &str, title: &str) -> Option<u64> {
        if hwnd_hint != 0 && self.windows.iter().any(|w| w.hwnd == hwnd_hint) {
            return Some(hwnd_hint);
        }
        if !exe_name.is_empty() {
            if let Some(w) = self
                .windows
                .iter()
                .find(|w| w.exe_name.eq_ignore_ascii_case(exe_name) && w.title == title)
            {
                return Some(w.hwnd);
            }
            if let Some(w) = self
                .windows
                .iter()
                .find(|w| w.exe_name.eq_ignore_ascii_case(exe_name))
            {
                return Some(w.hwnd);
            }
        }
        self.windows
            .iter()
            .find(|w| w.title == title)
            .map(|w| w.hwnd)
    }
}

impl Default for CaptureManager {
    fn default() -> Self {
        Self::new()
    }
}

fn text_signature(
    content: &str,
    font_size: u32,
    color: [u8; 4],
    bg_color: [u8; 4],
    bold: bool,
) -> String {
    format!("{font_size}|{bold}|{color:?}|{bg_color:?}|{content}")
}
