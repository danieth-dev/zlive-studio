use std::collections::HashMap;
use std::ffi::c_void;
use std::mem::size_of;

use anyhow::{Context, Result, anyhow};
use bytemuck::{Pod, Zeroable};
use egui::epaint::ImageDelta;
use egui::{ClippedPrimitive, ImageData, TextureFilter, TextureId, TextureWrapMode, TexturesDelta};
use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::Graphics::Direct3D::{
    D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST, D3D_SRV_DIMENSION_TEXTURE2D,
};
use windows::Win32::Graphics::Direct3D11::{
    D3D11_BIND_CONSTANT_BUFFER, D3D11_BIND_INDEX_BUFFER, D3D11_BIND_RENDER_TARGET,
    D3D11_BIND_SHADER_RESOURCE, D3D11_BIND_VERTEX_BUFFER, D3D11_BLEND_DESC,
    D3D11_BLEND_INV_SRC_ALPHA, D3D11_BLEND_ONE, D3D11_BLEND_OP_ADD, D3D11_BOX, D3D11_BUFFER_DESC,
    D3D11_COLOR_WRITE_ENABLE_ALL, D3D11_COMPARISON_NEVER, D3D11_CPU_ACCESS_READ,
    D3D11_CPU_ACCESS_WRITE, D3D11_CULL_NONE, D3D11_FILL_SOLID, D3D11_FILTER_MIN_MAG_MIP_LINEAR,
    D3D11_FILTER_MIN_MAG_MIP_POINT, D3D11_INPUT_ELEMENT_DESC, D3D11_INPUT_PER_VERTEX_DATA,
    D3D11_MAP_READ, D3D11_MAP_WRITE_DISCARD, D3D11_MAPPED_SUBRESOURCE, D3D11_RASTERIZER_DESC,
    D3D11_RENDER_TARGET_BLEND_DESC, D3D11_SAMPLER_DESC, D3D11_SHADER_RESOURCE_VIEW_DESC,
    D3D11_SUBRESOURCE_DATA, D3D11_TEXTURE_ADDRESS_CLAMP, D3D11_TEXTURE_ADDRESS_MODE,
    D3D11_TEXTURE_ADDRESS_WRAP, D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT,
    D3D11_USAGE_DYNAMIC, D3D11_USAGE_STAGING, D3D11_VIEWPORT,
    ID3D11BlendState, ID3D11Buffer, ID3D11Device, ID3D11InputLayout, ID3D11PixelShader,
    ID3D11RasterizerState, ID3D11RenderTargetView, ID3D11SamplerState, ID3D11ShaderResourceView,
    ID3D11Texture2D, ID3D11VertexShader,
};
use windows::Win32::Graphics::Dwm::{
    DWMWA_BORDER_COLOR, DWMWA_CAPTION_COLOR, DWMWA_USE_IMMERSIVE_DARK_MODE, DwmSetWindowAttribute,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_ALPHA_MODE_IGNORE, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_R8G8B8A8_UNORM,
    DXGI_FORMAT_R32_UINT, DXGI_FORMAT_R32G32_FLOAT, DXGI_FORMAT_R32G32B32A32_FLOAT,
    DXGI_FORMAT_UNKNOWN, DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Dxgi::{
    DXGI_FEATURE_PRESENT_ALLOW_TEARING, DXGI_MWA_NO_ALT_ENTER, DXGI_PRESENT,
    DXGI_PRESENT_ALLOW_TEARING, DXGI_SCALING_STRETCH, DXGI_SWAP_CHAIN_DESC1,
    DXGI_SWAP_CHAIN_FLAG_ALLOW_TEARING, DXGI_SWAP_EFFECT_FLIP_DISCARD,
    DXGI_USAGE_RENDER_TARGET_OUTPUT, IDXGIFactory5, IDXGISwapChain1,
};
use windows::core::{BOOL, Interface, PCSTR};

use crate::compositor::compile_hlsl;
use crate::device::GpuContext;

pub const TEXTURE_ID_HORIZONTAL: TextureId = TextureId::User(0);
pub const TEXTURE_ID_VERTICAL: TextureId = TextureId::User(1);

const EGUI_HLSL: &str = r#"
cbuffer EguiConstants : register(b0)
{
    float2 screen_size_points;
    float  is_video_srv;
    float  _pad;
};

Texture2D    ui_tex  : register(t0);
SamplerState ui_samp : register(s0);

struct VSIn
{
    float2 pos   : POSITION;
    float2 uv    : TEXCOORD0;
    float4 color : COLOR0;
};

struct VSOut
{
    float4 pos   : SV_POSITION;
    float2 uv    : TEXCOORD0;
    float4 color : COLOR0;
};

VSOut vs_main(VSIn inp)
{
    VSOut o;
    o.pos = float4(
        (inp.pos.x / screen_size_points.x) * 2.0 - 1.0,
        1.0 - (inp.pos.y / screen_size_points.y) * 2.0,
        0.0,
        1.0
    );
    o.uv = inp.uv;
    o.color = inp.color;
    return o;
}

float4 ps_main(VSOut inp) : SV_TARGET
{
    if (is_video_srv > 0.5) {
        // Adaptive 4-tap Rotated Grid Supersampling (RGSS) when video canvas is downscaled,
        // yielding ultra-crisp, alias-free text & HUD previews directly from VRAM.
        float2 dx = ddx(inp.uv);
        float2 dy = ddy(inp.uv);
        float4 s0 = ui_tex.Sample(ui_samp, inp.uv + dx * 0.125 + dy * 0.375);
        float4 s1 = ui_tex.Sample(ui_samp, inp.uv - dx * 0.125 - dy * 0.375);
        float4 s2 = ui_tex.Sample(ui_samp, inp.uv + dx * 0.375 - dy * 0.125);
        float4 s3 = ui_tex.Sample(ui_samp, inp.uv - dx * 0.375 + dy * 0.125);
        float3 rgb = (s0.rgb + s1.rgb + s2.rgb + s3.rgb) * 0.25;
        return float4(rgb * inp.color.rgb, inp.color.a);
    }
    float4 tex_col = ui_tex.Sample(ui_samp, inp.uv);
    return tex_col * inp.color;
}
"#;

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct EguiConstants {
    screen_size_points: [f32; 2],
    is_video_srv: f32,
    _pad: f32,
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct GpuVertex {
    pos: [f32; 2],
    uv: [f32; 2],
    color: [f32; 4],
}

/// Manages a modern Flip-Discard `IDXGISwapChain1` attached directly to our shared `GpuContext`.
pub struct SwapChainPresenter {
    swap_chain: IDXGISwapChain1,
    rtv: Option<ID3D11RenderTargetView>,
    width: u32,
    height: u32,
    allow_tearing: bool,
}

impl SwapChainPresenter {
    /// Safe wrapper accepting a raw Win32 `HWND` value (e.g. from `raw_window_handle::Win32WindowHandle`).
    pub fn new_from_hwnd_raw(
        gpu: &GpuContext,
        hwnd_raw: isize,
        width: u32,
        height: u32,
    ) -> Result<Self> {
        Self::new(gpu, HWND(hwnd_raw as *mut c_void), width, height)
    }

    pub fn new(gpu: &GpuContext, hwnd: HWND, width: u32, height: u32) -> Result<Self> {
        apply_win11_dark_chrome(hwnd);

        let factory = gpu.dxgi_factory2()?;
        let allow_tearing = check_tearing_support(&factory);
        let flags = if allow_tearing {
            DXGI_SWAP_CHAIN_FLAG_ALLOW_TEARING.0 as u32
        } else {
            0
        };

        let w = width.max(1);
        let h = height.max(1);
        let desc = DXGI_SWAP_CHAIN_DESC1 {
            Width: w,
            Height: h,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            Stereo: false.into(),
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
            BufferCount: 2,
            Scaling: DXGI_SCALING_STRETCH,
            SwapEffect: DXGI_SWAP_EFFECT_FLIP_DISCARD,
            AlphaMode: DXGI_ALPHA_MODE_IGNORE,
            Flags: flags,
        };

        // SAFETY: Creates a Flip-Discard DXGI swap chain bound to the caller's live Win32 HWND.
        unsafe {
            let swap_chain = factory
                .CreateSwapChainForHwnd(gpu.device(), hwnd, &desc, None, None)
                .context("CreateSwapChainForHwnd failed")?;
            let _ = factory.MakeWindowAssociation(hwnd, DXGI_MWA_NO_ALT_ENTER);

            let mut presenter = Self {
                swap_chain,
                rtv: None,
                width: w,
                height: h,
                allow_tearing,
            };
            presenter.recreate_rtv(gpu)?;
            Ok(presenter)
        }
    }

    fn recreate_rtv(&mut self, gpu: &GpuContext) -> Result<()> {
        // SAFETY: Acquires swap chain backbuffer 0 and creates an RTV for rendering.
        unsafe {
            let backbuffer: ID3D11Texture2D = self
                .swap_chain
                .GetBuffer(0)
                .context("IDXGISwapChain1::GetBuffer(0) failed")?;
            let mut rtv: Option<ID3D11RenderTargetView> = None;
            gpu.device()
                .CreateRenderTargetView(&backbuffer, None, Some(&mut rtv))
                .context("CreateRenderTargetView(backbuffer) failed")?;
            self.rtv = rtv;
            Ok(())
        }
    }

    pub fn resize(&mut self, gpu: &GpuContext, width: u32, height: u32) -> Result<()> {
        let w = width.max(1);
        let h = height.max(1);
        if w == self.width && h == self.height {
            return Ok(());
        }
        // SAFETY: Releases existing RTV before resizing swap chain buffers, then recreates RTV.
        unsafe {
            gpu.context().OMSetRenderTargets(None, None);
            self.rtv = None;
            let flags = if self.allow_tearing {
                DXGI_SWAP_CHAIN_FLAG_ALLOW_TEARING.0 as u32
            } else {
                0
            };
            self.swap_chain
                .ResizeBuffers(0, w, h, DXGI_FORMAT_UNKNOWN, windows::Win32::Graphics::Dxgi::DXGI_SWAP_CHAIN_FLAG(flags as i32))
                .context("IDXGISwapChain1::ResizeBuffers failed")?;
            self.width = w;
            self.height = h;
            self.recreate_rtv(gpu)?;
            Ok(())
        }
    }

    pub fn begin_frame(&self, gpu: &GpuContext, clear_rgba: [f32; 4]) {
        let Some(rtv) = &self.rtv else {
            return;
        };
        // SAFETY: Binds swap chain RTV and clears it before egui paints primitives.
        unsafe {
            let ctx = gpu.context();
            let rtvs = [Some(rtv.clone())];
            ctx.OMSetRenderTargets(Some(&rtvs), None);
            ctx.ClearRenderTargetView(rtv, &clear_rgba);
            let viewport = D3D11_VIEWPORT {
                TopLeftX: 0.0,
                TopLeftY: 0.0,
                Width: self.width as f32,
                Height: self.height as f32,
                MinDepth: 0.0,
                MaxDepth: 1.0,
            };
            ctx.RSSetViewports(Some(&[viewport]));
        }
    }

    pub fn present(&self, vsync: bool) {
        // SAFETY: Presents swap chain backbuffer using VSync or tearing-enabled low-latency present.
        unsafe {
            let hr = if vsync {
                self.swap_chain.Present(1, DXGI_PRESENT(0))
            } else if self.allow_tearing {
                self.swap_chain.Present(0, DXGI_PRESENT_ALLOW_TEARING)
            } else {
                self.swap_chain.Present(0, DXGI_PRESENT(0))
            };
            let _ = hr;
        }
    }

    pub fn size(&self) -> [u32; 2] {
        [self.width, self.height]
    }
}

fn check_tearing_support(factory: &windows::Win32::Graphics::Dxgi::IDXGIFactory2) -> bool {
    // SAFETY: Queries DXGI 1.5 tearing capability on a valid DXGI factory.
    unsafe {
        let Ok(factory5) = factory.cast::<IDXGIFactory5>() else {
            return false;
        };
        let mut allow = BOOL(0);
        factory5
            .CheckFeatureSupport(
                DXGI_FEATURE_PRESENT_ALLOW_TEARING,
                (&mut allow as *mut BOOL).cast::<c_void>(),
                size_of::<BOOL>() as u32,
            )
            .is_ok()
            && allow.as_bool()
    }
}

fn apply_win11_dark_chrome(hwnd: HWND) {
    // SAFETY: Best-effort DWM dark titlebar styling on Windows 10/11; errors are safely ignored.
    unsafe {
        let dark = BOOL(1);
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            (&dark as *const BOOL).cast::<c_void>(),
            size_of::<BOOL>() as u32,
        );
        // COLORREF BGR matching #0D0E14 studio top bar.
        let caption_bgr: u32 = 0x0014_0E0D;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_CAPTION_COLOR,
            (&caption_bgr as *const u32).cast::<c_void>(),
            size_of::<u32>() as u32,
        );
        let border_bgr: u32 = 0x002B_211E;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_BORDER_COLOR,
            (&border_bgr as *const u32).cast::<c_void>(),
            size_of::<u32>() as u32,
        );
    }
}

struct ManagedTexture {
    texture: ID3D11Texture2D,
    srv: ID3D11ShaderResourceView,
    width: u32,
    height: u32,
    nearest: bool,
    repeat: bool,
}

struct DrawBatch {
    index_start: u32,
    index_count: u32,
    vertex_base: i32,
    scissor: RECT,
    texture_id: TextureId,
}

/// Custom zero-copy Direct3D 11 painter for `egui`, running on the exact same `ID3D11Device`
/// as ZLive's capture and compositor so `TextureId::User(0/1)` sample live VRAM render targets
/// with zero CPU readback.
pub struct EguiD3D11Painter {
    vs: ID3D11VertexShader,
    ps: ID3D11PixelShader,
    input_layout: ID3D11InputLayout,
    cbuffer: ID3D11Buffer,
    vb: Option<ID3D11Buffer>,
    vb_capacity: usize,
    ib: Option<ID3D11Buffer>,
    ib_capacity: usize,
    blend_state: ID3D11BlendState,
    rasterizer: ID3D11RasterizerState,
    sampler_linear: ID3D11SamplerState,
    sampler_nearest: ID3D11SamplerState,
    sampler_linear_repeat: ID3D11SamplerState,
    sampler_nearest_repeat: ID3D11SamplerState,
    managed_textures: HashMap<TextureId, ManagedTexture>,
    user_textures: HashMap<u64, ID3D11ShaderResourceView>,
    scratch_vertices: Vec<GpuVertex>,
    scratch_indices: Vec<u32>,
    scratch_batches: Vec<DrawBatch>,
}

impl EguiD3D11Painter {
    pub fn new(gpu: &GpuContext) -> Result<Self> {
        let device = gpu.device();
        let vs_bytes = compile_hlsl(EGUI_HLSL, "vs_main", "vs_5_0")?;
        let ps_bytes = compile_hlsl(EGUI_HLSL, "ps_main", "ps_5_0")?;

        // SAFETY: Creates D3D11 pipeline state objects from compiled HLSL bytecode on our shared device.
        unsafe {
            let mut vs: Option<ID3D11VertexShader> = None;
            device
                .CreateVertexShader(&vs_bytes, None, Some(&mut vs))
                .context("CreateVertexShader(egui) failed")?;
            let vs = vs.ok_or_else(|| anyhow!("null egui VS"))?;

            let mut ps: Option<ID3D11PixelShader> = None;
            device
                .CreatePixelShader(&ps_bytes, None, Some(&mut ps))
                .context("CreatePixelShader(egui) failed")?;
            let ps = ps.ok_or_else(|| anyhow!("null egui PS"))?;

            let elements = [
                D3D11_INPUT_ELEMENT_DESC {
                    SemanticName: PCSTR(c"POSITION".as_ptr().cast()),
                    SemanticIndex: 0,
                    Format: DXGI_FORMAT_R32G32_FLOAT,
                    InputSlot: 0,
                    AlignedByteOffset: 0,
                    InputSlotClass: D3D11_INPUT_PER_VERTEX_DATA,
                    InstanceDataStepRate: 0,
                },
                D3D11_INPUT_ELEMENT_DESC {
                    SemanticName: PCSTR(c"TEXCOORD".as_ptr().cast()),
                    SemanticIndex: 0,
                    Format: DXGI_FORMAT_R32G32_FLOAT,
                    InputSlot: 0,
                    AlignedByteOffset: 8,
                    InputSlotClass: D3D11_INPUT_PER_VERTEX_DATA,
                    InstanceDataStepRate: 0,
                },
                D3D11_INPUT_ELEMENT_DESC {
                    SemanticName: PCSTR(c"COLOR".as_ptr().cast()),
                    SemanticIndex: 0,
                    Format: DXGI_FORMAT_R32G32B32A32_FLOAT,
                    InputSlot: 0,
                    AlignedByteOffset: 16,
                    InputSlotClass: D3D11_INPUT_PER_VERTEX_DATA,
                    InstanceDataStepRate: 0,
                },
            ];
            let mut input_layout: Option<ID3D11InputLayout> = None;
            device
                .CreateInputLayout(&elements, &vs_bytes, Some(&mut input_layout))
                .context("CreateInputLayout(egui) failed")?;
            let input_layout = input_layout.ok_or_else(|| anyhow!("null egui input layout"))?;

            let cb_desc = D3D11_BUFFER_DESC {
                ByteWidth: size_of::<EguiConstants>() as u32,
                Usage: D3D11_USAGE_DYNAMIC,
                BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
                CPUAccessFlags: D3D11_CPU_ACCESS_WRITE.0 as u32,
                ..Default::default()
            };
            let mut cbuffer: Option<ID3D11Buffer> = None;
            device
                .CreateBuffer(&cb_desc, None, Some(&mut cbuffer))
                .context("CreateBuffer(egui cb) failed")?;
            let cbuffer = cbuffer.ok_or_else(|| anyhow!("null egui cb"))?;

            // Premultiplied alpha blending matching egui's sRGB vertex/texture convention.
            let mut blend_desc = D3D11_BLEND_DESC::default();
            blend_desc.RenderTarget[0] = D3D11_RENDER_TARGET_BLEND_DESC {
                BlendEnable: true.into(),
                SrcBlend: D3D11_BLEND_ONE,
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
                .context("CreateBlendState(egui) failed")?;
            let blend_state = blend_state.ok_or_else(|| anyhow!("null egui blend state"))?;

            let rast_desc = D3D11_RASTERIZER_DESC {
                FillMode: D3D11_FILL_SOLID,
                CullMode: D3D11_CULL_NONE,
                ScissorEnable: true.into(),
                DepthClipEnable: false.into(),
                ..Default::default()
            };
            let mut rasterizer: Option<ID3D11RasterizerState> = None;
            device
                .CreateRasterizerState(&rast_desc, Some(&mut rasterizer))
                .context("CreateRasterizerState(egui) failed")?;
            let rasterizer = rasterizer.ok_or_else(|| anyhow!("null egui rasterizer"))?;

            let sampler_linear = create_sampler(
                device,
                D3D11_FILTER_MIN_MAG_MIP_LINEAR,
                D3D11_TEXTURE_ADDRESS_CLAMP,
            )?;
            let sampler_nearest = create_sampler(
                device,
                D3D11_FILTER_MIN_MAG_MIP_POINT,
                D3D11_TEXTURE_ADDRESS_CLAMP,
            )?;
            let sampler_linear_repeat = create_sampler(
                device,
                D3D11_FILTER_MIN_MAG_MIP_LINEAR,
                D3D11_TEXTURE_ADDRESS_WRAP,
            )?;
            let sampler_nearest_repeat = create_sampler(
                device,
                D3D11_FILTER_MIN_MAG_MIP_POINT,
                D3D11_TEXTURE_ADDRESS_WRAP,
            )?;

            Ok(Self {
                vs,
                ps,
                input_layout,
                cbuffer,
                vb: None,
                vb_capacity: 0,
                ib: None,
                ib_capacity: 0,
                blend_state,
                rasterizer,
                sampler_linear,
                sampler_nearest,
                sampler_linear_repeat,
                sampler_nearest_repeat,
                managed_textures: HashMap::new(),
                user_textures: HashMap::new(),
                scratch_vertices: Vec::with_capacity(4096),
                scratch_indices: Vec::with_capacity(8192),
                scratch_batches: Vec::with_capacity(128),
            })
        }
    }

    /// Registers a live VRAM `ID3D11ShaderResourceView` for zero-copy preview inside `egui`.
    pub fn register_user_texture(&mut self, id: u64, srv: ID3D11ShaderResourceView) {
        self.user_textures.insert(id, srv);
    }

    pub fn paint(
        &mut self,
        gpu: &GpuContext,
        screen_size_px: [u32; 2],
        pixels_per_point: f32,
        clipped_primitives: &[ClippedPrimitive],
        textures_delta: &mut TexturesDelta,
    ) {
        if screen_size_px[0] == 0 || screen_size_px[1] == 0 {
            return;
        }

        for (id, deltas) in textures_delta.set.drain() {
            for delta in deltas {
                self.update_texture(gpu, id, &delta);
            }
        }

        self.paint_primitives(gpu, screen_size_px, pixels_per_point, clipped_primitives);

        for id in textures_delta.free.drain() {
            self.managed_textures.remove(&id);
        }
    }

    fn update_texture(&mut self, gpu: &GpuContext, id: TextureId, delta: &ImageDelta) {
        let ImageData::Color(color_image) = &delta.image;
        let width = color_image.width() as u32;
        let height = color_image.height() as u32;
        if width == 0 || height == 0 {
            return;
        }

        let rgba_owned: Vec<u8> = color_image
            .pixels()
            .iter()
            .flat_map(|c| c.to_array())
            .collect();
        let rgba = rgba_owned.as_slice();
        let nearest = delta.options.magnification == TextureFilter::Nearest;
        let repeat = delta.options.wrap_mode == TextureWrapMode::Repeat;

        if let Some([x, y]) = delta.pos
            && let Some(existing) = self.managed_textures.get_mut(&id)
            && (x as u32 + width) <= existing.width
            && (y as u32 + height) <= existing.height
        {
            let region = D3D11_BOX {
                left: x as u32,
                top: y as u32,
                front: 0,
                right: x as u32 + width,
                bottom: y as u32 + height,
                back: 1,
            };
            // SAFETY: Updates valid sub-rectangle inside existing RGBA8 texture.
            unsafe {
                gpu.context().UpdateSubresource(
                    &existing.texture,
                    0,
                    Some(&region),
                    rgba.as_ptr().cast::<c_void>(),
                    width * 4,
                    0,
                );
            }
            existing.nearest = nearest;
            existing.repeat = repeat;
            return;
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
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
            CPUAccessFlags: 0,
            MiscFlags: 0,
        };
        let init_data = D3D11_SUBRESOURCE_DATA {
            pSysMem: rgba.as_ptr().cast::<c_void>(),
            SysMemPitch: width * 4,
            SysMemSlicePitch: 0,
        };

        // SAFETY: Allocates managed RGBA8 texture and SRV for egui font atlas / icons.
        unsafe {
            let mut tex: Option<ID3D11Texture2D> = None;
            if gpu
                .device()
                .CreateTexture2D(&desc, Some(&init_data), Some(&mut tex))
                .is_err()
            {
                return;
            }
            let Some(texture) = tex else { return };

            let mut srv_desc = D3D11_SHADER_RESOURCE_VIEW_DESC {
                Format: DXGI_FORMAT_R8G8B8A8_UNORM,
                ViewDimension: D3D_SRV_DIMENSION_TEXTURE2D,
                ..Default::default()
            };
            srv_desc.Anonymous.Texture2D.MipLevels = 1;
            let mut srv: Option<ID3D11ShaderResourceView> = None;
            if gpu
                .device()
                .CreateShaderResourceView(&texture, Some(&srv_desc), Some(&mut srv))
                .is_err()
            {
                return;
            }
            let Some(srv) = srv else { return };

            self.managed_textures.insert(
                id,
                ManagedTexture {
                    texture,
                    srv,
                    width,
                    height,
                    nearest,
                    repeat,
                },
            );
        }
    }

    fn paint_primitives(
        &mut self,
        gpu: &GpuContext,
        screen_size_px: [u32; 2],
        pixels_per_point: f32,
        clipped_primitives: &[ClippedPrimitive],
    ) {
        self.scratch_vertices.clear();
        self.scratch_indices.clear();
        self.scratch_batches.clear();

        for clipped in clipped_primitives {
            let egui::epaint::Primitive::Mesh(mesh) = &clipped.primitive else {
                continue;
            };
            if mesh.vertices.is_empty() || mesh.indices.is_empty() {
                continue;
            }

            let min_x = (clipped.clip_rect.min.x * pixels_per_point)
                .round()
                .clamp(0.0, screen_size_px[0] as f32) as i32;
            let min_y = (clipped.clip_rect.min.y * pixels_per_point)
                .round()
                .clamp(0.0, screen_size_px[1] as f32) as i32;
            let max_x = (clipped.clip_rect.max.x * pixels_per_point)
                .round()
                .clamp(0.0, screen_size_px[0] as f32) as i32;
            let max_y = (clipped.clip_rect.max.y * pixels_per_point)
                .round()
                .clamp(0.0, screen_size_px[1] as f32) as i32;
            if max_x <= min_x || max_y <= min_y {
                continue;
            }

            let vertex_base = self.scratch_vertices.len() as i32;
            let index_start = self.scratch_indices.len() as u32;

            self.scratch_vertices.reserve(mesh.vertices.len());
            for v in &mesh.vertices {
                let [r, g, b, a] = v.color.to_array();
                self.scratch_vertices.push(GpuVertex {
                    pos: [v.pos.x, v.pos.y],
                    uv: [v.uv.x, v.uv.y],
                    color: [
                        r as f32 / 255.0,
                        g as f32 / 255.0,
                        b as f32 / 255.0,
                        a as f32 / 255.0,
                    ],
                });
            }
            self.scratch_indices.extend_from_slice(&mesh.indices);

            self.scratch_batches.push(DrawBatch {
                index_start,
                index_count: mesh.indices.len() as u32,
                vertex_base,
                scissor: RECT {
                    left: min_x,
                    top: min_y,
                    right: max_x,
                    bottom: max_y,
                },
                texture_id: mesh.texture_id,
            });
        }

        if self.scratch_batches.is_empty() {
            return;
        }

        let v_len = self.scratch_vertices.len();
        let i_len = self.scratch_indices.len();
        if !self.ensure_buffers(gpu.device(), v_len, i_len) {
            return;
        }

        let ctx = gpu.context();
        let (Some(vb), Some(ib)) = (&self.vb, &self.ib) else {
            return;
        };

        // SAFETY: Uploads tessellated vertices/indices to dynamic buffers and submits indexed draw calls.
        unsafe {
            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
            if ctx
                .Map(vb, 0, D3D11_MAP_WRITE_DISCARD, 0, Some(&mut mapped))
                .is_ok()
            {
                let bytes = bytemuck::cast_slice(&self.scratch_vertices);
                std::ptr::copy_nonoverlapping(
                    bytes.as_ptr(),
                    mapped.pData.cast::<u8>(),
                    bytes.len(),
                );
                ctx.Unmap(vb, 0);
            }

            let mut mapped_i = D3D11_MAPPED_SUBRESOURCE::default();
            if ctx
                .Map(ib, 0, D3D11_MAP_WRITE_DISCARD, 0, Some(&mut mapped_i))
                .is_ok()
            {
                let bytes = bytemuck::cast_slice(&self.scratch_indices);
                std::ptr::copy_nonoverlapping(
                    bytes.as_ptr(),
                    mapped_i.pData.cast::<u8>(),
                    bytes.len(),
                );
                ctx.Unmap(ib, 0);
            }

            let stride = size_of::<GpuVertex>() as u32;
            let offset = 0u32;
            ctx.IASetInputLayout(&self.input_layout);
            ctx.IASetVertexBuffers(0, 1, Some(&Some(vb.clone())), Some(&stride), Some(&offset));
            ctx.IASetIndexBuffer(ib, DXGI_FORMAT_R32_UINT, 0);
            ctx.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
            ctx.VSSetShader(&self.vs, None);
            ctx.PSSetShader(&self.ps, None);
            ctx.OMSetBlendState(&self.blend_state, None, 0xFFFF_FFFF);
            ctx.RSSetState(&self.rasterizer);

            let cb = [Some(self.cbuffer.clone())];
            ctx.VSSetConstantBuffers(0, Some(&cb));
            ctx.PSSetConstantBuffers(0, Some(&cb));

            let screen_points = [
                screen_size_px[0] as f32 / pixels_per_point,
                screen_size_px[1] as f32 / pixels_per_point,
            ];
            let mut last_video_flag: Option<bool> = None;

            for batch in &self.scratch_batches {
                let (srv, is_video, nearest, repeat) = match batch.texture_id {
                    TextureId::User(user_id) => {
                        let Some(srv) = self.user_textures.get(&user_id) else {
                            continue;
                        };
                        (srv.clone(), true, false, false)
                    }
                    managed_id => {
                        let Some(tex) = self.managed_textures.get(&managed_id) else {
                            continue;
                        };
                        (tex.srv.clone(), false, tex.nearest, tex.repeat)
                    }
                };

                if last_video_flag != Some(is_video) {
                    let constants = EguiConstants {
                        screen_size_points: screen_points,
                        is_video_srv: if is_video { 1.0 } else { 0.0 },
                        _pad: 0.0,
                    };
                    let mut mapped_c = D3D11_MAPPED_SUBRESOURCE::default();
                    if ctx
                        .Map(
                            &self.cbuffer,
                            0,
                            D3D11_MAP_WRITE_DISCARD,
                            0,
                            Some(&mut mapped_c),
                        )
                        .is_ok()
                    {
                        std::ptr::copy_nonoverlapping(
                            bytemuck::bytes_of(&constants).as_ptr(),
                            mapped_c.pData.cast::<u8>(),
                            size_of::<EguiConstants>(),
                        );
                        ctx.Unmap(&self.cbuffer, 0);
                    }
                    last_video_flag = Some(is_video);
                }

                let sampler = match (nearest, repeat) {
                    (true, true) => &self.sampler_nearest_repeat,
                    (true, false) => &self.sampler_nearest,
                    (false, true) => &self.sampler_linear_repeat,
                    (false, false) => &self.sampler_linear,
                };
                ctx.PSSetSamplers(0, Some(&[Some(sampler.clone())]));
                ctx.PSSetShaderResources(0, Some(&[Some(srv)]));
                ctx.RSSetScissorRects(Some(&[batch.scissor]));
                ctx.DrawIndexed(batch.index_count, batch.index_start, batch.vertex_base);
            }

            let empty_srv: [Option<ID3D11ShaderResourceView>; 1] = [None];
            ctx.PSSetShaderResources(0, Some(&empty_srv));
        }
    }

    fn ensure_buffers(&mut self, device: &ID3D11Device, v_count: usize, i_count: usize) -> bool {
        // SAFETY: Reallocates dynamic vertex/index buffers only when frame geometry grows.
        unsafe {
            if v_count > self.vb_capacity {
                let cap = v_count.next_power_of_two().max(4096);
                let desc = D3D11_BUFFER_DESC {
                    ByteWidth: (cap * size_of::<GpuVertex>()) as u32,
                    Usage: D3D11_USAGE_DYNAMIC,
                    BindFlags: D3D11_BIND_VERTEX_BUFFER.0 as u32,
                    CPUAccessFlags: D3D11_CPU_ACCESS_WRITE.0 as u32,
                    ..Default::default()
                };
                let mut buf = None;
                if device.CreateBuffer(&desc, None, Some(&mut buf)).is_err() {
                    return false;
                }
                self.vb = buf;
                self.vb_capacity = cap;
            }
            if i_count > self.ib_capacity {
                let cap = i_count.next_power_of_two().max(8192);
                let desc = D3D11_BUFFER_DESC {
                    ByteWidth: (cap * size_of::<u32>()) as u32,
                    Usage: D3D11_USAGE_DYNAMIC,
                    BindFlags: D3D11_BIND_INDEX_BUFFER.0 as u32,
                    CPUAccessFlags: D3D11_CPU_ACCESS_WRITE.0 as u32,
                    ..Default::default()
                };
                let mut buf = None;
                if device.CreateBuffer(&desc, None, Some(&mut buf)).is_err() {
                    return false;
                }
                self.ib = buf;
                self.ib_capacity = cap;
            }
        }
        true
    }
}

unsafe fn create_sampler(
    device: &ID3D11Device,
    filter: windows::Win32::Graphics::Direct3D11::D3D11_FILTER,
    address_mode: D3D11_TEXTURE_ADDRESS_MODE,
) -> Result<ID3D11SamplerState> {
    let desc = D3D11_SAMPLER_DESC {
        Filter: filter,
        AddressU: address_mode,
        AddressV: address_mode,
        AddressW: address_mode,
        ComparisonFunc: D3D11_COMPARISON_NEVER,
        MaxLOD: f32::MAX,
        ..Default::default()
    };
    let mut sampler = None;
    // SAFETY: Creates a standard D3D11 sampler state.
    unsafe {
        device
            .CreateSamplerState(&desc, Some(&mut sampler))
            .context("CreateSamplerState(egui) failed")?;
    }
    sampler.ok_or_else(|| anyhow!("null egui sampler"))
}

/// Offscreen D3D11 RGBA8 render target + CPU staging readback texture for headless UI verification.
pub struct OffscreenRenderTarget {
    width: u32,
    height: u32,
    texture: ID3D11Texture2D,
    rtv: ID3D11RenderTargetView,
    staging: ID3D11Texture2D,
}

impl OffscreenRenderTarget {
    pub fn new(gpu: &GpuContext, width: u32, height: u32) -> Result<Self> {
        let w = width.max(1);
        let h = height.max(1);
        let rt_desc = D3D11_TEXTURE2D_DESC {
            Width: w,
            Height: h,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_R8G8B8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: D3D11_BIND_RENDER_TARGET.0 as u32,
            CPUAccessFlags: 0,
            MiscFlags: 0,
        };
        let staging_desc = D3D11_TEXTURE2D_DESC {
            Width: w,
            Height: h,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_R8G8B8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_STAGING,
            BindFlags: 0,
            CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
            MiscFlags: 0,
        };
        // SAFETY: Creates offscreen RGBA8 render target, its RTV, and matching CPU-readable staging texture.
        unsafe {
            let mut texture = None;
            gpu.device()
                .CreateTexture2D(&rt_desc, None, Some(&mut texture))
                .context("CreateTexture2D(offscreen RT) failed")?;
            let texture = texture.ok_or_else(|| anyhow!("null offscreen RT texture"))?;

            let mut rtv = None;
            gpu.device()
                .CreateRenderTargetView(&texture, None, Some(&mut rtv))
                .context("CreateRenderTargetView(offscreen) failed")?;
            let rtv = rtv.ok_or_else(|| anyhow!("null offscreen RTV"))?;

            let mut staging = None;
            gpu.device()
                .CreateTexture2D(&staging_desc, None, Some(&mut staging))
                .context("CreateTexture2D(offscreen staging) failed")?;
            let staging = staging.ok_or_else(|| anyhow!("null offscreen staging texture"))?;

            Ok(Self {
                width: w,
                height: h,
                texture,
                rtv,
                staging,
            })
        }
    }

    pub fn size(&self) -> [u32; 2] {
        [self.width, self.height]
    }

    pub fn begin_frame(&self, gpu: &GpuContext, clear_rgba: [f32; 4]) {
        let ctx = gpu.context();
        // SAFETY: Binds our valid offscreen RTV and viewport, then clears to `clear_rgba`.
        unsafe {
            ctx.OMSetRenderTargets(Some(&[Some(self.rtv.clone())]), None);
            ctx.ClearRenderTargetView(&self.rtv, &clear_rgba);
            let vp = D3D11_VIEWPORT {
                TopLeftX: 0.0,
                TopLeftY: 0.0,
                Width: self.width as f32,
                Height: self.height as f32,
                MinDepth: 0.0,
                MaxDepth: 1.0,
            };
            ctx.RSSetViewports(Some(&[vp]));
        }
    }

    pub fn readback_rgba(&self, gpu: &GpuContext) -> Result<Vec<u8>> {
        let ctx = gpu.context();
        let row_bytes = (self.width as usize) * 4;
        let mut out = vec![0u8; row_bytes * (self.height as usize)];
        // SAFETY: Copies rendered VRAM texture to staging texture, maps for CPU read, copies row by row.
        unsafe {
            ctx.CopyResource(&self.staging, &self.texture);
            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
            ctx.Map(&self.staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
                .context("Map(offscreen staging) failed")?;
            let pitch = mapped.RowPitch as usize;
            let src_base = mapped.pData.cast::<u8>();
            for y in 0..(self.height as usize) {
                let src = src_base.add(y * pitch);
                let dst = out.as_mut_ptr().add(y * row_bytes);
                std::ptr::copy_nonoverlapping(src, dst, row_bytes);
            }
            ctx.Unmap(&self.staging, 0);
        }
        Ok(out)
    }
}
