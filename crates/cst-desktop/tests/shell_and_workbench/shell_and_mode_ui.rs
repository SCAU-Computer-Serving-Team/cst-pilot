use crate::common::KitTempFixture;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::{Duration, Instant};

use cst_client::bootstrap::{
    BootstrapOptions, DesktopInstanceOutcome, acquire_or_activate_desktop_instance,
};
use cst_client::session_store::SessionViewSnapshot;
use cst_client::state::{ClientSnapshot, DesktopSettingsDto};
use cst_desktop::background::{
    AnimationGateInputs, D3D_FEATURE_LEVEL_11_0_RAW, D3d11FrostedGlassSurface, D3d11SkySurface,
    FrostedGlassSpec, ShaderFrameScheduler, SkyPreset, d3d_sm50_supported,
    has_active_hardware_diagnostic, reset_d3d11_pipeline_cache, surface_diagnostics,
};
use cst_desktop::shell::window_bounds::{
    DisplayWorkArea, NormalBoundsTracker, compute_display_hint, resolve_startup_window_geometry,
};
use cst_desktop::theme::DesktopPalette;
use cst_desktop::{parse_cli_args, run_desktop_health_check};
use cst_os::RestartUi;
use gpui::{
    AppContext as _, Bounds, ContentMask, Point, ScaledPixels, Size, WindowsSurfaceDrawContext,
    WindowsSurfaceRenderer, px,
};
use gpui_kit::test::{TestQueryExt, TestWindowExt};
use serde_json::json;
use windows::Win32::Graphics::Direct3D::{
    D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_WARP, D3D_FEATURE_LEVEL_11_0,
};
use windows::Win32::Graphics::Direct3D11::{
    D3D11_BIND_RENDER_TARGET, D3D11_BIND_SHADER_RESOURCE, D3D11_CREATE_DEVICE_BGRA_SUPPORT,
    D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT, D3D11_VIEWPORT,
    D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11RenderTargetView, ID3D11Texture2D,
};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC};
use windows::core::Interface;

impl KitTempFixture {
    fn with_assets() -> Self {
        let workspace_fonts = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../assets/fonts");
        let fixture = Self::create();
        let dir = &fixture.root;
        fs::create_dir_all(dir.join("app/prompts")).unwrap();
        fs::create_dir_all(dir.join("app/fonts")).unwrap();
        fs::create_dir_all(dir.join("data/config")).unwrap();
        fs::write(dir.join("VERSION"), "cst-pilot v0.1.0\n").unwrap();
        fs::write(
            dir.join("app/prompts/APPEND_SYSTEM.md"),
            "桌面端测试规则。\n",
        )
        .unwrap();
        for skill in cst_os::REQUIRED_SKILL_NAMES {
            let p = dir.join(format!("app/skills/{skill}/SKILL.md"));
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(
                p,
                format!("---\nname: {skill}\ndescription: {skill} 技能。\n---\n技能说明。\n"),
            )
            .unwrap();
        }
        for font_file in [
            "SourceHanSansCN-VF.otf",
            "LICENSE.txt",
            "JetBrainsMonoNLNerdFontMono-Regular.ttf",
            "JetBrainsMonoNLNerdFontMono-Medium.ttf",
            "JetBrainsMono-OFL.txt",
        ] {
            fs::copy(
                workspace_fonts.join(font_file),
                dir.join("app/fonts").join(font_file),
            )
            .unwrap();
        }
        fixture
    }
}

struct OffscreenD3d11Harness {
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    rt_tex: ID3D11Texture2D,
    rt_view: ID3D11RenderTargetView,
    width: u32,
    height: u32,
}

impl OffscreenD3d11Harness {
    fn create(width: u32, height: u32) -> Self {
        // SAFETY: Device creation writes to live COM out slots; the texture and view
        // use that device, initialized descriptors, and the immediate context.
        unsafe {
            let levels = [D3D_FEATURE_LEVEL_11_0];
            let mut device = None;
            let mut context = None;
            let mut actual_level = D3D_FEATURE_LEVEL_11_0;
            let hw = D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_HARDWARE,
                windows::Win32::Foundation::HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                Some(&levels),
                D3D11_SDK_VERSION,
                Some(&mut device),
                Some(&mut actual_level),
                Some(&mut context),
            );
            if hw.is_err() {
                D3D11CreateDevice(
                    None,
                    D3D_DRIVER_TYPE_WARP,
                    windows::Win32::Foundation::HMODULE::default(),
                    D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                    Some(&levels),
                    D3D11_SDK_VERSION,
                    Some(&mut device),
                    Some(&mut actual_level),
                    Some(&mut context),
                )
                .expect("WARP D3D11 device creation must succeed");
            }
            let device = device.unwrap();
            let context = context.unwrap();

            let rt_desc = D3D11_TEXTURE2D_DESC {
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
                MiscFlags: 0,
            };
            let mut rt_tex = None;
            device
                .CreateTexture2D(&rt_desc, None, Some(&mut rt_tex))
                .unwrap();
            let rt_tex = rt_tex.unwrap();

            let mut rt_view = None;
            device
                .CreateRenderTargetView(&rt_tex, None, Some(&mut rt_view))
                .unwrap();
            let rt_view = rt_view.unwrap();

            let rtv_opt = Some(rt_view.clone());
            context.OMSetRenderTargets(Some(std::slice::from_ref(&rtv_opt)), None);
            let vp = D3D11_VIEWPORT {
                TopLeftX: 0.0,
                TopLeftY: 0.0,
                Width: width as f32,
                Height: height as f32,
                MinDepth: 0.0,
                MaxDepth: 1.0,
            };
            context.RSSetViewports(Some(std::slice::from_ref(&vp)));

            Self {
                device,
                context,
                rt_tex,
                rt_view,
                width,
                height,
            }
        }
    }

    fn make_draw_ctx(
        &self,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        feature_level: u32,
    ) -> WindowsSurfaceDrawContext {
        let full = Bounds {
            origin: Point {
                x: ScaledPixels(0.0),
                y: ScaledPixels(0.0),
            },
            size: Size {
                width: ScaledPixels(self.width as f32),
                height: ScaledPixels(self.height as f32),
            },
        };
        WindowsSurfaceDrawContext {
            device_raw: self.device.as_raw(),
            device_context_raw: self.context.as_raw(),
            render_target_raw: self.rt_tex.as_raw(),
            render_target_view_raw: self.rt_view.as_raw(),
            bounds: Bounds {
                origin: Point {
                    x: ScaledPixels(x),
                    y: ScaledPixels(y),
                },
                size: Size {
                    width: ScaledPixels(w),
                    height: ScaledPixels(h),
                },
            },
            content_mask: ContentMask { bounds: full },
            viewport_size: [self.width as f32, self.height as f32],
            feature_level,
            is_software_emulated: false,
        }
    }
}

#[test]
fn d3d11_single_window_sky_frosted_glass_and_device_recovery() {
    reset_d3d11_pipeline_cache();
    let before = surface_diagnostics();

    let h1 = OffscreenD3d11Harness::create(256, 160);

    let sky = D3d11SkySurface {
        preset: SkyPreset::HomeLight,
        time_sec: 1.0,
        opacity: 1.0,
        corner_radii_phys: [0.0; 4],
    };
    let draw = h1.make_draw_ctx(0.0, 0.0, 256.0, 160.0, D3D_FEATURE_LEVEL_11_0_RAW);
    sky.paint(&draw).unwrap();
    D3d11FrostedGlassSurface {
        spec: FrostedGlassSpec::popover_h2p2z(&DesktopPalette::light()),
        scale_factor: 1.0,
    }
    .paint(&draw)
    .unwrap();
    // Exercise 3-pass separable high-DPI full-window scrim (`ds=4`) and verify RTV/viewport restoration.
    D3d11FrostedGlassSurface {
        spec: FrostedGlassSpec::scrim(&DesktopPalette::dark()),
        scale_factor: 2.0,
    }
    .paint(&draw)
    .unwrap();
    // Follow-up draw on the same RTV proves Pass 3 restored GPUI's original render target cleanly.
    sky.paint(&draw).unwrap();

    let after_h1 = surface_diagnostics();
    assert!(after_h1.device_build_count > before.device_build_count);
    assert!(after_h1.sky_draw_count > before.sky_draw_count);
    assert!(after_h1.frosted_draw_count >= before.frosted_draw_count + 2);

    // 3. Second independent ID3D11Device simulates device-removed / adapter recreate -> automatic pipeline rebuild!
    let h2 = OffscreenD3d11Harness::create(192, 128);
    sky.paint(&h2.make_draw_ctx(0.0, 0.0, 192.0, 128.0, D3D_FEATURE_LEVEL_11_0_RAW))
        .unwrap();
    let after_h2 = surface_diagnostics();
    assert!(
        after_h2.device_build_count > after_h1.device_build_count,
        "switching ID3D11Device must automatically rebuild cached shaders & textures"
    );

    // 4. Below Feature Level 11_0 (`0xa000`) -> graceful fallback without crash, then restore 11_0
    sky.paint(&h2.make_draw_ctx(0.0, 0.0, 192.0, 128.0, 0xa000))
        .unwrap();
    assert!(!d3d_sm50_supported());

    sky.paint(&h2.make_draw_ctx(0.0, 0.0, 192.0, 128.0, D3D_FEATURE_LEVEL_11_0_RAW))
        .unwrap();
    assert!(d3d_sm50_supported());
}

#[test]
fn shader_frame_scheduler_zero_fps_freeze_and_static_start_frame() {
    let mut sched = ShaderFrameScheduler::new();
    let t0 = Instant::now();
    let active_gate = AnimationGateInputs {
        route_has_sky_shader: true,
        web_active_locked: false,
        occluded_by_modal: false,
        window_focused: true,
        window_minimized: false,
        hardware_diagnostic_active: false,
        reduce_motion: false,
        remote_session: false,
        software_adapter: false,
        sm50_supported: true,
    };

    let (u0, req0) = sched.step(active_gate, t0);
    assert_eq!(u0, 0.0);
    assert!(req0);

    let (u1, req1) = sched.step(active_gate, t0 + Duration::from_millis(50));
    assert!((u1 - 0.05).abs() < 1e-4);
    assert!(req1);

    // Freeze at 0 FPS when off-page, unfocused, minimized, modal-occluded, WebActive, or sys(gpu/sensor) active
    for frozen in [
        AnimationGateInputs {
            route_has_sky_shader: false,
            ..active_gate
        },
        AnimationGateInputs {
            window_focused: false,
            ..active_gate
        },
        AnimationGateInputs {
            window_minimized: true,
            ..active_gate
        },
        AnimationGateInputs {
            occluded_by_modal: true,
            ..active_gate
        },
        AnimationGateInputs {
            web_active_locked: true,
            ..active_gate
        },
        AnimationGateInputs {
            hardware_diagnostic_active: true,
            ..active_gate
        },
    ] {
        let (uf, reqf) = sched.step(frozen, t0 + Duration::from_secs(5));
        assert!(!reqf, "frozen gate must not request next animation frame");
        assert!(
            (uf - u1).abs() < 1e-5,
            "frozen gate must hold exact accumulated time {u1}, got {uf}"
        );
    }

    // Static START_T (`0.0`) on reduce_motion, remote_session (RDP), or software adapter
    for static_gate in [
        AnimationGateInputs {
            reduce_motion: true,
            ..active_gate
        },
        AnimationGateInputs {
            remote_session: true,
            ..active_gate
        },
        AnimationGateInputs {
            software_adapter: true,
            ..active_gate
        },
    ] {
        let (us, reqs) = sched.step(static_gate, t0 + Duration::from_secs(10));
        assert_eq!(us, 0.0);
        assert!(!reqs);
    }

    // Verify `sys(gpu)` & `sys(sensor)` detection on `ClientSnapshot`
    let mut snap = ClientSnapshot::default();
    assert!(!has_active_hardware_diagnostic(&snap));
    let mut active_tools = BTreeMap::new();
    active_tools.insert(
        "call-1".to_owned(),
        json!({ "toolName": "sys", "args": { "scope": "sensor" } }),
    );
    Arc::make_mut(&mut snap.loaded_sessions).insert(
        "s1".to_owned(),
        Arc::new(SessionViewSnapshot {
            id: "s1".to_owned(),
            cwd: None,
            revision: 1,
            event_cursor: None,
            leaf_id: None,
            running: true,
            compacting: false,
            auto_retry: None,
            active_turn_started_ms: None,
            messages: Arc::new(Vec::new()),
            entries: Arc::new(Vec::new()),
            active_tools: Arc::new(active_tools),
            streaming_assistant: None,
            bitlocker: None,
            context_usage: None,
            usage: None,
            queue: None,
            ui: None,
            runbook_executions: Arc::new(Vec::new()),
            runbook_exec_available: true,
            estimated_bytes: 0,
        }),
    );
    assert!(has_active_hardware_diagnostic(&snap));
}

#[test]
fn window_geometry_multi_dpi_clamping_drag_intersection_and_normal_bounds() {
    let primary = DisplayWorkArea {
        display_id: None,
        hint: compute_display_hint("disp-primary"),
        work_x: 0.0,
        work_y: 0.0,
        work_width: 1366.0,
        work_height: 768.0,
    };
    let secondary = DisplayWorkArea {
        display_id: None,
        hint: compute_display_hint("disp-secondary-2k"),
        work_x: 1366.0,
        work_y: -200.0,
        work_width: 2560.0,
        work_height: 1400.0,
    };
    let displays = [primary.clone(), secondary.clone()];

    // 1. Oversized saved rect on 1366x768 clamps to 90% (1229x691) and centers when offscreen
    let small_settings = DesktopSettingsDto {
        display_hint: Some(primary.hint.clone()),
        window_width: Some(2400),
        window_height: Some(1600),
        window_x: Some(-2000),
        window_y: Some(-900),
        ..DesktopSettingsDto::default()
    };
    let res_small = resolve_startup_window_geometry(&small_settings, &displays);
    assert_eq!(res_small.width, 1229.0);
    assert_eq!(res_small.height, 691.0);
    assert_eq!(res_small.x, 69.0);
    assert_eq!(res_small.y, 39.0);

    // 2. Secondary display hint matches secondary work area & preserves valid drag bar position
    let sec_settings = DesktopSettingsDto {
        display_hint: Some(secondary.hint.clone()),
        window_width: Some(1400),
        window_height: Some(900),
        window_x: Some(1500),
        window_y: Some(-150),
        ..DesktopSettingsDto::default()
    };
    let res_sec = resolve_startup_window_geometry(&sec_settings, &displays);
    assert_eq!(
        res_sec.display_hint.as_deref(),
        Some(secondary.hint.as_str())
    );
    assert_eq!(res_sec.x, 1500.0);
    assert_eq!(res_sec.y, -150.0);

    // 3. NormalBoundsTracker preserves normal restore bounds across maximize & minimize
    let mut tracker = NormalBoundsTracker::from_resolved(&res_sec);
    let initial_bounds = Bounds {
        origin: Point {
            x: px(1500.0),
            y: px(-150.0),
        },
        size: Size {
            width: px(1400.0),
            height: px(900.0),
        },
    };
    assert!(
        !tracker.observe(initial_bounds, false, false, Some(secondary.hint.clone())),
        "initial window creation frame must not emit a settings PATCH"
    );

    // User moves normal window to (1600, -120)
    let moved_bounds = Bounds {
        origin: Point {
            x: px(1600.0),
            y: px(-120.0),
        },
        size: Size {
            width: px(1440.0),
            height: px(920.0),
        },
    };
    assert!(tracker.observe(moved_bounds, false, false, Some(secondary.hint.clone())));

    // User maximizes to 2560x1400 -> `window_maximized` flips to true, normal rect stays 1440x920 @ (1600, -120)!
    let max_bounds = Bounds {
        origin: Point {
            x: px(1366.0),
            y: px(-200.0),
        },
        size: Size {
            width: px(2560.0),
            height: px(1400.0),
        },
    };
    assert!(tracker.observe(max_bounds, true, false, Some(secondary.hint.clone())));
    let patch = tracker.take_pending_patch().expect("maximize patch");
    assert_eq!(patch.window_maximized, Some(true));
    assert_eq!(patch.window_width, Some(Some(1440)));
    assert_eq!(patch.window_height, Some(Some(920)));
    assert_eq!(patch.window_x, Some(Some(1600)));
    assert_eq!(patch.window_y, Some(Some(-120)));

    // Minimized 0x0 notification is ignored
    let min_bounds = Bounds {
        origin: Point {
            x: px(-32000.0),
            y: px(-32000.0),
        },
        size: Size {
            width: px(0.0),
            height: px(0.0),
        },
    };
    assert!(!tracker.observe(min_bounds, false, true, None));
}

#[test]
fn desktop_cli_health_check_lock_free_and_corrupt_asset_rejection() {
    let parsed = parse_cli_args([
        "--health-check".to_owned(),
        "--ui".to_owned(),
        "tui".to_owned(),
    ])
    .unwrap();
    assert!(parsed.health_check);
    assert_eq!(parsed.ui, Some(RestartUi::Tui));
    let parsed_default = parse_cli_args(std::iter::empty::<String>()).unwrap();
    assert_eq!(parsed_default.ui, None);

    let fixture = KitTempFixture::with_assets();
    let ver = run_desktop_health_check(&fixture.root, Some("0.1.0")).unwrap();
    assert_eq!(ver, "v0.1.0");

    // Hold single-instance desktop lock while spawning real `cst-pilot.exe --health-check`!
    let boot_opts = BootstrapOptions {
        require_elevation: false,
        ..BootstrapOptions::default()
    };
    let guard = match acquire_or_activate_desktop_instance(&fixture.root, &boot_opts).unwrap() {
        DesktopInstanceOutcome::Acquired(g) => g,
        DesktopInstanceOutcome::ActivatedExisting { .. } => panic!("unexpected existing instance"),
    };

    let exe = Path::new(env!("CARGO_BIN_EXE_cst-pilot"));
    let output = Command::new(exe)
        .arg("--health-check")
        .arg("--kit-root")
        .arg(&fixture.root)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "cst-pilot.exe --health-check failed: stderr={}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_eq!(stdout.trim(), "cst-pilot v0.1.0");
    assert!(
        !fixture.root.join("data/logs").exists(),
        "--health-check must have zero log directory / slice side effects"
    );
    let help_output = Command::new(exe)
        .arg("--help")
        .current_dir(&fixture.root)
        .output()
        .unwrap();
    assert!(help_output.status.success());
    assert!(!fixture.root.join("data/logs").exists());
    drop(guard);

    // Missing required skill (e.g., new `files` or `web-search`) -> health check must fail cleanly
    for required_skill in ["files", "web-search"] {
        let skill_path = fixture
            .root
            .join(format!("app/skills/{required_skill}/SKILL.md"));
        let backup = fs::read(&skill_path).unwrap();
        fs::remove_file(&skill_path).unwrap();
        assert!(
            run_desktop_health_check(&fixture.root, Some("0.1.0")).is_err(),
            "missing required skill {required_skill} must fail desktop health check"
        );
        fs::write(&skill_path, backup).unwrap();
    }

    // Corrupt SFNT font header -> must fail cleanly without modifying files
    let mono_path = fixture
        .root
        .join("app/fonts/JetBrainsMonoNLNerdFontMono-Regular.ttf");
    fs::write(&mono_path, b"BAD_FONT_HEADER_BYTES").unwrap();
    let bad_out = Command::new(exe)
        .arg("--health-check")
        .arg("--kit-root")
        .arg(&fixture.root)
        .output()
        .unwrap();
    assert!(!bad_out.status.success());
    assert_eq!(fs::read(&mono_path).unwrap(), b"BAD_FONT_HEADER_BYTES");
}

#[gpui::test]
async fn desktop_tooltips_share_delay_but_not_window_or_anchor_lifetime(
    cx: &mut gpui::TestAppContext,
) {
    use cst_desktop::theme::motion::{self, DesktopTooltipExt as _, DesktopTooltips};
    use gpui_kit::{
        InputEvent as _, InteractiveElement as _, IntoElement, MouseButton, MouseDownEvent,
        MouseMoveEvent, ParentElement as _, Styled as _, TestSupportExt as _, div, point,
    };

    struct Probe {
        mounted: bool,
        layer: gpui::Entity<DesktopTooltips>,
    }
    impl gpui::Render for Probe {
        fn render(
            &mut self,
            _: &mut gpui::Window,
            _: &mut gpui::Context<Self>,
        ) -> impl IntoElement {
            let trigger = |id| {
                div()
                    .id(id)
                    .test_support()
                    .w(px(40.0))
                    .h(px(40.0))
                    .desktop_tooltip(id, id)
            };
            div()
                .size_full()
                .flex()
                .pl(px(12.0))
                .pt(px(12.0))
                .children(self.mounted.then(|| trigger("tip-a")))
                .child(trigger("tip-b"))
                .child(self.layer.clone())
        }
    }
    cx.update(|cx| {
        gpui_kit::base::TooltipDefaults::new()
            .with_show_delay(motion::TOOLTIP_INITIAL_DELAY)
            .with_grace_period(motion::TOOLTIP_COOLDOWN)
            .install(cx);
    });
    let open = |cx: &mut gpui::TestAppContext| {
        cx.add_window(|window, cx| Probe {
            mounted: true,
            layer: DesktopTooltips::install(window, cx),
        })
    };
    let first = open(cx);
    let second = open(cx);
    let has = |cx: &mut gpui::TestAppContext, win, id: &str| {
        cx.update_window(win, |_, window, cx| {
            window.refresh();
            window.render_frame(cx);
            window
                .elements()
                .iter()
                .any(|el| el.path().last() == Some(&gpui::SharedString::from(id.to_owned()).into()))
        })
        .unwrap()
    };
    let hover = |cx: &mut gpui::TestAppContext, win, id: &'static str| {
        cx.update_window(win, |_, window, cx| window.hover(id, cx))
            .unwrap();
    };
    let tick = |cx: &mut gpui::TestAppContext, ms| {
        cx.executor().run_until_parked();
        cx.executor().advance_clock(Duration::from_millis(ms));
        cx.executor().run_until_parked();
    };

    cx.simulate_window_pointer_state(*first, true, true);
    hover(cx, *first, "tip-a");
    tick(cx, 399);
    assert!(!has(cx, *first, "tooltip-tip-a"));
    tick(cx, 1);
    assert!(has(cx, *first, "tooltip-tip-a"));
    assert!(!has(cx, *second, "tooltip-tip-a"));

    hover(cx, *first, "tip-b");
    assert!(has(cx, *first, "tooltip-tip-b"));
    assert!(!has(cx, *first, "tooltip-tip-a"));
    // A mouse-down outside any tooltip trigger cancels the visible grace period.
    cx.update_window(*first, |_, window, cx| {
        window.dispatch_event(
            MouseDownEvent {
                button: MouseButton::Right,
                position: point(px(120.0), px(20.0)),
                ..Default::default()
            }
            .to_platform_input(),
            cx,
        );
    })
    .unwrap();
    assert!(!has(cx, *first, "tooltip-tip-b"));

    hover(cx, *first, "tip-a");
    tick(cx, 400);
    assert!(has(cx, *first, "tooltip-tip-a"));
    first
        .update(cx, |probe, _, cx| {
            probe.mounted = false;
            cx.notify();
        })
        .unwrap();
    // Move away and remove the hovered trigger before its normal leave delay expires.
    cx.update_window(*first, |_, window, cx| {
        window.dispatch_event(
            MouseMoveEvent {
                position: point(px(120.0), px(20.0)),
                ..Default::default()
            }
            .to_platform_input(),
            cx,
        );
    })
    .unwrap();
    has(cx, *first, "tooltip-tip-a");
    tick(cx, 0);
    assert!(!has(cx, *first, "tooltip-tip-a"));

    hover(cx, *first, "tip-b");
    tick(cx, 400);
    assert!(has(cx, *first, "tooltip-tip-b"));
    cx.simulate_window_pointer_state(*first, false, false);
    cx.simulate_window_pointer_state(*second, true, true);
    assert!(!has(cx, *first, "tooltip-tip-b"));
    hover(cx, *second, "tip-a");
    tick(cx, 399);
    assert!(!has(cx, *second, "tooltip-tip-a"));
    tick(cx, 1);
    assert!(has(cx, *second, "tooltip-tip-a"));
}
