use anyhow::{Result, anyhow};
use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Direct3D11::{
    D3D11_BIND_SHADER_RESOURCE, D3D11_SUBRESOURCE_DATA, D3D11_TEXTURE2D_DESC, D3D11_USAGE_IMMUTABLE,
    ID3D11ShaderResourceView, ID3D11Texture2D,
};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC};
use windows::Win32::Graphics::Gdi::{
    ANTIALIASED_QUALITY, BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateCompatibleDC,
    CreateDIBSection, CreateFontW, DIB_RGB_COLORS, DT_CALCRECT, DT_LEFT, DT_NOPREFIX,
    DT_WORDBREAK, DeleteDC, DeleteObject, DrawTextW, FONT_CHARSET, FONT_CLIP_PRECISION,
    FONT_OUTPUT_PRECISION, FW_BOLD, FW_NORMAL, SelectObject, SetBkMode, SetTextColor, TRANSPARENT,
};
use zlive_gpu::GpuContext;

pub struct GpuTextTexture {
    pub signature: String,
    pub width: u32,
    pub height: u32,
    pub _texture: ID3D11Texture2D,
    pub srv: ID3D11ShaderResourceView,
}

impl GpuTextTexture {
    pub fn render(
        gpu: &GpuContext,
        signature: String,
        content: &str,
        font_size: u32,
        color: [u8; 4],
        bg_color: [u8; 4],
        bold: bool,
    ) -> Result<Self> {
        let (width, height, bgra) = render_text_bgra(content, font_size, color, bg_color, bold)?;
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
            Usage: D3D11_USAGE_IMMUTABLE,
            BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
            CPUAccessFlags: 0,
            MiscFlags: 0,
        };
        let init = D3D11_SUBRESOURCE_DATA {
            pSysMem: bgra.as_ptr() as *const _,
            SysMemPitch: width * 4,
            SysMemSlicePitch: 0,
        };
        // SAFETY: Creates an immutable DX11 BGRA texture + SRV from our valid RGBA buffer.
        unsafe {
            let mut tex_opt: Option<ID3D11Texture2D> = None;
            gpu.device()
                .CreateTexture2D(&desc, Some(&init), Some(&mut tex_opt))?;
            let tex = tex_opt.ok_or_else(|| anyhow!("CreateTexture2D returned None"))?;
            let mut srv_opt: Option<ID3D11ShaderResourceView> = None;
            gpu.device()
                .CreateShaderResourceView(&tex, None, Some(&mut srv_opt))?;
            let srv = srv_opt.ok_or_else(|| anyhow!("CreateShaderResourceView returned None"))?;
            Ok(Self {
                signature,
                width,
                height,
                _texture: tex,
                srv,
            })
        }
    }
}

/// Rasterizes UTF-8 multiline text with crisp Windows Segoe UI antialiasing and clean alpha
/// transparency into a top-down BGRA buffer suitable for `DXGI_FORMAT_B8G8R8A8_UNORM`.
pub fn render_text_bgra(
    content: &str,
    font_size: u32,
    color: [u8; 4],
    bg_color: [u8; 4],
    bold: bool,
) -> Result<(u32, u32, Vec<u8>)> {
    let text = if content.trim().is_empty() {
        " "
    } else {
        content
    };
    let font_px = font_size.clamp(16, 160) as i32;
    let pad_x = (font_px / 3).max(12);
    let pad_y = (font_px / 4).max(8);

    let mut wide: Vec<u16> = text.encode_utf16().collect();
    let mut face: Vec<u16> = "Segoe UI\0".encode_utf16().collect();

    // SAFETY: Standard Win32 GDI offscreen DIB rendering on a memory DC, cleaned up before return.
    unsafe {
        let hdc = CreateCompatibleDC(None);
        if hdc.is_invalid() {
            return Err(anyhow!("CreateCompatibleDC failed"));
        }

        let weight = if bold { FW_BOLD.0 } else { FW_NORMAL.0 } as i32;
        let hfont = CreateFontW(
            -font_px,
            0,
            0,
            0,
            weight,
            0,
            0,
            0,
            FONT_CHARSET(1), // DEFAULT_CHARSET
            FONT_OUTPUT_PRECISION(0),
            FONT_CLIP_PRECISION(0),
            ANTIALIASED_QUALITY,
            0,
            windows::core::PCWSTR(face.as_mut_ptr()),
        );
        let old_font = SelectObject(hdc, hfont.into());

        // Measure text bounding box (wrap at 1400 px max width)
        let mut calc_rc = RECT {
            left: 0,
            top: 0,
            right: 1400,
            bottom: 0,
        };
        DrawTextW(
            hdc,
            &mut wide,
            &mut calc_rc,
            DT_CALCRECT | DT_LEFT | DT_WORDBREAK | DT_NOPREFIX,
        );

        let w = ((calc_rc.right - calc_rc.left) + pad_x * 2).clamp(32, 1920) as u32;
        let h = ((calc_rc.bottom - calc_rc.top) + pad_y * 2).clamp(24, 1080) as u32;

        // Render white text onto black DIB so the brightness channel acts as an exact alpha mask!
        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w as i32,
                biHeight: -(h as i32), // top-down
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };

        let mut bits_ptr: *mut std::ffi::c_void = std::ptr::null_mut();
        let hbmp = CreateDIBSection(Some(hdc), &bmi, DIB_RGB_COLORS, &mut bits_ptr, None, 0)?;
        let old_bmp = SelectObject(hdc, hbmp.into());

        let total_bytes = (w * h * 4) as usize;
        std::ptr::write_bytes(bits_ptr as *mut u8, 0, total_bytes);

        SetBkMode(hdc, TRANSPARENT);
        SetTextColor(hdc, windows::Win32::Foundation::COLORREF(0x00FF_FFFF)); // pure white mask

        let mut draw_rc = RECT {
            left: pad_x,
            top: pad_y,
            right: w as i32 - pad_x,
            bottom: h as i32 - pad_y,
        };
        DrawTextW(
            hdc,
            &mut wide,
            &mut draw_rc,
            DT_LEFT | DT_WORDBREAK | DT_NOPREFIX,
        );

        let mask_slice = std::slice::from_raw_parts(bits_ptr as *const u8, total_bytes);
        let mut out = vec![0u8; total_bytes];

        let fg_a = color[3] as f32 / 255.0;
        let bg_a = bg_color[3] as f32 / 255.0;

        for (src_px, dst_px) in mask_slice
            .as_chunks::<4>()
            .0
            .iter()
            .zip(out.as_chunks_mut::<4>().0.iter_mut())
        {
            // Antialiased coverage from white-on-black GDI mask (max of RGB channels).
            let cov = src_px[0].max(src_px[1]).max(src_px[2]) as f32 / 255.0;
            let src_alpha = (cov * fg_a).clamp(0.0, 1.0);
            let out_alpha = src_alpha + bg_a * (1.0 - src_alpha);

            if out_alpha <= 1e-4 {
                *dst_px = [0, 0, 0, 0];
            } else {
                let blend = |fg_c: u8, bg_c: u8| -> u8 {
                    let v = (fg_c as f32 * src_alpha + bg_c as f32 * bg_a * (1.0 - src_alpha))
                        / out_alpha;
                    v.round().clamp(0.0, 255.0) as u8
                };
                dst_px[0] = blend(color[2], bg_color[2]); // B
                dst_px[1] = blend(color[1], bg_color[1]); // G
                dst_px[2] = blend(color[0], bg_color[0]); // R
                dst_px[3] = (out_alpha * 255.0).round().clamp(0.0, 255.0) as u8;
            }
        }

        SelectObject(hdc, old_bmp);
        SelectObject(hdc, old_font);
        let _ = DeleteObject(hbmp.into());
        let _ = DeleteObject(hfont.into());
        let _ = DeleteDC(hdc);

        Ok((w, h, out))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn render_text_bgra_produces_crisp_non_empty_alpha_bitmap() {
        let (w, h, bgra) = render_text_bgra(
            "ZLive Studio",
            48,
            [255, 255, 255, 255],
            [0, 0, 0, 0],
            true,
        )
        .expect("render_text_bgra should succeed");
        assert!(w >= 100 && h >= 40, "unexpected size {w}x{h}");
        let opaque_pixels = bgra.as_chunks::<4>().0.iter().filter(|p| p[3] > 200).count();
        let transparent_pixels = bgra.as_chunks::<4>().0.iter().filter(|p| p[3] == 0).count();
        assert!(opaque_pixels > 100, "expected visible glyph pixels");
        assert!(transparent_pixels > 100, "expected transparent background pixels");
    }
}
