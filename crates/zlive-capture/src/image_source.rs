use std::ffi::c_void;
use std::path::Path;

use anyhow::{Context, Result, anyhow};
use windows::Win32::Graphics::Direct3D::D3D_SRV_DIMENSION_TEXTURE2D;
use windows::Win32::Graphics::Direct3D11::{
    D3D11_BIND_SHADER_RESOURCE, D3D11_SHADER_RESOURCE_VIEW_DESC, D3D11_SUBRESOURCE_DATA,
    D3D11_TEXTURE2D_DESC, D3D11_USAGE_IMMUTABLE, ID3D11ShaderResourceView, ID3D11Texture2D,
};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_R8G8B8A8_UNORM, DXGI_SAMPLE_DESC};
use zlive_gpu::GpuContext;

/// Static PNG/JPEG/WebP overlay uploaded once into immutable VRAM.
pub struct GpuImage {
    _texture: ID3D11Texture2D,
    srv: ID3D11ShaderResourceView,
    width: u32,
    height: u32,
}

impl GpuImage {
    pub fn load_from_path(gpu: &GpuContext, path: &Path) -> Result<Self> {
        let img = image::open(path)
            .with_context(|| format!("decoding image {}", path.display()))?
            .to_rgba8();
        let (width, height) = img.dimensions();
        Self::from_rgba8(gpu, width, height, img.as_raw())
    }

    pub fn from_rgba8(gpu: &GpuContext, width: u32, height: u32, rgba: &[u8]) -> Result<Self> {
        if width == 0 || height == 0 {
            return Err(anyhow!("image dimensions cannot be zero"));
        }
        let desc = D3D11_TEXTURE2D_DESC {
            Width: width,
            Height: height,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_R8G8B8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_IMMUTABLE,
            BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
            CPUAccessFlags: 0,
            MiscFlags: 0,
        };
        let init = D3D11_SUBRESOURCE_DATA {
            pSysMem: rgba.as_ptr().cast::<c_void>(),
            SysMemPitch: width * 4,
            SysMemSlicePitch: 0,
        };

        // SAFETY: Uploads decoded RGBA8 pixels once into an immutable VRAM texture.
        unsafe {
            let mut tex: Option<ID3D11Texture2D> = None;
            gpu.device()
                .CreateTexture2D(&desc, Some(&init), Some(&mut tex))
                .context("CreateTexture2D(GpuImage) failed")?;
            let texture = tex.ok_or_else(|| anyhow!("null GpuImage texture"))?;

            let mut srv_desc = D3D11_SHADER_RESOURCE_VIEW_DESC {
                Format: DXGI_FORMAT_R8G8B8A8_UNORM,
                ViewDimension: D3D_SRV_DIMENSION_TEXTURE2D,
                ..Default::default()
            };
            srv_desc.Anonymous.Texture2D.MipLevels = 1;
            let mut srv: Option<ID3D11ShaderResourceView> = None;
            gpu.device()
                .CreateShaderResourceView(&texture, Some(&srv_desc), Some(&mut srv))
                .context("CreateShaderResourceView(GpuImage) failed")?;
            let srv = srv.ok_or_else(|| anyhow!("null GpuImage SRV"))?;

            Ok(Self {
                _texture: texture,
                srv,
                width,
                height,
            })
        }
    }

    pub fn srv(&self) -> &ID3D11ShaderResourceView {
        &self.srv
    }

    pub fn size_f32(&self) -> [f32; 2] {
        [self.width as f32, self.height as f32]
    }
}

/// Reads an image file header to query `(width, height)` without decoding pixel data.
pub fn probe_image_dimensions(path: &Path) -> Option<(u32, u32)> {
    image::image_dimensions(path)
        .ok()
        .filter(|&(w, h)| w > 0 && h > 0)
}
