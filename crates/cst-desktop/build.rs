use std::fs;
use std::path::{Path, PathBuf};

/// Strict compile-time white-list of `design/asset/*.glsl` shaders (no globbing allowed).
const WHITELISTED_SHADERS: &[(&str, &str)] = &[
    ("blue-hour.glsl", "PS_BLUE_HOUR_DXBC"),
    ("blue-sky.glsl", "PS_BLUE_SKY_DXBC"),
    ("night-sky.glsl", "PS_NIGHT_SKY_DXBC"),
    ("frosted-glass.glsl", "PS_FROSTED_GLASS_DXBC"),
];

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-env-changed=CST_BUILD_VERSION");
    println!("cargo:rerun-if-env-changed=CST_MANIFEST_REQUIRE_ADMIN");

    let manifest_dir =
        PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let repo_root = manifest_dir
        .parent()
        .and_then(Path::parent)
        .expect("workspace root");
    let design_asset_dir = repo_root.join("design/asset");
    let out_dir = PathBuf::from(std::env::var("OUT_DIR").expect("OUT_DIR"));

    for &(file_name, _) in WHITELISTED_SHADERS {
        let p = design_asset_dir.join(file_name);
        println!("cargo:rerun-if-changed={}", p.display());
    }
    println!(
        "cargo:rerun-if-changed={}",
        design_asset_dir.join("blue-hour-palette.png").display()
    );
    println!(
        "cargo:rerun-if-changed={}",
        design_asset_dir
            .join("blue-hour-dark-palette.png")
            .display()
    );

    compile_all_shaders(&design_asset_dir, &out_dir);

    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        // Reserve 8 MiB for the Windows main thread to give debug builds
        // more stack space during deep GPUI and AccessKit traversals.
        match std::env::var("CARGO_CFG_TARGET_ENV").as_deref() {
            Ok("msvc") => println!("cargo:rustc-link-arg-bin=cst-pilot=/STACK:8388608"),
            Ok("gnu") => println!("cargo:rustc-link-arg-bin=cst-pilot=-Wl,--stack,8388608"),
            _ => {}
        }
    }

    #[cfg(windows)]
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        embed_windows_resources(repo_root, &out_dir);
    }
}

/// Translates each white-listed WebGL ES `#version 100` shader into deterministic GLSL 450
/// (`vec4`-packed `std140` uniform block + local bottom-up `gl_FragCoord` flip), validates & emits
/// Shader Model `5_0` HLSL via `naga`, and compiles DXBC bytecode via Win32 `D3DCompile`.
fn compile_all_shaders(design_asset_dir: &Path, out_dir: &Path) {
    let vs_hlsl = r#"
cbuffer CstVsUniforms : register(b0) {
    float4 u_slot0; // [origin_x, origin_y, width, height]
    float4 u_slot1; // [viewport_w, viewport_h, opacity, time_or_pad]
};

struct VsOut {
    float4 pos : SV_Position;
};

VsOut vs_main(uint vid : SV_VertexID) {
    float2 corner = float2((vid & 1u) != 0u ? 1.0 : 0.0, (vid & 2u) != 0u ? 1.0 : 0.0);
    float2 px = u_slot0.xy + corner * u_slot0.zw;
    float2 vp = max(u_slot1.xy, float2(1.0, 1.0));
    float2 ndc = float2((px.x / vp.x) * 2.0 - 1.0, 1.0 - (px.y / vp.y) * 2.0);
    VsOut o;
    o.pos = float4(ndc, 0.0, 1.0);
    return o;
}
"#;
    let vs_dxbc = d3d_compile_hlsl(vs_hlsl, "vs_main", "vs_5_0", "cst_surface_vs.hlsl");

    // Separable 3-pass downsampled Gaussian frosted-glass shaders (`PS_FROSTED_BLUR_H_DXBC`,
    // `PS_FROSTED_BLUR_V_DXBC`, `PS_FROSTED_COMPOSITE_DXBC`): mathematically equivalent to the
    // 13x13 single-pass kernel in `frosted-glass.glsl` (`exp(-0.11 * (ix^2 + iy^2))`) when
    // `u_refract == 0`, reducing 4K texture fetches from 1.40B/frame to ~21.8M/frame (~64x).
    let frosted_blur_h_hlsl = r#"
cbuffer CstBlurPassUniforms : register(b0) {
    float4 u_slot0; // [0, 0, blur_w, blur_h]
    float4 u_slot1; // [blur_w, blur_h, step_u, step_v]
    float4 u_slot2; // [lod, cap_offset_x, cap_offset_y, surf_w]
    float4 u_slot3; // [tint_r, tint_g, tint_b, surf_h]
    float4 u_slot4; // [cap_w, cap_h, alloc_w, alloc_h]
    float4 u_slot5; // [blur_w, blur_h, alloc_bw, alloc_bh]
};

Texture2D<float4> t_bg : register(t0);
SamplerState s_linear : register(s0);

float4 ps_main(float4 sv_pos : SV_Position) : SV_Target0 {
    float2 blurSize = max(u_slot5.xy, float2(1.0, 1.0));
    float2 td = sv_pos.xy / blurSize;
    float stepU = u_slot1.z;
    float lod = u_slot2.x;
    float2 capOffset = u_slot2.yz;
    float2 surfSize = max(float2(u_slot2.w, u_slot3.w), float2(1.0, 1.0));
    float3 tintRgb = u_slot3.xyz;
    float2 capSize = max(u_slot4.xy, float2(1.0, 1.0));
    float2 allocSize = max(u_slot4.zw, float2(1.0, 1.0));
    float2 maxInset = max((capSize - float2(1.0, 1.0)) * 0.5, float2(0.0, 0.0));
    float2 inset = min(float2(exp2(lod) + 0.5, exp2(lod) + 0.5), maxInset);
    float2 maxPx = max(capSize - inset, inset);

    float3 acc = float3(0.0, 0.0, 0.0);
    float wSum = 0.0;
    [unroll]
    for (int ix = -6; ix <= 6; ix++) {
        float fx = (float)ix;
        float w = exp(-0.11 * fx * fx);
        float2 std = clamp(td + float2(fx * stepU, 0.0), float2(0.001, 0.001), float2(0.999, 0.999));
        float2 pxInCap = capOffset + std * surfSize;
        float2 clampedPx = clamp(pxInCap, inset, maxPx);
        float4 s = t_bg.SampleLevel(s_linear, clampedPx / allocSize, lod);
        float3 sRgb = (s.a > 1e-4) ? (s.rgb / s.a) : tintRgb;
        acc += sRgb * w;
        wSum += w;
    }
    return float4(acc / max(wSum, 1e-4), 1.0);
}
"#;
    let frosted_blur_v_hlsl = r#"
cbuffer CstBlurPassUniforms : register(b0) {
    float4 u_slot0; // [0, 0, blur_w, blur_h]
    float4 u_slot1; // [blur_w, blur_h, step_u, step_v]
    float4 u_slot2; // [lod, cap_offset_x, cap_offset_y, surf_w]
    float4 u_slot3; // [tint_r, tint_g, tint_b, surf_h]
    float4 u_slot4; // [cap_w, cap_h, alloc_w, alloc_h]
    float4 u_slot5; // [blur_w, blur_h, alloc_bw, alloc_bh]
};

Texture2D<float4> t_blur_h : register(t0);
SamplerState s_linear : register(s0);

float4 ps_main(float4 sv_pos : SV_Position) : SV_Target0 {
    float2 blurSize = max(u_slot5.xy, float2(1.0, 1.0));
    float2 allocBlur = max(u_slot5.zw, float2(1.0, 1.0));
    float2 uvScale = blurSize / allocBlur;
    float2 halfPx = 0.5 / blurSize;
    float2 td = sv_pos.xy / blurSize;
    float stepV = u_slot1.w;

    float3 acc = float3(0.0, 0.0, 0.0);
    float wSum = 0.0;
    [unroll]
    for (int iy = -6; iy <= 6; iy++) {
        float fy = (float)iy;
        float w = exp(-0.11 * fy * fy);
        float2 std = clamp(td + float2(0.0, fy * stepV), halfPx, float2(1.0, 1.0) - halfPx);
        float3 sRgb = t_blur_h.SampleLevel(s_linear, std * uvScale, 0.0).rgb;
        acc += sRgb * w;
        wSum += w;
    }
    return float4(acc / max(wSum, 1e-4), 1.0);
}
"#;
    let frosted_composite_hlsl = r#"
cbuffer CstCompositeUniforms : register(b0) {
    float4 u_slot0; // [origin_x, origin_y, res_w, res_h]
    float4 u_slot1; // [viewport_w, viewport_h, opacity, 0]
    float4 u_slot2; // [u_blur, u_refract, u_vibrancy, u_grain]
    float4 u_slot3; // [u_tint.r, u_tint.g, u_tint.b, u_tintOpacity]
    float4 u_slot4; // [u_specular, 0, 0, corner_radius_px]
    float4 u_slot5; // [blur_w, blur_h, alloc_bw, alloc_bh]
};

Texture2D<float4> t_blur_v : register(t0);
SamplerState s_linear : register(s0);

float hash21(float2 p) {
    float3 p3 = frac(p.xyx * 0.1031);
    p3 += dot(p3, p3.yzx + 33.33);
    return frac((p3.x + p3.y) * p3.z);
}

float4 sample_sdf(float2 uv, float2 res, float cornerRadius) {
    float2 halfSize = res * 0.5;
    float r = clamp(cornerRadius, 0.0, min(halfSize.x, halfSize.y));
    float2 b = max(halfSize - float2(r, r), float2(0.0, 0.0));
    float2 w = (uv - float2(0.5, 0.5)) * res;
    float2 q = abs(w) - b;
    float2 o = max(q, float2(0.0, 0.0));
    float outLen = length(o);
    float signedOutside = outLen + min(max(q.x, q.y), 0.0) - r;
    float innerDist = -signedOutside;
    float sx = (w.x >= 0.0) ? 1.0 : -1.0;
    float sy = (w.y >= 0.0) ? 1.0 : -1.0;
    float2 outN = (outLen > 1e-4)
        ? ((o / outLen) * float2(sx, sy))
        : ((q.x > q.y) ? float2(sx, 0.0) : float2(0.0, sy));
    float2 inN = -outN;
    float coverage = clamp(0.5 + innerDist, 0.0, 1.0);
    return float4(max(innerDist, 0.0), inN.x, inN.y, coverage);
}

float4 ps_main(float4 sv_pos : SV_Position) : SV_Target0 {
    float2 res = max(u_slot0.zw, float2(1.0, 1.0));
    float2 localTopDown = sv_pos.xy - u_slot0.xy;
    float2 topDown = localTopDown / res;
    float2 uv = float2(topDown.x, 1.0 - topDown.y);

    float4 sdf = sample_sdf(uv, res, u_slot4.w);
    float dist = max(sdf.r, 0.0);
    float2 grad = sdf.gb;
    float glen = length(grad);
    float2 normalIn = (glen > 1e-4) ? (grad / glen) : float2(0.0, -1.0);

    float2 blurSize = max(u_slot5.xy, float2(1.0, 1.0));
    float2 allocBlur = max(u_slot5.zw, float2(1.0, 1.0));
    float2 halfPx = 0.5 / blurSize;
    float2 sampleUv = clamp(topDown, halfPx, float2(1.0, 1.0) - halfPx) * (blurSize / allocBlur);
    float3 blurred = t_blur_v.SampleLevel(s_linear, sampleUv, 0.0).rgb;

    float luma = dot(blurred, float3(0.2126, 0.7152, 0.0722));
    float3 vibrant = clamp(lerp(float3(luma, luma, luma), blurred, u_slot2.z), 0.0, 1.0);

    float3 tint = u_slot3.xyz;
    float3 glass = lerp(vibrant, tint, clamp(u_slot3.w, 0.0, 1.0));

    float specular = u_slot4.x;
    if (specular > 1e-4) {
        float tintLuma = dot(tint, float3(0.2126, 0.7152, 0.0722));
        float bodySheenScale = smoothstep(0.25, 0.85, tintLuma);
        float rimScale = lerp(0.22, 1.0, smoothstep(0.08, 0.85, tintLuma));
        glass += (specular * bodySheenScale * 0.04 * smoothstep(0.35, 1.0, uv.y)).xxx;
        float rim = 1.0 - smoothstep(0.25, 1.75, dist);
        float topBias = clamp(0.5 + 0.5 * (-normalIn.y * 0.85 - normalIn.x * 0.25), 0.15, 1.0);
        glass = lerp(glass, float3(1.0, 1.0, 1.0), rim * topBias * specular * rimScale * 0.45);
    }

    if (u_slot2.w > 0.0001) {
        float2 pxCoord = floor(float2(localTopDown.x, res.y - localTopDown.y));
        float n = (hash21(pxCoord) + hash21(pxCoord + float2(37.0, 17.0))) - 1.0;
        glass = clamp(glass + (n * u_slot2.w).xxx, 0.0, 1.0);
    }

    return float4(glass, clamp(u_slot1.z * sdf.a, 0.0, 1.0));
}
"#;
    let frosted_blur_h_dxbc = d3d_compile_hlsl(
        frosted_blur_h_hlsl,
        "ps_main",
        "ps_5_0",
        "cst_frosted_blur_h.hlsl",
    );
    let frosted_blur_v_dxbc = d3d_compile_hlsl(
        frosted_blur_v_hlsl,
        "ps_main",
        "ps_5_0",
        "cst_frosted_blur_v.hlsl",
    );
    let frosted_composite_dxbc = d3d_compile_hlsl(
        frosted_composite_hlsl,
        "ps_main",
        "ps_5_0",
        "cst_frosted_composite.hlsl",
    );

    // Single-pass 1D vertical 9-tap continuous Gaussian directional motion blur for fast scrolling
    // (`|vy| > 1400 px/s`, `blurY <= 0.85px`). Dense 0.5-sigma tap spacing keeps horizontal strokes
    // free of multi-echo ghosting and is completely bypassed at reading speed / rest.
    let scroll_blur_v_hlsl = r#"
cbuffer CstScrollBlurUniforms : register(b0) {
    float4 u_slot0; // [origin_x, origin_y, width, height] (physical px)
    float4 u_slot1; // [viewport_w, viewport_h, blur_y_phys, 0]
    float4 u_slot2; // [cap_left, cap_top, cap_w, cap_h]
    float4 u_slot3; // [alloc_w, alloc_h, 0, 0]
    float4 u_slot4; // reserved
    float4 u_slot5; // reserved
};

Texture2D<float4> t_bg : register(t0);
SamplerState s_linear : register(s0);

float4 ps_main(float4 sv_pos : SV_Position) : SV_Target0 {
    float2 capOrigin = u_slot2.xy;
    float2 capSize = max(u_slot2.zw, float2(1.0, 1.0));
    float2 allocSize = max(u_slot3.xy, float2(1.0, 1.0));
    float blurY = max(u_slot1.z, 0.0);
    float2 local = sv_pos.xy - capOrigin;
    float2 minPx = float2(0.5, 0.5);
    float2 maxPx = max(capSize - float2(0.5, 0.5), minPx);

    static const float offsets[9] = { -2.0, -1.5, -1.0, -0.5, 0.0, 0.5, 1.0, 1.5, 2.0 };
    static const float weights[9] = { 0.02763, 0.06628, 0.12383, 0.18017, 0.20418, 0.18017, 0.12383, 0.06628, 0.02763 };
    float4 acc = float4(0.0, 0.0, 0.0, 0.0);
    [unroll]
    for (int i = 0; i < 9; i++) {
        float2 samplePx = clamp(local + float2(0.0, offsets[i] * blurY), minPx, maxPx);
        acc += t_bg.SampleLevel(s_linear, samplePx / allocSize, 0.0) * weights[i];
    }
    return acc;
}
"#;
    let scroll_blur_v_dxbc = d3d_compile_hlsl(
        scroll_blur_v_hlsl,
        "ps_main",
        "ps_5_0",
        "cst_scroll_blur_v.hlsl",
    );

    let mut rust_out = String::new();
    rust_out.push_str("// @generated by crates/cst-desktop/build.rs — DO NOT EDIT.\n");
    append_byte_const(&mut rust_out, "VS_SURFACE_DXBC", &vs_dxbc);
    append_byte_const(
        &mut rust_out,
        "PS_FROSTED_BLUR_H_DXBC",
        &frosted_blur_h_dxbc,
    );
    append_byte_const(
        &mut rust_out,
        "PS_FROSTED_BLUR_V_DXBC",
        &frosted_blur_v_dxbc,
    );
    append_byte_const(
        &mut rust_out,
        "PS_FROSTED_COMPOSITE_DXBC",
        &frosted_composite_dxbc,
    );
    append_byte_const(&mut rust_out, "PS_SCROLL_BLUR_V_DXBC", &scroll_blur_v_dxbc);

    for &(file_name, const_name) in WHITELISTED_SHADERS {
        let src_path = design_asset_dir.join(file_name);
        let raw_glsl = fs::read_to_string(&src_path)
            .unwrap_or_else(|e| panic!("failed to read {}: {e}", src_path.display()));
        let glsl_450 = wrap_webgl100_to_glsl450(file_name, &raw_glsl);
        let hlsl = translate_glsl450_to_hlsl50(file_name, &glsl_450);
        // Save intermediate HLSL into OUT_DIR for easy inspection/debugging
        let hlsl_dump = out_dir.join(format!("{file_name}.hlsl"));
        let _ = fs::write(&hlsl_dump, &hlsl);
        let ps_dxbc = d3d_compile_hlsl(&hlsl, "main", "ps_5_0", file_name);
        append_byte_const(&mut rust_out, const_name, &ps_dxbc);
    }

    fs::write(out_dir.join("compiled_shaders.rs"), rust_out)
        .expect("write OUT_DIR/compiled_shaders.rs");
}

fn append_byte_const(out: &mut String, name: &str, bytes: &[u8]) {
    assert!(
        bytes.len() >= 32 && &bytes[0..4] == b"DXBC",
        "{name} did not produce a valid DXBC container"
    );
    out.push_str(&format!("pub const {name}: &[u8] = &{bytes:?};\n"));
}

fn strip_uniform_and_version_lines(raw_glsl: &str) -> String {
    let mut kept = Vec::new();
    for line in raw_glsl.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("#version ")
            || trimmed.starts_with("precision ")
            || (trimmed.starts_with("uniform ") && trimmed.ends_with(';'))
        {
            continue;
        }
        kept.push(line);
    }
    kept.join("\n")
}

fn wrap_webgl100_to_glsl450(file_name: &str, raw_glsl: &str) -> String {
    let stripped = strip_uniform_and_version_lines(raw_glsl);

    let (header, footer_alpha_expr) = match file_name {
        "blue-sky.glsl" | "night-sky.glsl" => (
            r#"#version 450
layout(std140, set = 0, binding = 0) uniform CstUniforms {
    vec4 _u_slot0; // [origin_x, origin_y, res_w, res_h]
    vec4 _u_slot1; // [viewport_w, viewport_h, opacity, u_time]
    vec4 _u_slot2; // [u_speed, u_scale, u_distortion, u_swirl]
    vec4 _u_slot3; // [u_direction, u_grain, 0, 0]
    vec4 _u_slot4; // [r_tl, r_tr, r_br, r_bl] physical corner radii
};
layout(location = 0) out vec4 _cst_outColor;
#define u_resolution (_u_slot0.zw)
#define u_time (_u_slot1.w)
#define u_speed (_u_slot2.x)
#define u_scale (_u_slot2.y)
#define u_distortion (_u_slot2.z)
#define u_swirl (_u_slot2.w)
#define u_direction (_u_slot3.x)
#define u_grain (_u_slot3.y)
float _cst_rounded_coverage(vec2 topDownPx, vec2 sizePx, vec4 radiiPx) {
    if (max(max(radiiPx.x, radiiPx.y), max(radiiPx.z, radiiPx.w)) <= 0.01) {
        return 1.0;
    }
    vec2 halfSize = sizePx * 0.5;
    vec2 p = topDownPx - halfSize;
    float r = (p.x > 0.0)
        ? ((p.y > 0.0) ? radiiPx.z : radiiPx.y)
        : ((p.y > 0.0) ? radiiPx.w : radiiPx.x);
    r = min(r, min(halfSize.x, halfSize.y));
    vec2 q = abs(p) - halfSize + vec2(r);
    float d = min(max(q.x, q.y), 0.0) + length(max(q, 0.0)) - r;
    return clamp(0.5 - d, 0.0, 1.0);
}
"#,
            "_u_slot1.z * _cst_rounded_coverage(gl_FragCoord.xy - _u_slot0.xy, u_resolution, _u_slot4)",
        ),
        "blue-hour.glsl" => (
            r#"#version 450
layout(std140, set = 0, binding = 0) uniform CstUniforms {
    vec4 _u_slot0; // [origin_x, origin_y, res_w, res_h]
    vec4 _u_slot1; // [viewport_w, viewport_h, opacity, u_time]
    vec4 _u_slot2; // [u_speed, u_phase, u_count, u_height]
    vec4 _u_slot3; // [u_focus, u_position, u_blend, u_facets]
    vec4 _u_slot4; // [u_grain, 0, 0, 0]
    vec4 _u_slot5; // [r_tl, r_tr, r_br, r_bl] physical corner radii
};
layout(set = 0, binding = 1) uniform texture2D _u_palette_tex;
layout(set = 0, binding = 2) uniform sampler _u_palette_smp;
layout(location = 0) out vec4 _cst_outColor;
#define u_resolution (_u_slot0.zw)
#define u_time (_u_slot1.w)
#define u_speed (_u_slot2.x)
#define u_phase (_u_slot2.y)
#define u_count (_u_slot2.z)
#define u_height (_u_slot2.w)
#define u_focus (_u_slot3.x)
#define u_position (_u_slot3.y)
#define u_blend (_u_slot3.z)
#define u_facets (_u_slot3.w)
#define u_grain (_u_slot4.x)
vec4 _cst_sample_palette(vec2 uv) {
    return texture(sampler2D(_u_palette_tex, _u_palette_smp), vec2(uv.x, 0.5));
}
float _cst_rounded_coverage(vec2 topDownPx, vec2 sizePx, vec4 radiiPx) {
    if (max(max(radiiPx.x, radiiPx.y), max(radiiPx.z, radiiPx.w)) <= 0.01) {
        return 1.0;
    }
    vec2 halfSize = sizePx * 0.5;
    vec2 p = topDownPx - halfSize;
    float r = (p.x > 0.0)
        ? ((p.y > 0.0) ? radiiPx.z : radiiPx.y)
        : ((p.y > 0.0) ? radiiPx.w : radiiPx.x);
    r = min(r, min(halfSize.x, halfSize.y));
    vec2 q = abs(p) - halfSize + vec2(r);
    float d = min(max(q.x, q.y), 0.0) + length(max(q, 0.0)) - r;
    return clamp(0.5 - d, 0.0, 1.0);
}
"#,
            "_u_slot1.z * _cst_rounded_coverage(gl_FragCoord.xy - _u_slot0.xy, u_resolution, _u_slot5)",
        ),
        "frosted-glass.glsl" => (
            r#"#version 450
layout(std140, set = 0, binding = 0) uniform CstUniforms {
    vec4 _u_slot0; // [origin_x, origin_y, res_w, res_h]
    vec4 _u_slot1; // [viewport_w, viewport_h, opacity, 0]
    vec4 _u_slot2; // [u_blur, u_refract, u_vibrancy, u_grain]
    vec4 _u_slot3; // [u_tint.r, u_tint.g, u_tint.b, u_tintOpacity]
    vec4 _u_slot4; // [u_specular, cap_offset_x, cap_offset_y, corner_radius_px]
    vec4 _u_slot5; // [cap_w, cap_h, alloc_w, alloc_h]
};
layout(set = 0, binding = 1) uniform texture2D _u_bg_tex;
layout(set = 0, binding = 2) uniform sampler _u_bg_smp;
layout(location = 0) out vec4 _cst_outColor;
#define u_resolution (_u_slot0.zw)
#define u_blur (_u_slot2.x)
#define u_refract (_u_slot2.y)
#define u_vibrancy (_u_slot2.z)
#define u_grain (_u_slot2.w)
#define u_tint (_u_slot3.xyz)
#define u_tintOpacity (_u_slot3.w)
#define u_specular (_u_slot4.x)
vec4 _cst_sample_sdf(vec2 uv) {
    vec2 res = max(u_resolution, vec2(1.0));
    vec2 halfSize = res * 0.5;
    float r = clamp(_u_slot4.w, 0.0, min(halfSize.x, halfSize.y));
    vec2 b = max(halfSize - vec2(r), vec2(0.0));
    vec2 w = (uv - vec2(0.5)) * res;
    vec2 q = abs(w) - b;
    vec2 o = max(q, vec2(0.0));
    float outLen = length(o);
    float signedOutside = outLen + min(max(q.x, q.y), 0.0) - r;
    float innerDist = -signedOutside;
    float sx = (w.x >= 0.0) ? 1.0 : -1.0;
    float sy = (w.y >= 0.0) ? 1.0 : -1.0;
    vec2 outN = (outLen > 1e-4)
        ? ((o / outLen) * vec2(sx, sy))
        : ((q.x > q.y) ? vec2(sx, 0.0) : vec2(0.0, sy));
    vec2 inN = -outN;
    float coverage = clamp(0.5 + innerDist, 0.0, 1.0);
    return vec4(max(innerDist, 0.0), inN.x, inN.y, coverage);
}
vec4 _cst_sample_bg(vec2 uv) {
    vec2 topDown = vec2(uv.x, 1.0 - uv.y);
    float lod = (_u_slot1.w > 0.5) ? clamp(log2(max(u_blur * 0.22, 1.0)), 0.0, 3.5) : 0.0;
    vec2 capSize = max(_u_slot5.xy, vec2(1.0));
    vec2 maxInset = max((capSize - vec2(1.0)) * 0.5, vec2(0.0));
    vec2 inset = min(vec2(exp2(lod) + 0.5), maxInset);
    vec2 pxInCap = _u_slot4.yz + topDown * max(_u_slot0.zw, vec2(1.0));
    vec2 clampedPx = clamp(pxInCap, inset, max(capSize - inset, inset));
    vec2 texUv = clampedPx / max(_u_slot5.zw, vec2(1.0));
    return textureLod(sampler2D(_u_bg_tex, _u_bg_smp), texUv, lod);
}
"#,
            "_u_slot1.z * _cst_sample_sdf(_cst_fragCoord.xy / max(u_resolution, vec2(1.0))).a",
        ),
        other => panic!("shader {other} is not in WHITELISTED_SHADERS"),
    };

    let mut body = stripped
        .replace("texture2D(u_palette,", "_cst_sample_palette(")
        .replace("texture2D(u_sdf,", "_cst_sample_sdf(")
        .replace("texture2D(u_bg,", "_cst_sample_bg(")
        .replace("gl_FragCoord", "_cst_fragCoord")
        .replace("gl_FragColor", "_cst_fragColor");

    let main_target = "void main() {";
    let main_pos = body
        .find(main_target)
        .unwrap_or_else(|| panic!("{file_name} missing `void main() {{`"));
    let main_open_end = main_pos + main_target.len();
    let main_close = body
        .rfind('}')
        .unwrap_or_else(|| panic!("{file_name} missing closing `}}`"));

    let injected_prologue = "\n    vec4 _cst_fragCoord = vec4(gl_FragCoord.x - _u_slot0.x, _u_slot0.w - (gl_FragCoord.y - _u_slot0.y), gl_FragCoord.z, gl_FragCoord.w);\n    vec4 _cst_fragColor = vec4(0.0);\n";
    let injected_epilogue = format!(
        "\n    _cst_outColor = vec4(_cst_fragColor.rgb, clamp(_cst_fragColor.a * ({footer_alpha_expr}), 0.0, 1.0));\n}}"
    );

    body.replace_range(main_close..=main_close, &injected_epilogue);
    body.insert_str(main_open_end, injected_prologue);

    format!("{header}\n{body}\n")
}

fn translate_glsl450_to_hlsl50(file_name: &str, glsl_450: &str) -> String {
    use naga::back::hlsl;
    use naga::front::glsl;
    use naga::valid::{Capabilities, ValidationFlags, Validator};

    let mut frontend = glsl::Frontend::default();
    let options = glsl::Options::from(naga::ShaderStage::Fragment);
    let module = frontend
        .parse(&options, glsl_450)
        .unwrap_or_else(|errs| panic!("naga GLSL parse failed for {file_name}: {errs:?}"));

    let info = Validator::new(ValidationFlags::all(), Capabilities::empty())
        .validate(&module)
        .unwrap_or_else(|e| panic!("naga validation failed for {file_name}: {e:?}"));

    let mut binding_map = hlsl::BindingMap::new();
    // Uniform buffer `set=0, binding=0` -> `cbuffer b0`
    binding_map.insert(
        naga::ResourceBinding {
            group: 0,
            binding: 0,
        },
        hlsl::BindTarget {
            space: 0,
            register: 0,
            binding_array_size: None,
            dynamic_storage_buffer_offsets_index: None,
            restrict_indexing: false,
        },
    );
    // Texture/sampler pairs:
    // binding 1 -> t0, binding 2 -> s0
    // binding 3 -> t1, binding 4 -> s1
    for pair_idx in 0..2u32 {
        binding_map.insert(
            naga::ResourceBinding {
                group: 0,
                binding: 1 + pair_idx * 2,
            },
            hlsl::BindTarget {
                space: 0,
                register: pair_idx,
                binding_array_size: None,
                dynamic_storage_buffer_offsets_index: None,
                restrict_indexing: false,
            },
        );
        binding_map.insert(
            naga::ResourceBinding {
                group: 0,
                binding: 2 + pair_idx * 2,
            },
            hlsl::BindTarget {
                space: 0,
                register: pair_idx,
                binding_array_size: None,
                dynamic_storage_buffer_offsets_index: None,
                restrict_indexing: false,
            },
        );
    }

    let mut sampler_buffer_binding_map = hlsl::SamplerIndexBufferBindingMap::new();
    sampler_buffer_binding_map.insert(
        hlsl::SamplerIndexBufferKey { group: 0 },
        hlsl::BindTarget {
            space: 250,
            register: 99,
            binding_array_size: None,
            dynamic_storage_buffer_offsets_index: None,
            restrict_indexing: false,
        },
    );

    let hlsl_options = hlsl::Options {
        shader_model: hlsl::ShaderModel::V5_0,
        binding_map,
        sampler_buffer_binding_map,
        fake_missing_bindings: false,
        restrict_indexing: false,
        force_loop_bounding: false,
        ..hlsl::Options::default()
    };
    let pipeline_options = hlsl::PipelineOptions::default();

    let mut hlsl_source = String::new();
    let mut writer = hlsl::Writer::new(&mut hlsl_source, &hlsl_options, &pipeline_options);
    writer
        .write(&module, &info, None)
        .unwrap_or_else(|e| panic!("naga HLSL write failed for {file_name}: {e:?}"));

    lower_naga_d3d12_samplers_to_d3d11_sm50(&hlsl_source)
}

/// Lowers Naga 30's D3D12 descriptor-heap sampler indirection & `space0` qualifiers
/// into pure Direct3D 11 Shader Model 5.0 `SamplerState : register(s0/s1)`.
fn lower_naga_d3d12_samplers_to_d3d11_sm50(raw_hlsl: &str) -> String {
    let mut lines = Vec::new();
    let mut emitted_samplers = false;
    for line in raw_hlsl.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("SamplerState nagaSamplerHeap")
            || trimmed.starts_with("SamplerComparisonState nagaComparisonSamplerHeap")
            || trimmed.contains("nagaGroup0SamplerIndexArray : register(")
        {
            if !emitted_samplers {
                lines.push("SamplerState _cst_sampler0 : register(s0);".to_owned());
                lines.push("SamplerState _cst_sampler1 : register(s1);".to_owned());
                emitted_samplers = true;
            }
            continue;
        }
        let cleaned = line
            .replace(
                "nagaSamplerHeap[nagaGroup0SamplerIndexArray[0u]]",
                "_cst_sampler0",
            )
            .replace(
                "nagaSamplerHeap[nagaGroup0SamplerIndexArray[0]]",
                "_cst_sampler0",
            )
            .replace(
                "nagaSamplerHeap[nagaGroup0SamplerIndexArray[1u]]",
                "_cst_sampler1",
            )
            .replace(
                "nagaSamplerHeap[nagaGroup0SamplerIndexArray[1]]",
                "_cst_sampler1",
            )
            .replace(", space0)", ")");
        lines.push(cleaned);
    }
    lines.join("\n")
}

#[cfg(windows)]
fn d3d_compile_hlsl(hlsl: &str, entry: &str, target: &str, source_name: &str) -> Vec<u8> {
    use std::ffi::CString;
    use windows::Win32::Graphics::Direct3D::Fxc::{D3DCOMPILE_OPTIMIZATION_LEVEL3, D3DCompile};
    use windows::Win32::Graphics::Direct3D::ID3DBlob;
    use windows::core::PCSTR;

    let src_name_c = CString::new(source_name).unwrap();
    let entry_c = CString::new(entry).unwrap();
    let target_c = CString::new(target).unwrap();

    let mut code_blob: Option<ID3DBlob> = None;
    let mut err_blob: Option<ID3DBlob> = None;

    // SAFETY: The HLSL byte slice, terminated C strings and writable blob slots remain live through compilation.
    let hr = unsafe {
        D3DCompile(
            hlsl.as_ptr().cast(),
            hlsl.len(),
            PCSTR(src_name_c.as_ptr().cast()),
            None,
            None,
            PCSTR(entry_c.as_ptr().cast()),
            PCSTR(target_c.as_ptr().cast()),
            D3DCOMPILE_OPTIMIZATION_LEVEL3,
            0,
            &mut code_blob,
            Some(&mut err_blob),
        )
    };

    if let Err(err) = hr {
        let diag = err_blob
            .as_ref()
            // SAFETY: The error blob owns the buffer for the lifetime of this borrow; its size bounds the slice.
            .map(|b| unsafe {
                let slice = std::slice::from_raw_parts(
                    b.GetBufferPointer().cast::<u8>(),
                    b.GetBufferSize(),
                );
                String::from_utf8_lossy(slice).into_owned()
            })
            .unwrap_or_default();
        panic!(
            "D3DCompile failed for {source_name} ({entry} / {target}): {err}\n{diag}\nHLSL:\n{hlsl}"
        );
    }

    let blob = code_blob.expect("D3DCompile succeeded without blob");
    // SAFETY: The compiled blob owns the initialized byte buffer for the duration of the copy.
    unsafe {
        std::slice::from_raw_parts(blob.GetBufferPointer().cast::<u8>(), blob.GetBufferSize())
            .to_vec()
    }
}

#[cfg(not(windows))]
fn d3d_compile_hlsl(_hlsl: &str, _entry: &str, _target: &str, _source_name: &str) -> Vec<u8> {
    let mut stub = b"DXBC".to_vec();
    stub.resize(32, 0);
    stub
}

#[cfg(windows)]
fn embed_windows_resources(repo_root: &Path, out_dir: &Path) {
    let app_icon_path = repo_root.join("assets/cst-pilot.ico");
    println!("cargo:rerun-if-changed={}", app_icon_path.display());

    let require_admin = std::env::var_os("CARGO_FEATURE_ADMIN_MANIFEST").is_some()
        || std::env::var("CST_MANIFEST_REQUIRE_ADMIN").as_deref() == Ok("1");
    let exec_level = if require_admin {
        "requireAdministrator"
    } else {
        "asInvoker"
    };

    let manifest_xml = format!(
        r#"<assembly xmlns="urn:schemas-microsoft-com:asm.v1" manifestVersion="1.0">
    <trustInfo xmlns="urn:schemas-microsoft-com:asm.v3">
        <security>
            <requestedPrivileges>
                <requestedExecutionLevel level="{exec_level}" uiAccess="false" />
            </requestedPrivileges>
        </security>
    </trustInfo>
    <compatibility xmlns="urn:schemas-microsoft-com:compatibility.v1">
        <application>
            <supportedOS Id="{{8e0f7a12-bfb3-4fe8-b9a5-48fd50a15a9a}}" />
        </application>
    </compatibility>
    <application xmlns="urn:schemas-microsoft-com:asm.v3">
        <windowsSettings>
            <dpiAware xmlns="http://schemas.microsoft.com/SMI/2005/WindowsSettings">true/pm</dpiAware>
            <dpiAwareness xmlns="http://schemas.microsoft.com/SMI/2016/WindowsSettings">PerMonitorV2</dpiAwareness>
            <heapType xmlns="http://schemas.microsoft.com/SMI/2020/WindowsSettings">SegmentHeap</heapType>
        </windowsSettings>
    </application>
    <dependency>
        <dependentAssembly>
            <assemblyIdentity
                type="win32"
                name="Microsoft.Windows.Common-Controls"
                version="6.0.0.0"
                processorArchitecture="*"
                publicKeyToken="6595b64144ccf1df"
            />
        </dependentAssembly>
    </dependency>
</assembly>
"#
    );

    let manifest_path = out_dir.join("cst-pilot.manifest.xml");
    fs::write(&manifest_path, manifest_xml).expect("write cst-pilot.manifest.xml");

    let mut rc_content =
        String::from("#define RT_MANIFEST 24\n1 RT_MANIFEST \"cst-pilot.manifest.xml\"\n");
    let ico_bytes = fs::read(&app_icon_path)
        .unwrap_or_else(|e| panic!("failed to read {}: {e}", app_icon_path.display()));
    assert!(
        ico_bytes.len() >= 22
            && ico_bytes[0..4] == [0, 0, 1, 0]
            && u16::from_le_bytes([ico_bytes[4], ico_bytes[5]]) >= 1,
        "{} is not a valid Windows ICO file",
        app_icon_path.display()
    );
    let ico_path = out_dir.join("cst-pilot.ico");
    fs::write(&ico_path, ico_bytes).expect("write cst-pilot.ico");
    rc_content.push_str("1 ICON \"cst-pilot.ico\"\n");

    let rc_path = out_dir.join("cst-pilot.rc");
    fs::write(&rc_path, rc_content).expect("write cst-pilot.rc");

    embed_resource::compile(&rc_path, embed_resource::NONE)
        .manifest_required()
        .expect("embed cst-pilot Windows manifest & icon");
}
