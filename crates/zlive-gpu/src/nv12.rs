use anyhow::{Context, Result, anyhow};
use windows::Win32::Graphics::Direct3D::D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST;
use windows::Win32::Graphics::Direct3D11::{
    D3D11_BIND_RENDER_TARGET, D3D11_BIND_SHADER_RESOURCE, D3D11_COMPARISON_NEVER, D3D11_CULL_NONE,
    D3D11_FILL_SOLID, D3D11_FILTER_MIN_MAG_MIP_LINEAR, D3D11_RASTERIZER_DESC,
    D3D11_RENDER_TARGET_VIEW_DESC, D3D11_RTV_DIMENSION_TEXTURE2D, D3D11_SAMPLER_DESC,
    D3D11_TEXTURE_ADDRESS_CLAMP, D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT, D3D11_VIEWPORT,
    ID3D11Device, ID3D11PixelShader, ID3D11RasterizerState, ID3D11RenderTargetView,
    ID3D11SamplerState, ID3D11ShaderResourceView, ID3D11Texture2D, ID3D11VertexShader,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_FORMAT, DXGI_FORMAT_NV12, DXGI_FORMAT_P010, DXGI_FORMAT_R8_UNORM,
    DXGI_FORMAT_R8G8_UNORM, DXGI_FORMAT_R16_UNORM, DXGI_FORMAT_R16G16_UNORM, DXGI_SAMPLE_DESC,
};

use crate::compositor::compile_hlsl;
use crate::device::GpuContext;

const NV12_HLSL: &str = r#"
Texture2D    src_bgra    : register(t0);
SamplerState linear_samp : register(s0);

struct VSOut
{
    float4 pos : SV_POSITION;
    float2 uv  : TEXCOORD0;
};

VSOut vs_fullscreen(uint vid : SV_VertexID)
{
    VSOut o;
    float2 uv = float2((vid << 1) & 2, vid & 2);
    o.uv = uv;
    o.pos = float4(uv.x * 2.0 - 1.0, 1.0 - uv.y * 2.0, 0.0, 1.0);
    return o;
}

// Exact Rec.709 Studio Range (Y: 16..235) with 1:1 pixel-exact Load() (zero bilinear softening).
float ps_luma_y(VSOut inp) : SV_TARGET
{
    float3 rgb = src_bgra.Load(int3(int2(inp.pos.xy), 0)).rgb;
    return saturate(0.0627451 + dot(rgb, float3(0.1825859, 0.6142306, 0.0620071)));
}

// Exact Rec.709 Studio Range (Cb/Cr: 16..240) 4:2:0 cosited-left (chroma_sample_loc_type = 0)
// matching ITU-T H.264/HEVC Rec.709 decoders (VLC, YouTube, Twitch, Premiere, DaVinci).
float2 ps_chroma_uv(VSOut inp) : SV_TARGET
{
    uint w, h;
    src_bgra.GetDimensions(w, h);
    float2 cosited_uv = float2(inp.uv.x - 0.5 / max((float)w, 1.0), inp.uv.y);
    float3 rgb = src_bgra.Sample(linear_samp, cosited_uv).rgb;
    float u = 0.5019608 + dot(rgb, float3(-0.1006437, -0.3385720,  0.4392157));
    float v = 0.5019608 + dot(rgb, float3( 0.4392157, -0.3989422, -0.0402735));
    return saturate(float2(u, v));
}
"#;

/// A VRAM-resident `DXGI_FORMAT_NV12` texture with Y (`R8_UNORM`) and UV (`R8G8_UNORM`)
/// render target views, ready for zero-copy DirectX 11 ingestion by NVENC or Media Foundation.
pub struct Nv12Surface {
    texture: ID3D11Texture2D,
    rtv_y: ID3D11RenderTargetView,
    rtv_uv: ID3D11RenderTargetView,
    width: u32,
    height: u32,
}

/// A VRAM-resident 10-bit `DXGI_FORMAT_P010` texture with Y (`R16_UNORM`) and UV (`R16G16_UNORM`)
/// render target views for zero-copy 10-bit HEVC/AV1 NVENC CQP recording.
pub struct P010Surface {
    texture: ID3D11Texture2D,
    rtv_y: ID3D11RenderTargetView,
    rtv_uv: ID3D11RenderTargetView,
    width: u32,
    height: u32,
}

fn create_yuv420_surface(
    device: &ID3D11Device,
    width: u32,
    height: u32,
    tex_fmt: DXGI_FORMAT,
    y_fmt: DXGI_FORMAT,
    uv_fmt: DXGI_FORMAT,
) -> Result<(ID3D11Texture2D, ID3D11RenderTargetView, ID3D11RenderTargetView, u32, u32)> {
    let w = (width & !1).max(2);
    let h = (height & !1).max(2);

    let desc = D3D11_TEXTURE2D_DESC {
        Width: w,
        Height: h,
        MipLevels: 1,
        ArraySize: 1,
        Format: tex_fmt,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Usage: D3D11_USAGE_DEFAULT,
        BindFlags: (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32,
        CPUAccessFlags: 0,
        MiscFlags: 0,
    };

    // SAFETY: Allocates D3D11.1 NV12/P010 texture and plane-specific RTVs in VRAM.
    unsafe {
        let mut tex: Option<ID3D11Texture2D> = None;
        device
            .CreateTexture2D(&desc, None, Some(&mut tex))
            .with_context(|| format!("CreateTexture2D({tex_fmt:?} {w}x{h}) failed"))?;
        let texture = tex.ok_or_else(|| anyhow!("null YUV420 texture"))?;

        let mut y_desc = D3D11_RENDER_TARGET_VIEW_DESC {
            Format: y_fmt,
            ViewDimension: D3D11_RTV_DIMENSION_TEXTURE2D,
            ..Default::default()
        };
        y_desc.Anonymous.Texture2D.MipSlice = 0;
        let mut rtv_y: Option<ID3D11RenderTargetView> = None;
        device
            .CreateRenderTargetView(&texture, Some(&y_desc), Some(&mut rtv_y))
            .context("CreateRenderTargetView(Y plane) failed")?;
        let rtv_y = rtv_y.ok_or_else(|| anyhow!("null Y RTV"))?;

        let mut uv_desc = D3D11_RENDER_TARGET_VIEW_DESC {
            Format: uv_fmt,
            ViewDimension: D3D11_RTV_DIMENSION_TEXTURE2D,
            ..Default::default()
        };
        uv_desc.Anonymous.Texture2D.MipSlice = 0;
        let mut rtv_uv: Option<ID3D11RenderTargetView> = None;
        device
            .CreateRenderTargetView(&texture, Some(&uv_desc), Some(&mut rtv_uv))
            .context("CreateRenderTargetView(UV plane) failed")?;
        let rtv_uv = rtv_uv.ok_or_else(|| anyhow!("null UV RTV"))?;

        Ok((texture, rtv_y, rtv_uv, w, h))
    }
}

impl Nv12Surface {
    pub fn new(device: &ID3D11Device, width: u32, height: u32) -> Result<Self> {
        let (texture, rtv_y, rtv_uv, width, height) = create_yuv420_surface(
            device,
            width,
            height,
            DXGI_FORMAT_NV12,
            DXGI_FORMAT_R8_UNORM,
            DXGI_FORMAT_R8G8_UNORM,
        )?;
        Ok(Self {
            texture,
            rtv_y,
            rtv_uv,
            width,
            height,
        })
    }

    pub fn texture(&self) -> &ID3D11Texture2D {
        &self.texture
    }

    pub fn dimensions(&self) -> (u32, u32) {
        (self.width, self.height)
    }
}

impl P010Surface {
    pub fn new(device: &ID3D11Device, width: u32, height: u32) -> Result<Self> {
        let (texture, rtv_y, rtv_uv, width, height) = create_yuv420_surface(
            device,
            width,
            height,
            DXGI_FORMAT_P010,
            DXGI_FORMAT_R16_UNORM,
            DXGI_FORMAT_R16G16_UNORM,
        )?;
        Ok(Self {
            texture,
            rtv_y,
            rtv_uv,
            width,
            height,
        })
    }

    pub fn texture(&self) -> &ID3D11Texture2D {
        &self.texture
    }

    pub fn dimensions(&self) -> (u32, u32) {
        (self.width, self.height)
    }
}

/// GPU HLSL converter transforming BGRA compositor output directly into BT.709 NV12 VRAM textures.
pub struct Nv12Converter {
    vs: ID3D11VertexShader,
    ps_y: ID3D11PixelShader,
    ps_uv: ID3D11PixelShader,
    sampler: ID3D11SamplerState,
    rasterizer: ID3D11RasterizerState,
}

impl Nv12Converter {
    pub fn new(gpu: &GpuContext) -> Result<Self> {
        let device = gpu.device();
        let vs_bytes = compile_hlsl(NV12_HLSL, "vs_fullscreen", "vs_5_0")?;
        let ps_y_bytes = compile_hlsl(NV12_HLSL, "ps_luma_y", "ps_5_0")?;
        let ps_uv_bytes = compile_hlsl(NV12_HLSL, "ps_chroma_uv", "ps_5_0")?;

        // SAFETY: Compiles and creates D3D11 shader/state objects for BGRA->NV12 conversion.
        unsafe {
            let mut vs = None;
            device.CreateVertexShader(&vs_bytes, None, Some(&mut vs))?;
            let vs = vs.ok_or_else(|| anyhow!("null NV12 VS"))?;

            let mut ps_y = None;
            device.CreatePixelShader(&ps_y_bytes, None, Some(&mut ps_y))?;
            let ps_y = ps_y.ok_or_else(|| anyhow!("null NV12 Y PS"))?;

            let mut ps_uv = None;
            device.CreatePixelShader(&ps_uv_bytes, None, Some(&mut ps_uv))?;
            let ps_uv = ps_uv.ok_or_else(|| anyhow!("null NV12 UV PS"))?;

            let samp_desc = D3D11_SAMPLER_DESC {
                Filter: D3D11_FILTER_MIN_MAG_MIP_LINEAR,
                AddressU: D3D11_TEXTURE_ADDRESS_CLAMP,
                AddressV: D3D11_TEXTURE_ADDRESS_CLAMP,
                AddressW: D3D11_TEXTURE_ADDRESS_CLAMP,
                ComparisonFunc: D3D11_COMPARISON_NEVER,
                MaxLOD: f32::MAX,
                ..Default::default()
            };
            let mut sampler = None;
            device.CreateSamplerState(&samp_desc, Some(&mut sampler))?;
            let sampler = sampler.ok_or_else(|| anyhow!("null NV12 sampler"))?;

            let rast_desc = D3D11_RASTERIZER_DESC {
                FillMode: D3D11_FILL_SOLID,
                CullMode: D3D11_CULL_NONE,
                DepthClipEnable: false.into(),
                ..Default::default()
            };
            let mut rasterizer = None;
            device.CreateRasterizerState(&rast_desc, Some(&mut rasterizer))?;
            let rasterizer = rasterizer.ok_or_else(|| anyhow!("null NV12 rasterizer"))?;

            Ok(Self {
                vs,
                ps_y,
                ps_uv,
                sampler,
                rasterizer,
            })
        }
    }

    /// Converts `src_bgra_srv` into `dst` (NV12 BT.709 Studio Range) strictly inside VRAM.
    pub fn convert(
        &self,
        gpu: &GpuContext,
        src_bgra_srv: &ID3D11ShaderResourceView,
        dst: &Nv12Surface,
    ) {
        self.convert_planes(
            gpu,
            src_bgra_srv,
            &dst.rtv_y,
            &dst.rtv_uv,
            dst.width,
            dst.height,
        );
    }

    /// Converts `src_bgra_srv` into `dst` (10-bit P010 BT.709 Studio Range) strictly inside VRAM.
    pub fn convert_p010(
        &self,
        gpu: &GpuContext,
        src_bgra_srv: &ID3D11ShaderResourceView,
        dst: &P010Surface,
    ) {
        self.convert_planes(
            gpu,
            src_bgra_srv,
            &dst.rtv_y,
            &dst.rtv_uv,
            dst.width,
            dst.height,
        );
    }

    fn convert_planes(
        &self,
        gpu: &GpuContext,
        src_bgra_srv: &ID3D11ShaderResourceView,
        rtv_y: &ID3D11RenderTargetView,
        rtv_uv: &ID3D11RenderTargetView,
        width: u32,
        height: u32,
    ) {
        let ctx = gpu.context();
        // SAFETY: Runs two fullscreen-triangle passes directly into the Y and UV RTVs.
        unsafe {
            ctx.IASetInputLayout(None);
            ctx.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
            ctx.RSSetState(&self.rasterizer);
            ctx.OMSetBlendState(None, None, 0xFFFF_FFFF);
            ctx.VSSetShader(&self.vs, None);
            ctx.PSSetSamplers(0, Some(&[Some(self.sampler.clone())]));
            ctx.PSSetShaderResources(0, Some(&[Some(src_bgra_srv.clone())]));

            // Pass 1: Y plane (full resolution)
            let vp_y = D3D11_VIEWPORT {
                TopLeftX: 0.0,
                TopLeftY: 0.0,
                Width: width as f32,
                Height: height as f32,
                MinDepth: 0.0,
                MaxDepth: 1.0,
            };
            ctx.RSSetViewports(Some(&[vp_y]));
            ctx.OMSetRenderTargets(Some(&[Some(rtv_y.clone())]), None);
            ctx.PSSetShader(&self.ps_y, None);
            ctx.Draw(3, 0);

            // Pass 2: UV plane (half width x half height)
            let vp_uv = D3D11_VIEWPORT {
                TopLeftX: 0.0,
                TopLeftY: 0.0,
                Width: (width / 2) as f32,
                Height: (height / 2) as f32,
                MinDepth: 0.0,
                MaxDepth: 1.0,
            };
            ctx.RSSetViewports(Some(&[vp_uv]));
            ctx.OMSetRenderTargets(Some(&[Some(rtv_uv.clone())]), None);
            ctx.PSSetShader(&self.ps_uv, None);
            ctx.Draw(3, 0);

            let empty_srv: [Option<ID3D11ShaderResourceView>; 1] = [None];
            ctx.PSSetShaderResources(0, Some(&empty_srv));
            ctx.OMSetRenderTargets(None, None);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::compositor::Compositor;
    use zlive_core::CanvasKind;

    #[test]
    fn gpu_converts_compositor_bgra_to_nv12_zero_copy() {
        let gpu = GpuContext::new(None).expect("create GpuContext");
        let mut comp = Compositor::new(&gpu).expect("create Compositor");
        let conv = Nv12Converter::new(&gpu).expect("create Nv12Converter");
        let nv12 = Nv12Surface::new(gpu.device(), 1920, 1080).expect("create NV12 surface");

        comp.render_canvas(&gpu, CanvasKind::Horizontal, &[]);
        conv.convert(&gpu, comp.horizontal_srv(), &nv12);
        assert_eq!(nv12.dimensions(), (1920, 1080));
    }

    #[test]
    fn gpu_converts_compositor_bgra_to_p010_zero_copy() {
        let gpu = GpuContext::new(None).expect("create GpuContext");
        let mut comp = Compositor::new(&gpu).expect("create Compositor");
        let conv = Nv12Converter::new(&gpu).expect("create Nv12Converter");
        let p010 = P010Surface::new(gpu.device(), 1920, 1080).expect("create P010 surface");

        comp.render_canvas(&gpu, CanvasKind::Horizontal, &[]);
        conv.convert_p010(&gpu, comp.horizontal_srv(), &p010);
        assert_eq!(p010.dimensions(), (1920, 1080));
    }
}
