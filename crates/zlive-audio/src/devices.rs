use std::collections::{HashMap, HashSet};
use std::mem::size_of;

use windows::Win32::Devices::FunctionDiscovery::PKEY_Device_FriendlyName;
use windows::Win32::Foundation::{CloseHandle, HWND, LPARAM};
use windows::Win32::Media::Audio::{
    DEVICE_STATE_ACTIVE, IAudioSessionControl2, IAudioSessionManager2, IMMDevice,
    IMMDeviceEnumerator, MMDeviceEnumerator, eCapture, eCommunications, eConsole, eMultimedia,
    eRender,
};
use windows::Win32::System::Com::{
    CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree, STGM_READ,
};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::Threading::{
    GetCurrentProcessId, OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
    QueryFullProcessImageNameW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GW_OWNER, GWL_EXSTYLE, GetWindow, GetWindowLongW, GetWindowThreadProcessId,
    IsWindowVisible, WS_EX_TOOLWINDOW,
};
use windows::core::{BOOL, Interface, PWSTR};

#[derive(Debug, Clone)]
pub struct AudioDeviceInfo {
    pub id: String,
    pub name: String,
}

#[derive(Debug, Clone)]
pub struct AudioAppInfo {
    pub pid: u32,
    pub exe_name: String,
    pub display_name: String,
    /// `true` when the app currently has a registered WASAPI audio session on an active render device;
    /// `false` when discovered via an open visible window (e.g. silent Chrome or paused Spotify).
    pub has_audio_session: bool,
}

/// Lists active Windows microphone/capture endpoints (`DEVICE_STATE_ACTIVE`) on a scoped MTA thread.
pub fn enumerate_microphones() -> Vec<AudioDeviceInfo> {
    std::thread::spawn(enumerate_microphones_mta)
        .join()
        .unwrap_or_default()
}

fn enumerate_microphones_mta() -> Vec<AudioDeviceInfo> {
    let mut devices = Vec::new();
    // SAFETY: Standard Core Audio capture endpoint enumeration on a dedicated MTA thread.
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let Ok(enumerator): windows::core::Result<IMMDeviceEnumerator> =
            CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)
        else {
            return devices;
        };
        let Ok(collection) = enumerator.EnumAudioEndpoints(eCapture, DEVICE_STATE_ACTIVE) else {
            return devices;
        };
        let Ok(count) = collection.GetCount() else {
            return devices;
        };
        for idx in 0..count {
            let Ok(dev) = collection.Item(idx) else {
                continue;
            };
            let Ok(id_pwstr) = dev.GetId() else {
                continue;
            };
            let id = id_pwstr.to_string().unwrap_or_default();
            CoTaskMemFree(Some(id_pwstr.0.cast()));
            if id.is_empty() {
                continue;
            }
            let name = dev
                .OpenPropertyStore(STGM_READ)
                .ok()
                .and_then(|store| store.GetValue(&PKEY_Device_FriendlyName).ok())
                .map(|prop| prop.to_string())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| format!("Micrófono {}", idx + 1));
            devices.push(AudioDeviceInfo { id, name });
        }
    }
    devices.sort_by_key(|d| d.name.to_ascii_lowercase());
    devices
}

/// Lists currently active Windows applications with audio sessions (games, Discord, Spotify, browsers)
/// via `IAudioSessionManager2` so the user can isolate them with WASAPI Process Loopback.
///
/// Runs COM on a scoped MTA worker thread so callers on an STA GUI thread (`winit` / `OleInitialize`)
/// never get tainted with `COINIT_MULTITHREADED`.
pub fn enumerate_audio_apps() -> Vec<AudioAppInfo> {
    std::thread::spawn(enumerate_audio_apps_mta)
        .join()
        .unwrap_or_default()
}

fn enumerate_audio_apps_mta() -> Vec<AudioAppInfo> {
    let mut apps = Vec::new();
    let mut seen_exes = HashSet::new();
    let proc_map = snapshot_process_parents();
    // SAFETY: Standard Core Audio session enumeration across all active render endpoints
    // on a dedicated MTA thread, plus visible-window fallback for silent/paused apps.
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let self_pid = GetCurrentProcessId();

        if let Ok(enumerator) = CoCreateInstance::<_, IMMDeviceEnumerator>(&MMDeviceEnumerator, None, CLSCTX_ALL) {
            if let Ok(collection) = enumerator.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE)
                && let Ok(count) = collection.GetCount()
            {
                for idx in 0..count {
                    if let Ok(device) = collection.Item(idx) {
                        collect_device_sessions(&device, self_pid, &proc_map, &mut seen_exes, &mut apps);
                    }
                }
            }

            for role in [eConsole, eMultimedia, eCommunications] {
                if let Ok(device) = enumerator.GetDefaultAudioEndpoint(eRender, role) {
                    collect_device_sessions(&device, self_pid, &proc_map, &mut seen_exes, &mut apps);
                }
            }
        }

        collect_visible_window_apps(self_pid, &proc_map, &mut seen_exes, &mut apps);
    }

    apps.sort_by(|a, b| {
        b.has_audio_session
            .cmp(&a.has_audio_session)
            .then_with(|| a.display_name.to_ascii_lowercase().cmp(&b.display_name.to_ascii_lowercase()))
    });
    apps
}

unsafe fn collect_device_sessions(
    device: &IMMDevice,
    self_pid: u32,
    proc_map: &HashMap<u32, (u32, String)>,
    seen_exes: &mut HashSet<String>,
    apps: &mut Vec<AudioAppInfo>,
) {
    // SAFETY: Caller guarantees COM MTA initialization and a valid IMMDevice.
    unsafe {
        let Ok(mgr): windows::core::Result<IAudioSessionManager2> =
            device.Activate(CLSCTX_ALL, None)
        else {
            return;
        };
        let Ok(session_enum) = mgr.GetSessionEnumerator() else {
            return;
        };
        let Ok(count) = session_enum.GetCount() else {
            return;
        };

        for idx in 0..count {
            let Ok(ctrl) = session_enum.GetSession(idx) else {
                continue;
            };
            let Ok(ctrl2) = ctrl.cast::<IAudioSessionControl2>() else {
                continue;
            };
            let Ok(pid) = ctrl2.GetProcessId() else {
                continue;
            };
            push_app_for_pid(pid, self_pid, proc_map, seen_exes, apps, true);
        }
    }
}

fn push_app_for_pid(
    pid: u32,
    self_pid: u32,
    proc_map: &HashMap<u32, (u32, String)>,
    seen_exes: &mut HashSet<String>,
    apps: &mut Vec<AudioAppInfo>,
    has_audio_session: bool,
) {
    if pid == 0 || pid == self_pid {
        return;
    }
    let Some(exe_name) = query_exe_basename(pid) else {
        return;
    };
    let key = exe_name.to_ascii_lowercase();
    if !has_audio_session && is_ignored_shell_exe(&key) {
        return;
    }
    if !seen_exes.insert(key.clone()) {
        return;
    }
    let root_pid = climb_to_root_pid(proc_map, pid, &key);
    let friendly = exe_name
        .strip_suffix(".exe")
        .or_else(|| exe_name.strip_suffix(".EXE"))
        .unwrap_or(&exe_name)
        .to_string();
    apps.push(AudioAppInfo {
        pid: root_pid,
        exe_name,
        display_name: friendly,
        has_audio_session,
    });
}

fn is_ignored_shell_exe(exe_lower: &str) -> bool {
    matches!(
        exe_lower,
        "applicationframehost.exe"
            | "textinputhost.exe"
            | "shellexperiencehost.exe"
            | "searchhost.exe"
            | "startmenuexperiencehost.exe"
            | "systemsettings.exe"
            | "lockapp.exe"
            | "dwm.exe"
    )
}

unsafe fn collect_visible_window_apps(
    self_pid: u32,
    proc_map: &HashMap<u32, (u32, String)>,
    seen_exes: &mut HashSet<String>,
    apps: &mut Vec<AudioAppInfo>,
) {
    struct WindowScanCtx<'a> {
        self_pid: u32,
        proc_map: &'a HashMap<u32, (u32, String)>,
        seen_exes: &'a mut HashSet<String>,
        apps: &'a mut Vec<AudioAppInfo>,
    }

    unsafe extern "system" fn enum_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
        // SAFETY: `lparam` points to `WindowScanCtx` for the synchronous `EnumWindows` call.
        unsafe {
            if !IsWindowVisible(hwnd).as_bool() {
                return BOOL(1);
            }
            if GetWindow(hwnd, GW_OWNER).is_ok() {
                return BOOL(1);
            }
            let ex_style = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32;
            if (ex_style & WS_EX_TOOLWINDOW.0) != 0 {
                return BOOL(1);
            }
            let mut pid = 0u32;
            GetWindowThreadProcessId(hwnd, Some(&mut pid));
            let ctx = &mut *(lparam.0 as *mut WindowScanCtx<'_>);
            push_app_for_pid(pid, ctx.self_pid, ctx.proc_map, ctx.seen_exes, ctx.apps, false);
            BOOL(1)
        }
    }

    let mut ctx = WindowScanCtx {
        self_pid,
        proc_map,
        seen_exes,
        apps,
    };
    // SAFETY: Synchronous window enumeration with stack-pinned `WindowScanCtx`.
    unsafe {
        let _ = EnumWindows(Some(enum_proc), LPARAM(&mut ctx as *mut WindowScanCtx<'_> as isize));
    }
}

/// Builds a snapshot map of `pid -> (parent_pid, exe_basename_lowercase)` so multi-process apps
/// (Discord, Chrome, Spotify, Electron) resolve to their root process for WASAPI Process Tree Loopback.
fn snapshot_process_parents() -> HashMap<u32, (u32, String)> {
    let mut map = HashMap::new();
    // SAFETY: Standard ToolHelp32 process snapshot, closed before returning.
    unsafe {
        let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else {
            return map;
        };
        let mut entry = PROCESSENTRY32W {
            dwSize: size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        if Process32FirstW(snap, &mut entry).is_ok() {
            loop {
                let nul = entry
                    .szExeFile
                    .iter()
                    .position(|&c| c == 0)
                    .unwrap_or(entry.szExeFile.len());
                let exe = String::from_utf16_lossy(&entry.szExeFile[..nul]).to_ascii_lowercase();
                map.insert(entry.th32ProcessID, (entry.th32ParentProcessID, exe));
                if Process32NextW(snap, &mut entry).is_err() {
                    break;
                }
            }
        }
        let _ = CloseHandle(snap);
    }
    map
}

fn climb_to_root_pid(map: &HashMap<u32, (u32, String)>, start_pid: u32, target_exe_lower: &str) -> u32 {
    let mut cur = start_pid;
    for _ in 0..16 {
        let Some(&(parent_pid, _)) = map.get(&cur) else {
            break;
        };
        if parent_pid == 0 || parent_pid == cur {
            break;
        }
        if let Some((_, parent_exe)) = map.get(&parent_pid)
            && parent_exe == target_exe_lower
        {
            cur = parent_pid;
            continue;
        }
        break;
    }
    cur
}

/// Resolves the root process PID for a multi-process executable (e.g. `Discord.exe`) so
/// `PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE` captures voice, notifications, and all child processes.
pub(crate) fn resolve_root_pid_for_exe(pid_hint: u32, exe_name: &str) -> Option<u32> {
    let target = exe_name.to_ascii_lowercase();
    let map = snapshot_process_parents();
    if pid_hint != 0
        && let Some((_, exe)) = map.get(&pid_hint)
        && *exe == target
    {
        return Some(climb_to_root_pid(&map, pid_hint, &target));
    }
    // Fallback: find any live process matching `exe_name` and climb to its root parent.
    let any_pid = map
        .iter()
        .find_map(|(&pid, (_, exe))| (*exe == target).then_some(pid))?;
    Some(climb_to_root_pid(&map, any_pid, &target))
}

/// Resolves the root process PID of the first active executable in `exe_names`.
pub(crate) fn resolve_live_game_pid(exe_names: &[String]) -> Option<u32> {
    if exe_names.is_empty() {
        return None;
    }
    let map = snapshot_process_parents();
    for name in exe_names {
        let target = name.trim().to_ascii_lowercase();
        if target.is_empty() {
            continue;
        }
        if let Some(pid) = map
            .iter()
            .find_map(|(&pid, (_, exe))| (*exe == target).then_some(pid))
        {
            return Some(climb_to_root_pid(&map, pid, &target));
        }
    }
    None
}

pub(crate) fn query_exe_basename(pid: u32) -> Option<String> {
    // SAFETY: Limited read-only process handle queried and closed immediately.
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = vec![0u16; 512];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(
            handle,
            PROCESS_NAME_WIN32,
            PWSTR(buf.as_mut_ptr()),
            &mut len,
        )
        .is_ok();
        let _ = CloseHandle(handle);
        if !ok || len == 0 {
            return None;
        }
        let full = String::from_utf16_lossy(&buf[..len as usize]);
        std::path::Path::new(&full)
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enumerate_audio_apps_completes_quickly() {
        let t0 = std::time::Instant::now();
        let apps = enumerate_audio_apps();
        let elapsed = t0.elapsed();
        eprintln!("enumerate_audio_apps found {} apps in {:?}", apps.len(), elapsed);
        assert!(elapsed < std::time::Duration::from_secs(2));
    }
}
