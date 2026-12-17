#[cfg(windows)]
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

#[cfg(windows)]
use anyhow::{Context as _, Result};
#[cfg(windows)]
use gpui::{WindowsSurfaceDrawContext, WindowsSurfaceRenderer};

use crate::background::presets::{
    BlueHourUniforms, FrostedGlassSpec, FrostedGlassUniforms, SkyPreset, SkyUniforms,
    decode_palette_256x1,
};
#[cfg(windows)]
use crate::shaders::{
    PS_BLUE_HOUR_DXBC, PS_BLUE_SKY_DXBC, PS_FROSTED_BLUR_H_DXBC, PS_FROSTED_BLUR_V_DXBC,
    PS_FROSTED_COMPOSITE_DXBC, PS_FROSTED_GLASS_DXBC, PS_NIGHT_SKY_DXBC, PS_SCROLL_BLUR_V_DXBC,
    VS_SURFACE_DXBC,
};

/// Minimum Direct3D feature level (`11_0` = `0xb000`) required for `ps_5_0` shaders.
pub const D3D_FEATURE_LEVEL_11_0_RAW: u32 = 0xb000;

static SUPPORTS_SM50: AtomicBool = AtomicBool::new(true);
static IS_SOFTWARE_ADAPTER: AtomicBool = AtomicBool::new(false);
static SKY_DRAW_COUNT: AtomicU64 = AtomicU64::new(0);
static FROSTED_DRAW_COUNT: AtomicU64 = AtomicU64::new(0);
static DEVICE_BUILD_COUNT: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SurfaceRuntimeDiagnostics {
    pub supports_sm50: bool,
    pub is_software_adapter: bool,
    pub sky_draw_count: u64,
    pub frosted_draw_count: u64,
    pub device_build_count: u64,
}

pub fn surface_diagnostics() -> SurfaceRuntimeDiagnostics {
    SurfaceRuntimeDiagnostics {
        supports_sm50: d3d_sm50_supported(),
        is_software_adapter: d3d_is_software_adapter(),
        sky_draw_count: SKY_DRAW_COUNT.load(Ordering::Relaxed),
        frosted_draw_count: FROSTED_DRAW_COUNT.load(Ordering::Relaxed),
        device_build_count: DEVICE_BUILD_COUNT.load(Ordering::Relaxed),
    }
}

pub fn d3d_sm50_supported() -> bool {
    #[cfg(feature = "test-support")]
    if crate::ux_probe::forced_warp_enabled() {
        return false;
    }
    SUPPORTS_SM50.load(Ordering::Relaxed)
}

pub fn d3d_is_software_adapter() -> bool {
    #[cfg(feature = "test-support")]
    if crate::ux_probe::forced_warp_enabled() {
        return true;
    }
    IS_SOFTWARE_ADAPTER.load(Ordering::Relaxed)
}

/// Explicitly drops cached D3D11 pipeline objects so the next frame rebuilds them cleanly
/// (used in device-recovery tests and adapter resets).
pub fn reset_d3d11_pipeline_cache() {
    #[cfg(windows)]
    {
        if let Ok(mut guard) = PIPELINE_CACHE.lock() {
            *guard = None;
        }
    }
}

#[cfg(windows)]
mod imp {
    use super::*;
    use std::slice;
    use windows::Win32::Foundation::RECT;
    use windows::Win32::Graphics::Direct3D::D3D_PRIMITIVE_TOPOLOGY_TRIANGLESTRIP;
    use windows::Win32::Graphics::Direct3D11::{
        D3D11_BIND_CONSTANT_BUFFER, D3D11_BIND_RENDER_TARGET, D3D11_BIND_SHADER_RESOURCE,
        D3D11_BLEND_DESC, D3D11_BLEND_INV_SRC_ALPHA, D3D11_BLEND_ONE, D3D11_BLEND_OP_ADD,
        D3D11_BLEND_SRC_ALPHA, D3D11_BOX, D3D11_BUFFER_DESC, D3D11_COLOR_WRITE_ENABLE_ALL,
        D3D11_COMPARISON_NEVER, D3D11_CPU_ACCESS_WRITE, D3D11_CULL_NONE, D3D11_FILL_SOLID,
        D3D11_FILTER_MIN_MAG_MIP_LINEAR, D3D11_MAP_WRITE_DISCARD, D3D11_RASTERIZER_DESC,
        D3D11_RENDER_TARGET_BLEND_DESC, D3D11_RESOURCE_MISC_GENERATE_MIPS, D3D11_SAMPLER_DESC,
        D3D11_SUBRESOURCE_DATA, D3D11_TEXTURE_ADDRESS_CLAMP, D3D11_TEXTURE2D_DESC,
        D3D11_USAGE_DEFAULT, D3D11_USAGE_DYNAMIC, D3D11_USAGE_IMMUTABLE, D3D11_VIEWPORT,
        ID3D11BlendState, ID3D11Buffer, ID3D11Device, ID3D11DeviceContext, ID3D11PixelShader,
        ID3D11RasterizerState, ID3D11RenderTargetView, ID3D11SamplerState,
        ID3D11ShaderResourceView, ID3D11Texture2D, ID3D11VertexShader,
    };
    use windows::Win32::Graphics::Dxgi::Common::{
        DXGI_FORMAT, DXGI_FORMAT_R8G8B8A8_UNORM, DXGI_FORMAT_R16G16B16A16_FLOAT, DXGI_SAMPLE_DESC,
    };
    use windows::core::Interface;

    #[repr(C, align(16))]
    #[derive(Debug, Clone, Copy)]
    struct FrostedBlurPassUniforms {
        slot0: [f32; 4], // [0, 0, blur_w, blur_h]
        slot1: [f32; 4], // [blur_w, blur_h, step_u, step_v]
        slot2: [f32; 4], // [lod, cap_offset_x, cap_offset_y, surf_w]
        slot3: [f32; 4], // [tint_r, tint_g, tint_b, surf_h]
        slot4: [f32; 4], // [cap_w, cap_h, alloc_w, alloc_h]
        slot5: [f32; 4], // [blur_w, blur_h, alloc_bw, alloc_bh]
    }

    #[repr(C, align(16))]
    #[derive(Debug, Clone, Copy)]
    struct ScrollBlurUniforms {
        slot0: [f32; 4], // [origin_x, origin_y, width, height]
        slot1: [f32; 4], // [viewport_w, viewport_h, blur_y_phys, 0]
        slot2: [f32; 4], // [cap_left, cap_top, cap_w, cap_h]
        slot3: [f32; 4], // [alloc_w, alloc_h, 0, 0]
        slot4: [f32; 4],
        slot5: [f32; 4],
    }

    struct BlurTargetPair {
        alloc_w: u32,
        alloc_h: u32,
        _tex_h: ID3D11Texture2D,
        rtv_h: ID3D11RenderTargetView,
        srv_h: ID3D11ShaderResourceView,
        _tex_v: ID3D11Texture2D,
        rtv_v: ID3D11RenderTargetView,
        srv_v: ID3D11ShaderResourceView,
    }

    pub(super) struct DevicePipelines {
        device_ptr: usize,
        vs: ID3D11VertexShader,
        ps_blue_hour: ID3D11PixelShader,
        ps_blue_sky: ID3D11PixelShader,
        ps_night_sky: ID3D11PixelShader,
        ps_frosted_glass: ID3D11PixelShader,
        ps_frosted_blur_h: ID3D11PixelShader,
        ps_frosted_blur_v: ID3D11PixelShader,
        ps_frosted_composite: ID3D11PixelShader,
        ps_scroll_blur_v: ID3D11PixelShader,
        cbuffer_96: ID3D11Buffer,
        sampler_linear_clamp: ID3D11SamplerState,
        rasterizer_scissor: ID3D11RasterizerState,
        blend_alpha: ID3D11BlendState,
        palette_light_srv: ID3D11ShaderResourceView,
        palette_dark_srv: ID3D11ShaderResourceView,
        backdrop_tex: Option<(
            u32,
            u32,
            DXGI_FORMAT,
            bool,
            ID3D11Texture2D,
            ID3D11ShaderResourceView,
        )>,
        /// Consecutive oversized backdrop draws before shrinking VRAM allocation.
        /// Prevents per-frame texture destroy/recreate thrashing when a fullscreen scrim
        /// and a compact frosted modal render in the same frame.
        backdrop_small_streak: u32,
        blur_targets: Option<BlurTargetPair>,
        blur_small_streak: u32,
        /// Dedicated single-mip copy target for 1D vertical scroll motion blur so fast scrolling
        /// never collides with or reallocates frosted-glass mipmapped backdrop textures.
        scroll_blur_tex: Option<(
            u32,
            u32,
            DXGI_FORMAT,
            ID3D11Texture2D,
            ID3D11ShaderResourceView,
        )>,
    }

    // SAFETY: D3D11 resource handles in `DevicePipelines` are only mutated under `PIPELINE_CACHE` Mutex
    // and bound on GPUI's single render thread for the matching `device_ptr`.
    unsafe impl Send for DevicePipelines {}

    pub(super) static PIPELINE_CACHE: Mutex<Option<DevicePipelines>> = Mutex::new(None);

    impl DevicePipelines {
        fn build(device: &ID3D11Device, device_ptr: usize) -> Result<Self> {
            // SAFETY: The device is live, all descriptors and shader bytes are initialized, and COM outputs are writable.
            unsafe {
                let mut vs = None;
                device
                    .CreateVertexShader(VS_SURFACE_DXBC, None, Some(&mut vs))
                    .context("CreateVertexShader(VS_SURFACE_DXBC)")?;

                let mut ps_blue_hour = None;
                device
                    .CreatePixelShader(PS_BLUE_HOUR_DXBC, None, Some(&mut ps_blue_hour))
                    .context("CreatePixelShader(PS_BLUE_HOUR_DXBC)")?;

                let mut ps_blue_sky = None;
                device
                    .CreatePixelShader(PS_BLUE_SKY_DXBC, None, Some(&mut ps_blue_sky))
                    .context("CreatePixelShader(PS_BLUE_SKY_DXBC)")?;

                let mut ps_night_sky = None;
                device
                    .CreatePixelShader(PS_NIGHT_SKY_DXBC, None, Some(&mut ps_night_sky))
                    .context("CreatePixelShader(PS_NIGHT_SKY_DXBC)")?;

                let mut ps_frosted_glass = None;
                device
                    .CreatePixelShader(PS_FROSTED_GLASS_DXBC, None, Some(&mut ps_frosted_glass))
                    .context("CreatePixelShader(PS_FROSTED_GLASS_DXBC)")?;

                let mut ps_frosted_blur_h = None;
                device
                    .CreatePixelShader(PS_FROSTED_BLUR_H_DXBC, None, Some(&mut ps_frosted_blur_h))
                    .context("CreatePixelShader(PS_FROSTED_BLUR_H_DXBC)")?;

                let mut ps_frosted_blur_v = None;
                device
                    .CreatePixelShader(PS_FROSTED_BLUR_V_DXBC, None, Some(&mut ps_frosted_blur_v))
                    .context("CreatePixelShader(PS_FROSTED_BLUR_V_DXBC)")?;

                let mut ps_frosted_composite = None;
                device
                    .CreatePixelShader(
                        PS_FROSTED_COMPOSITE_DXBC,
                        None,
                        Some(&mut ps_frosted_composite),
                    )
                    .context("CreatePixelShader(PS_FROSTED_COMPOSITE_DXBC)")?;

                let mut ps_scroll_blur_v = None;
                device
                    .CreatePixelShader(PS_SCROLL_BLUR_V_DXBC, None, Some(&mut ps_scroll_blur_v))
                    .context("CreatePixelShader(PS_SCROLL_BLUR_V_DXBC)")?;

                let cb_desc = D3D11_BUFFER_DESC {
                    ByteWidth: 96,
                    Usage: D3D11_USAGE_DYNAMIC,
                    BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
                    CPUAccessFlags: D3D11_CPU_ACCESS_WRITE.0 as u32,
                    MiscFlags: 0,
                    StructureByteStride: 0,
                };
                let mut cbuffer_96 = None;
                device
                    .CreateBuffer(&cb_desc, None, Some(&mut cbuffer_96))
                    .context("CreateBuffer(cbuffer_96)")?;

                let samp_desc = D3D11_SAMPLER_DESC {
                    Filter: D3D11_FILTER_MIN_MAG_MIP_LINEAR,
                    AddressU: D3D11_TEXTURE_ADDRESS_CLAMP,
                    AddressV: D3D11_TEXTURE_ADDRESS_CLAMP,
                    AddressW: D3D11_TEXTURE_ADDRESS_CLAMP,
                    MipLODBias: 0.0,
                    MaxAnisotropy: 1,
                    ComparisonFunc: D3D11_COMPARISON_NEVER,
                    BorderColor: [0.0; 4],
                    MinLOD: 0.0,
                    MaxLOD: f32::MAX,
                };
                let mut sampler_linear_clamp = None;
                device
                    .CreateSamplerState(&samp_desc, Some(&mut sampler_linear_clamp))
                    .context("CreateSamplerState")?;

                let rast_desc = D3D11_RASTERIZER_DESC {
                    FillMode: D3D11_FILL_SOLID,
                    CullMode: D3D11_CULL_NONE,
                    ScissorEnable: true.into(),
                    ..Default::default()
                };
                let mut rasterizer_scissor = None;
                device
                    .CreateRasterizerState(&rast_desc, Some(&mut rasterizer_scissor))
                    .context("CreateRasterizerState")?;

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
                let mut blend_alpha = None;
                device
                    .CreateBlendState(&blend_desc, Some(&mut blend_alpha))
                    .context("CreateBlendState")?;

                let palette_light_srv = create_palette_srv(device, decode_palette_256x1(true))?;
                let palette_dark_srv = create_palette_srv(device, decode_palette_256x1(false))?;

                DEVICE_BUILD_COUNT.fetch_add(1, Ordering::Relaxed);

                Ok(Self {
                    device_ptr,
                    vs: vs.unwrap(),
                    ps_blue_hour: ps_blue_hour.unwrap(),
                    ps_blue_sky: ps_blue_sky.unwrap(),
                    ps_night_sky: ps_night_sky.unwrap(),
                    ps_frosted_glass: ps_frosted_glass.unwrap(),
                    ps_frosted_blur_h: ps_frosted_blur_h.unwrap(),
                    ps_frosted_blur_v: ps_frosted_blur_v.unwrap(),
                    ps_frosted_composite: ps_frosted_composite.unwrap(),
                    ps_scroll_blur_v: ps_scroll_blur_v.unwrap(),
                    cbuffer_96: cbuffer_96.unwrap(),
                    sampler_linear_clamp: sampler_linear_clamp.unwrap(),
                    rasterizer_scissor: rasterizer_scissor.unwrap(),
                    blend_alpha: blend_alpha.unwrap(),
                    palette_light_srv,
                    palette_dark_srv,
                    backdrop_tex: None,
                    backdrop_small_streak: 0,
                    blur_targets: None,
                    blur_small_streak: 0,
                    scroll_blur_tex: None,
                })
            }
        }

        fn ensure_blur_pair(
            &mut self,
            device: &ID3D11Device,
            min_w: u32,
            min_h: u32,
        ) -> Result<(
            u32,
            u32,
            ID3D11RenderTargetView,
            ID3D11ShaderResourceView,
            ID3D11RenderTargetView,
            ID3D11ShaderResourceView,
        )> {
            let need_area = u64::from(min_w.max(64)) * u64::from(min_h.max(64));
            if let Some(ref pair) = self.blur_targets {
                let alloc_area = u64::from(pair.alloc_w) * u64::from(pair.alloc_h);
                let oversized = alloc_area > 256 * 256 && alloc_area > need_area.saturating_mul(4);
                if pair.alloc_w >= min_w && pair.alloc_h >= min_h {
                    if !oversized {
                        self.blur_small_streak = 0;
                        return Ok((
                            pair.alloc_w,
                            pair.alloc_h,
                            pair.rtv_h.clone(),
                            pair.srv_h.clone(),
                            pair.rtv_v.clone(),
                            pair.srv_v.clone(),
                        ));
                    }
                    self.blur_small_streak = self.blur_small_streak.saturating_add(1);
                    if self.blur_small_streak < 120 {
                        return Ok((
                            pair.alloc_w,
                            pair.alloc_h,
                            pair.rtv_h.clone(),
                            pair.srv_h.clone(),
                            pair.rtv_v.clone(),
                            pair.srv_v.clone(),
                        ));
                    }
                }
            }
            self.blur_small_streak = 0;
            let alloc_w = min_w.max(64).div_ceil(64) * 64;
            let alloc_h = min_h.max(64).div_ceil(64) * 64;
            let make_rt = |fmt: DXGI_FORMAT| -> Result<(
                ID3D11Texture2D,
                ID3D11RenderTargetView,
                ID3D11ShaderResourceView,
            )> {
                let desc = D3D11_TEXTURE2D_DESC {
                    Width: alloc_w,
                    Height: alloc_h,
                    MipLevels: 1,
                    ArraySize: 1,
                    Format: fmt,
                    SampleDesc: DXGI_SAMPLE_DESC {
                        Count: 1,
                        Quality: 0,
                    },
                    Usage: D3D11_USAGE_DEFAULT,
                    BindFlags: (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32,
                    CPUAccessFlags: 0,
                    MiscFlags: 0,
                };
                // SAFETY: The live device creates the offscreen ping-pong blur texture and views.
                unsafe {
                    let mut tex = None;
                    device
                        .CreateTexture2D(&desc, None, Some(&mut tex))
                        .context("CreateTexture2D(frosted_blur)")?;
                    let tex = tex.unwrap();
                    let mut rtv = None;
                    device
                        .CreateRenderTargetView(&tex, None, Some(&mut rtv))
                        .context("CreateRenderTargetView(frosted_blur)")?;
                    let mut srv = None;
                    device
                        .CreateShaderResourceView(&tex, None, Some(&mut srv))
                        .context("CreateShaderResourceView(frosted_blur)")?;
                    Ok((tex, rtv.unwrap(), srv.unwrap()))
                }
            };
            let (tex_h, rtv_h, srv_h, tex_v, rtv_v, srv_v) = match (
                make_rt(DXGI_FORMAT_R16G16B16A16_FLOAT),
                make_rt(DXGI_FORMAT_R16G16B16A16_FLOAT),
            ) {
                (Ok((th, rh, sh)), Ok((tv, rv, sv))) => (th, rh, sh, tv, rv, sv),
                _ => {
                    let (th, rh, sh) = make_rt(DXGI_FORMAT_R8G8B8A8_UNORM)?;
                    let (tv, rv, sv) = make_rt(DXGI_FORMAT_R8G8B8A8_UNORM)?;
                    (th, rh, sh, tv, rv, sv)
                }
            };
            self.blur_targets = Some(BlurTargetPair {
                alloc_w,
                alloc_h,
                _tex_h: tex_h,
                rtv_h: rtv_h.clone(),
                srv_h: srv_h.clone(),
                _tex_v: tex_v,
                rtv_v: rtv_v.clone(),
                srv_v: srv_v.clone(),
            });
            Ok((alloc_w, alloc_h, rtv_h, srv_h, rtv_v, srv_v))
        }

        fn ensure_backdrop(
            &mut self,
            device: &ID3D11Device,
            min_w: u32,
            min_h: u32,
            exact_size: bool,
            format: DXGI_FORMAT,
        ) -> Result<(u32, u32, bool, ID3D11Texture2D, ID3D11ShaderResourceView)> {
            let need_area = u64::from(min_w.max(64)) * u64::from(min_h.max(64));
            if let Some((aw, ah, afmt, has_mips, ref tex, ref srv)) = self.backdrop_tex {
                let alloc_area = u64::from(aw) * u64::from(ah);
                let oversized =
                    alloc_area > 1024 * 1024 && alloc_area > need_area.saturating_mul(4);
                let size_ok = if exact_size {
                    aw == min_w && ah == min_h
                } else {
                    aw >= min_w && ah >= min_h
                };
                if size_ok && afmt == format {
                    if !oversized {
                        self.backdrop_small_streak = 0;
                        return Ok((aw, ah, has_mips, tex.clone(), srv.clone()));
                    }
                    self.backdrop_small_streak = self.backdrop_small_streak.saturating_add(1);
                    if self.backdrop_small_streak < 120 {
                        return Ok((aw, ah, has_mips, tex.clone(), srv.clone()));
                    }
                }
            }
            self.backdrop_small_streak = 0;
            let (alloc_w, alloc_h) = if exact_size {
                (min_w.max(1), min_h.max(1))
            } else {
                (
                    min_w.max(64).div_ceil(256) * 256,
                    min_h.max(64).div_ceil(256) * 256,
                )
            };
            let mip_desc = D3D11_TEXTURE2D_DESC {
                Width: alloc_w,
                Height: alloc_h,
                MipLevels: 0,
                ArraySize: 1,
                Format: format,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: (D3D11_BIND_SHADER_RESOURCE.0 | D3D11_BIND_RENDER_TARGET.0) as u32,
                CPUAccessFlags: 0,
                MiscFlags: D3D11_RESOURCE_MISC_GENERATE_MIPS.0 as u32,
            };
            // SAFETY: The live device creates the texture and view using an initialized descriptor and writable COM slots.
            unsafe {
                let mut mip_tex = None;
                let (tex, has_mips) = if device
                    .CreateTexture2D(&mip_desc, None, Some(&mut mip_tex))
                    .is_ok()
                {
                    (mip_tex.unwrap(), true)
                } else {
                    let fallback_desc = D3D11_TEXTURE2D_DESC {
                        MipLevels: 1,
                        BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
                        MiscFlags: 0,
                        ..mip_desc
                    };
                    let mut fb_tex = None;
                    device
                        .CreateTexture2D(&fallback_desc, None, Some(&mut fb_tex))
                        .context("CreateTexture2D(backdrop)")?;
                    (fb_tex.unwrap(), false)
                };
                let mut srv = None;
                device
                    .CreateShaderResourceView(&tex, None, Some(&mut srv))
                    .context("CreateShaderResourceView(backdrop)")?;
                let srv = srv.unwrap();
                self.backdrop_tex =
                    Some((alloc_w, alloc_h, format, has_mips, tex.clone(), srv.clone()));
                Ok((alloc_w, alloc_h, has_mips, tex, srv))
            }
        }

        fn ensure_scroll_blur_tex(
            &mut self,
            device: &ID3D11Device,
            min_w: u32,
            min_h: u32,
            format: DXGI_FORMAT,
        ) -> Result<(u32, u32, ID3D11Texture2D, ID3D11ShaderResourceView)> {
            if let Some((aw, ah, afmt, ref tex, ref srv)) = self.scroll_blur_tex
                && aw >= min_w
                && ah >= min_h
                && afmt == format
            {
                return Ok((aw, ah, tex.clone(), srv.clone()));
            }
            let alloc_w = min_w.max(64).div_ceil(256) * 256;
            let alloc_h = min_h.max(64).div_ceil(256) * 256;
            let desc = D3D11_TEXTURE2D_DESC {
                Width: alloc_w,
                Height: alloc_h,
                MipLevels: 1,
                ArraySize: 1,
                Format: format,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
                CPUAccessFlags: 0,
                MiscFlags: 0,
            };
            // SAFETY: The live device creates the single-mip scroll blur texture and SRV.
            unsafe {
                let mut tex = None;
                device
                    .CreateTexture2D(&desc, None, Some(&mut tex))
                    .context("CreateTexture2D(scroll_blur)")?;
                let tex = tex.unwrap();
                let mut srv = None;
                device
                    .CreateShaderResourceView(&tex, None, Some(&mut srv))
                    .context("CreateShaderResourceView(scroll_blur)")?;
                let srv = srv.unwrap();
                self.scroll_blur_tex = Some((alloc_w, alloc_h, format, tex.clone(), srv.clone()));
                Ok((alloc_w, alloc_h, tex, srv))
            }
        }
    }

    unsafe fn create_palette_srv(
        device: &ID3D11Device,
        row: &[[u8; 4]; 256],
    ) -> Result<ID3D11ShaderResourceView> {
        let desc = D3D11_TEXTURE2D_DESC {
            Width: 256,
            Height: 1,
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
            pSysMem: row.as_ptr().cast(),
            SysMemPitch: 256 * 4,
            SysMemSlicePitch: 0,
        };
        // SAFETY: The palette row supplies exactly 256 RGBA pixels, and the descriptor and COM outputs are valid.
        unsafe {
            let mut tex = None;
            device
                .CreateTexture2D(&desc, Some(&init), Some(&mut tex))
                .context("CreateTexture2D(palette)")?;
            let tex = tex.unwrap();
            let mut srv = None;
            device
                .CreateShaderResourceView(&tex, None, Some(&mut srv))
                .context("CreateShaderResourceView(palette)")?;
            Ok(srv.unwrap())
        }
    }

    unsafe fn write_cbuffer_bytes(
        ctx: &ID3D11DeviceContext,
        buffer: &ID3D11Buffer,
        bytes: &[u8],
    ) -> Result<()> {
        debug_assert!(bytes.len() <= 96);
        // SAFETY: Callers supply the current device context and its 96-byte dynamic buffer;
        // `bytes` fits that mapped region, which is unmapped before returning.
        unsafe {
            let mut mapped = std::mem::zeroed();
            ctx.Map(buffer, 0, D3D11_MAP_WRITE_DISCARD, 0, Some(&mut mapped))
                .context("Map(cbuffer_96)")?;
            let dst = mapped.pData.cast::<u8>();
            std::ptr::write_bytes(dst, 0, 96);
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), dst, bytes.len());
            ctx.Unmap(buffer, 0);
        }
        Ok(())
    }

    fn compute_scissor_rect(ctx: &WindowsSurfaceDrawContext) -> Option<RECT> {
        let left = ctx
            .bounds
            .origin
            .x
            .0
            .max(ctx.content_mask.bounds.origin.x.0)
            .max(0.0)
            .floor() as i32;
        let top = ctx
            .bounds
            .origin
            .y
            .0
            .max(ctx.content_mask.bounds.origin.y.0)
            .max(0.0)
            .floor() as i32;
        let right = (ctx.bounds.origin.x.0 + ctx.bounds.size.width.0)
            .min(ctx.content_mask.bounds.origin.x.0 + ctx.content_mask.bounds.size.width.0)
            .min(ctx.viewport_size[0])
            .ceil() as i32;
        let bottom = (ctx.bounds.origin.y.0 + ctx.bounds.size.height.0)
            .min(ctx.content_mask.bounds.origin.y.0 + ctx.content_mask.bounds.size.height.0)
            .min(ctx.viewport_size[1])
            .ceil() as i32;
        if right <= left || bottom <= top {
            None
        } else {
            Some(RECT {
                left,
                top,
                right,
                bottom,
            })
        }
    }

    pub(super) fn paint_sky(
        ctx: &WindowsSurfaceDrawContext,
        preset: SkyPreset,
        time_sec: f32,
        opacity: f32,
        corner_radii_phys: [f32; 4],
    ) -> Result<()> {
        IS_SOFTWARE_ADAPTER.store(ctx.is_software_emulated, Ordering::Relaxed);
        if ctx.feature_level < D3D_FEATURE_LEVEL_11_0_RAW {
            SUPPORTS_SM50.store(false, Ordering::Relaxed);
            return Ok(());
        }
        SUPPORTS_SM50.store(true, Ordering::Relaxed);
        if opacity <= 0.001 {
            return Ok(());
        }

        let Some(scissor) = compute_scissor_rect(ctx) else {
            return Ok(());
        };
        // SAFETY: The surface callback keeps the device pointer valid for painting; the harness owns its test device.
        let Some(device) = (unsafe { ID3D11Device::from_raw_borrowed(&ctx.device_raw) }) else {
            return Ok(());
        };
        let Some(d3d_ctx) =
            // SAFETY: The surface callback and test harness keep the immediate context live throughout painting.
            (unsafe { ID3D11DeviceContext::from_raw_borrowed(&ctx.device_context_raw) })
        else {
            return Ok(());
        };

        let mut cache_guard = PIPELINE_CACHE.lock().expect("d3d11 pipeline lock");
        let dev_ptr = ctx.device_raw as usize;
        if cache_guard.as_ref().is_none_or(|p| p.device_ptr != dev_ptr) {
            *cache_guard = Some(DevicePipelines::build(device, dev_ptr)?);
        }
        let pipes = cache_guard.as_ref().expect("built pipelines");

        let origin = [ctx.bounds.origin.x.0, ctx.bounds.origin.y.0];
        let res = [
            ctx.bounds.size.width.0.max(1.0),
            ctx.bounds.size.height.0.max(1.0),
        ];
        let effective_time = if ctx.is_software_emulated {
            0.0
        } else {
            time_sec
        };

        // SAFETY: Uniforms are initialized float arrays with no padding; the cache is bound to this context's device.
        // Resource and state arrays remain live through the synchronous D3D calls.
        unsafe {
            match preset {
                SkyPreset::HomeLight | SkyPreset::HomeDark => {
                    let u = BlueHourUniforms::new(
                        origin,
                        res,
                        ctx.viewport_size,
                        opacity,
                        effective_time,
                        corner_radii_phys,
                    );
                    let raw = slice::from_raw_parts(
                        (&u as *const BlueHourUniforms).cast::<u8>(),
                        std::mem::size_of::<BlueHourUniforms>(),
                    );
                    write_cbuffer_bytes(d3d_ctx, &pipes.cbuffer_96, raw)?;
                    let srv = if matches!(preset, SkyPreset::HomeLight) {
                        Some(pipes.palette_light_srv.clone())
                    } else {
                        Some(pipes.palette_dark_srv.clone())
                    };
                    d3d_ctx.PSSetShader(&pipes.ps_blue_hour, None);
                    d3d_ctx.PSSetShaderResources(0, Some(slice::from_ref(&srv)));
                }
                SkyPreset::LoginLight | SkyPreset::LoginDark => {
                    let u = SkyUniforms::for_preset(
                        preset,
                        origin,
                        res,
                        ctx.viewport_size,
                        opacity,
                        effective_time,
                        corner_radii_phys,
                    );
                    let raw = slice::from_raw_parts(
                        (&u as *const SkyUniforms).cast::<u8>(),
                        std::mem::size_of::<SkyUniforms>(),
                    );
                    write_cbuffer_bytes(d3d_ctx, &pipes.cbuffer_96, raw)?;
                    let ps = if matches!(preset, SkyPreset::LoginLight) {
                        &pipes.ps_blue_sky
                    } else {
                        &pipes.ps_night_sky
                    };
                    d3d_ctx.PSSetShader(ps, None);
                }
            }

            let cb = Some(pipes.cbuffer_96.clone());
            let smp = Some(pipes.sampler_linear_clamp.clone());
            d3d_ctx.IASetInputLayout(None);
            d3d_ctx.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLESTRIP);
            d3d_ctx.VSSetShader(&pipes.vs, None);
            d3d_ctx.VSSetConstantBuffers(0, Some(slice::from_ref(&cb)));
            d3d_ctx.PSSetConstantBuffers(0, Some(slice::from_ref(&cb)));
            d3d_ctx.PSSetSamplers(0, Some(slice::from_ref(&smp)));
            d3d_ctx.RSSetState(&pipes.rasterizer_scissor);
            d3d_ctx.RSSetScissorRects(Some(slice::from_ref(&scissor)));
            d3d_ctx.OMSetBlendState(&pipes.blend_alpha, None, 0xFFFF_FFFF);
            d3d_ctx.Draw(4, 0);
        }

        SKY_DRAW_COUNT.fetch_add(1, Ordering::Relaxed);
        Ok(())
    }

    pub(super) fn paint_frosted_glass(
        ctx: &WindowsSurfaceDrawContext,
        spec: &FrostedGlassSpec,
        scale_factor: f32,
    ) -> Result<()> {
        IS_SOFTWARE_ADAPTER.store(ctx.is_software_emulated, Ordering::Relaxed);
        if ctx.feature_level < D3D_FEATURE_LEVEL_11_0_RAW {
            SUPPORTS_SM50.store(false, Ordering::Relaxed);
            return Ok(());
        }
        SUPPORTS_SM50.store(true, Ordering::Relaxed);
        if spec.opacity <= 0.001 {
            return Ok(());
        }

        let Some(scissor) = compute_scissor_rect(ctx) else {
            return Ok(());
        };
        // SAFETY: The surface callback keeps the device pointer valid for painting; the harness owns its test device.
        let Some(device) = (unsafe { ID3D11Device::from_raw_borrowed(&ctx.device_raw) }) else {
            return Ok(());
        };
        let Some(d3d_ctx) =
            // SAFETY: The surface callback and test harness keep the immediate context live throughout painting.
            (unsafe { ID3D11DeviceContext::from_raw_borrowed(&ctx.device_context_raw) })
        else {
            return Ok(());
        };
        let Some(render_target) =
            // SAFETY: The render target remains owned by the surface for the paint callback.
            (unsafe { ID3D11Texture2D::from_raw_borrowed(&ctx.render_target_raw) })
        else {
            return Ok(());
        };

        let mut cache_guard = PIPELINE_CACHE.lock().expect("d3d11 pipeline lock");
        let dev_ptr = ctx.device_raw as usize;
        if cache_guard.as_ref().is_none_or(|p| p.device_ptr != dev_ptr) {
            *cache_guard = Some(DevicePipelines::build(device, dev_ptr)?);
        }
        let pipes = cache_guard.as_mut().expect("built pipelines");

        let vp_w = (ctx.viewport_size[0].round() as u32).max(1);
        let vp_h = (ctx.viewport_size[1].round() as u32).max(1);
        let scaled_blur = (spec.blur_px * scale_factor.max(1.0)).max(0.0);
        let pad = (scaled_blur.ceil() as i32).max(2);

        let bx0 = ctx.bounds.origin.x.0.floor() as i32;
        let by0 = ctx.bounds.origin.y.0.floor() as i32;
        let bx1 = (ctx.bounds.origin.x.0 + ctx.bounds.size.width.0).ceil() as i32;
        let by1 = (ctx.bounds.origin.y.0 + ctx.bounds.size.height.0).ceil() as i32;

        let cap_left = (bx0 - pad).clamp(0, vp_w as i32 - 1) as u32;
        let cap_top = (by0 - pad).clamp(0, vp_h as i32 - 1) as u32;
        let cap_right = (bx1 + pad).clamp(cap_left as i32 + 1, vp_w as i32) as u32;
        let cap_bottom = (by1 + pad).clamp(cap_top as i32 + 1, vp_h as i32) as u32;
        let cap_w = cap_right - cap_left;
        let cap_h = cap_bottom - cap_top;

        let mut rt_desc = D3D11_TEXTURE2D_DESC::default();
        // SAFETY: The render target is live and the texture descriptor is writable.
        unsafe { render_target.GetDesc(&mut rt_desc) };
        if rt_desc.SampleDesc.Count > 1 {
            return Ok(());
        }

        let exact_size = cap_w == vp_w && cap_h == vp_h;
        let (alloc_w, alloc_h, has_mips, backdrop_tex, backdrop_srv) =
            pipes.ensure_backdrop(device, cap_w, cap_h, exact_size, rt_desc.Format)?;

        // Copy live scene underneath the overlay into `backdrop_tex` before binding SRV
        let src_box = D3D11_BOX {
            left: cap_left,
            top: cap_top,
            front: 0,
            right: cap_right,
            bottom: cap_bottom,
            back: 1,
        };
        // SAFETY: Both textures are live on the same device and the captured box fits the viewport and backdrop.
        unsafe {
            d3d_ctx.CopySubresourceRegion(
                &backdrop_tex,
                0,
                0,
                0,
                0,
                render_target,
                0,
                Some(&src_box),
            );
            if has_mips {
                d3d_ctx.GenerateMips(&backdrop_srv);
            }
        }

        let scaled_radius = spec.corner_radius_px * scale_factor.max(1.0);
        let surf_w = ctx.bounds.size.width.0.max(1.0);
        let surf_h = ctx.bounds.size.height.0.max(1.0);

        // Fast 3-pass separable downsampled Gaussian blur (`H 13-tap` -> `V 13-tap` -> `1-tap composite`).
        // Mathematically equivalent to `frosted-glass.glsl`'s 13x13 kernel when `refract_px == 0`,
        // cutting 4K full-window scrim GPU texture fetches ~64x for locked 144Hz+ dragging.
        if spec.refract_px <= 0.001
            && scaled_blur > 0.5
            && let Some(orig_rtv) =
                // SAFETY: The surface callback guarantees `render_target_view_raw` stays live during paint.
                (unsafe {
                    ID3D11RenderTargetView::from_raw_borrowed(&ctx.render_target_view_raw)
                })
        {
            let lod = if has_mips {
                (scaled_blur * 0.22).max(1.0).log2().clamp(0.0, 3.5)
            } else {
                0.0
            };
            let ds: u32 = if has_mips && lod >= 2.5 {
                4
            } else if has_mips && lod >= 1.0 {
                2
            } else {
                1
            };
            let blur_w = ((surf_w / ds as f32).ceil() as u32).max(1);
            let blur_h = ((surf_h / ds as f32).ceil() as u32).max(1);

            if let Ok((alloc_bw, alloc_bh, rtv_h, srv_h, rtv_v, srv_v)) =
                pipes.ensure_blur_pair(device, blur_w, blur_h)
            {
                let step_px = (scaled_blur * 0.24).clamp(0.0, 6.0);
                let blur_u = FrostedBlurPassUniforms {
                    slot0: [0.0, 0.0, blur_w as f32, blur_h as f32],
                    slot1: [
                        blur_w as f32,
                        blur_h as f32,
                        step_px / surf_w,
                        step_px / surf_h,
                    ],
                    slot2: [
                        lod,
                        ctx.bounds.origin.x.0 - cap_left as f32,
                        ctx.bounds.origin.y.0 - cap_top as f32,
                        surf_w,
                    ],
                    slot3: [spec.tint_rgb[0], spec.tint_rgb[1], spec.tint_rgb[2], surf_h],
                    slot4: [cap_w as f32, cap_h as f32, alloc_w as f32, alloc_h as f32],
                    slot5: [
                        blur_w as f32,
                        blur_h as f32,
                        alloc_bw as f32,
                        alloc_bh as f32,
                    ],
                };
                let comp_u = FrostedGlassUniforms {
                    slot0: [ctx.bounds.origin.x.0, ctx.bounds.origin.y.0, surf_w, surf_h],
                    slot1: [
                        ctx.viewport_size[0],
                        ctx.viewport_size[1],
                        spec.opacity,
                        0.0,
                    ],
                    slot2: [scaled_blur, 0.0, spec.vibrancy, spec.grain],
                    slot3: [
                        spec.tint_rgb[0],
                        spec.tint_rgb[1],
                        spec.tint_rgb[2],
                        spec.tint_opacity,
                    ],
                    slot4: [spec.specular, 0.0, 0.0, scaled_radius],
                    slot5: [
                        blur_w as f32,
                        blur_h as f32,
                        alloc_bw as f32,
                        alloc_bh as f32,
                    ],
                };

                let blur_vp = D3D11_VIEWPORT {
                    TopLeftX: 0.0,
                    TopLeftY: 0.0,
                    Width: blur_w as f32,
                    Height: blur_h as f32,
                    MinDepth: 0.0,
                    MaxDepth: 1.0,
                };
                let blur_scissor = RECT {
                    left: 0,
                    top: 0,
                    right: blur_w as i32,
                    bottom: blur_h as i32,
                };
                let orig_vp = D3D11_VIEWPORT {
                    TopLeftX: 0.0,
                    TopLeftY: 0.0,
                    Width: ctx.viewport_size[0].max(1.0),
                    Height: ctx.viewport_size[1].max(1.0),
                    MinDepth: 0.0,
                    MaxDepth: 1.0,
                };

                // SAFETY: All D3D11 resources and constant buffers belong to the active device;
                // SRVs are unbound before binding the same texture as an RTV, and the original
                // render target + viewport are unconditionally restored for Pass 3.
                unsafe {
                    let null_srv: [Option<ID3D11ShaderResourceView>; 1] = [None];
                    let cb = Some(pipes.cbuffer_96.clone());
                    let smps = [Some(pipes.sampler_linear_clamp.clone())];

                    let blur_raw = slice::from_raw_parts(
                        (&blur_u as *const FrostedBlurPassUniforms).cast::<u8>(),
                        std::mem::size_of::<FrostedBlurPassUniforms>(),
                    );
                    write_cbuffer_bytes(d3d_ctx, &pipes.cbuffer_96, blur_raw)?;

                    d3d_ctx.IASetInputLayout(None);
                    d3d_ctx.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLESTRIP);
                    d3d_ctx.VSSetShader(&pipes.vs, None);
                    d3d_ctx.VSSetConstantBuffers(0, Some(slice::from_ref(&cb)));
                    d3d_ctx.PSSetConstantBuffers(0, Some(slice::from_ref(&cb)));
                    d3d_ctx.PSSetSamplers(0, Some(&smps));
                    d3d_ctx.RSSetState(&pipes.rasterizer_scissor);
                    d3d_ctx.RSSetViewports(Some(slice::from_ref(&blur_vp)));
                    d3d_ctx.RSSetScissorRects(Some(slice::from_ref(&blur_scissor)));
                    d3d_ctx.OMSetBlendState(None, None, 0xFFFF_FFFF);

                    // Pass 1: Horizontal 13-tap Gaussian -> `rtv_h`
                    d3d_ctx.PSSetShaderResources(0, Some(&null_srv));
                    let rtv_h_opt = Some(rtv_h);
                    d3d_ctx.OMSetRenderTargets(Some(slice::from_ref(&rtv_h_opt)), None);
                    let bg_srvs = [Some(backdrop_srv)];
                    d3d_ctx.PSSetShader(&pipes.ps_frosted_blur_h, None);
                    d3d_ctx.PSSetShaderResources(0, Some(&bg_srvs));
                    d3d_ctx.Draw(4, 0);

                    // Pass 2: Vertical 13-tap Gaussian -> `rtv_v`
                    d3d_ctx.PSSetShaderResources(0, Some(&null_srv));
                    let rtv_v_opt = Some(rtv_v);
                    d3d_ctx.OMSetRenderTargets(Some(slice::from_ref(&rtv_v_opt)), None);
                    let h_srvs = [Some(srv_h)];
                    d3d_ctx.PSSetShader(&pipes.ps_frosted_blur_v, None);
                    d3d_ctx.PSSetShaderResources(0, Some(&h_srvs));
                    d3d_ctx.Draw(4, 0);

                    // Pass 3: 1-tap composite back onto GPUI's original render target
                    d3d_ctx.PSSetShaderResources(0, Some(&null_srv));
                    let orig_rtv_opt = Some(orig_rtv.clone());
                    d3d_ctx.OMSetRenderTargets(Some(slice::from_ref(&orig_rtv_opt)), None);
                    d3d_ctx.RSSetViewports(Some(slice::from_ref(&orig_vp)));
                    d3d_ctx.RSSetScissorRects(Some(slice::from_ref(&scissor)));
                    d3d_ctx.OMSetBlendState(&pipes.blend_alpha, None, 0xFFFF_FFFF);

                    let comp_raw = slice::from_raw_parts(
                        (&comp_u as *const FrostedGlassUniforms).cast::<u8>(),
                        std::mem::size_of::<FrostedGlassUniforms>(),
                    );
                    write_cbuffer_bytes(d3d_ctx, &pipes.cbuffer_96, comp_raw)?;
                    let v_srvs = [Some(srv_v)];
                    d3d_ctx.PSSetShader(&pipes.ps_frosted_composite, None);
                    d3d_ctx.PSSetShaderResources(0, Some(&v_srvs));
                    d3d_ctx.Draw(4, 0);
                }

                FROSTED_DRAW_COUNT.fetch_add(1, Ordering::Relaxed);
                return Ok(());
            }
        }

        let u = FrostedGlassUniforms {
            slot0: [ctx.bounds.origin.x.0, ctx.bounds.origin.y.0, surf_w, surf_h],
            slot1: [
                ctx.viewport_size[0],
                ctx.viewport_size[1],
                spec.opacity,
                if has_mips { 1.0 } else { 0.0 },
            ],
            slot2: [
                scaled_blur,
                spec.refract_px * scale_factor.max(1.0),
                spec.vibrancy,
                spec.grain,
            ],
            slot3: [
                spec.tint_rgb[0],
                spec.tint_rgb[1],
                spec.tint_rgb[2],
                spec.tint_opacity,
            ],
            slot4: [
                spec.specular,
                ctx.bounds.origin.x.0 - cap_left as f32,
                ctx.bounds.origin.y.0 - cap_top as f32,
                scaled_radius,
            ],
            slot5: [cap_w as f32, cap_h as f32, alloc_w as f32, alloc_h as f32],
        };

        // SAFETY: The initialized 96-byte float array layout has no padding and matches the buffer;
        // the cache holds all bound resources on the current device.
        unsafe {
            let raw = slice::from_raw_parts(
                (&u as *const FrostedGlassUniforms).cast::<u8>(),
                std::mem::size_of::<FrostedGlassUniforms>(),
            );
            write_cbuffer_bytes(d3d_ctx, &pipes.cbuffer_96, raw)?;

            let srvs = [Some(backdrop_srv)];
            let smps = [Some(pipes.sampler_linear_clamp.clone())];
            let cb = Some(pipes.cbuffer_96.clone());

            d3d_ctx.IASetInputLayout(None);
            d3d_ctx.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLESTRIP);
            d3d_ctx.VSSetShader(&pipes.vs, None);
            d3d_ctx.PSSetShader(&pipes.ps_frosted_glass, None);
            d3d_ctx.VSSetConstantBuffers(0, Some(slice::from_ref(&cb)));
            d3d_ctx.PSSetConstantBuffers(0, Some(slice::from_ref(&cb)));
            d3d_ctx.PSSetShaderResources(0, Some(&srvs));
            d3d_ctx.PSSetSamplers(0, Some(&smps));
            d3d_ctx.RSSetState(&pipes.rasterizer_scissor);
            d3d_ctx.RSSetScissorRects(Some(slice::from_ref(&scissor)));
            d3d_ctx.OMSetBlendState(&pipes.blend_alpha, None, 0xFFFF_FFFF);
            d3d_ctx.Draw(4, 0);
        }

        FROSTED_DRAW_COUNT.fetch_add(1, Ordering::Relaxed);
        Ok(())
    }

    pub(super) fn paint_scroll_blur_v(
        ctx: &WindowsSurfaceDrawContext,
        blur_y_px: f32,
        scale_factor: f32,
    ) -> Result<()> {
        IS_SOFTWARE_ADAPTER.store(ctx.is_software_emulated, Ordering::Relaxed);
        if ctx.feature_level < D3D_FEATURE_LEVEL_11_0_RAW || ctx.is_software_emulated {
            return Ok(());
        }
        let blur_y_phys = (blur_y_px * scale_factor.max(1.0)).clamp(0.0, 2.5);
        if blur_y_phys < 0.08 {
            return Ok(());
        }
        let Some(scissor) = compute_scissor_rect(ctx) else {
            return Ok(());
        };
        // SAFETY: GPUI keeps the D3D11 device pointer live for the duration of the paint callback.
        let Some(device) = (unsafe { ID3D11Device::from_raw_borrowed(&ctx.device_raw) }) else {
            return Ok(());
        };
        // SAFETY: GPUI keeps the D3D11 immediate context live for the duration of the paint callback.
        let Some(d3d_ctx) =
            (unsafe { ID3D11DeviceContext::from_raw_borrowed(&ctx.device_context_raw) })
        else {
            return Ok(());
        };
        // SAFETY: GPUI keeps the bound D3D11 render target texture live for the duration of the paint callback.
        let Some(render_target) =
            (unsafe { ID3D11Texture2D::from_raw_borrowed(&ctx.render_target_raw) })
        else {
            return Ok(());
        };

        let mut rt_desc = D3D11_TEXTURE2D_DESC::default();
        // SAFETY: `render_target` is live and `rt_desc` is writable.
        unsafe { render_target.GetDesc(&mut rt_desc) };
        if rt_desc.SampleDesc.Count > 1 {
            return Ok(());
        }

        let mut cache_guard = PIPELINE_CACHE.lock().expect("d3d11 pipeline lock");
        let dev_ptr = ctx.device_raw as usize;
        if cache_guard.as_ref().is_none_or(|p| p.device_ptr != dev_ptr) {
            *cache_guard = Some(DevicePipelines::build(device, dev_ptr)?);
        }
        let pipes = cache_guard.as_mut().expect("built pipelines");

        let vp_w = (ctx.viewport_size[0].round() as u32).max(1);
        let vp_h = (ctx.viewport_size[1].round() as u32).max(1);
        let pad_y = (blur_y_phys * 2.5).ceil() as i32;

        let cap_left = scissor.left.clamp(0, vp_w as i32 - 1) as u32;
        let cap_top = (scissor.top - pad_y).clamp(0, vp_h as i32 - 1) as u32;
        let cap_right = scissor.right.clamp(cap_left as i32 + 1, vp_w as i32) as u32;
        let cap_bottom = (scissor.bottom + pad_y).clamp(cap_top as i32 + 1, vp_h as i32) as u32;
        let cap_w = cap_right - cap_left;
        let cap_h = cap_bottom - cap_top;
        if cap_w == 0 || cap_h == 0 {
            return Ok(());
        }

        let (alloc_w, alloc_h, backdrop_tex, backdrop_srv) =
            pipes.ensure_scroll_blur_tex(device, cap_w, cap_h, rt_desc.Format)?;

        let src_box = D3D11_BOX {
            left: cap_left,
            top: cap_top,
            front: 0,
            right: cap_right,
            bottom: cap_bottom,
            back: 1,
        };
        let u = ScrollBlurUniforms {
            slot0: [
                scissor.left as f32,
                scissor.top as f32,
                (scissor.right - scissor.left).max(1) as f32,
                (scissor.bottom - scissor.top).max(1) as f32,
            ],
            slot1: [ctx.viewport_size[0], ctx.viewport_size[1], blur_y_phys, 0.0],
            slot2: [cap_left as f32, cap_top as f32, cap_w as f32, cap_h as f32],
            slot3: [alloc_w as f32, alloc_h as f32, 0.0, 0.0],
            slot4: [0.0; 4],
            slot5: [0.0; 4],
        };

        // SAFETY: Captured region fits within both textures, and all D3D11 objects belong to the live device.
        unsafe {
            d3d_ctx.CopySubresourceRegion(
                &backdrop_tex,
                0,
                0,
                0,
                0,
                render_target,
                0,
                Some(&src_box),
            );
            let raw = slice::from_raw_parts(
                (&u as *const ScrollBlurUniforms).cast::<u8>(),
                std::mem::size_of::<ScrollBlurUniforms>(),
            );
            write_cbuffer_bytes(d3d_ctx, &pipes.cbuffer_96, raw)?;

            let srvs = [Some(backdrop_srv)];
            let smps = [Some(pipes.sampler_linear_clamp.clone())];
            let cb = Some(pipes.cbuffer_96.clone());

            d3d_ctx.IASetInputLayout(None);
            d3d_ctx.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLESTRIP);
            d3d_ctx.VSSetShader(&pipes.vs, None);
            d3d_ctx.PSSetShader(&pipes.ps_scroll_blur_v, None);
            d3d_ctx.VSSetConstantBuffers(0, Some(slice::from_ref(&cb)));
            d3d_ctx.PSSetConstantBuffers(0, Some(slice::from_ref(&cb)));
            d3d_ctx.PSSetShaderResources(0, Some(&srvs));
            d3d_ctx.PSSetSamplers(0, Some(&smps));
            d3d_ctx.RSSetState(&pipes.rasterizer_scissor);
            d3d_ctx.RSSetScissorRects(Some(slice::from_ref(&scissor)));
            d3d_ctx.OMSetBlendState(None, None, 0xFFFF_FFFF);
            d3d_ctx.Draw(4, 0);
        }

        Ok(())
    }
}

#[cfg(windows)]
use imp::PIPELINE_CACHE;

#[derive(Debug, Clone)]
pub struct D3d11SkySurface {
    pub preset: SkyPreset,
    pub time_sec: f32,
    pub opacity: f32,
    pub corner_radii_phys: [f32; 4],
}

#[cfg(windows)]
impl WindowsSurfaceRenderer for D3d11SkySurface {
    fn paint(&self, ctx: &WindowsSurfaceDrawContext) -> Result<()> {
        imp::paint_sky(
            ctx,
            self.preset,
            self.time_sec,
            self.opacity,
            self.corner_radii_phys,
        )
    }
}

#[derive(Debug, Clone)]
pub struct D3d11FrostedGlassSurface {
    pub spec: FrostedGlassSpec,
    pub scale_factor: f32,
}

#[cfg(windows)]
impl WindowsSurfaceRenderer for D3d11FrostedGlassSurface {
    fn paint(&self, ctx: &WindowsSurfaceDrawContext) -> Result<()> {
        imp::paint_frosted_glass(ctx, &self.spec, self.scale_factor)
    }
}

#[derive(Debug, Clone)]
pub struct D3d11ScrollBlurSurface {
    pub blur_y_px: f32,
    pub scale_factor: f32,
}

#[cfg(windows)]
impl WindowsSurfaceRenderer for D3d11ScrollBlurSurface {
    fn paint(&self, ctx: &WindowsSurfaceDrawContext) -> Result<()> {
        imp::paint_scroll_blur_v(ctx, self.blur_y_px, self.scale_factor)
    }
}
