use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use tracing::{debug, warn};
use windows::Win32::System::Diagnostics::Debug::Beep;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    HOT_KEY_MODIFIERS, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, MOD_SHIFT, RegisterHotKey,
    UnregisterHotKey,
};
use windows::Win32::UI::WindowsAndMessaging::{MSG, PM_REMOVE, PeekMessageW, WM_HOTKEY};
use zlive_core::{HotkeyAction, HotkeyBinding, HotkeysConfig};

/// Anti-cheat-safe Windows Global Hotkey Manager using the official Win32 `RegisterHotKey` API
/// (no global `WH_KEYBOARD_LL` hooks, 100% compatible with Vanguard / Easy Anti-Cheat).
pub struct GlobalHotkeyManager {
    desired: Arc<Mutex<Option<HotkeysConfig>>>,
    events_rx: mpsc::Receiver<HotkeyAction>,
    stop: Arc<AtomicBool>,
    join: Option<JoinHandle<()>>,
}

impl GlobalHotkeyManager {
    pub fn start(initial: HotkeysConfig) -> Self {
        let desired = Arc::new(Mutex::new(Some(initial)));
        let (events_tx, events_rx) = mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));

        let desired_bg = Arc::clone(&desired);
        let stop_bg = Arc::clone(&stop);

        let join = thread::Builder::new()
            .name("zlive-hotkeys".to_string())
            .spawn(move || {
                hotkey_thread_loop(desired_bg, events_tx, stop_bg);
            })
            .ok();

        Self {
            desired,
            events_rx,
            stop,
            join,
        }
    }

    pub fn update(&self, cfg: HotkeysConfig) {
        if let Ok(mut g) = self.desired.lock() {
            *g = Some(cfg);
        }
    }

    pub fn poll_events(&self) -> Vec<HotkeyAction> {
        let mut out = Vec::new();
        while let Ok(ev) = self.events_rx.try_recv() {
            out.push(ev);
        }
        out
    }
}

impl Drop for GlobalHotkeyManager {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(j) = self.join.take() {
            let _ = j.join();
        }
    }
}

/// Plays a short, non-blocking confirmation tone so the streamer knows a Clip was saved or
/// the microphone was muted/unmuted without Alt-Tabbing out of fullscreen games.
pub fn play_hotkey_cue(high_pitch: bool) {
    let freq = if high_pitch { 880 } else { 520 };
    let _ = thread::Builder::new()
        .name("zlive-hotkey-beep".to_string())
        .spawn(move || {
            // SAFETY: Win32 `Beep` plays a simple tone on the default audio device.
            unsafe {
                let _ = Beep(freq, 55);
            }
        });
}

fn modifiers_for(b: HotkeyBinding) -> HOT_KEY_MODIFIERS {
    let mut m = MOD_NOREPEAT;
    if b.ctrl {
        m |= MOD_CONTROL;
    }
    if b.alt {
        m |= MOD_ALT;
    }
    if b.shift {
        m |= MOD_SHIFT;
    }
    m
}

fn hotkey_thread_loop(
    desired: Arc<Mutex<Option<HotkeysConfig>>>,
    events_tx: mpsc::Sender<HotkeyAction>,
    stop: Arc<AtomicBool>,
) {
    let mut registered_ids: Vec<i32> = Vec::new();

    while !stop.load(Ordering::Relaxed) {
        if let Ok(mut g) = desired.lock()
            && let Some(new_cfg) = g.take()
        {
            // Unregister previous bindings before registering updated ones.
            for id in registered_ids.drain(..) {
                // SAFETY: Unregisters a hotkey previously registered on this thread.
                unsafe {
                    let _ = UnregisterHotKey(None, id);
                }
            }
            if new_cfg.enabled {
                for action in HotkeyAction::ALL {
                    if let Some(binding) = new_cfg.get(action) {
                        let id = action.id();
                        let mods = modifiers_for(binding);
                        // SAFETY: Registers thread-owned Win32 global hotkey.
                        let ok = unsafe { RegisterHotKey(None, id, mods, binding.vk) };
                        match ok {
                            Ok(()) => {
                                registered_ids.push(id);
                                debug!(
                                    action = action.label(),
                                    keys = %binding.display_label(),
                                    "Registered global hotkey"
                                );
                            }
                            Err(err) => {
                                warn!(
                                    action = action.label(),
                                    keys = %binding.display_label(),
                                    "Could not register global hotkey (may be in use): {err}"
                                );
                            }
                        }
                    }
                }
            }
        }

        // Drain any pending WM_HOTKEY messages on this thread's message queue.
        let mut msg = MSG::default();
        // SAFETY: Reads messages belonging to this thread's message queue.
        while unsafe { PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() } {
            if msg.message == WM_HOTKEY
                && let Some(action) = HotkeyAction::from_id(msg.wParam.0 as i32)
            {
                let _ = events_tx.send(action);
            }
        }

        thread::sleep(Duration::from_millis(20));
    }

    for id in registered_ids.drain(..) {
        // SAFETY: Cleanly unregisters all hotkeys owned by this thread on shutdown.
        unsafe {
            let _ = UnregisterHotKey(None, id);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn global_hotkey_manager_lifecycle_starts_updates_and_drops_cleanly() {
        let mgr = GlobalHotkeyManager::start(HotkeysConfig {
            enabled: false,
            ..HotkeysConfig::default()
        });
        mgr.update(HotkeysConfig::default());
        thread::sleep(Duration::from_millis(40));
        assert!(mgr.poll_events().is_empty());
        drop(mgr);
    }
}
