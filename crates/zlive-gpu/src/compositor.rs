use std::ffi::c_void;
use std::mem::size_of;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow};
use bytemuck::{Pod, Zeroable};
use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
use windows::Win32::Graphics::Direct3D::{
    D3D_PRIMITIVE_TOPOLOGY_TRIANGLESTRIP, D3D_SRV_DIMENSION_TEXTURE2D, ID3DBlob,
};
use windows::Win32::Graphics::Direct3D11::{
    D3D11_BIND_CONSTANT_BUFFER, D3D11_BIND_RENDER_TARGET, D3D11_BIND_SHADER_RESOURCE,
    D3D11_BLEND_DESC, D3D11_BLEND_INV_SRC_ALPHA, D3D11_BLEND_ONE, D3D11_BLEND_OP_ADD,
    D3D11_BLEND_SRC_ALPHA, D3D11_BUFFER_DESC, D3D11_COLOR_WRITE_ENABLE_ALL,
    D3D11_COMPARISON_NEVER, D3D11_CPU_ACCESS_WRITE, D3D11_CULL_NONE, D3D11_FILL_SOLID,
    D3D11_FILTER_MIN_MAG_MIP_LINEAR, D3D11_MAP_WRITE_DISCARD, D3D11_MAPPED_SUBRESOURCE,
    D3D11_RASTERIZER_DESC, D3D11_RENDER_TARGET_BLEND_DESC, D3D11_RESOURCE_MISC_SHARED,
    D3D11_RESOURCE_MISC_SHARED_KEYEDMUTEX, D3D11_SAMPLER_DESC,
    D3D11_SHADER_RESOURCE_VIEW_DESC, D3D11_TEXTURE_ADDRESS_CLAMP, D3D11_TEXTURE2D_DESC,
    D3D11_USAGE_DEFAULT, D3D11_USAGE_DYNAMIC, D3D11_VIEWPORT, ID3D11BlendState, ID3D11Buffer,
    ID3D11Device, ID3D11DeviceContext, ID3D11PixelShader, ID3D11RasterizerState,
    ID3D11RenderTargetView, ID3D11SamplerState, ID3D11ShaderResourceView, ID3D11Texture2D,
    ID3D11VertexShader,
};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC};
use windows::Win32::Graphics::Dxgi::{IDXGIKeyedMutex, IDXGIResource};
use windows::core::{Interface, PCSTR};
use zlive_core::{
    CanvasKind, HORIZONTAL_HEIGHT, HORIZONTAL_WIDTH, LayerTransform, ScaleFilter, VERTICAL_HEIGHT,
    VERTICAL_WIDTH,
};

use crate::device::GpuContext;
use crate::effects::EffectPipeline;

const COMPOSITOR_HLSL: &str = r#"
cbuffer LayerConstants : register(b0)
{
    float4 layer_rect;      // x, y, width, height in canvas px
    float4 canvas_and_src;  // canvas_w, canvas_h, src_w, src_h
    float4 uv_bounds;       // u_min, v_min, u_max, v_max
    float4 border_color;    // r, g, b, a
    float4 solid_color;     // r, g, b, a
    float4 style_a;         // opacity, corner_radius_px, border_width_px, shadow_strength
    float4 style_b;         // sharpness, brightness, contrast, saturation
    uint4  flags;           // mode: 0 = opaque_tex, 1 = alpha_tex, 2 = solid_color
};

Texture2D    src_tex     : register(t0);
SamplerState linear_samp : register(s0);

struct VSOut
{
    float4 pos       : SV_POSITION;
    float2 local_px  : TEXCOORD0;
    float2 uv        : TEXCOORD1;
};

VSOut vs_main(uint vid : SV_VertexID)
{
    float shadow_pad = (style_a.w > 0.001) ? 32.0 : 2.0;

    float2 corner = float2((vid & 1u) != 0u ? 1.0 : 0.0, (vid & 2u) != 0u ? 1.0 : 0.0);
    float2 rect_pos = layer_rect.xy - shadow_pad;
    float2 rect_size = layer_rect.zw + shadow_pad * 2.0;
    float2 canvas_px = rect_pos + corner * rect_size;

    float2 ndc = float2(
        (canvas_px.x / canvas_and_src.x) * 2.0 - 1.0,
        1.0 - (canvas_px.y / canvas_and_src.y) * 2.0
    );

    float2 local_px = canvas_px - layer_rect.xy;
    float2 norm = local_px / max(layer_rect.zw, float2(1.0, 1.0));
    float2 uv = lerp(uv_bounds.xy, uv_bounds.zw, norm);

    VSOut o;
    o.pos = float4(ndc, 0.0, 1.0);
    o.local_px = local_px;
    o.uv = uv;
    return o;
}

float sd_rounded_box(float2 p, float2 half_size, float radius)
{
    float r = min(radius, min(half_size.x, half_size.y));
    float2 q = abs(p) - (half_size - r);
    return length(max(q, 0.0)) + min(max(q.x, q.y), 0.0) - r;
}

float3 sample_bicubic_catmull_rom(float2 uv)
{
    float2 tex_size = max(canvas_and_src.zw, float2(1.0, 1.0));
    float2 inv_tex = 1.0 / tex_size;
    float2 sample_pos = uv * tex_size;
    float2 tex_pos1 = floor(sample_pos - 0.5) + 0.5;
    float2 f = sample_pos - tex_pos1;

    float2 w0 = f * (-0.5 + f * (1.0 - 0.5 * f));
    float2 w1 = 1.0 + f * f * (-2.5 + 1.5 * f);
    float2 w2 = f * (0.5 + f * (2.0 - 1.5 * f));
    float2 w3 = f * f * (-0.5 + 0.5 * f);

    float2 w12 = w1 + w2;
    float2 offset12 = w2 / max(w12, float2(1e-5, 1e-5));

    float2 tc0 = (tex_pos1 - 1.0) * inv_tex;
    float2 tc3 = (tex_pos1 + 2.0) * inv_tex;
    float2 tc12 = (tex_pos1 + offset12) * inv_tex;

    float3 sum = 0.0;
    sum += src_tex.SampleLevel(linear_samp, clamp(float2(tc0.x,  tc0.y),  0.0, 1.0), 0).rgb * (w0.x  * w0.y);
    sum += src_tex.SampleLevel(linear_samp, clamp(float2(tc12.x, tc0.y),  0.0, 1.0), 0).rgb * (w12.x * w0.y);
    sum += src_tex.SampleLevel(linear_samp, clamp(float2(tc3.x,  tc0.y),  0.0, 1.0), 0).rgb * (w3.x  * w0.y);

    sum += src_tex.SampleLevel(linear_samp, clamp(float2(tc0.x,  tc12.y), 0.0, 1.0), 0).rgb * (w0.x  * w12.y);
    sum += src_tex.SampleLevel(linear_samp, clamp(float2(tc12.x, tc12.y), 0.0, 1.0), 0).rgb * (w12.x * w12.y);
    sum += src_tex.SampleLevel(linear_samp, clamp(float2(tc3.x,  tc12.y), 0.0, 1.0), 0).rgb * (w3.x  * w12.y);

    sum += src_tex.SampleLevel(linear_samp, clamp(float2(tc0.x,  tc3.y),  0.0, 1.0), 0).rgb * (w0.x  * w3.y);
    sum += src_tex.SampleLevel(linear_samp, clamp(float2(tc12.x, tc3.y),  0.0, 1.0), 0).rgb * (w12.x * w3.y);
    sum += src_tex.SampleLevel(linear_samp, clamp(float2(tc3.x,  tc3.y),  0.0, 1.0), 0).rgb * (w3.x  * w3.y);

    return saturate(sum);
}

float lanczos2_weight(float x)
{
    float ax = abs(x);
    if (ax < 1e-4) {
        return 1.0;
    }
    if (ax >= 2.0) {
        return 0.0;
    }
    const float PI = 3.14159265;
    float px = PI * ax;
    return (2.0 * sin(px) * sin(px * 0.5)) / (px * px);
}

float3 sample_lanczos2(float2 uv)
{
    float2 tex_size = max(canvas_and_src.zw, float2(1.0, 1.0));
    int2 max_coord = int2(tex_size) - int2(1, 1);
    float2 sample_pos = uv * tex_size - 0.5;
    int2 base = int2(floor(sample_pos));
    float2 f = sample_pos - float2(base);

    float wx[4];
    float wy[4];
    [unroll]
    for (int k = 0; k < 4; k++) {
        float d = float(k - 1);
        wx[k] = lanczos2_weight(f.x - d);
        wy[k] = lanczos2_weight(f.y - d);
    }

    float3 sum = 0.0;
    float w_total = 0.0;
    [unroll]
    for (int j = 0; j < 4; j++) {
        int cy = clamp(base.y + (j - 1), 0, max_coord.y);
        [unroll]
        for (int i = 0; i < 4; i++) {
            int cx = clamp(base.x + (i - 1), 0, max_coord.x);
            float w = wx[i] * wy[j];
            sum += src_tex.Load(int3(cx, cy, 0)).rgb * w;
            w_total += w;
        }
    }
    return saturate(sum / max(w_total, 1e-5));
}

float3 sample_source_filtered(float2 uv)
{
    if (flags.y == 0u) {
        return src_tex.Sample(linear_samp, uv).rgb;
    }
    float2 cropped_src = max(canvas_and_src.zw * abs(uv_bounds.zw - uv_bounds.xy), float2(1.0, 1.0));
    bool is_downscale = (cropped_src.x > layer_rect.z * 1.04) || (cropped_src.y > layer_rect.w * 1.04);
    if (!is_downscale) {
        return src_tex.Sample(linear_samp, uv).rgb;
    }
    if (flags.y == 2u) {
        return sample_lanczos2(uv);
    }
    return sample_bicubic_catmull_rom(uv);
}

float3 sample_cas(float2 uv, float sharpness)
{
    float3 c = sample_source_filtered(uv);
    if (sharpness <= 0.001) {
        return c;
    }
    float2 texel = 1.0 / max(canvas_and_src.zw, float2(1.0, 1.0));
    float3 n = src_tex.Sample(linear_samp, uv + float2(0.0, -texel.y)).rgb;
    float3 s = src_tex.Sample(linear_samp, uv + float2(0.0,  texel.y)).rgb;
    float3 w = src_tex.Sample(linear_samp, uv + float2(-texel.x, 0.0)).rgb;
    float3 e = src_tex.Sample(linear_samp, uv + float2( texel.x, 0.0)).rgb;

    float3 min_rgb = min(c, min(min(n, s), min(w, e)));
    float3 max_rgb = max(c, max(max(n, s), max(w, e)));
    float3 avg = (n + s + w + e) * 0.25;

    // Contrast-adaptive clamp prevents haloing on crisp game HUD edges.
    float3 detail = c - avg;
    float3 sharpened = c + detail * (sharpness * 1.15);
    return clamp(sharpened, min_rgb * 0.92, max_rgb * 1.08);
}

float3 apply_color_grade(float3 rgb, float brightness, float contrast, float saturation)
{
    float3 c = (rgb - 0.5) * contrast + 0.5 + brightness;
    float luma = dot(c, float3(0.2126, 0.7152, 0.0722));
    c = lerp(float3(luma, luma, luma), c, saturation);
    return saturate(c);
}

float4 ps_main(VSOut inp) : SV_TARGET
{
    float2 half_size = layer_rect.zw * 0.5;
    float2 p = inp.local_px - half_size;
    float radius = style_a.y;
    float dist = sd_rounded_box(p, half_size, radius);

    float opacity = saturate(style_a.x);
    float shadow_strength = saturate(style_a.w);

    // Outer drop shadow region
    float shadow_alpha = 0.0;
    if (shadow_strength > 0.001) {
        float shadow_dist = sd_rounded_box(p - float2(0.0, 8.0), half_size, radius);
        shadow_alpha = exp(-max(shadow_dist, 0.0) * 0.14) * shadow_strength * 0.55 * opacity;
    }

    float shape_mask = saturate(0.5 - dist);
    if (shape_mask <= 0.0005 && shadow_alpha <= 0.0005) {
        discard;
    }

    float4 base_col;
    if (flags.x == 2u) {
        base_col = solid_color;
    } else {
        float4 raw = src_tex.Sample(linear_samp, inp.uv);
        float3 rgb = sample_cas(inp.uv, style_b.x);
        rgb = apply_color_grade(rgb, style_b.y, style_b.z, style_b.w);
        float alpha = (flags.x == 1u) ? raw.a : 1.0;
        base_col = float4(rgb, alpha);
    }

    // Crisp anti-aliased inner border
    float border_w = style_a.z;
    if (border_w > 0.25 && shape_mask > 0.001) {
        float inner_mask = saturate(0.5 - (dist + border_w));
        float border_mix = saturate(1.0 - inner_mask) * border_color.a;
        base_col.rgb = lerp(base_col.rgb, border_color.rgb, border_mix);
        base_col.a = max(base_col.a, border_mix);
    }

    float fg_a = base_col.a * shape_mask * opacity;
    // Composite layer over soft drop shadow cleanly.
    float out_a = fg_a + shadow_alpha * (1.0 - fg_a);
    float3 out_rgb = (out_a > 0.0001) ? (base_col.rgb * fg_a) / out_a : float3(0.0, 0.0, 0.0);
    return float4(out_rgb, out_a);
}
"#;

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct LayerConstants {
    layer_rect: [f32; 4],
    canvas_and_src: [f32; 4],
    uv_bounds: [f32; 4],
    border_color: [f32; 4],
    solid_color: [f32; 4],
    style_a: [f32; 4],
    style_b: [f32; 4],
    flags: [u32; 4],
}

/// A single layer ready to be composited onto a canvas during a frame.
pub struct DrawLayer<'a> {
    pub transform: LayerTransform,
    pub solid_color: [f32; 4],
    pub texture: Option<&'a ID3D11ShaderResourceView>,
    pub texture_size: [f32; 2],
    /// True for PNG overlays with real transparency; false for WGC/camera opaque frames (ignores alpha=0).
    pub use_source_alpha: bool,
}

struct CanvasTarget {
    texture: ID3D11Texture2D,
    rtv: ID3D11RenderTargetView,
    srv: ID3D11ShaderResourceView,
    width: u32,
    height: u32,
}

impl CanvasTarget {
    fn new(device: &ID3D11Device, width: u32, height: u32) -> Result<Self> {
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
            BindFlags: (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32,
            CPUAccessFlags: 0,
            MiscFlags: D3D11_RESOURCE_MISC_SHARED.0 as u32,
        };

        // SAFETY: Standard D3D11 2D render target + shader resource texture allocation in VRAM.
        unsafe {
            let mut tex: Option<ID3D11Texture2D> = None;
            device
                .CreateTexture2D(&desc, None, Some(&mut tex))
                .with_context(|| format!("CreateTexture2D({width}x{height}) failed"))?;
            let texture = tex.ok_or_else(|| anyhow!("CreateTexture2D returned null"))?;

            let mut rtv: Option<ID3D11RenderTargetView> = None;
            device
                .CreateRenderTargetView(&texture, None, Some(&mut rtv))
                .context("CreateRenderTargetView failed")?;
            let rtv = rtv.ok_or_else(|| anyhow!("CreateRenderTargetView returned null"))?;

            let mut srv_desc = D3D11_SHADER_RESOURCE_VIEW_DESC {
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                ViewDimension: D3D_SRV_DIMENSION_TEXTURE2D,
                ..Default::default()
            };
            srv_desc.Anonymous.Texture2D.MipLevels = 1;
            let mut srv: Option<ID3D11ShaderResourceView> = None;
            device
                .CreateShaderResourceView(&texture, Some(&srv_desc), Some(&mut srv))
                .context("CreateShaderResourceView failed")?;
            let srv = srv.ok_or_else(|| anyhow!("CreateShaderResourceView returned null"))?;

            Ok(Self {
                texture,
                rtv,
                srv,
                width,
                height,
            })
        }
    }
}

struct PreviewTarget {
    texture: ID3D11Texture2D,
    keyed_mutex: IDXGIKeyedMutex,
}

impl PreviewTarget {
    fn new(device: &ID3D11Device, width: u32, height: u32) -> Result<Self> {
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
            MiscFlags: D3D11_RESOURCE_MISC_SHARED_KEYEDMUTEX.0 as u32,
        };
        // SAFETY: Standard D3D11 shared keyed-mutex texture allocation for cross-device UI preview.
        unsafe {
            let mut tex: Option<ID3D11Texture2D> = None;
            device
                .CreateTexture2D(&desc, None, Some(&mut tex))
                .with_context(|| format!("CreateTexture2D preview({width}x{height}) failed"))?;
            let texture = tex.ok_or_else(|| anyhow!("CreateTexture2D preview returned null"))?;
            let keyed_mutex: IDXGIKeyedMutex = texture
                .cast()
                .context("Preview texture -> IDXGIKeyedMutex failed")?;
            Ok(Self {
                texture,
                keyed_mutex,
            })
        }
    }
}

struct ActiveFade {
    started: Instant,
    duration: Duration,
}

/// Dual-canvas zero-copy HLSL compositor rendering Horizontal (16:9) and Vertical (9:16)
/// simultaneously on the shared `GpuContext` device.
pub struct Compositor {
    horizontal: CanvasTarget,
    vertical: CanvasTarget,
    horizontal_prev: CanvasTarget,
    vertical_prev: CanvasTarget,
    preview_h: PreviewTarget,
    preview_v: PreviewTarget,
    vs: ID3D11VertexShader,
    ps: ID3D11PixelShader,
    cbuffer: ID3D11Buffer,
    sampler: ID3D11SamplerState,
    blend_state: ID3D11BlendState,
    rasterizer: ID3D11RasterizerState,
    effects: EffectPipeline,
    active_fade: Option<ActiveFade>,
    scale_filter: ScaleFilter,
}

pub(crate) fn compile_hlsl(source: &str, entry: &str, target: &str) -> Result<Vec<u8>> {
    let entry_c = std::ffi::CString::new(entry)?;
    let target_c = std::ffi::CString::new(target)?;
    let mut code: Option<ID3DBlob> = None;
    let mut errors: Option<ID3DBlob> = None;

    // SAFETY: Compiles in-memory HLSL source using Windows built-in D3DCompiler.
    unsafe {
        let res = D3DCompile(
            source.as_ptr().cast::<c_void>(),
            source.len(),
            PCSTR::null(),
            None,
            None,
            PCSTR(entry_c.as_ptr().cast()),
            PCSTR(target_c.as_ptr().cast()),
            0,
            0,
            &mut code,
            Some(&mut errors),
        );
        if let Err(err) = res {
            let msg = errors
                .as_ref()
                .map(|blob| {
                    let slice = std::slice::from_raw_parts(
                        blob.GetBufferPointer().cast::<u8>(),
                        blob.GetBufferSize(),
                    );
                    String::from_utf8_lossy(slice).into_owned()
                })
                .unwrap_or_else(|| format!("{err:?}"));
            return Err(anyhow!("HLSL compile error ({entry}/{target}): {msg}"));
        }
        let blob = code.ok_or_else(|| anyhow!("D3DCompile returned null bytecode"))?;
        let slice =
            std::slice::from_raw_parts(blob.GetBufferPointer().cast::<u8>(), blob.GetBufferSize());
        Ok(slice.to_vec())
    }
}

impl Compositor {
    pub fn new(gpu: &GpuContext) -> Result<Self> {
        let device = gpu.device();

        let horizontal = CanvasTarget::new(device, HORIZONTAL_WIDTH, HORIZONTAL_HEIGHT)?;
        let vertical = CanvasTarget::new(device, VERTICAL_WIDTH, VERTICAL_HEIGHT)?;
        let horizontal_prev = CanvasTarget::new(device, HORIZONTAL_WIDTH, HORIZONTAL_HEIGHT)?;
        let vertical_prev = CanvasTarget::new(device, VERTICAL_WIDTH, VERTICAL_HEIGHT)?;
        let preview_h = PreviewTarget::new(device, HORIZONTAL_WIDTH, HORIZONTAL_HEIGHT)?;
        let preview_v = PreviewTarget::new(device, VERTICAL_WIDTH, VERTICAL_HEIGHT)?;
        let effects = EffectPipeline::new(gpu)?;

        let vs_bytes = compile_hlsl(COMPOSITOR_HLSL, "vs_main", "vs_5_0")?;
        let ps_bytes = compile_hlsl(COMPOSITOR_HLSL, "ps_main", "ps_5_0")?;

        // SAFETY: Creates pipeline objects from validated HLSL bytecode on the shared D3D11 device.
        unsafe {
            let mut vs: Option<ID3D11VertexShader> = None;
            device
                .CreateVertexShader(&vs_bytes, None, Some(&mut vs))
                .context("CreateVertexShader failed")?;
            let vs = vs.ok_or_else(|| anyhow!("null vertex shader"))?;

            let mut ps: Option<ID3D11PixelShader> = None;
            device
                .CreatePixelShader(&ps_bytes, None, Some(&mut ps))
                .context("CreatePixelShader failed")?;
            let ps = ps.ok_or_else(|| anyhow!("null pixel shader"))?;

            let cb_desc = D3D11_BUFFER_DESC {
                ByteWidth: size_of::<LayerConstants>() as u32,
                Usage: D3D11_USAGE_DYNAMIC,
                BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
                CPUAccessFlags: D3D11_CPU_ACCESS_WRITE.0 as u32,
                ..Default::default()
            };
            let mut cbuffer: Option<ID3D11Buffer> = None;
            device
                .CreateBuffer(&cb_desc, None, Some(&mut cbuffer))
                .context("CreateBuffer(LayerConstants) failed")?;
            let cbuffer = cbuffer.ok_or_else(|| anyhow!("null constant buffer"))?;

            let samp_desc = D3D11_SAMPLER_DESC {
                Filter: D3D11_FILTER_MIN_MAG_MIP_LINEAR,
                AddressU: D3D11_TEXTURE_ADDRESS_CLAMP,
                AddressV: D3D11_TEXTURE_ADDRESS_CLAMP,
                AddressW: D3D11_TEXTURE_ADDRESS_CLAMP,
                ComparisonFunc: D3D11_COMPARISON_NEVER,
                MaxLOD: f32::MAX,
                ..Default::default()
            };
            let mut sampler: Option<ID3D11SamplerState> = None;
            device
                .CreateSamplerState(&samp_desc, Some(&mut sampler))
                .context("CreateSamplerState failed")?;
            let sampler = sampler.ok_or_else(|| anyhow!("null sampler"))?;

            let mut blend_desc = D3D11_BLEND_DESC::default();
            blend_desc.RenderTarget[0] = D3D11_RENDER_TARGET_BLEND_DESC {
                BlendEnable: true.into(),
                SrcBlend: D3D11_BLEND_SRC_ALPHA,
                DestBlend: D3D11_BLEND_INV_SRC_ALPHA,
                BlendOp: D3D11_BLEND_OP_ADD,
                SrcBlendAlpha: D3D11_BLEND_ONE,
                DestBlendAlpha: D3D11_BLEND_INV_SRC_ALPHA,
                BlendOpAlpha: D3D11_BLEND_OP_ADD,
                RenderTargetWriteMask: D3D11_COLOR_WRITE_ENABLE_ALL.0 as u8,
            };
            let mut blend_state: Option<ID3D11BlendState> = None;
            device
                .CreateBlendState(&blend_desc, Some(&mut blend_state))
                .context("CreateBlendState failed")?;
            let blend_state = blend_state.ok_or_else(|| anyhow!("null blend state"))?;

            let rast_desc = D3D11_RASTERIZER_DESC {
                FillMode: D3D11_FILL_SOLID,
                CullMode: D3D11_CULL_NONE,
                DepthClipEnable: false.into(),
                ..Default::default()
            };
            let mut rasterizer: Option<ID3D11RasterizerState> = None;
            device
                .CreateRasterizerState(&rast_desc, Some(&mut rasterizer))
                .context("CreateRasterizerState failed")?;
            let rasterizer = rasterizer.ok_or_else(|| anyhow!("null rasterizer"))?;

            Ok(Self {
                horizontal,
                vertical,
                horizontal_prev,
                vertical_prev,
                preview_h,
                preview_v,
                vs,
                ps,
                cbuffer,
                sampler,
                blend_state,
                rasterizer,
                effects,
                active_fade: None,
                scale_filter: ScaleFilter::AutoBicubic,
            })
        }
    }

    pub fn set_scale_filter(&mut self, filter: ScaleFilter) {
        self.scale_filter = filter;
    }

    /// Captures the current Horizontal and Vertical frames in VRAM (GPU-to-GPU copy) and begins
    /// a smooth cross-fade transition to the newly active scene.
    pub fn trigger_fade_transition(&mut self, gpu: &GpuContext, duration_ms: u32) {
        if duration_ms == 0 {
            self.active_fade = None;
            return;
        }
        // SAFETY: Copies identical-dimension BGRA render target textures strictly inside VRAM.
        unsafe {
            gpu.context()
                .CopyResource(&self.horizontal_prev.texture, &self.horizontal.texture);
            gpu.context()
                .CopyResource(&self.vertical_prev.texture, &self.vertical.texture);
        }
        self.active_fade = Some(ActiveFade {
            started: Instant::now(),
            duration: Duration::from_millis(duration_ms as u64),
        });
    }

    /// Renders all visible layers onto the chosen canvas (`Horizontal` or `Vertical`) directly in VRAM
    /// and publishes the completed frame to the shared UI preview texture.
    pub fn render_canvas(&mut self, gpu: &GpuContext, canvas: CanvasKind, layers: &[DrawLayer<'_>]) {
        self.render_canvas_with_preview(gpu, canvas, layers, true);
    }

    /// Renders all visible layers onto the chosen canvas (`Horizontal` or `Vertical`) directly in VRAM,
    /// optionally skipping the keyed-mutex preview publication when the canvas is not visible in the UI.
    pub fn render_canvas_with_preview(
        &mut self,
        gpu: &GpuContext,
        canvas: CanvasKind,
        layers: &[DrawLayer<'_>],
        publish_preview: bool,
    ) {
        let fade_prev_alpha = self.active_fade.as_ref().map(|f| {
            let t = (f.started.elapsed().as_secs_f32() / f.duration.as_secs_f32()).clamp(0.0, 1.0);
            // Smoothstep easing for cinematic studio fade.
            let eased = t * t * (3.0 - 2.0 * t);
            1.0 - eased
        });
        if fade_prev_alpha.is_some_and(|a| a <= 0.001) {
            self.active_fade = None;
        }

        let ctx = gpu.context();
        // SAFETY: Standard D3D11 render target binding and instanceless quad draw calls.
        unsafe {
            let empty_srv: [Option<ID3D11ShaderResourceView>; 1] = [None];
            ctx.PSSetShaderResources(0, Some(&empty_srv));

            let bind_compositor_state = |ctx: &ID3D11DeviceContext,
                                         target: &CanvasTarget,
                                         vs: &ID3D11VertexShader,
                                         ps: &ID3D11PixelShader,
                                         sampler: &ID3D11SamplerState,
                                         cbuffer: &ID3D11Buffer,
                                         blend_state: &ID3D11BlendState,
                                         rasterizer: &ID3D11RasterizerState| {
                let rtvs = [Some(target.rtv.clone())];
                ctx.OMSetRenderTargets(Some(&rtvs), None);
                let viewport = D3D11_VIEWPORT {
                    TopLeftX: 0.0,
                    TopLeftY: 0.0,
                    Width: target.width as f32,
                    Height: target.height as f32,
                    MinDepth: 0.0,
                    MaxDepth: 1.0,
                };
                ctx.RSSetViewports(Some(&[viewport]));
                ctx.RSSetState(rasterizer);
                ctx.OMSetBlendState(blend_state, None, 0xFFFF_FFFF);
                ctx.IASetInputLayout(None);
                ctx.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLESTRIP);
                ctx.VSSetShader(vs, None);
                ctx.PSSetShader(ps, None);
                ctx.PSSetSamplers(0, Some(&[Some(sampler.clone())]));
                let cb = [Some(cbuffer.clone())];
                ctx.VSSetConstantBuffers(0, Some(&cb));
                ctx.PSSetConstantBuffers(0, Some(&cb));
            };

            let (target, _prev_target, _) = match canvas {
                CanvasKind::Horizontal => (&self.horizontal, &self.horizontal_prev, &self.preview_h),
                CanvasKind::Vertical => (&self.vertical, &self.vertical_prev, &self.preview_v),
            };
            ctx.ClearRenderTargetView(&target.rtv, &[0.043, 0.047, 0.067, 1.0]);
            bind_compositor_state(
                ctx,
                target,
                &self.vs,
                &self.ps,
                &self.sampler,
                &self.cbuffer,
                &self.blend_state,
                &self.rasterizer,
            );

            for layer in layers {
                if !layer.transform.visible || layer.transform.style.opacity <= 0.001 {
                    continue;
                }
                let mut tex_clone: Option<ID3D11ShaderResourceView> = None;
                let mut effective_alpha = layer.use_source_alpha;
                if let Some(src_srv) = layer.texture
                    && layer.transform.effects.iter().any(|e| e.enabled)
                {
                    ctx.OMSetRenderTargets(None, None);
                    if let Some((fx_srv, fx_alpha)) = self.effects.process(
                        gpu,
                        src_srv,
                        layer.texture_size[0].max(1.0) as u32,
                        layer.texture_size[1].max(1.0) as u32,
                        layer.use_source_alpha,
                        &layer.transform.effects,
                    ) {
                        tex_clone = Some(fx_srv.clone());
                        effective_alpha = fx_alpha;
                    }
                    let target_now = match canvas {
                        CanvasKind::Horizontal => &self.horizontal,
                        CanvasKind::Vertical => &self.vertical,
                    };
                    bind_compositor_state(
                        ctx,
                        target_now,
                        &self.vs,
                        &self.ps,
                        &self.sampler,
                        &self.cbuffer,
                        &self.blend_state,
                        &self.rasterizer,
                    );
                }

                let final_srv = tex_clone.as_ref().or(layer.texture);
                let mode = match final_srv {
                    Some(_) if effective_alpha => 1u32,
                    Some(_) => 0u32,
                    None => 2u32,
                };
                let constants = LayerConstants {
                    layer_rect: [
                        layer.transform.x,
                        layer.transform.y,
                        layer.transform.width,
                        layer.transform.height,
                    ],
                    canvas_and_src: [
                        match canvas {
                            CanvasKind::Horizontal => self.horizontal.width as f32,
                            CanvasKind::Vertical => self.vertical.width as f32,
                        },
                        match canvas {
                            CanvasKind::Horizontal => self.horizontal.height as f32,
                            CanvasKind::Vertical => self.vertical.height as f32,
                        },
                        layer.texture_size[0].max(1.0),
                        layer.texture_size[1].max(1.0),
                    ],
                    uv_bounds: layer.transform.crop.uv_bounds(),
                    border_color: layer.transform.style.border_color,
                    solid_color: layer.solid_color,
                    style_a: [
                        layer.transform.style.opacity,
                        layer.transform.style.corner_radius,
                        layer.transform.style.border_width,
                        layer.transform.style.shadow_strength,
                    ],
                    style_b: [
                        layer.transform.style.sharpness,
                        layer.transform.style.brightness,
                        layer.transform.style.contrast,
                        layer.transform.style.saturation,
                    ],
                    flags: [mode, self.scale_filter.shader_id(), 0, 0],
                };
                upload_constants_buf(&self.cbuffer, ctx, &constants);
                let srvs = [final_srv.cloned()];
                ctx.PSSetShaderResources(0, Some(&srvs));
                ctx.Draw(4, 0);
            }

            let (target, prev_target, preview) = match canvas {
                CanvasKind::Horizontal => (&self.horizontal, &self.horizontal_prev, &self.preview_h),
                CanvasKind::Vertical => (&self.vertical, &self.vertical_prev, &self.preview_v),
            };
            // Cross-fade previous scene smoothly over new scene when transition is active.
            if let Some(prev_alpha) = fade_prev_alpha
                && prev_alpha > 0.001
            {
                let constants = LayerConstants {
                    layer_rect: [0.0, 0.0, target.width as f32, target.height as f32],
                    canvas_and_src: [
                        target.width as f32,
                        target.height as f32,
                        prev_target.width as f32,
                        prev_target.height as f32,
                    ],
                    uv_bounds: [0.0, 0.0, 1.0, 1.0],
                    border_color: [0.0; 4],
                    solid_color: [0.0; 4],
                    style_a: [prev_alpha, 0.0, 0.0, 0.0],
                    style_b: [0.0, 0.0, 1.0, 1.0],
                    flags: [0, 0, 0, 0],
                };
                upload_constants_buf(&self.cbuffer, ctx, &constants);
                let srvs = [Some(prev_target.srv.clone())];
                ctx.PSSetShaderResources(0, Some(&srvs));
                ctx.Draw(4, 0);
            }

            ctx.PSSetShaderResources(0, Some(&empty_srv));
            ctx.OMSetRenderTargets(None, None);

            // Publish completed frame to keyed-mutex preview texture only when visible in UI.
            if publish_preview && preview.keyed_mutex.AcquireSync(0, 0).is_ok() {
                ctx.CopyResource(&preview.texture, &target.texture);
                ctx.Flush();
                let _ = preview.keyed_mutex.ReleaseSync(0);
            }
        }
    }
}

unsafe fn upload_constants_buf(
    cbuffer: &ID3D11Buffer,
    ctx: &ID3D11DeviceContext,
    constants: &LayerConstants,
) {
    let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
    // SAFETY: Maps dynamic constant buffer with WRITE_DISCARD and copies exact POD bytes.
    unsafe {
        if ctx
            .Map(cbuffer, 0, D3D11_MAP_WRITE_DISCARD, 0, Some(&mut mapped))
            .is_ok()
        {
            std::ptr::copy_nonoverlapping(
                bytemuck::bytes_of(constants).as_ptr(),
                mapped.pData.cast::<u8>(),
                size_of::<LayerConstants>(),
            );
            ctx.Unmap(cbuffer, 0);
        }
    }
}

impl Compositor {

    pub fn horizontal_srv(&self) -> &ID3D11ShaderResourceView {
        &self.horizontal.srv
    }

    pub fn vertical_srv(&self) -> &ID3D11ShaderResourceView {
        &self.vertical.srv
    }

    pub fn horizontal_texture(&self) -> &ID3D11Texture2D {
        &self.horizontal.texture
    }

    pub fn vertical_texture(&self) -> &ID3D11Texture2D {
        &self.vertical.texture
    }

    /// Exports DXGI shared handles (`ID3D11Texture2D`) for the keyed-mutex Horizontal and Vertical
    /// preview textures so a separate UI `ID3D11Device` always reads completed frames without tearing.
    pub fn shared_handles(&self) -> Result<(usize, usize)> {
        // SAFETY: Queries legacy DXGI shared handle from valid D3D11_RESOURCE_MISC_SHARED_KEYEDMUTEX textures.
        unsafe {
            let res_h: IDXGIResource = self
                .preview_h
                .texture
                .cast()
                .context("preview_h texture -> IDXGIResource failed")?;
            let h_handle = res_h
                .GetSharedHandle()
                .context("preview_h GetSharedHandle failed")?;

            let res_v: IDXGIResource = self
                .preview_v
                .texture
                .cast()
                .context("preview_v texture -> IDXGIResource failed")?;
            let v_handle = res_v
                .GetSharedHandle()
                .context("preview_v GetSharedHandle failed")?;

            Ok((h_handle.0 as usize, v_handle.0 as usize))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use zlive_core::LayerTransform;

    #[test]
    fn compositor_initializes_and_renders_both_canvases_in_vram() {
        let gpu = GpuContext::new(None).expect("create GpuContext");
        let mut comp = Compositor::new(&gpu).expect("create Compositor");
        let layer = DrawLayer {
            transform: LayerTransform::full_canvas(CanvasKind::Horizontal),
            solid_color: [0.15, 0.12, 0.28, 1.0],
            texture: None,
            texture_size: [1920.0, 1080.0],
            use_source_alpha: false,
        };
        comp.render_canvas(&gpu, CanvasKind::Horizontal, &[layer]);
        comp.trigger_fade_transition(&gpu, 250);
        comp.render_canvas(&gpu, CanvasKind::Vertical, &[]);
    }

    #[test]
    fn compositor_downscales_with_bicubic_and_lanczos() {
        let gpu = GpuContext::new(None).expect("create GpuContext");
        let mut comp = Compositor::new(&gpu).expect("create Compositor");
        // Create a 2560x1440 source texture to trigger downscale paths (> 1080p).
        let src = CanvasTarget::new(gpu.device(), 2560, 1440).expect("create 1440p src");
        let layer = DrawLayer {
            transform: LayerTransform::full_canvas(CanvasKind::Horizontal),
            solid_color: [0.0; 4],
            texture: Some(&src.srv),
            texture_size: [2560.0, 1440.0],
            use_source_alpha: false,
        };
        for filter in ScaleFilter::ALL {
            comp.set_scale_filter(filter);
            comp.render_canvas(&gpu, CanvasKind::Horizontal, std::slice::from_ref(&layer));
        }
        gpu.flush();
    }
}
