use std::ffi::c_void;

use anyhow::{Context, Result, anyhow};
use tracing::{debug, warn};
use windows::Graphics::Capture::{
    Direct3D11CaptureFramePool, GraphicsCaptureItem, GraphicsCaptureSession,
};
use windows::Graphics::DirectX::DirectXPixelFormat;
use windows::Graphics::DirectX::Direct3D11::IDirect3DDevice;
use windows::Graphics::SizeInt32;
use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Direct3D::D3D_SRV_DIMENSION_TEXTURE2D;
use windows::Win32::Graphics::Direct3D11::{
    D3D11_BIND_SHADER_RESOURCE, D3D11_BOX, D3D11_SHADER_RESOURCE_VIEW_DESC, D3D11_TEXTURE2D_DESC,
    D3D11_USAGE_DEFAULT, ID3D11ShaderResourceView, ID3D11Texture2D,
};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC};
use windows::Win32::Graphics::Dxgi::IDXGIDevice;
use windows::Win32::Graphics::Gdi::HMONITOR;
use windows::Win32::System::WinRT::Direct3D11::{
    CreateDirect3D11DeviceFromDXGIDevice, IDirect3DDxgiInterfaceAccess,
};
use windows::Win32::System::WinRT::Graphics::Capture::IGraphicsCaptureItemInterop;
use windows::Win32::System::WinRT::{RO_INIT_MULTITHREADED, RO_INIT_SINGLETHREADED, RoInitialize};
use windows::core::Interface;
use zlive_gpu::GpuContext;

/// Zero-copy `Windows.Graphics.Capture` session delivering live VRAM `ID3D11ShaderResourceView`
/// frames directly on the shared `GpuContext` device with zero anti-cheat injection.
pub struct WgcCapture {
    d3d_device: IDirect3DDevice,
    _item: GraphicsCaptureItem,
    frame_pool: Direct3D11CaptureFramePool,
    session: GraphicsCaptureSession,
    pool_size: SizeInt32,
    texture: Option<ID3D11Texture2D>,
    srv: Option<ID3D11ShaderResourceView>,
    tex_width: u32,
    tex_height: u32,
}

impl WgcCapture {
    pub fn from_monitor(gpu: &GpuContext, hmonitor: isize) -> Result<Self> {
        ensure_winrt_init();
        let interop = windows::core::factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>()
            .context("IGraphicsCaptureItemInterop factory failed")?;
        // SAFETY: Creates a WGC GraphicsCaptureItem from a valid HMONITOR handle.
        let item: GraphicsCaptureItem = unsafe {
            interop
                .CreateForMonitor(HMONITOR(hmonitor as *mut c_void))
                .context("CreateForMonitor failed")?
        };
        Self::start_for_item(gpu, item)
    }

    pub fn from_window(gpu: &GpuContext, hwnd: u64) -> Result<Self> {
        ensure_winrt_init();
        let interop = windows::core::factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>()
            .context("IGraphicsCaptureItemInterop factory failed")?;
        // SAFETY: Creates a WGC GraphicsCaptureItem from a live top-level HWND.
        let item: GraphicsCaptureItem = unsafe {
            interop
                .CreateForWindow(HWND(hwnd as usize as *mut c_void))
                .context("CreateForWindow failed")?
        };
        Self::start_for_item(gpu, item)
    }

    fn start_for_item(gpu: &GpuContext, item: GraphicsCaptureItem) -> Result<Self> {
        let dxgi_device: IDXGIDevice = gpu
            .device()
            .cast()
            .context("ID3D11Device -> IDXGIDevice cast failed")?;
        // SAFETY: Wraps our shared DXGI device in a WinRT IDirect3DDevice (zero-copy interop).
        let inspectable = unsafe {
            CreateDirect3D11DeviceFromDXGIDevice(&dxgi_device)
                .context("CreateDirect3D11DeviceFromDXGIDevice failed")?
        };
        let d3d_device: IDirect3DDevice = inspectable
            .cast()
            .context("IInspectable -> IDirect3DDevice cast failed")?;

        let size = item.Size().context("GraphicsCaptureItem::Size failed")?;
        let pool_size = SizeInt32 {
            Width: size.Width.max(1),
            Height: size.Height.max(1),
        };

        let frame_pool = Direct3D11CaptureFramePool::CreateFreeThreaded(
            &d3d_device,
            DirectXPixelFormat::B8G8R8A8UIntNormalized,
            2,
            pool_size,
        )
        .context("Direct3D11CaptureFramePool::CreateFreeThreaded failed")?;

        let session = frame_pool
            .CreateCaptureSession(&item)
            .context("CreateCaptureSession failed")?;

        let _ = session.SetIsCursorCaptureEnabled(true);
        // Removes yellow capture border on Windows 11 / Win10 21H1+ when permitted by OS.
        if let Err(err) = session.SetIsBorderRequired(false) {
            debug!("SetIsBorderRequired(false) unavailable on this OS build: {err:?}");
        }

        session
            .StartCapture()
            .context("GraphicsCaptureSession::StartCapture failed")?;

        Ok(Self {
            d3d_device,
            _item: item,
            frame_pool,
            session,
            pool_size,
            texture: None,
            srv: None,
            tex_width: 0,
            tex_height: 0,
        })
    }

    /// Drains queued frames keeping only the newest frame for lowest gaming latency,
    /// copying GPU-to-GPU inside VRAM so WGC's frame pool never stalls.
    pub fn poll_latest_frame(&mut self, gpu: &GpuContext) -> bool {
        let mut latest = None;
        while let Ok(frame) = self.frame_pool.TryGetNextFrame() {
            latest = Some(frame);
        }
        let Some(frame) = latest else {
            return false;
        };

        let Ok(content_size) = frame.ContentSize() else {
            return false;
        };
        let cw = content_size.Width.max(1) as u32;
        let ch = content_size.Height.max(1) as u32;

        if content_size.Width != self.pool_size.Width || content_size.Height != self.pool_size.Height
        {
            self.pool_size = SizeInt32 {
                Width: cw as i32,
                Height: ch as i32,
            };
            if let Err(err) = self.frame_pool.Recreate(
                &self.d3d_device,
                DirectXPixelFormat::B8G8R8A8UIntNormalized,
                2,
                self.pool_size,
            ) {
                warn!("WGC frame_pool.Recreate failed: {err:?}");
            }
        }

        let Ok(surface) = frame.Surface() else {
            return false;
        };
        let Ok(access) = surface.cast::<IDirect3DDxgiInterfaceAccess>() else {
            return false;
        };
        // SAFETY: Extracts the underlying D3D11 texture owned by the WGC surface on the same device.
        let Ok(src_tex) = (unsafe { access.GetInterface::<ID3D11Texture2D>() }) else {
            return false;
        };

        let mut src_desc = D3D11_TEXTURE2D_DESC::default();
        // SAFETY: Reads texture descriptor from valid D3D11 texture.
        unsafe {
            src_tex.GetDesc(&mut src_desc);
        }

        let copy_w = cw.min(src_desc.Width).max(1);
        let copy_h = ch.min(src_desc.Height).max(1);

        if (self.tex_width != copy_w || self.tex_height != copy_h || self.texture.is_none())
            && let Err(err) = self.allocate_vram_target(gpu, copy_w, copy_h)
        {
            warn!("Allocating WGC VRAM target ({copy_w}x{copy_h}) failed: {err:?}");
            return false;
        }

        if let Some(dst_tex) = &self.texture {
            // SAFETY: Performs strictly GPU-to-GPU VRAM copy of the valid sub-region.
            unsafe {
                if copy_w == src_desc.Width && copy_h == src_desc.Height {
                    gpu.context().CopyResource(dst_tex, &src_tex);
                } else {
                    let src_box = D3D11_BOX {
                        left: 0,
                        top: 0,
                        front: 0,
                        right: copy_w,
                        bottom: copy_h,
                        back: 1,
                    };
                    gpu.context()
                        .CopySubresourceRegion(dst_tex, 0, 0, 0, 0, &src_tex, 0, Some(&src_box));
                }
            }
            true
        } else {
            false
        }
    }

    fn allocate_vram_target(&mut self, gpu: &GpuContext, width: u32, height: u32) -> Result<()> {
        let desc = D3D11_TEXTURE2D_DESC {
            Width: width,
            Height: height,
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

        // SAFETY: Allocates persistent VRAM BGRA texture + SRV on shared D3D11 device.
        unsafe {
            let mut tex: Option<ID3D11Texture2D> = None;
            gpu.device()
                .CreateTexture2D(&desc, None, Some(&mut tex))
                .context("CreateTexture2D(WGC target) failed")?;
            let tex = tex.ok_or_else(|| anyhow!("null WGC target texture"))?;

            let mut srv_desc = D3D11_SHADER_RESOURCE_VIEW_DESC {
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                ViewDimension: D3D_SRV_DIMENSION_TEXTURE2D,
                ..Default::default()
            };
            srv_desc.Anonymous.Texture2D.MipLevels = 1;
            let mut srv: Option<ID3D11ShaderResourceView> = None;
            gpu.device()
                .CreateShaderResourceView(&tex, Some(&srv_desc), Some(&mut srv))
                .context("CreateShaderResourceView(WGC target) failed")?;
            let srv = srv.ok_or_else(|| anyhow!("null WGC SRV"))?;

            self.texture = Some(tex);
            self.srv = Some(srv);
            self.tex_width = width;
            self.tex_height = height;
            Ok(())
        }
    }

    pub fn srv(&self) -> Option<&ID3D11ShaderResourceView> {
        self.srv.as_ref()
    }

    pub fn size_f32(&self) -> [f32; 2] {
        [self.tex_width.max(1) as f32, self.tex_height.max(1) as f32]
    }
}

impl Drop for WgcCapture {
    fn drop(&mut self) {
        let _ = self.session.Close();
        let _ = self.frame_pool.Close();
    }
}

fn ensure_winrt_init() {
    // SAFETY: Prefer MTA on dedicated engine thread; fall back silently if caller is STA.
    unsafe {
        if RoInitialize(RO_INIT_MULTITHREADED).is_err() {
            let _ = RoInitialize(RO_INIT_SINGLETHREADED);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::enumerate::enumerate_displays;

    #[test]
    fn wgc_captures_primary_monitor_zero_copy() {
        let gpu = GpuContext::new(None).expect("create GpuContext");
        let displays = enumerate_displays();
        assert!(!displays.is_empty());
        let mut cap =
            WgcCapture::from_monitor(&gpu, displays[0].hmonitor).expect("start WGC monitor capture");
        let start = std::time::Instant::now();
        let mut got_frame = false;
        while start.elapsed() < std::time::Duration::from_millis(1200) {
            if cap.poll_latest_frame(&gpu) {
                got_frame = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(15));
        }
        assert!(got_frame, "WGC should deliver at least one live VRAM frame");
        assert!(cap.srv().is_some());
    }
}
