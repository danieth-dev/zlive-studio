use std::net::TcpStream;
use std::os::windows::io::AsRawSocket;

use windows::Win32::Foundation::{CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HANDLE};
use windows::Win32::Networking::WinSock::{SO_SNDBUF, SOCKET, SOL_SOCKET, setsockopt};
use windows::Win32::System::Console::{ATTACH_PARENT_PROCESS, AttachConsole};
use windows::Win32::System::Threading::{
    CreateMutexW, GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_BELOW_NORMAL,
    THREAD_PRIORITY_HIGHEST,
};
use windows::Win32::UI::WindowsAndMessaging::{
    FindWindowW, SW_RESTORE, SW_SHOW, SetForegroundWindow, ShowWindow,
};
use windows::core::PCWSTR;

/// Attaches the process to its parent console (if any) so a `windows_subsystem = "windows"`
/// release binary still prints output cleanly when invoked from a terminal with `--selftest*`.
pub fn attach_parent_console() {
    // SAFETY: Standard Win32 call; safely returns false if no parent console exists.
    unsafe {
        let _ = AttachConsole(ATTACH_PARENT_PROCESS);
    }
}

/// Raises the current worker thread to `THREAD_PRIORITY_HIGHEST` so real-time 60 Hz video
/// capture, compositing, and NVENC submission are never preempted by high-FPS games.
pub fn set_current_thread_high_priority() {
    // SAFETY: Standard Win32 call operating strictly on the calling thread's pseudo-handle.
    unsafe {
        let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_HIGHEST);
    }
}

/// Lowers the current worker thread to `THREAD_PRIORITY_BELOW_NORMAL` so background disk I/O
/// and fMP4 fragment flushes never contend with the capture/compositor loop or active games.
pub fn set_current_thread_background_priority() {
    // SAFETY: Standard Win32 call operating strictly on the calling thread's pseudo-handle.
    unsafe {
        let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL);
    }
}

/// Bounds a TCP socket's kernel send buffer (`SO_SNDBUF`) so Windows TCP autotuning cannot
/// silently accumulate multiple seconds of outgoing video ("bufferbloat") during uplink hiccups.
pub fn set_tcp_send_buffer_size(stream: &TcpStream, bytes: usize) {
    let val = (bytes.clamp(16 * 1024, 4 * 1024 * 1024)) as i32;
    let raw = stream.as_raw_socket() as usize;
    // SAFETY: `stream` owns a valid WinSock handle; `val` is a 4-byte `c_int` matching `SO_SNDBUF`.
    unsafe {
        let _ = setsockopt(
            SOCKET(raw),
            SOL_SOCKET,
            SO_SNDBUF,
            Some(&val.to_ne_bytes()),
        );
    }
}

/// Process-lifetime Win32 named mutex preventing multiple concurrent ZLive Studio GUI instances.
pub struct SingleInstanceGuard {
    handle: HANDLE,
}

impl SingleInstanceGuard {
    /// Attempts to acquire the named Win32 mutex. If another instance already holds it,
    /// attempts to restore and focus the existing window matching `existing_window_title`
    /// and returns `None`.
    pub fn acquire(mutex_name: &str, existing_window_title: &str) -> Option<Self> {
        let name_wide: Vec<u16> = mutex_name.encode_utf16().chain(std::iter::once(0)).collect();
        // SAFETY: Creates/opens a named Win32 mutex and checks GetLastError for ERROR_ALREADY_EXISTS.
        unsafe {
            let Ok(handle) = CreateMutexW(None, false, PCWSTR(name_wide.as_ptr())) else {
                // If mutex creation unexpectedly fails, fail open so the user isn't locked out.
                return None;
            };
            if GetLastError() == ERROR_ALREADY_EXISTS {
                let _ = CloseHandle(handle);
                focus_existing_window(existing_window_title);
                return None;
            }
            Some(Self { handle })
        }
    }
}

impl Drop for SingleInstanceGuard {
    fn drop(&mut self) {
        if !self.handle.is_invalid() {
            // SAFETY: Releases the named mutex handle owned by this guard.
            unsafe {
                let _ = CloseHandle(self.handle);
            }
        }
    }
}

fn focus_existing_window(window_title: &str) {
    let title_wide: Vec<u16> = window_title
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    // SAFETY: Standard read/focus lookup for an existing top-level window by exact title.
    unsafe {
        if let Ok(hwnd) = FindWindowW(PCWSTR::null(), PCWSTR(title_wide.as_ptr()))
            && !hwnd.0.is_null()
        {
            let _ = ShowWindow(hwnd, SW_SHOW);
            let _ = ShowWindow(hwnd, SW_RESTORE);
            let _ = SetForegroundWindow(hwnd);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn single_instance_guard_blocks_duplicate_and_releases_on_drop() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let name = format!("Local\\ZLiveTestGuard_{}_{}", std::process::id(), nanos);
        let first = SingleInstanceGuard::acquire(&name, "NonExistentZLiveTestWindow");
        assert!(first.is_some(), "first acquisition must succeed");

        let dup = SingleInstanceGuard::acquire(&name, "NonExistentZLiveTestWindow");
        assert!(dup.is_none(), "second concurrent acquisition must be blocked");

        drop(first);

        let reacquired = SingleInstanceGuard::acquire(&name, "NonExistentZLiveTestWindow");
        assert!(reacquired.is_some(), "re-acquisition after drop must succeed");
    }
}
