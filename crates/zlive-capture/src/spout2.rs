use std::ffi::c_void;
use std::mem::size_of;
use std::ptr;

use anyhow::{Context, Result, anyhow};
use windows::Win32::Foundation::{CloseHandle, HANDLE, WAIT_OBJECT_0};
use windows::Win32::Graphics::Direct3D::D3D11_SRV_DIMENSION_TEXTURE2D;
use windows::Win32::Graphics::Direct3D11::{
    D3D11_BIND_SHADER_RESOURCE, D3D11_SHADER_RESOURCE_VIEW_DESC,
    D3D11_SHADER_RESOURCE_VIEW_DESC_0, D3D11_TEX2D_SRV, D3D11_TEXTURE2D_DESC,
    D3D11_USAGE_DEFAULT, ID3D11ShaderResourceView, ID3D11Texture2D,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_FORMAT, DXGI_FORMAT_B8G8R8A8_TYPELESS, DXGI_FORMAT_B8G8R8A8_UNORM,
    DXGI_FORMAT_R8G8B8A8_TYPELESS, DXGI_FORMAT_R8G8B8A8_UNORM, DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Dxgi::IDXGIKeyedMutex;
use windows::Win32::System::Memory::{
    FILE_MAP_READ, MEMORY_MAPPED_VIEW_ADDRESS, MapViewOfFile, OpenFileMappingW, UnmapViewOfFile,
};
use windows::Win32::System::Threading::{
    OpenMutexW, ReleaseMutex, SYNCHRONIZATION_ACCESS_RIGHTS, WaitForSingleObject,
};
use windows::core::{HSTRING, Interface};
use zlive_gpu::GpuContext;

const SPOUT_SENDER_NAMES_MMF: &str = "SpoutSenderNames";
const SPOUT_SENDER_NAMES_MUTEX: &str = "SpoutSenderNames_mutex";
const SPOUT_NAME_LEN: usize = 256;
const SPOUT_MAX_SENDERS_DEFAULT: usize = 64;

/// Binary layout of Spout2 `SharedTextureInfo` in shared memory (280 bytes).
#[repr(C)]
#[derive(Clone, Copy)]
struct SpoutSharedTextureInfo {
    share_handle: u32,
    width: u32,
    height: u32,
    format: u32,
    usage: u32,
    description: [u8; 256],
    partner_id: u32,
}

struct OwnedHandle(HANDLE);

impl Drop for OwnedHandle {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            // SAFETY: Handle was returned by OpenFileMappingW / OpenMutexW.
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }
}

struct MappedView(MEMORY_MAPPED_VIEW_ADDRESS);

impl Drop for MappedView {
    fn drop(&mut self) {
        if !self.0.Value.is_null() {
            // SAFETY: View was returned by MapViewOfFile.
            unsafe {
                let _ = UnmapViewOfFile(self.0);
            }
        }
    }
}

fn open_read_mapping(name: &str, bytes: usize) -> Option<(OwnedHandle, MappedView)> {
    let wname = HSTRING::from(name);
    // SAFETY: Win32 shared memory open + read-only map.
    unsafe {
        let h = OpenFileMappingW(FILE_MAP_READ.0, false, &wname).ok()?;
        let owned = OwnedHandle(h);
        let view = MapViewOfFile(owned.0, FILE_MAP_READ, 0, 0, bytes);
        if view.Value.is_null() {
            return None;
        }
        Some((owned, MappedView(view)))
    }
}

struct NamedMutexGuard(OwnedHandle);

impl Drop for NamedMutexGuard {
    fn drop(&mut self) {
        // SAFETY: Mutex was acquired by `lock_named_mutex`.
        unsafe {
            let _ = ReleaseMutex(self.0.0);
        }
    }
}

fn lock_named_mutex(name: &str, timeout_ms: u32) -> Option<NamedMutexGuard> {
    let wname = HSTRING::from(name);
    // SAFETY: Open existing Win32 named mutex for synchronization (`SYNCHRONIZE` = 0x0010_0000).
    unsafe {
        let h = OpenMutexW(SYNCHRONIZATION_ACCESS_RIGHTS(0x0010_0000), false, &wname).ok()?;
        let wait = WaitForSingleObject(h, timeout_ms);
        if wait == WAIT_OBJECT_0 {
            Some(NamedMutexGuard(OwnedHandle(h)))
        } else {
            let _ = CloseHandle(h);
            None
        }
    }
}

/// Enumerates active Spout2 sender names registered in `SpoutSenderNames` shared memory.
pub fn enumerate_spout_senders() -> Vec<String> {
    let total_bytes = SPOUT_MAX_SENDERS_DEFAULT * SPOUT_NAME_LEN;
    let Some((_h, view)) = open_read_mapping(SPOUT_SENDER_NAMES_MMF, total_bytes) else {
        return Vec::new();
    };

    let _list_mutex = lock_named_mutex(SPOUT_SENDER_NAMES_MUTEX, 5);
    // SAFETY: Mapped view has at least `total_bytes` readable bytes when MapViewOfFile succeeds
    // with `dwNumberOfBytesToMap = total_bytes` (or if smaller, Windows fails MapViewOfFile).
    let buf = unsafe { std::slice::from_raw_parts(view.0.Value.cast::<u8>(), total_bytes) };

    let mut names = Vec::new();
    for chunk in buf.as_chunks::<SPOUT_NAME_LEN>().0 {
        let nul_pos = chunk.iter().position(|&b| b == 0).unwrap_or(chunk.len());
        if nul_pos == 0 {
            continue;
        }
        if let Ok(name) = std::str::from_utf8(&chunk[..nul_pos]) {
            let trimmed = name.trim();
            if !trimmed.is_empty() && !names.iter().any(|n: &String| n == trimmed) {
                names.push(trimmed.to_string());
            }
        }
    }
    names
}

fn read_sender_info(sender_name: &str) -> Option<SpoutSharedTextureInfo> {
    let mutex_name = format!("{sender_name}_mutex");
    let _sender_mutex = lock_named_mutex(&mutex_name, 2);
    let (_h, view) = open_read_mapping(sender_name, size_of::<SpoutSharedTextureInfo>())?;
    // SAFETY: Mapped view covers `size_of::<SpoutSharedTextureInfo>()` bytes.
    let info = unsafe { ptr::read_unaligned(view.0.Value.cast::<SpoutSharedTextureInfo>()) };
    if info.share_handle == 0 || info.width == 0 || info.height == 0 {
        return None;
    }
    Some(info)
}

fn resolve_srv_format(fmt: DXGI_FORMAT) -> DXGI_FORMAT {
    if fmt == DXGI_FORMAT_B8G8R8A8_TYPELESS {
        DXGI_FORMAT_B8G8R8A8_UNORM
    } else if fmt == DXGI_FORMAT_R8G8B8A8_TYPELESS {
        DXGI_FORMAT_R8G8B8A8_UNORM
    } else {
        fmt
    }
}

/// Zero-copy D3D11 Spout2 receiver for a named sender (e.g. `veadotube mini`).
pub struct SpoutReceiver {
    sender_name: String,
    share_handle: u32,
    shared_tex: Option<ID3D11Texture2D>,
    keyed_mutex: Option<IDXGIKeyedMutex>,
    local_tex: Option<ID3D11Texture2D>,
    local_srv: Option<ID3D11ShaderResourceView>,
    width: u32,
    height: u32,
    format: DXGI_FORMAT,
}

impl SpoutReceiver {
    pub fn connect(gpu: &GpuContext, sender_name: String) -> Result<Self> {
        let mut recv = Self {
            sender_name,
            share_handle: 0,
            shared_tex: None,
            keyed_mutex: None,
            local_tex: None,
            local_srv: None,
            width: 0,
            height: 0,
            format: DXGI_FORMAT_B8G8R8A8_UNORM,
        };
        recv.rebind_if_needed(gpu)?;
        Ok(recv)
    }

    pub fn srv(&self) -> Option<&ID3D11ShaderResourceView> {
        self.local_srv.as_ref()
    }

    pub fn size_f32(&self) -> [f32; 2] {
        [self.width.max(1) as f32, self.height.max(1) as f32]
    }

    fn clear_resources(&mut self) {
        self.share_handle = 0;
        self.shared_tex = None;
        self.keyed_mutex = None;
        self.local_tex = None;
        self.local_srv = None;
    }

    fn rebind_if_needed(&mut self, gpu: &GpuContext) -> Result<bool> {
        let Some(info) = read_sender_info(&self.sender_name) else {
            self.clear_resources();
            return Ok(false);
        };

        if self.shared_tex.is_some()
            && self.share_handle == info.share_handle
            && self.width == info.width
            && self.height == info.height
        {
            return Ok(true);
        }

        self.clear_resources();

        let raw_handle = HANDLE(info.share_handle as usize as *mut c_void);
        // SAFETY: `share_handle` is a DXGI/D3D11 shared texture handle published by the Spout2 sender.
        let shared_tex: ID3D11Texture2D = unsafe {
            let mut tex: Option<ID3D11Texture2D> = None;
            gpu.device()
                .OpenSharedResource(raw_handle, &mut tex)
                .with_context(|| format!("OpenSharedResource failed for Spout2 '{}'", self.sender_name))?;
            tex.ok_or_else(|| anyhow!("OpenSharedResource returned null texture"))?
        };

        let mut desc = D3D11_TEXTURE2D_DESC::default();
        // SAFETY: Querying texture description on valid D3D11 texture.
        unsafe {
            shared_tex.GetDesc(&mut desc);
        }

        let srv_fmt = resolve_srv_format(desc.Format);
        let local_desc = D3D11_TEXTURE2D_DESC {
            Width: desc.Width.max(1),
            Height: desc.Height.max(1),
            MipLevels: 1,
            ArraySize: 1,
            Format: srv_fmt,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
            CPUAccessFlags: 0,
            MiscFlags: 0,
        };

        // SAFETY: Creating local D3D11 texture and SRV on shared GPU device.
        let (local_tex, local_srv) = unsafe {
            let mut tex = None;
            gpu.device()
                .CreateTexture2D(&local_desc, None, Some(&mut tex))
                .context("CreateTexture2D for Spout2 local texture failed")?;
            let tex = tex.ok_or_else(|| anyhow!("CreateTexture2D returned None"))?;

            let srv_desc = D3D11_SHADER_RESOURCE_VIEW_DESC {
                Format: srv_fmt,
                ViewDimension: D3D11_SRV_DIMENSION_TEXTURE2D,
                Anonymous: D3D11_SHADER_RESOURCE_VIEW_DESC_0 {
                    Texture2D: D3D11_TEX2D_SRV {
                        MostDetailedMip: 0,
                        MipLevels: 1,
                    },
                },
            };
            let mut srv = None;
            gpu.device()
                .CreateShaderResourceView(&tex, Some(&srv_desc), Some(&mut srv))
                .context("CreateShaderResourceView for Spout2 failed")?;
            let srv = srv.ok_or_else(|| anyhow!("CreateShaderResourceView returned None"))?;
            (tex, srv)
        };

        let keyed_mutex = shared_tex.cast::<IDXGIKeyedMutex>().ok();

        self.share_handle = info.share_handle;
        self.width = desc.Width.max(1);
        self.height = desc.Height.max(1);
        self.format = srv_fmt;
        self.shared_tex = Some(shared_tex);
        self.keyed_mutex = keyed_mutex;
        self.local_tex = Some(local_tex);
        self.local_srv = Some(local_srv);
        Ok(true)
    }

    /// Synchronizes and copies the latest GPU frame from the Spout2 sender into the local SRV texture.
    /// Returns `false` if the sender is no longer active.
    pub fn poll_latest_frame(&mut self, gpu: &GpuContext) -> bool {
        let Ok(active) = self.rebind_if_needed(gpu) else {
            self.clear_resources();
            return false;
        };
        if !active {
            return false;
        }
        let (Some(shared), Some(local)) = (&self.shared_tex, &self.local_tex) else {
            return false;
        };

        if let Some(km) = &self.keyed_mutex {
            // SAFETY: Acquire DXGI keyed mutex, copy GPU-to-GPU, and release immediately.
            unsafe {
                if km.AcquireSync(0, 2).is_ok() {
                    gpu.context().CopyResource(local, shared);
                    let _ = km.ReleaseSync(0);
                }
            }
        } else {
            let sync_name = format!("{}_SpoutSync", self.sender_name);
            let _named_mutex = lock_named_mutex(&sync_name, 2);
            // SAFETY: Copy GPU-to-GPU from shared Spout2 texture to local SRV texture.
            unsafe {
                gpu.context().CopyResource(local, shared);
            }
        }
        true
    }
}
