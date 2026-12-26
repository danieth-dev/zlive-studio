use std::collections::HashSet;

use windows::Win32::Devices::FunctionDiscovery::PKEY_Device_FriendlyName;
use windows::Win32::Foundation::CloseHandle;
use windows::Win32::Media::Audio::{
    DEVICE_STATE_ACTIVE, IAudioSessionControl2, IAudioSessionManager2, IMMDeviceEnumerator,
    MMDeviceEnumerator, eCapture, eConsole, eRender,
};
use windows::Win32::System::Com::{
    CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree, STGM_READ,
};
use windows::Win32::System::Threading::{
    GetCurrentProcessId, OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
    QueryFullProcessImageNameW,
};
use windows::core::{Interface, PWSTR};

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
    // SAFETY: Standard Core Audio session enumeration on the default render device on a dedicated MTA thread.
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let Ok(enumerator): windows::core::Result<IMMDeviceEnumerator> =
            CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)
        else {
            return apps;
        };
        let Ok(device) = enumerator.GetDefaultAudioEndpoint(eRender, eConsole) else {
            return apps;
        };
        let Ok(mgr): windows::core::Result<IAudioSessionManager2> =
            device.Activate(CLSCTX_ALL, None)
        else {
            return apps;
        };
        let Ok(session_enum) = mgr.GetSessionEnumerator() else {
            return apps;
        };
        let Ok(count) = session_enum.GetCount() else {
            return apps;
        };
        let self_pid = GetCurrentProcessId();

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
            if pid == 0 || pid == self_pid {
                continue;
            }
            let Some(exe_name) = query_exe_basename(pid) else {
                continue;
            };
            let key = exe_name.to_ascii_lowercase();
            if !seen_exes.insert(key) {
                continue;
            }
            let friendly = exe_name
                .strip_suffix(".exe")
                .or_else(|| exe_name.strip_suffix(".EXE"))
                .unwrap_or(&exe_name)
                .to_string();
            apps.push(AudioAppInfo {
                pid,
                exe_name,
                display_name: friendly,
            });
        }
    }
    apps.sort_by_key(|a| a.display_name.to_ascii_lowercase());
    apps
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
