use std::ffi::c_void;
use std::mem::size_of;
use std::sync::atomic::{AtomicIsize, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread::{self, JoinHandle};

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Shell::{
    NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY, NOTIFYICONDATAW,
    Shell_NotifyIconW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreateIconFromResourceEx, CreatePopupMenu, CreateWindowExW, DefWindowProcW,
    DestroyIcon, DestroyMenu, DestroyWindow, DispatchMessageW, GetCursorPos, GetMessageW,
    GetWindowLongPtrW, HICON, LR_DEFAULTCOLOR, MF_GRAYED, MF_SEPARATOR, MF_STRING, MSG,
    PostMessageW, PostQuitMessage, RegisterClassW, SetForegroundWindow, SetWindowLongPtrW,
    TPM_BOTTOMALIGN, TPM_LEFTALIGN, TPM_RETURNCMD, TPM_RIGHTBUTTON, TrackPopupMenu,
    TranslateMessage, USER_DEFAULT_SCREEN_DPI, WINDOW_EX_STYLE, WM_APP, WM_CLOSE, WM_DESTROY,
    WM_LBUTTONUP, WM_NCCREATE, WM_RBUTTONUP, WNDCLASSW, WS_OVERLAPPED,
};
use windows::core::{PCWSTR, w};

const WM_TRAY_CALLBACK: u32 = WM_APP + 1;
const WM_TRAY_UPDATE_TIP: u32 = WM_APP + 2;
const TRAY_ICON_ID: u32 = 1;

const ID_TOGGLE_VISIBILITY: usize = 1001;
const ID_SAVE_CLIP: usize = 1002;
const ID_TOGGLE_MIC: usize = 1003;
const ID_STOP_STREAM: usize = 1004;
const ID_STOP_RECORD: usize = 1005;
const ID_EXIT: usize = 1006;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayCommand {
    ToggleVisibility,
    SaveReplayClip,
    ToggleMuteMic,
    StopStreaming,
    StopRecording,
    Exit,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrayMenuState {
    pub visible: bool,
    pub streaming: bool,
    pub recording: bool,
    pub replay_active: bool,
    pub mic_muted: bool,
    pub tooltip: String,
}

impl Default for TrayMenuState {
    fn default() -> Self {
        Self {
            visible: true,
            streaming: false,
            recording: false,
            replay_active: false,
            mic_muted: false,
            tooltip: "ZLive Studio".to_string(),
        }
    }
}

struct TrayWindowCtx {
    tx: mpsc::Sender<TrayCommand>,
    state: Arc<Mutex<TrayMenuState>>,
    icon: HICON,
    nid_added: bool,
}

/// RAII Windows System Tray icon running on a dedicated message-only Win32 thread.
pub struct TrayIcon {
    rx: mpsc::Receiver<TrayCommand>,
    state: Arc<Mutex<TrayMenuState>>,
    hwnd_raw: Arc<AtomicIsize>,
    join: Option<JoinHandle<()>>,
}

impl TrayIcon {
    pub fn start(icon_png: &'static [u8], initial_state: TrayMenuState) -> Option<Self> {
        let (tx, rx) = mpsc::channel();
        let state = Arc::new(Mutex::new(initial_state));
        let hwnd_raw = Arc::new(AtomicIsize::new(0));
        let (ready_tx, ready_rx) = mpsc::sync_channel::<bool>(1);

        let state_bg = Arc::clone(&state);
        let hwnd_bg = Arc::clone(&hwnd_raw);

        let join = thread::Builder::new()
            .name("zlive-tray".to_string())
            .spawn(move || {
                tray_thread_main(icon_png, tx, state_bg, hwnd_bg, ready_tx);
            })
            .ok()?;

        if ready_rx.recv().ok() != Some(true) {
            let _ = join.join();
            return None;
        }

        Some(Self {
            rx,
            state,
            hwnd_raw,
            join: Some(join),
        })
    }

    pub fn try_recv(&self) -> Option<TrayCommand> {
        self.rx.try_recv().ok()
    }

    pub fn update_state(&self, next: TrayMenuState) {
        let changed = if let Ok(mut guard) = self.state.lock() {
            if *guard == next {
                false
            } else {
                *guard = next;
                true
            }
        } else {
            false
        };
        if changed {
            let raw = self.hwnd_raw.load(Ordering::Acquire);
            if raw != 0 {
                // SAFETY: `raw` is a live tray window HWND until `Drop` posts `WM_CLOSE`.
                unsafe {
                    let _ = PostMessageW(
                        Some(HWND(raw as *mut c_void)),
                        WM_TRAY_UPDATE_TIP,
                        WPARAM(0),
                        LPARAM(0),
                    );
                }
            }
        }
    }
}

impl Drop for TrayIcon {
    fn drop(&mut self) {
        let raw = self.hwnd_raw.swap(0, Ordering::AcqRel);
        if raw != 0 {
            // SAFETY: Signals the dedicated tray thread to remove the icon and exit its message loop.
            unsafe {
                let _ = PostMessageW(
                    Some(HWND(raw as *mut c_void)),
                    WM_CLOSE,
                    WPARAM(0),
                    LPARAM(0),
                );
            }
        }
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }
}

fn to_wide_null(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn write_tip(dst: &mut [u16; 128], tip: &str) {
    dst.fill(0);
    for (slot, ch) in dst.iter_mut().take(127).zip(tip.encode_utf16()) {
        *slot = ch;
    }
}

fn make_notify_data(hwnd: HWND, icon: HICON, tip: &str) -> NOTIFYICONDATAW {
    let mut nid = NOTIFYICONDATAW {
        cbSize: size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd,
        uID: TRAY_ICON_ID,
        uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP,
        uCallbackMessage: WM_TRAY_CALLBACK,
        hIcon: icon,
        ..Default::default()
    };
    write_tip(&mut nid.szTip, tip);
    nid
}

fn tray_thread_main(
    icon_png: &[u8],
    tx: mpsc::Sender<TrayCommand>,
    state: Arc<Mutex<TrayMenuState>>,
    hwnd_out: Arc<AtomicIsize>,
    ready_tx: mpsc::SyncSender<bool>,
) {
    // SAFETY: Standard Win32 window class registration, icon creation, and message loop on this thread.
    unsafe {
        let Ok(hinstance) = GetModuleHandleW(None) else {
            let _ = ready_tx.send(false);
            return;
        };
        let class_name = w!("ZLiveStudioTrayWindow");
        let wc = WNDCLASSW {
            lpfnWndProc: Some(tray_wndproc),
            hInstance: hinstance.into(),
            lpszClassName: class_name,
            ..Default::default()
        };
        RegisterClassW(&wc);

        let icon = CreateIconFromResourceEx(
            icon_png,
            true,
            0x0003_0000,
            USER_DEFAULT_SCREEN_DPI as i32 / 3,
            USER_DEFAULT_SCREEN_DPI as i32 / 3,
            LR_DEFAULTCOLOR,
        )
        .unwrap_or_default();

        let initial_tip = state
            .lock()
            .map(|g| g.tooltip.clone())
            .unwrap_or_else(|_| "ZLive Studio".to_string());

        let ctx = Box::new(TrayWindowCtx {
            tx,
            state,
            icon,
            nid_added: false,
        });
        let ctx_ptr = Box::into_raw(ctx);

        let hwnd = match CreateWindowExW(
            WINDOW_EX_STYLE(0),
            class_name,
            w!("ZLiveTray"),
            WS_OVERLAPPED,
            0,
            0,
            0,
            0,
            None,
            None,
            Some(hinstance.into()),
            Some(ctx_ptr.cast()),
        ) {
            Ok(h) if !h.0.is_null() => h,
            _ => {
                let boxed = Box::from_raw(ctx_ptr);
                if !boxed.icon.is_invalid() {
                    let _ = DestroyIcon(boxed.icon);
                }
                let _ = ready_tx.send(false);
                return;
            }
        };

        let nid = make_notify_data(hwnd, icon, &initial_tip);
        let added = Shell_NotifyIconW(NIM_ADD, &nid).as_bool();
        if added {
            (*ctx_ptr).nid_added = true;
        }
        hwnd_out.store(hwnd.0 as isize, Ordering::Release);
        let _ = ready_tx.send(added);

        if !added {
            let _ = DestroyWindow(hwnd);
            return;
        }

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}

unsafe extern "system" fn tray_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    // SAFETY: Standard Win32 window procedure managing `TrayWindowCtx` pointer stored in `GWLP_USERDATA`.
    unsafe {
        if msg == WM_NCCREATE {
            let cs = lparam.0 as *const windows::Win32::UI::WindowsAndMessaging::CREATESTRUCTW;
            if !cs.is_null() {
                SetWindowLongPtrW(
                    hwnd,
                    windows::Win32::UI::WindowsAndMessaging::GWLP_USERDATA,
                    (*cs).lpCreateParams as isize,
                );
            }
            return DefWindowProcW(hwnd, msg, wparam, lparam);
        }

        let ptr = GetWindowLongPtrW(
            hwnd,
            windows::Win32::UI::WindowsAndMessaging::GWLP_USERDATA,
        ) as *mut TrayWindowCtx;
        if ptr.is_null() {
            return DefWindowProcW(hwnd, msg, wparam, lparam);
        }
        let ctx = &mut *ptr;

        match msg {
            WM_TRAY_CALLBACK => {
                let event = (lparam.0 as u32) & 0xFFFF;
                if event == WM_LBUTTONUP {
                    let _ = ctx.tx.send(TrayCommand::ToggleVisibility);
                } else if event == WM_RBUTTONUP {
                    show_tray_context_menu(hwnd, ctx);
                }
                LRESULT(0)
            }
            WM_TRAY_UPDATE_TIP => {
                if ctx.nid_added
                    && let Ok(guard) = ctx.state.lock()
                {
                    let nid = make_notify_data(hwnd, ctx.icon, &guard.tooltip);
                    let _ = Shell_NotifyIconW(NIM_MODIFY, &nid);
                }
                LRESULT(0)
            }
            WM_CLOSE => {
                let _ = DestroyWindow(hwnd);
                LRESULT(0)
            }
            WM_DESTROY => {
                if ctx.nid_added {
                    let nid = make_notify_data(hwnd, ctx.icon, "");
                    let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
                    ctx.nid_added = false;
                }
                if !ctx.icon.is_invalid() {
                    let _ = DestroyIcon(ctx.icon);
                }
                SetWindowLongPtrW(
                    hwnd,
                    windows::Win32::UI::WindowsAndMessaging::GWLP_USERDATA,
                    0,
                );
                drop(Box::from_raw(ptr));
                PostQuitMessage(0);
                LRESULT(0)
            }
            _ => DefWindowProcW(hwnd, msg, wparam, lparam),
        }
    }
}

unsafe fn show_tray_context_menu(hwnd: HWND, ctx: &TrayWindowCtx) {
    let snapshot = ctx
        .state
        .lock()
        .map(|g| g.clone())
        .unwrap_or_default();

    // SAFETY: Creates and shows a native Win32 popup menu and destroys it immediately afterward.
    unsafe {
        let Ok(menu) = CreatePopupMenu() else {
            return;
        };

        let toggle_label = to_wide_null(if snapshot.visible {
            "Ocultar ZLive Studio"
        } else {
            "Mostrar ZLive Studio"
        });
        let _ = AppendMenuW(
            menu,
            MF_STRING,
            ID_TOGGLE_VISIBILITY,
            PCWSTR(toggle_label.as_ptr()),
        );

        let clip_flags = if snapshot.replay_active {
            MF_STRING
        } else {
            MF_STRING | MF_GRAYED
        };
        let clip_label = to_wide_null("Guardar Clip");
        let _ = AppendMenuW(menu, clip_flags, ID_SAVE_CLIP, PCWSTR(clip_label.as_ptr()));

        let mic_label = to_wide_null(if snapshot.mic_muted {
            "Activar micrófono"
        } else {
            "Silenciar micrófono"
        });
        let _ = AppendMenuW(menu, MF_STRING, ID_TOGGLE_MIC, PCWSTR(mic_label.as_ptr()));

        if snapshot.streaming {
            let stop_stream = to_wide_null("Detener directo");
            let _ = AppendMenuW(
                menu,
                MF_STRING,
                ID_STOP_STREAM,
                PCWSTR(stop_stream.as_ptr()),
            );
        }
        if snapshot.recording {
            let stop_rec = to_wide_null("Detener grabación");
            let _ = AppendMenuW(menu, MF_STRING, ID_STOP_RECORD, PCWSTR(stop_rec.as_ptr()));
        }

        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
        let exit_label = to_wide_null("Salir");
        let _ = AppendMenuW(menu, MF_STRING, ID_EXIT, PCWSTR(exit_label.as_ptr()));

        let mut pt = POINT::default();
        let _ = GetCursorPos(&mut pt);
        let _ = SetForegroundWindow(hwnd);
        let cmd = TrackPopupMenu(
            menu,
            TPM_RETURNCMD | TPM_RIGHTBUTTON | TPM_LEFTALIGN | TPM_BOTTOMALIGN,
            pt.x,
            pt.y,
            Some(0),
            hwnd,
            None,
        );
        let _ = DestroyMenu(menu);

        let action = match cmd.0 as usize {
            ID_TOGGLE_VISIBILITY => Some(TrayCommand::ToggleVisibility),
            ID_SAVE_CLIP => Some(TrayCommand::SaveReplayClip),
            ID_TOGGLE_MIC => Some(TrayCommand::ToggleMuteMic),
            ID_STOP_STREAM => Some(TrayCommand::StopStreaming),
            ID_STOP_RECORD => Some(TrayCommand::StopRecording),
            ID_EXIT => Some(TrayCommand::Exit),
            _ => None,
        };
        if let Some(a) = action {
            let _ = ctx.tx.send(a);
        }
    }
}
