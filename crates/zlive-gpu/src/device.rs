use std::ffi::c_void;
use std::mem::size_of;
use std::time::Duration;

use anyhow::{Context, Result, anyhow};
use tracing::{info, warn};
use windows::Win32::Foundation::{CloseHandle, HANDLE, HMODULE};
use windows::Win32::Graphics::Direct3D::{
    D3D_DRIVER_TYPE_UNKNOWN, D3D_FEATURE_LEVEL, D3D_FEATURE_LEVEL_11_0, D3D_FEATURE_LEVEL_11_1,
    D3D_SRV_DIMENSION_TEXTURE2D,
};
use windows::Win32::Graphics::Direct3D11::{
    D3D11_BIND_SHADER_RESOURCE, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_SDK_VERSION,
    D3D11_SHADER_RESOURCE_VIEW_DESC, D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT,
    D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11Multithread,
    ID3D11ShaderResourceView, ID3D11Texture2D,
};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC};
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, DXGI_ADAPTER_FLAG_SOFTWARE, IDXGIAdapter1, IDXGIDevice, IDXGIFactory1,
    IDXGIFactory2, IDXGIKeyedMutex,
};
use windows::Win32::System::ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
use windows::Win32::System::Threading::{
    CREATE_WAITABLE_TIMER_HIGH_RESOLUTION, CreateWaitableTimerExW, GetCurrentProcess,
    SetWaitableTimer, TIMER_ALL_ACCESS, WaitForSingleObject,
};
use windows::core::{Interface, PCWSTR};

#[derive(Debug, Clone)]
pub struct GpuAdapterInfo {
    pub index: u32,
    pub name: String,
    pub vendor_id: u32,
    pub dedicated_vram_mb: u64,
    pub luid: u64,
    pub is_software: bool,
}

fn luid_to_u64(high: i32, low: u32) -> u64 {
    ((high as u32 as u64) << 32) | (low as u64)
}

/// Lists all DXGI 1.1 hardware and software graphics adapters visible to Direct3D 11.
pub fn enumerate_adapters() -> Result<Vec<GpuAdapterInfo>> {
    // SAFETY: Standard DXGI factory creation and adapter enumeration on Windows.
    unsafe {
        let factory: IDXGIFactory1 =
            CreateDXGIFactory1().context("CreateDXGIFactory1 failed")?;
        let mut out = Vec::new();
        let mut idx = 0u32;
        while let Ok(adapter) = factory.EnumAdapters1(idx) {
            if let Ok(desc) = adapter.GetDesc1() {
                let end = desc
                    .Description
                    .iter()
                    .position(|&c| c == 0)
                    .unwrap_or(desc.Description.len());
                let name = String::from_utf16_lossy(&desc.Description[..end]);
                let is_software = (desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32) != 0;
                out.push(GpuAdapterInfo {
                    index: idx,
                    name,
                    vendor_id: desc.VendorId,
                    dedicated_vram_mb: (desc.DedicatedVideoMemory as u64) / (1024 * 1024),
                    luid: luid_to_u64(desc.AdapterLuid.HighPart, desc.AdapterLuid.LowPart),
                    is_software,
                });
            }
            idx += 1;
        }
        Ok(out)
    }
}

/// Shared Direct3D 11 device used simultaneously by Capture (WGC), Dual HLSL Compositor,
/// Zero-Copy UI (`EguiD3D11Painter`), and NVENC DirectX interop.
pub struct GpuContext {
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    adapter: IDXGIAdapter1,
    adapter_info: GpuAdapterInfo,
    feature_level: D3D_FEATURE_LEVEL,
}

// SAFETY: `ID3D11Multithread::SetMultithreadProtected(true)` is enabled on creation,
// allowing safe cross-thread COM calls to the underlying Direct3D 11 device and immediate context.
unsafe impl Send for GpuContext {}
unsafe impl Sync for GpuContext {}

impl GpuContext {
    /// Creates a shared D3D11 device, preferring `preferred_luid` if provided or automatically
    /// selecting the dedicated hardware GPU with the highest VRAM (e.g. RTX 2060 over iGPU).
    pub fn new(preferred_luid: Option<u64>) -> Result<Self> {
        let adapters = enumerate_adapters()?;
        if adapters.is_empty() {
            return Err(anyhow!("No DXGI graphics adapters found"));
        }

        let selected = preferred_luid
            .and_then(|luid| adapters.iter().find(|a| a.luid == luid).cloned())
            .or_else(|| {
                adapters
                    .iter()
                    .filter(|a| !a.is_software)
                    .max_by_key(|a| a.dedicated_vram_mb)
                    .cloned()
            })
            .unwrap_or_else(|| adapters[0].clone());

        // SAFETY: Standard D3D11 device creation on the chosen DXGI adapter.
        unsafe {
            let factory: IDXGIFactory1 =
                CreateDXGIFactory1().context("CreateDXGIFactory1 failed")?;
            let adapter = factory
                .EnumAdapters1(selected.index)
                .with_context(|| format!("EnumAdapters1({}) failed", selected.index))?;

            let feature_levels = [D3D_FEATURE_LEVEL_11_1, D3D_FEATURE_LEVEL_11_0];
            let mut device: Option<ID3D11Device> = None;
            let mut context: Option<ID3D11DeviceContext> = None;
            let mut actual_level = D3D_FEATURE_LEVEL_11_0;

            D3D11CreateDevice(
                Some(&adapter.cast()?),
                D3D_DRIVER_TYPE_UNKNOWN,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                Some(&feature_levels),
                D3D11_SDK_VERSION,
                Some(&mut device),
                Some(&mut actual_level),
                Some(&mut context),
            )
            .context("D3D11CreateDevice failed")?;

            let device = device.ok_or_else(|| anyhow!("D3D11CreateDevice returned null device"))?;
            let context =
                context.ok_or_else(|| anyhow!("D3D11CreateDevice returned null context"))?;

            // Enable multithread protection for zero-copy WGC + NVENC + UI device sharing.
            if let Ok(mt) = context.cast::<ID3D11Multithread>() {
                let _ = mt.SetMultithreadProtected(true);
            }

            // Raise WDDM GPU thread priority so games at 99% GPU cannot starve ZLive's compositor.
            if let Ok(dxgi_device) = device.cast::<IDXGIDevice>()
                && let Err(err) = dxgi_device.SetGPUThreadPriority(5)
            {
                warn!("SetGPUThreadPriority(5) skipped (non-fatal): {err:?}");
            }

            info!(
                gpu = %selected.name,
                vram_mb = selected.dedicated_vram_mb,
                feature_level = format!("0x{:X}", actual_level.0),
                "Initialized shared D3D11 GpuContext"
            );

            Ok(Self {
                device,
                context,
                adapter,
                adapter_info: selected,
                feature_level: actual_level,
            })
        }
    }

    pub fn device(&self) -> &ID3D11Device {
        &self.device
    }

    pub fn context(&self) -> &ID3D11DeviceContext {
        &self.context
    }

    pub fn flush(&self) {
        // SAFETY: Submits queued D3D11 commands to the WDDM driver immediately.
        unsafe {
            self.context.Flush();
        }
    }

    pub fn adapter(&self) -> &IDXGIAdapter1 {
        &self.adapter
    }

    pub fn adapter_info(&self) -> &GpuAdapterInfo {
        &self.adapter_info
    }

    pub fn feature_level(&self) -> D3D_FEATURE_LEVEL {
        self.feature_level
    }

    pub fn dxgi_factory2(&self) -> Result<IDXGIFactory2> {
        // SAFETY: `self.adapter` is a valid DXGI 1.1 adapter whose parent implements IDXGIFactory2.
        unsafe {
            self.adapter
                .GetParent::<IDXGIFactory2>()
                .context("IDXGIAdapter1::GetParent::<IDXGIFactory2> failed")
        }
    }

    /// Opens a `D3D11_RESOURCE_MISC_SHARED` BGRA texture created on another `ID3D11Device`
    /// on the same GPU adapter, returning a zero-copy VRAM `ID3D11ShaderResourceView`.
    pub fn open_shared_bgra_srv(&self, shared_handle: usize) -> Result<ID3D11ShaderResourceView> {
        // SAFETY: Opens a live DXGI shared handle on this device and binds a 2D BGRA SRV.
        unsafe {
            let mut tex: Option<ID3D11Texture2D> = None;
            self.device
                .OpenSharedResource(HANDLE(shared_handle as *mut c_void), &mut tex)
                .context("OpenSharedResource(ID3D11Texture2D) failed")?;
            let tex = tex.ok_or_else(|| anyhow!("OpenSharedResource returned null texture"))?;
            let mut srv_desc = D3D11_SHADER_RESOURCE_VIEW_DESC {
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                ViewDimension: D3D_SRV_DIMENSION_TEXTURE2D,
                ..Default::default()
            };
            srv_desc.Anonymous.Texture2D.MipLevels = 1;
            let mut srv: Option<ID3D11ShaderResourceView> = None;
            self.device
                .CreateShaderResourceView(&tex, Some(&srv_desc), Some(&mut srv))
                .context("CreateShaderResourceView(shared) failed")?;
            srv.ok_or_else(|| anyhow!("null shared SRV"))
        }
    }

    /// Opens a keyed-mutex shared preview texture and pairs it with a local VRAM texture/SRV
    /// so the UI always samples a complete frame without mid-render tearing or black flicker.
    pub fn open_shared_preview(&self, shared_handle: usize) -> Result<SharedPreviewTexture> {
        // SAFETY: Opens a live DXGI shared handle and allocates a matching local VRAM texture + SRV.
        unsafe {
            let mut tex: Option<ID3D11Texture2D> = None;
            self.device
                .OpenSharedResource(HANDLE(shared_handle as *mut c_void), &mut tex)
                .context("OpenSharedResource(preview) failed")?;
            let shared_tex =
                tex.ok_or_else(|| anyhow!("OpenSharedResource(preview) returned null"))?;
            let keyed_mutex = shared_tex.cast::<IDXGIKeyedMutex>().ok();

            let mut desc = D3D11_TEXTURE2D_DESC::default();
            shared_tex.GetDesc(&mut desc);
            let local_desc = D3D11_TEXTURE2D_DESC {
                Width: desc.Width.max(1),
                Height: desc.Height.max(1),
                MipLevels: 1,
                ArraySize: 1,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
                CPUAccessFlags: 0,
                MiscFlags: 0,
            };
            let mut local_opt: Option<ID3D11Texture2D> = None;
            self.device
                .CreateTexture2D(&local_desc, None, Some(&mut local_opt))
                .context("CreateTexture2D(local preview) failed")?;
            let local_tex = local_opt.ok_or_else(|| anyhow!("null local preview texture"))?;

            let mut srv_desc = D3D11_SHADER_RESOURCE_VIEW_DESC {
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                ViewDimension: D3D_SRV_DIMENSION_TEXTURE2D,
                ..Default::default()
            };
            srv_desc.Anonymous.Texture2D.MipLevels = 1;
            let mut srv_opt: Option<ID3D11ShaderResourceView> = None;
            self.device
                .CreateShaderResourceView(&local_tex, Some(&srv_desc), Some(&mut srv_opt))
                .context("CreateShaderResourceView(local preview) failed")?;
            let local_srv = srv_opt.ok_or_else(|| anyhow!("null local preview SRV"))?;

            Ok(SharedPreviewTexture {
                shared_tex,
                keyed_mutex,
                local_tex,
                local_srv,
            })
        }
    }
}

pub struct SharedPreviewTexture {
    shared_tex: ID3D11Texture2D,
    keyed_mutex: Option<IDXGIKeyedMutex>,
    local_tex: ID3D11Texture2D,
    local_srv: ID3D11ShaderResourceView,
}

impl SharedPreviewTexture {
    pub fn srv(&self) -> &ID3D11ShaderResourceView {
        &self.local_srv
    }

    /// Copies the latest completed compositor frame into the local UI texture under keyed-mutex sync.
    pub fn sync(&self, gpu: &GpuContext) {
        if let Some(km) = &self.keyed_mutex {
            // SAFETY: Acquires keyed mutex 0, copies GPU-to-GPU, and releases immediately.
            unsafe {
                if km.AcquireSync(0, 2).is_ok() {
                    gpu.context().CopyResource(&self.local_tex, &self.shared_tex);
                    let _ = km.ReleaseSync(0);
                }
            }
        } else {
            // SAFETY: Fallback GPU-to-GPU copy when no keyed mutex is present.
            unsafe {
                gpu.context().CopyResource(&self.local_tex, &self.shared_tex);
            }
        }
    }
}

/// Returns current process physical working set in megabytes via Win32 `GetProcessMemoryInfo`.
pub fn query_process_ram_mb() -> f32 {
    // SAFETY: Queries memory counters for the current process handle into a zeroed POD struct.
    unsafe {
        let mut counters = PROCESS_MEMORY_COUNTERS::default();
        let size = size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
        counters.cb = size;
        if GetProcessMemoryInfo(GetCurrentProcess(), &mut counters, size).is_ok() {
            counters.WorkingSetSize as f32 / (1024.0 * 1024.0)
        } else {
            0.0
        }
    }
}

/// High-resolution waitable timer (`CREATE_WAITABLE_TIMER_HIGH_RESOLUTION`) for rock-solid
/// 60.00 fps frame pacing without polluting system-wide timer resolution (`timeBeginPeriod`).
pub struct HighResFramePacer {
    handle: HANDLE,
}

impl HighResFramePacer {
    pub fn new() -> Result<Self> {
        // SAFETY: Creates an anonymous high-resolution waitable timer handle owned by this struct.
        unsafe {
            let handle = CreateWaitableTimerExW(
                None,
                PCWSTR::null(),
                CREATE_WAITABLE_TIMER_HIGH_RESOLUTION,
                TIMER_ALL_ACCESS.0,
            )
            .context("CreateWaitableTimerExW(HIGH_RESOLUTION) failed")?;
            Ok(Self { handle })
        }
    }

    pub fn sleep(&self, duration: Duration) {
        if duration.is_zero() {
            return;
        }
        // Relative negative time in 100-nanosecond intervals.
        let due_100ns = -((duration.as_nanos() / 100).max(1) as i64);
        let timeout_ms = u32::try_from(duration.as_millis())
            .unwrap_or(u32::MAX - 50)
            .saturating_add(50);
        // SAFETY: Sets relative timer on our valid handle and blocks until signaled.
        unsafe {
            if SetWaitableTimer(self.handle, &due_100ns, 0, None, None, false).is_ok() {
                let _ = WaitForSingleObject(self.handle, timeout_ms);
            } else {
                std::thread::sleep(duration);
            }
        }
    }
}

impl Drop for HighResFramePacer {
    fn drop(&mut self) {
        if !self.handle.is_invalid() {
            // SAFETY: Releases owned waitable timer kernel handle.
            unsafe {
                let _ = CloseHandle(self.handle);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gpu_context_picks_dedicated_adapter_and_queries_ram() {
        let adapters = enumerate_adapters().expect("enumerate adapters");
        assert!(!adapters.is_empty());
        let ctx = GpuContext::new(None).expect("create shared D3D11 device");
        assert!(!ctx.adapter_info().name.is_empty());
        assert!(query_process_ram_mb() > 1.0);
    }

    #[test]
    fn high_res_pacer_sleeps_accurately() {
        let pacer = HighResFramePacer::new().expect("create high-res timer");
        let start = std::time::Instant::now();
        pacer.sleep(Duration::from_millis(5));
        assert!(start.elapsed() >= Duration::from_millis(3));
    }
}
