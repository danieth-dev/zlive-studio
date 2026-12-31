use std::mem::size_of;

use anyhow::{Context, Result, anyhow};
use bytemuck::{Pod, Zeroable};
use windows::Win32::Graphics::Direct3D::{
    D3D_PRIMITIVE_TOPOLOGY_TRIANGLESTRIP, D3D_SRV_DIMENSION_TEXTURE2D,
};
use windows::Win32::Graphics::Direct3D11::{
    D3D11_BIND_CONSTANT_BUFFER, D3D11_BIND_RENDER_TARGET, D3D11_BIND_SHADER_RESOURCE,
    D3D11_BUFFER_DESC, D3D11_COMPARISON_NEVER, D3D11_CPU_ACCESS_WRITE,
    D3D11_FILTER_MIN_MAG_MIP_LINEAR, D3D11_MAP_WRITE_DISCARD, D3D11_MAPPED_SUBRESOURCE,
    D3D11_SAMPLER_DESC, D3D11_SHADER_RESOURCE_VIEW_DESC, D3D11_TEXTURE_ADDRESS_CLAMP,
    D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT, D3D11_USAGE_DYNAMIC, D3D11_VIEWPORT, ID3D11Buffer,
    ID3D11Device, ID3D11DeviceContext, ID3D11PixelShader, ID3D11RenderTargetView,
    ID3D11SamplerState, ID3D11ShaderResourceView, ID3D11Texture2D, ID3D11VertexShader,
};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC};
use zlive_core::{LayerEffect, LayerEffectKind};

use crate::compositor::compile_hlsl;
use crate::device::GpuContext;

const EFFECTS_HLSL: &str = r#"
cbuffer EffectConstants : register(b0)
{
    float4 tex_info;   // width, height, 1/width, 1/height
    float4 param_a;    // p0, p1, p2, p3
    float4 param_b;    // r, g, b, force_opaque_alpha (1.0 if input alpha should be 1.0)
    uint4  flags;      // x = mode (0..8)
};

Texture2D    src_tex     : register(t0);
SamplerState linear_samp : register(s0);

struct VSOut
{
    float4 pos : SV_POSITION;
    float2 uv  : TEXCOORD0;
};

VSOut vs_main(uint vid : SV_VertexID)
{
    float2 uv = float2((vid & 1u) != 0u ? 1.0 : 0.0, (vid & 2u) != 0u ? 1.0 : 0.0);
    float2 ndc = float2(uv.x * 2.0 - 1.0, 1.0 - uv.y * 2.0);
    VSOut o;
    o.pos = float4(ndc, 0.0, 1.0);
    o.uv = uv;
    return o;
}

float4 sample_src(float2 uv)
{
    float4 c = src_tex.Sample(linear_samp, clamp(uv, 0.0, 1.0));
    if (param_b.w > 0.5) {
        c.a = 1.0;
    }
    return c;
}

float2 rgb_to_cbcr(float3 rgb)
{
    float cb = -0.168736 * rgb.r - 0.331264 * rgb.g + 0.5 * rgb.b;
    float cr =  0.5 * rgb.r - 0.418688 * rgb.g - 0.081312 * rgb.b;
    return float2(cb, cr);
}

float3 rotate_hue(float3 col, float angle_rad)
{
    const float3 k = float3(0.57735, 0.57735, 0.57735);
    float cos_a = cos(angle_rad);
    return col * cos_a + cross(k, col) * sin(angle_rad) + k * dot(k, col) * (1.0 - cos_a);
}

float4 ps_main(VSOut inp) : SV_TARGET
{
    uint mode = flags.x;
    float2 texel = tex_info.zw;

    // 0: Separable Gaussian Blur (param_a.xy = dir * radius_px)
    if (mode == 0u) {
        float2 step_uv = param_a.xy * texel;
        const float w[5] = { 0.227027, 0.1945946, 0.1216216, 0.054054, 0.016216 };
        float4 acc = sample_src(inp.uv) * w[0];
        [unroll]
        for (int i = 1; i < 5; i++) {
            float2 off = step_uv * (float(i) * 0.5);
            acc += sample_src(inp.uv + off) * w[i];
            acc += sample_src(inp.uv - off) * w[i];
        }
        return saturate(acc);
    }

    // 1: Chroma Key (param_b.rgb = key_color, param_a = similarity, smoothness, spill, 0)
    if (mode == 1u) {
        float4 c = sample_src(inp.uv);
        float2 c_uv = rgb_to_cbcr(c.rgb);
        float2 k_uv = rgb_to_cbcr(param_b.rgb);
        float dist = length(c_uv - k_uv);
        float sim = max(param_a.x, 0.001);
        float sm = max(param_a.y, 0.001);
        float mask = smoothstep(sim, sim + sm, dist);
        float spill = saturate(param_a.z);
        float luma = dot(c.rgb, float3(0.2126, 0.7152, 0.0722));
        float key_dot = saturate(1.0 - dist / (sim + sm * 2.0));
        float3 despilled = lerp(c.rgb, float3(luma, luma, luma), key_dot * spill * 0.85);
        return float4(saturate(despilled), c.a * mask);
    }

    // 2: Brightness & Contrast (param_a.x = brightness, param_a.y = contrast)
    if (mode == 2u) {
        float4 c = sample_src(inp.uv);
        float3 rgb = saturate((c.rgb - 0.5) * param_a.y + 0.5 + param_a.x);
        return float4(rgb, c.a);
    }

    // 3: Sharpen (CAS) (param_a.x = amount)
    if (mode == 3u) {
        float4 c = sample_src(inp.uv);
        float3 n = sample_src(inp.uv + float2(0.0, -texel.y)).rgb;
        float3 s = sample_src(inp.uv + float2(0.0,  texel.y)).rgb;
        float3 w = sample_src(inp.uv + float2(-texel.x, 0.0)).rgb;
        float3 e = sample_src(inp.uv + float2( texel.x, 0.0)).rgb;
        float3 min_rgb = min(c.rgb, min(min(n, s), min(w, e)));
        float3 max_rgb = max(c.rgb, max(max(n, s), max(w, e)));
        float3 avg = (n + s + w + e) * 0.25;
        float3 sharp = c.rgb + (c.rgb - avg) * (param_a.x * 1.35);
        return float4(saturate(clamp(sharp, min_rgb * 0.92, max_rgb * 1.08)), c.a);
    }

    // 4: Hue & Saturation (param_a.x = hue_rad, param_a.y = saturation)
    if (mode == 4u) {
        float4 c = sample_src(inp.uv);
        float3 rgb = rotate_hue(c.rgb, param_a.x);
        float luma = dot(rgb, float3(0.2126, 0.7152, 0.0722));
        rgb = saturate(lerp(float3(luma, luma, luma), rgb, param_a.y));
        return float4(rgb, c.a);
    }

    // 5: Grayscale (param_a.x = intensity)
    if (mode == 5u) {
        float4 c = sample_src(inp.uv);
        float luma = dot(c.rgb, float3(0.2126, 0.7152, 0.0722));
        return float4(lerp(c.rgb, float3(luma, luma, luma), saturate(param_a.x)), c.a);
    }

    // 6: Tint (param_b.rgb = color, param_a.x = intensity)
    if (mode == 6u) {
        float4 c = sample_src(inp.uv);
        float luma = dot(c.rgb, float3(0.2126, 0.7152, 0.0722));
        float3 tinted = param_b.rgb * max(luma, 0.08);
        return float4(saturate(lerp(c.rgb, tinted, saturate(param_a.x))), c.a);
    }

    // 7: Invert (param_a.x = intensity)
    if (mode == 7u) {
        float4 c = sample_src(inp.uv);
        return float4(lerp(c.rgb, 1.0 - c.rgb, saturate(param_a.x)), c.a);
    }

    // 8: Pixelate (param_a.x = block_size_px)
    float block = max(param_a.x, 1.0);
    float2 grid = tex_info.xy / block;
    float2 q_uv = (floor(inp.uv * grid) + 0.5) / grid;
    return sample_src(q_uv);
}
"#;

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct EffectConstants {
    tex_info: [f32; 4],
    param_a: [f32; 4],
    param_b: [f32; 4],
    flags: [u32; 4],
}

struct ScratchTarget {
    _texture: ID3D11Texture2D,
    rtv: ID3D11RenderTargetView,
    srv: ID3D11ShaderResourceView,
    width: u32,
    height: u32,
}

impl ScratchTarget {
    fn new(device: &ID3D11Device, width: u32, height: u32) -> Result<Self> {
        let desc = D3D11_TEXTURE2D_DESC {
            Width: width.max(1),
            Height: height.max(1),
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
            MiscFlags: 0,
        };
        // SAFETY: Standard D3D11 2D render target + shader resource texture allocation.
        unsafe {
            let mut tex = None;
            device
                .CreateTexture2D(&desc, None, Some(&mut tex))
                .context("Effect ScratchTarget CreateTexture2D failed")?;
            let texture = tex.ok_or_else(|| anyhow!("Effect ScratchTarget returned None"))?;
            let mut rtv = None;
            device
                .CreateRenderTargetView(&texture, None, Some(&mut rtv))
                .context("Effect ScratchTarget CreateRenderTargetView failed")?;
            let rtv = rtv.ok_or_else(|| anyhow!("Effect ScratchTarget RTV None"))?;
            let mut srv_desc = D3D11_SHADER_RESOURCE_VIEW_DESC {
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                ViewDimension: D3D_SRV_DIMENSION_TEXTURE2D,
                ..Default::default()
            };
            srv_desc.Anonymous.Texture2D.MipLevels = 1;
            let mut srv = None;
            device
                .CreateShaderResourceView(&texture, Some(&srv_desc), Some(&mut srv))
                .context("Effect ScratchTarget CreateShaderResourceView failed")?;
            let srv = srv.ok_or_else(|| anyhow!("Effect ScratchTarget SRV None"))?;
            Ok(Self {
                _texture: texture,
                rtv,
                srv,
                width: width.max(1),
                height: height.max(1),
            })
        }
    }
}

/// Ping-pong HLSL GPU effect chain for per-layer effects (Gaussian Blur, Chroma Key, etc.).
pub struct EffectPipeline {
    vs: ID3D11VertexShader,
    ps: ID3D11PixelShader,
    cbuffer: ID3D11Buffer,
    sampler: ID3D11SamplerState,
    ping: Option<ScratchTarget>,
    pong: Option<ScratchTarget>,
}

impl EffectPipeline {
    pub fn new(gpu: &GpuContext) -> Result<Self> {
        let device = gpu.device();
        let vs_bytes = compile_hlsl(EFFECTS_HLSL, "vs_main", "vs_5_0")?;
        let ps_bytes = compile_hlsl(EFFECTS_HLSL, "ps_main", "ps_5_0")?;
        // SAFETY: Standard D3D11 shader, constant buffer and sampler creation.
        unsafe {
            let mut vs = None;
            device
                .CreateVertexShader(&vs_bytes, None, Some(&mut vs))
                .context("EffectPipeline CreateVertexShader failed")?;
            let vs = vs.ok_or_else(|| anyhow!("null effect VS"))?;

            let mut ps = None;
            device
                .CreatePixelShader(&ps_bytes, None, Some(&mut ps))
                .context("EffectPipeline CreatePixelShader failed")?;
            let ps = ps.ok_or_else(|| anyhow!("null effect PS"))?;

            let cb_desc = D3D11_BUFFER_DESC {
                ByteWidth: size_of::<EffectConstants>() as u32,
                Usage: D3D11_USAGE_DYNAMIC,
                BindFlags: (D3D11_BIND_CONSTANT_BUFFER.0) as u32,
                CPUAccessFlags: D3D11_CPU_ACCESS_WRITE.0 as u32,
                ..Default::default()
            };
            let mut cb = None;
            device
                .CreateBuffer(&cb_desc, None, Some(&mut cb))
                .context("EffectPipeline CreateBuffer failed")?;
            let cbuffer = cb.ok_or_else(|| anyhow!("null effect cbuffer"))?;

            let samp_desc = D3D11_SAMPLER_DESC {
                Filter: D3D11_FILTER_MIN_MAG_MIP_LINEAR,
                AddressU: D3D11_TEXTURE_ADDRESS_CLAMP,
                AddressV: D3D11_TEXTURE_ADDRESS_CLAMP,
                AddressW: D3D11_TEXTURE_ADDRESS_CLAMP,
                ComparisonFunc: D3D11_COMPARISON_NEVER,
                MaxLOD: f32::MAX,
                ..Default::default()
            };
            let mut samp = None;
            device
                .CreateSamplerState(&samp_desc, Some(&mut samp))
                .context("EffectPipeline CreateSamplerState failed")?;
            let sampler = samp.ok_or_else(|| anyhow!("null effect sampler"))?;

            Ok(Self {
                vs,
                ps,
                cbuffer,
                sampler,
                ping: None,
                pong: None,
            })
        }
    }

    fn ensure_scratch(&mut self, device: &ID3D11Device, w: u32, h: u32) -> Result<()> {
        let needs_alloc = self
            .ping
            .as_ref()
            .is_none_or(|t| t.width != w || t.height != h);
        if needs_alloc {
            self.ping = Some(ScratchTarget::new(device, w, h)?);
            self.pong = Some(ScratchTarget::new(device, w, h)?);
        }
        Ok(())
    }

    unsafe fn run_pass(
        &self,
        ctx: &ID3D11DeviceContext,
        src: &ID3D11ShaderResourceView,
        dst_rtv: &ID3D11RenderTargetView,
        w: u32,
        h: u32,
        constants: &EffectConstants,
    ) {
        // SAFETY: Standard D3D11 fullscreen quad pass from `src` SRV to `dst_rtv`.
        unsafe {
            let empty_srv: [Option<ID3D11ShaderResourceView>; 1] = [None];
            ctx.PSSetShaderResources(0, Some(&empty_srv));

            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
            if ctx
                .Map(&self.cbuffer, 0, D3D11_MAP_WRITE_DISCARD, 0, Some(&mut mapped))
                .is_ok()
            {
                std::ptr::copy_nonoverlapping(
                    bytemuck::bytes_of(constants).as_ptr(),
                    mapped.pData.cast::<u8>(),
                    size_of::<EffectConstants>(),
                );
                ctx.Unmap(&self.cbuffer, 0);
            }

            let viewport = D3D11_VIEWPORT {
                TopLeftX: 0.0,
                TopLeftY: 0.0,
                Width: w as f32,
                Height: h as f32,
                MinDepth: 0.0,
                MaxDepth: 1.0,
            };
            ctx.RSSetViewports(Some(&[viewport]));
            ctx.OMSetBlendState(None, None, 0xFFFF_FFFF);
            ctx.IASetInputLayout(None);
            ctx.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLESTRIP);
            ctx.VSSetShader(&self.vs, None);
            ctx.PSSetShader(&self.ps, None);
            ctx.PSSetSamplers(0, Some(&[Some(self.sampler.clone())]));
            let cb = [Some(self.cbuffer.clone())];
            ctx.PSSetConstantBuffers(0, Some(&cb));
            let rtvs = [Some(dst_rtv.clone())];
            ctx.OMSetRenderTargets(Some(&rtvs), None);
            let srvs = [Some(src.clone())];
            ctx.PSSetShaderResources(0, Some(&srvs));
            ctx.Draw(4, 0);

            ctx.PSSetShaderResources(0, Some(&empty_srv));
            ctx.OMSetRenderTargets(None, None);
        }
    }

    /// Processes active `effects` on `src_srv` in VRAM, returning the final processed SRV and
    /// whether the resulting texture carries meaningful alpha (e.g. from Chroma Key).
    pub fn process(
        &mut self,
        gpu: &GpuContext,
        src_srv: &ID3D11ShaderResourceView,
        src_w: u32,
        src_h: u32,
        src_has_alpha: bool,
        effects: &[LayerEffect],
    ) -> Option<(&ID3D11ShaderResourceView, bool)> {
        let active: Vec<&LayerEffect> = effects.iter().filter(|e| e.enabled).collect();
        if active.is_empty() {
            return None;
        }
        let w = src_w.clamp(1, 3840);
        let h = src_h.clamp(1, 2160);
        if self.ensure_scratch(gpu.device(), w, h).is_err() {
            return None;
        }

        let (Some(ping), Some(pong)) = (&self.ping, &self.pong) else {
            return None;
        };
        let ctx = gpu.context();
        let tex_info = [w as f32, h as f32, 1.0 / w as f32, 1.0 / h as f32];
        let mut current_is_ping = false;
        let mut is_first_pass = true;
        let mut out_has_alpha = src_has_alpha;

        for fx in active {
            let force_opaque = |first: bool| -> f32 {
                if first && !src_has_alpha { 1.0 } else { 0.0 }
            };
            match &fx.kind {
                LayerEffectKind::GaussianBlur { radius } => {
                    let r = radius.clamp(0.0, 48.0);
                    // Pass 1: Horizontal
                    let (src, dst_rtv, next_ping) = if is_first_pass {
                        (src_srv, &ping.rtv, true)
                    } else if current_is_ping {
                        (&ping.srv, &pong.rtv, false)
                    } else {
                        (&pong.srv, &ping.rtv, true)
                    };
                    let c_h = EffectConstants {
                        tex_info,
                        param_a: [r, 0.0, 0.0, 0.0],
                        param_b: [0.0, 0.0, 0.0, force_opaque(is_first_pass)],
                        flags: [0, 0, 0, 0],
                    };
                    // SAFETY: Valid D3D11 scratch SRV/RTV targets.
                    unsafe {
                        self.run_pass(ctx, src, dst_rtv, w, h, &c_h);
                    }
                    current_is_ping = next_ping;
                    is_first_pass = false;

                    // Pass 2: Vertical
                    let (src2, dst_rtv2, next_ping2) = if current_is_ping {
                        (&ping.srv, &pong.rtv, false)
                    } else {
                        (&pong.srv, &ping.rtv, true)
                    };
                    let c_v = EffectConstants {
                        tex_info,
                        param_a: [0.0, r, 0.0, 0.0],
                        param_b: [0.0, 0.0, 0.0, 0.0],
                        flags: [0, 0, 0, 0],
                    };
                    // SAFETY: Valid D3D11 scratch SRV/RTV targets.
                    unsafe {
                        self.run_pass(ctx, src2, dst_rtv2, w, h, &c_v);
                    }
                    current_is_ping = next_ping2;
                }
                other => {
                    let (mode, param_a, param_b) = match other {
                        LayerEffectKind::ChromaKey {
                            key_color,
                            similarity,
                            smoothness,
                            spill,
                        } => {
                            out_has_alpha = true;
                            (
                                1u32,
                                [*similarity, *smoothness, *spill, 0.0],
                                [
                                    key_color[0],
                                    key_color[1],
                                    key_color[2],
                                    force_opaque(is_first_pass),
                                ],
                            )
                        }
                        LayerEffectKind::BrightnessContrast {
                            brightness,
                            contrast,
                        } => (
                            2u32,
                            [*brightness, *contrast, 0.0, 0.0],
                            [0.0, 0.0, 0.0, force_opaque(is_first_pass)],
                        ),
                        LayerEffectKind::Sharpen { amount } => (
                            3u32,
                            [*amount, 0.0, 0.0, 0.0],
                            [0.0, 0.0, 0.0, force_opaque(is_first_pass)],
                        ),
                        LayerEffectKind::HueSaturation {
                            hue_deg,
                            saturation,
                        } => (
                            4u32,
                            [hue_deg.to_radians(), *saturation, 0.0, 0.0],
                            [0.0, 0.0, 0.0, force_opaque(is_first_pass)],
                        ),
                        LayerEffectKind::Grayscale { intensity } => (
                            5u32,
                            [*intensity, 0.0, 0.0, 0.0],
                            [0.0, 0.0, 0.0, force_opaque(is_first_pass)],
                        ),
                        LayerEffectKind::Tint { color, intensity } => (
                            6u32,
                            [*intensity, 0.0, 0.0, 0.0],
                            [
                                color[0],
                                color[1],
                                color[2],
                                force_opaque(is_first_pass),
                            ],
                        ),
                        LayerEffectKind::Invert { intensity } => (
                            7u32,
                            [*intensity, 0.0, 0.0, 0.0],
                            [0.0, 0.0, 0.0, force_opaque(is_first_pass)],
                        ),
                        LayerEffectKind::Pixelate { block_size } => (
                            8u32,
                            [*block_size, 0.0, 0.0, 0.0],
                            [0.0, 0.0, 0.0, force_opaque(is_first_pass)],
                        ),
                        LayerEffectKind::GaussianBlur { .. } => unreachable!(),
                    };

                    let (src, dst_rtv, next_ping) = if is_first_pass {
                        (src_srv, &ping.rtv, true)
                    } else if current_is_ping {
                        (&ping.srv, &pong.rtv, false)
                    } else {
                        (&pong.srv, &ping.rtv, true)
                    };
                    let c = EffectConstants {
                        tex_info,
                        param_a,
                        param_b,
                        flags: [mode, 0, 0, 0],
                    };
                    // SAFETY: Valid D3D11 scratch SRV/RTV targets.
                    unsafe {
                        self.run_pass(ctx, src, dst_rtv, w, h, &c);
                    }
                    current_is_ping = next_ping;
                    is_first_pass = false;
                }
            }
        }

        if is_first_pass {
            None
        } else if current_is_ping {
            Some((&self.ping.as_ref()?.srv, out_has_alpha))
        } else {
            Some((&self.pong.as_ref()?.srv, out_has_alpha))
        }
    }
}
