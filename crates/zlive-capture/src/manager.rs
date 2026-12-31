use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use tracing::warn;
use windows::Win32::Graphics::Direct3D11::ID3D11ShaderResourceView;
use zlive_core::{Layer, SourceKind};
use zlive_gpu::GpuContext;

use crate::enumerate::{
    DisplayInfo, WindowInfo, enumerate_displays, enumerate_windows, foreground_window_hwnd,
};
use crate::image_source::GpuImage;
use crate::spout2::{SpoutReceiver, enumerate_spout_senders};
use crate::text_source::GpuTextTexture;
use crate::webcam::{WebcamCapture, WebcamInfo, enumerate_webcams};
use crate::wgc::WgcCapture;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum CaptureKey {
    Display(String),
    Window(u64),
}

enum AsyncRefreshResult {
    All {
        displays: Vec<DisplayInfo>,
        windows: Vec<WindowInfo>,
        webcams: Vec<WebcamInfo>,
        spouts: Vec<String>,
    },
    Windows {
        windows: Vec<WindowInfo>,
        spouts: Vec<String>,
    },
}

/// Manages active zero-copy WGC sessions and VRAM-cached image overlays for the active scene,
/// automatically stopping unused sessions so idle GPU/CPU overhead stays near zero.
pub struct CaptureManager {
    displays: Vec<DisplayInfo>,
    windows: Vec<WindowInfo>,
    webcams: Vec<WebcamInfo>,
    spouts: Vec<String>,
    last_window_refresh: Instant,
    refresh_tx: mpsc::Sender<AsyncRefreshResult>,
    refresh_rx: mpsc::Receiver<AsyncRefreshResult>,
    sources_refresh_in_flight: Arc<AtomicBool>,
    windows_refresh_in_flight: Arc<AtomicBool>,
    wgc_sessions: HashMap<CaptureKey, WgcCapture>,
    failed_retry_at: HashMap<CaptureKey, Instant>,
    foreground_hwnd: u64,
    sticky_group_hwnds: HashMap<String, u64>,
    webcam_sessions: HashMap<String, WebcamCapture>,
    failed_webcams: HashMap<String, Instant>,
    spout_sessions: HashMap<String, SpoutReceiver>,
    failed_spouts: HashMap<String, Instant>,
    images: HashMap<String, GpuImage>,
    failed_images: HashSet<String>,
    text_textures: HashMap<String, GpuTextTexture>,
}

impl CaptureManager {
    pub fn new() -> Self {
        let (refresh_tx, refresh_rx) = mpsc::channel();
        Self {
            displays: enumerate_displays(),
            windows: enumerate_windows(),
            webcams: enumerate_webcams(),
            spouts: enumerate_spout_senders(),
            last_window_refresh: Instant::now(),
            refresh_tx,
            refresh_rx,
            sources_refresh_in_flight: Arc::new(AtomicBool::new(false)),
            windows_refresh_in_flight: Arc::new(AtomicBool::new(false)),
            wgc_sessions: HashMap::new(),
            failed_retry_at: HashMap::new(),
            foreground_hwnd: 0,
            sticky_group_hwnds: HashMap::new(),
            webcam_sessions: HashMap::new(),
            failed_webcams: HashMap::new(),
            spout_sessions: HashMap::new(),
            failed_spouts: HashMap::new(),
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

    pub fn spouts(&self) -> &[String] {
        &self.spouts
    }

    pub fn refresh_sources(&mut self) {
        self.displays = enumerate_displays();
        self.windows = enumerate_windows();
        self.webcams = enumerate_webcams();
        self.spouts = enumerate_spout_senders();
        self.last_window_refresh = Instant::now();
        self.failed_retry_at.clear();
        self.failed_webcams.clear();
        self.failed_spouts.clear();
    }

    /// Triggers an asynchronous enumeration of displays, windows, and webcams on a worker thread
    /// so the real-time compositor/encoder loop never stalls on Win32 or Media Foundation calls.
    pub fn request_refresh_sources(&mut self) {
        self.failed_retry_at.clear();
        self.failed_webcams.clear();
        self.failed_spouts.clear();
        if self
            .sources_refresh_in_flight
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return;
        }
        let tx = self.refresh_tx.clone();
        let flag = Arc::clone(&self.sources_refresh_in_flight);
        let spawned = thread::Builder::new()
            .name("zlive-cap-refresh".to_string())
            .spawn(move || {
                let displays = enumerate_displays();
                let windows = enumerate_windows();
                let webcams = enumerate_webcams();
                let spouts = enumerate_spout_senders();
                let _ = tx.send(AsyncRefreshResult::All {
                    displays,
                    windows,
                    webcams,
                    spouts,
                });
                flag.store(false, Ordering::Release);
            });
        if spawned.is_err() {
            self.sources_refresh_in_flight
                .store(false, Ordering::Release);
        }
    }

    fn request_refresh_windows(&mut self) {
        if self
            .windows_refresh_in_flight
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return;
        }
        let tx = self.refresh_tx.clone();
        let flag = Arc::clone(&self.windows_refresh_in_flight);
        let spawned = thread::Builder::new()
            .name("zlive-win-refresh".to_string())
            .spawn(move || {
                let windows = enumerate_windows();
                let spouts = enumerate_spout_senders();
                let _ = tx.send(AsyncRefreshResult::Windows { windows, spouts });
                flag.store(false, Ordering::Release);
            });
        if spawned.is_err() {
            self.windows_refresh_in_flight
                .store(false, Ordering::Release);
        }
    }

    /// Applies any completed background source enumeration results without blocking.
    /// Returns `true` if `displays`, `windows`, or `webcams` were updated.
    pub fn poll_async_refreshes(&mut self) -> bool {
        let mut updated = false;
        while let Ok(res) = self.refresh_rx.try_recv() {
            match res {
                AsyncRefreshResult::All {
                    displays,
                    windows,
                    webcams,
                    spouts,
                } => {
                    self.displays = displays;
                    self.windows = windows;
                    self.webcams = webcams;
                    self.spouts = spouts;
                    self.last_window_refresh = Instant::now();
                    updated = true;
                }
                AsyncRefreshResult::Windows { windows, spouts } => {
                    self.windows = windows;
                    self.spouts = spouts;
                    self.last_window_refresh = Instant::now();
                    updated = true;
                }
            }
        }
        updated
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
        self.poll_async_refreshes();
        if self.last_window_refresh.elapsed() >= Duration::from_secs(3) {
            self.last_window_refresh = Instant::now();
            self.request_refresh_windows();
        }

        let now = Instant::now();
        self.foreground_hwnd = foreground_window_hwnd();
        let mut needed_keys = HashSet::new();
        let mut active_group_sigs = HashSet::new();
        let mut needed_webcams = HashSet::new();
        let mut needed_spouts = HashSet::new();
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
                    ..
                } => {
                    if let Some(hwnd) = self.resolve_window_hwnd(*hwnd_hint, exe_name, title) {
                        self.ensure_window_wgc(gpu, hwnd, title, &mut needed_keys, now);
                    }
                }
                SourceKind::WindowGroup { exe_names, .. } => {
                    let sig = group_signature(exe_names);
                    active_group_sigs.insert(sig.clone());
                    if let Some(hwnd) = self.resolve_window_group_hwnd(exe_names) {
                        self.sticky_group_hwnds.insert(sig, hwnd);
                        self.ensure_window_wgc(gpu, hwnd, "Grupo de apps", &mut needed_keys, now);
                    } else {
                        self.sticky_group_hwnds.remove(&sig);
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
                SourceKind::Spout2 { sender_name, .. } => {
                    if sender_name.trim().is_empty() {
                        continue;
                    }
                    needed_spouts.insert(sender_name.clone());
                    if !self.spout_sessions.contains_key(sender_name)
                        && self
                            .failed_spouts
                            .get(sender_name)
                            .is_none_or(|&t| now >= t)
                    {
                        match SpoutReceiver::connect(gpu, sender_name.clone()) {
                            Ok(cap) => {
                                self.spout_sessions.insert(sender_name.clone(), cap);
                                self.failed_spouts.remove(sender_name);
                            }
                            Err(err) => {
                                warn!("Spout2 connect failed for '{sender_name}': {err:#}");
                                self.failed_spouts
                                    .insert(sender_name.clone(), now + Duration::from_secs(1));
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
        self.sticky_group_hwnds
            .retain(|sig, _| active_group_sigs.contains(sig));
        self.webcam_sessions
            .retain(|id, _| needed_webcams.contains(id));
        self.spout_sessions
            .retain(|name, _| needed_spouts.contains(name));
        self.text_textures
            .retain(|sig, _| needed_text_sigs.contains(sig));

        for cap in self.wgc_sessions.values_mut() {
            cap.poll_latest_frame(gpu);
        }
        for cam in self.webcam_sessions.values_mut() {
            cam.poll_latest_frame(gpu);
        }
        for spout in self.spout_sessions.values_mut() {
            spout.poll_latest_frame(gpu);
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
                ..
            } => self.window_size(self.resolve_window_hwnd(*hwnd_hint, exe_name, title)),
            SourceKind::WindowGroup { exe_names, .. } => {
                self.window_size(self.resolve_window_group_hwnd(exe_names))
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
            SourceKind::Spout2 { sender_name, .. } => self
                .spout_sessions
                .get(sender_name)
                .filter(|c| c.srv().is_some())
                .map(|c| c.size_f32()),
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
                use_alpha,
            } => {
                if let Some(hwnd) = self.resolve_window_hwnd(*hwnd_hint, exe_name, title)
                    && let Some(cap) = self.wgc_sessions.get(&CaptureKey::Window(hwnd))
                    && let Some(srv) = cap.srv()
                {
                    return (Some(srv), cap.size_f32(), *use_alpha);
                }
                (None, fallback_size, *use_alpha)
            }
            SourceKind::WindowGroup {
                exe_names,
                use_alpha,
            } => {
                if let Some(hwnd) = self.resolve_window_group_hwnd(exe_names)
                    && let Some(cap) = self.wgc_sessions.get(&CaptureKey::Window(hwnd))
                    && let Some(srv) = cap.srv()
                {
                    return (Some(srv), cap.size_f32(), *use_alpha);
                }
                (None, fallback_size, *use_alpha)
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
            SourceKind::Spout2 {
                sender_name,
                use_alpha,
            } => {
                if let Some(cap) = self.spout_sessions.get(sender_name)
                    && let Some(srv) = cap.srv()
                {
                    (Some(srv), cap.size_f32(), *use_alpha)
                } else {
                    (None, fallback_size, *use_alpha)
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

    fn ensure_window_wgc(
        &mut self,
        gpu: &GpuContext,
        hwnd: u64,
        label: &str,
        needed_keys: &mut HashSet<CaptureKey>,
        now: Instant,
    ) {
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
                    warn!("WGC window capture failed for '{label}': {err:#}");
                    self.failed_retry_at
                        .insert(key, now + Duration::from_secs(2));
                }
            }
        }
    }

    fn window_size(&self, hwnd: Option<u64>) -> Option<[f32; 2]> {
        let hwnd = hwnd?;
        if let Some(cap) = self.wgc_sessions.get(&CaptureKey::Window(hwnd))
            && cap.srv().is_some()
        {
            return Some(cap.size_f32());
        }
        self.windows
            .iter()
            .find(|w| w.hwnd == hwnd)
            .map(|win| [win.width.max(1) as f32, win.height.max(1) as f32])
    }

    fn resolve_window_group_hwnd(&self, exe_names: &[String]) -> Option<u64> {
        if exe_names.is_empty() {
            return None;
        }
        let matches_exe = |win: &WindowInfo| -> Option<usize> {
            if win.exe_name.is_empty() {
                return None;
            }
            exe_names
                .iter()
                .position(|e| e.eq_ignore_ascii_case(&win.exe_name))
        };

        if self.foreground_hwnd != 0
            && let Some(fg) = self.windows.iter().find(|w| w.hwnd == self.foreground_hwnd)
            && matches_exe(fg).is_some()
        {
            return Some(fg.hwnd);
        }

        let sig = group_signature(exe_names);
        if let Some(&sticky) = self.sticky_group_hwnds.get(&sig)
            && let Some(win) = self.windows.iter().find(|w| w.hwnd == sticky)
            && matches_exe(win).is_some()
        {
            return Some(win.hwnd);
        }

        self.windows
            .iter()
            .filter_map(|w| matches_exe(w).map(|idx| (w, idx)))
            .max_by_key(|(w, idx)| {
                let area = u64::from(w.width) * u64::from(w.height);
                (!w.minimized, std::cmp::Reverse(*idx), area)
            })
            .map(|(w, _)| w.hwnd)
    }
}

fn group_signature(exe_names: &[String]) -> String {
    exe_names
        .iter()
        .map(|s| s.to_ascii_lowercase())
        .collect::<Vec<_>>()
        .join(",")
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

#[cfg(test)]
mod tests {
    use super::*;

    fn win(hwnd: u64, exe: &str, w: u32, h: u32, minimized: bool) -> WindowInfo {
        WindowInfo {
            hwnd,
            title: exe.to_string(),
            exe_name: exe.to_string(),
            pid: hwnd as u32,
            width: w,
            height: h,
            minimized,
        }
    }

    #[test]
    fn window_group_resolution_prioritizes_foreground_then_sticky_then_order_and_size() {
        let mut mgr = CaptureManager::new();
        mgr.windows = vec![
            win(10, "launcher.exe", 800, 600, false),
            win(20, "game_b.exe", 1920, 1080, false),
            win(21, "game_a.exe", 640, 480, false),
            win(22, "game_a.exe", 2560, 1440, false),
            win(30, "minimized.exe", 1920, 1080, true),
        ];

        let group = vec![
            "minimized.exe".to_string(),
            "game_a.exe".to_string(),
            "game_b.exe".to_string(),
        ];

        // 1. No foreground/sticky: non-minimized beats minimized, then group order, then largest area.
        assert_eq!(mgr.resolve_window_group_hwnd(&group), Some(22));

        // 2. Foreground window in group wins immediately.
        mgr.foreground_hwnd = 20;
        assert_eq!(mgr.resolve_window_group_hwnd(&group), Some(20));

        // 3. Sticky window is preserved when foreground moves outside the group (e.g. Discord).
        mgr.sticky_group_hwnds.insert(group_signature(&group), 20);
        mgr.foreground_hwnd = 999;
        assert_eq!(mgr.resolve_window_group_hwnd(&group), Some(20));
    }
}
