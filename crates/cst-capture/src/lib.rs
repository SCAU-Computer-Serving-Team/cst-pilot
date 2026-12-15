#![warn(unreachable_pub)]

//! Native Windows screenshot, `t = 0` environment capture, hotkey daemon, and F1 overlay crate.
//!
//! Architecture invariants:
//! - Depends only on `cst-os` and `cst-image` (zero `pi-*` or `gpui` dependencies).
//! - Uses `RegisterHotKey` + Windows Raw Input (`RIDEV_INPUTSINK`) instead of `WH_KEYBOARD_LL`.
//! - Dynamically loads optional graphics/DWM/DPI DLLs via `LoadLibraryExW(LOAD_LIBRARY_SEARCH_SYSTEM32)`
//!   so headless servers stay WinPE-safe with zero missing-DLL startup crashes.

pub mod annotate;
pub mod clipboard;
pub mod config;
pub mod env_snapshot;
pub mod hotkey;
pub mod notify;
pub mod overlay;
pub mod screen;
pub(crate) mod sdf2d;

use std::path::Path;

use base64::Engine;
use cst_image::CompressedImage;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

pub use config::{
    CaptureError, CaptureSettings, CaptureTrigger, HotkeyStatus, QuickCaptureScope,
    RegionCaptureMode,
};
pub use env_snapshot::{
    CapturedEnvContext, ForegroundWindowInfo, SystemStateInfo, capture_env_snapshot_for_hwnd,
    capture_env_snapshot_t0, redact_sensitive_text,
};
pub use hotkey::{
    HotkeyDaemon, HotkeySpec, HotkeyTriggerCallback, ParsedRawKeyboard, RawDualCtrlStateMachine,
    parse_raw_keyboard_packet,
};
pub use notify::{
    NoticeActivation, QuickCaptureNotice, clear_notification_cache, ensure_notification_identity,
    format_notice_bytes, prune_orphaned_notify_cache, show_quick_capture_notification,
};
pub use overlay::{OverlayOutcome, run_f1_overlay, run_f1_overlay_with_options};
pub use screen::{
    CapturedFrame, MonitorInfo, PidWindowHideGuard, WindowRectInfo, bring_pid_window_to_front,
    capture_cursor_monitor, capture_foreground_window, capture_virtual_screen,
    capture_window_by_hwnd, current_foreground_hwnd, enable_per_monitor_v2_dpi_awareness,
    enumerate_monitors, enumerate_visible_window_rects, enumerate_visible_windows,
    hide_pid_windows, is_graphics_available,
};

/// Single-image message attachment ceiling enforced consistently before staging/delivery (P1-07).
pub const MAX_COMPOSER_CAPTURE_BYTES: usize = cst_os::MAX_SUBMISSION_IMAGE_BYTES;
/// Upper safety bound for full-resolution lossless captures (covers high-entropy 8K RGBA PNGs).
pub const MAX_LOSSLESS_CAPTURE_BYTES: usize = 160 * 1024 * 1024;

/// Binary compressed capture payload (avoids Base64 inflation across subprocess/HTTP transport, P1-07).
#[derive(Debug, Clone)]
pub struct RawCapturedImage {
    pub id: String,
    pub trigger: CaptureTrigger,
    pub mime_type: String,
    pub bytes: Vec<u8>,
    pub width: u32,
    pub height: u32,
    pub original_bytes: usize,
    pub sha256: String,
    pub env_context: Option<CapturedEnvContext>,
    pub copied_to_clipboard: bool,
    pub focus_app: bool,
    pub notify: bool,
}

impl RawCapturedImage {
    pub fn from_compressed(
        id: String,
        trigger: CaptureTrigger,
        compressed: CompressedImage,
        env_context: Option<CapturedEnvContext>,
        copied_to_clipboard: bool,
        focus_app: bool,
    ) -> Self {
        let sha256 = format!("{:x}", Sha256::digest(&compressed.bytes));
        Self {
            id,
            trigger,
            mime_type: compressed.mime_type.to_owned(),
            bytes: compressed.bytes,
            width: compressed.width,
            height: compressed.height,
            original_bytes: compressed.original_bytes,
            sha256,
            env_context,
            copied_to_clipboard,
            focus_app,
            notify: false,
        }
    }

    pub fn to_metadata_payload(&self) -> CapturedPayload {
        CapturedPayload {
            id: self.id.clone(),
            trigger: self.trigger,
            mime_type: self.mime_type.clone(),
            data_base64: String::new(),
            width: self.width,
            height: self.height,
            bytes: self.bytes.len(),
            original_bytes: self.original_bytes,
            sha256: self.sha256.clone(),
            staged_path: None,
            env_context: self.env_context.clone(),
            copied_to_clipboard: self.copied_to_clipboard,
            focus_app: self.focus_app,
            notify: self.notify,
        }
    }

    pub fn into_payload(self) -> CapturedPayload {
        let data_base64 = base64::engine::general_purpose::STANDARD.encode(&self.bytes);
        let bytes = self.bytes.len();
        CapturedPayload {
            id: self.id,
            trigger: self.trigger,
            mime_type: self.mime_type,
            data_base64,
            width: self.width,
            height: self.height,
            bytes,
            original_bytes: self.original_bytes,
            sha256: self.sha256,
            staged_path: None,
            env_context: self.env_context,
            copied_to_clipboard: self.copied_to_clipboard,
            focus_app: self.focus_app,
            notify: self.notify,
        }
    }
}

/// Final compressed capture payload ready for server staging / composer injection.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CapturedPayload {
    pub id: String,
    pub trigger: CaptureTrigger,
    pub mime_type: String,
    pub data_base64: String,
    pub width: u32,
    pub height: u32,
    pub bytes: usize,
    pub original_bytes: usize,
    pub sha256: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub staged_path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub env_context: Option<CapturedEnvContext>,
    pub copied_to_clipboard: bool,
    pub focus_app: bool,
    #[serde(default)]
    pub notify: bool,
}

impl CapturedPayload {
    pub fn from_compressed(
        id: String,
        trigger: CaptureTrigger,
        compressed: CompressedImage,
        env_context: Option<CapturedEnvContext>,
        copied_to_clipboard: bool,
        focus_app: bool,
    ) -> Self {
        let sha256 = format!("{:x}", Sha256::digest(&compressed.bytes));
        let bytes = compressed.bytes.len();
        let data_base64 = base64::engine::general_purpose::STANDARD.encode(&compressed.bytes);
        Self {
            id,
            trigger,
            mime_type: compressed.mime_type.to_owned(),
            data_base64,
            width: compressed.width,
            height: compressed.height,
            bytes,
            original_bytes: compressed.original_bytes,
            sha256,
            staged_path: None,
            env_context,
            copied_to_clipboard,
            focus_app,
            notify: false,
        }
    }
}

/// Executes a silent `Left Ctrl + Right Ctrl` quick capture:
/// 1. Locks the `t = 0` foreground window handle and captures pixels + environment snapshot.
/// 2. Compresses via shared `cst-image` pipeline (2K cap, same-format 500 KB soft target).
/// 3. Never blocks on password fields and never expands `ForegroundWindow` scope to full monitor.
pub fn execute_quick_capture(
    capture_id: String,
    settings: &CaptureSettings,
) -> Result<CapturedPayload, CaptureError> {
    let target = screen::QuickTarget::lock(settings.quick_scope)?;
    let (frame, env_ctx) = target.capture(settings.include_cursor)?;
    encode_quick_capture(capture_id, settings, frame, env_ctx)
}

pub fn encode_quick_capture_raw(
    capture_id: String,
    settings: &CaptureSettings,
    frame: CapturedFrame,
    env_ctx: CapturedEnvContext,
) -> Result<RawCapturedImage, CaptureError> {
    let compressed = cst_image::compress_rgba_for_screenshot(
        frame.rgba(),
        frame.width(),
        frame.height(),
        &settings.compression,
    )?;

    let mut raw = RawCapturedImage::from_compressed(
        capture_id,
        CaptureTrigger::Quick,
        compressed,
        Some(env_ctx),
        false,
        false,
    );
    raw.notify = settings.quick_notify;
    Ok(raw)
}

pub fn encode_quick_capture(
    capture_id: String,
    settings: &CaptureSettings,
    frame: CapturedFrame,
    env_ctx: CapturedEnvContext,
) -> Result<CapturedPayload, CaptureError> {
    encode_quick_capture_raw(capture_id, settings, frame, env_ctx)
        .map(RawCapturedImage::into_payload)
}

/// Executes an interactive region capture with explicit destination mode:
/// - `RegionCaptureMode::CopyToClipboard` (global `F1`): copies compressed 2K-capped pixels to
///   system clipboard (`CF_DIB` + `PNG`) and returns `Ok(None)`.
/// - `RegionCaptureMode::ReturnForComposer` (composer scissors button): returns plain compressed
///   image payload (`env_context = None`, `focus_app = true`).
pub fn execute_region_capture_with_mode(
    capture_id: String,
    settings: &CaptureSettings,
    mode: RegionCaptureMode,
    dark_mode: bool,
    fonts_dir: Option<&Path>,
) -> Result<Option<CapturedPayload>, CaptureError> {
    match execute_region_outcome(capture_id, settings, mode, dark_mode, fonts_dir)? {
        RegionResult::Completed(payload) => Ok(Some(*payload)),
        RegionResult::Cancelled => {
            cst_os::overlay_control::mark_cancelled();
            Ok(None)
        }
        RegionResult::Copied => Ok(None),
    }
}

pub enum RegionResult {
    Cancelled,
    Copied,
    Completed(Box<CapturedPayload>),
}

pub enum RawRegionResult {
    Cancelled,
    Copied,
    Completed(Box<RawCapturedImage>),
}

pub fn execute_region_outcome_raw(
    capture_id: String,
    settings: &CaptureSettings,
    mode: RegionCaptureMode,
    dark_mode: bool,
    fonts_dir: Option<&Path>,
) -> Result<RawRegionResult, CaptureError> {
    if cst_os::overlay_control::cancelled() {
        return Ok(RawRegionResult::Cancelled);
    }
    let (frame_res, windows) = std::thread::scope(|scope| {
        let win_handle = scope.spawn(enumerate_visible_window_rects);
        let frame_res = capture_virtual_screen(settings.include_cursor);
        let windows = win_handle.join().unwrap_or_default();
        (frame_res, windows)
    });
    let frame = frame_res?;

    match run_f1_overlay_with_options(&frame, &windows, settings, mode, dark_mode, fonts_dir)? {
        OverlayOutcome::Cancelled => Ok(RawRegionResult::Cancelled),
        OverlayOutcome::CopiedOnly => Ok(RawRegionResult::Copied),
        OverlayOutcome::Completed {
            rgba,
            width,
            height,
            ..
        } => {
            if mode == RegionCaptureMode::CopyToClipboard {
                clipboard::write_screenshot_to_clipboard(
                    &rgba,
                    width,
                    height,
                    &settings.compression,
                )?;
                return Ok(RawRegionResult::Copied);
            }

            let compressed = cst_image::compress_rgba_for_screenshot(
                &rgba,
                width,
                height,
                &settings.compression,
            )?;

            Ok(RawRegionResult::Completed(Box::new(
                RawCapturedImage::from_compressed(
                    capture_id,
                    CaptureTrigger::Region,
                    compressed,
                    None,
                    false,
                    true,
                ),
            )))
        }
    }
}

pub fn execute_region_outcome(
    capture_id: String,
    settings: &CaptureSettings,
    mode: RegionCaptureMode,
    dark_mode: bool,
    fonts_dir: Option<&Path>,
) -> Result<RegionResult, CaptureError> {
    match execute_region_outcome_raw(capture_id, settings, mode, dark_mode, fonts_dir)? {
        RawRegionResult::Cancelled => Ok(RegionResult::Cancelled),
        RawRegionResult::Copied => Ok(RegionResult::Copied),
        RawRegionResult::Completed(raw) => {
            Ok(RegionResult::Completed(Box::new(raw.into_payload())))
        }
    }
}

/// Convenience wrapper defaulting to `RegionCaptureMode::CopyToClipboard` (global `F1`).
pub fn execute_region_capture(
    capture_id: String,
    settings: &CaptureSettings,
    fonts_dir: Option<&Path>,
) -> Result<Option<CapturedPayload>, CaptureError> {
    execute_region_capture_with_mode(
        capture_id,
        settings,
        RegionCaptureMode::CopyToClipboard,
        false,
        fonts_dir,
    )
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::*;
    use crate::annotate::{
        Annotation, AnnotationStack, ArrowStyle, MosaicStyle, ShapeStyle,
        composite_annotations_rgba,
    };

    #[test]
    fn hotkey_parser_supports_f1_dual_ctrl_and_combos() {
        assert_eq!(
            HotkeySpec::parse("F1").unwrap(),
            HotkeySpec::Standard {
                modifiers: hotkey::MOD_NOREPEAT_BIT,
                vk: 0x70,
            }
        );
        assert_eq!(
            HotkeySpec::parse("LCtrl+RCtrl").unwrap(),
            HotkeySpec::DualCtrl
        );
        assert_eq!(
            HotkeySpec::parse("左 Ctrl + 右 Ctrl").unwrap(),
            HotkeySpec::DualCtrl
        );
        assert_eq!(
            HotkeySpec::parse("Ctrl+Shift+A").unwrap(),
            HotkeySpec::Standard {
                modifiers: hotkey::MOD_NOREPEAT_BIT
                    | hotkey::MOD_CONTROL_BIT
                    | hotkey::MOD_SHIFT_BIT,
                vk: b'A' as u32,
            }
        );
        assert!(HotkeySpec::parse("").is_err());
        assert!(HotkeySpec::parse("Ctrl+Alt").is_err());
    }

    #[test]
    fn raw_keyboard_packet_parser_accepts_40_and_48_byte_packets_and_rejects_truncated() {
        let header_len = 8 + 2 * std::mem::size_of::<usize>();
        let min_len = header_len + 16; // 40 bytes on x64
        let make_pkt =
            |total_len: usize, dw_type: u32, dw_size: u32, vkey: u16, make: u16, flags: u16| {
                let mut buf = vec![0u8; total_len];
                if total_len >= 8 {
                    buf[0..4].copy_from_slice(&dw_type.to_ne_bytes());
                    buf[4..8].copy_from_slice(&dw_size.to_ne_bytes());
                }
                if total_len >= min_len {
                    buf[header_len..header_len + 2].copy_from_slice(&make.to_ne_bytes());
                    buf[header_len + 2..header_len + 4].copy_from_slice(&flags.to_ne_bytes());
                    buf[header_len + 6..header_len + 8].copy_from_slice(&vkey.to_ne_bytes());
                }
                buf
            };

        // Exact 40-byte x64 keyboard packet (previously dropped by size_of::<RAWINPUT>() == 48!)
        let pkt40 = make_pkt(min_len, 1, min_len as u32, 0x11, 0x1D, 0x02);
        assert_eq!(
            parse_raw_keyboard_packet(&pkt40),
            Some(ParsedRawKeyboard {
                vkey: 0x11,
                make_code: 0x1D,
                flags: 0x02,
            })
        );

        // Padded 48-byte buffer with 40-byte dwSize
        let pkt48 = make_pkt(min_len + 8, 1, min_len as u32, 0xA2, 0x1D, 0x00);
        assert_eq!(
            parse_raw_keyboard_packet(&pkt48),
            Some(ParsedRawKeyboard {
                vkey: 0xA2,
                make_code: 0x1D,
                flags: 0x00,
            })
        );

        // Mouse packet (dwType == 0) rejected
        let mouse = make_pkt(min_len + 8, 0, (min_len + 8) as u32, 0, 0, 0);
        assert_eq!(parse_raw_keyboard_packet(&mouse), None);

        // Truncated packet rejected
        let trunc = make_pkt(min_len - 1, 1, min_len as u32, 0x11, 0x1D, 0);
        assert_eq!(parse_raw_keyboard_packet(&trunc), None);
    }

    #[test]
    fn raw_dual_ctrl_state_machine_debounces_and_ignores_chords() {
        let mut sm = RawDualCtrlStateMachine::new(Duration::from_millis(400));
        let t0 = Instant::now();

        assert!(!sm.on_raw_key(0x11, 0x1D, false, false, t0));
        assert!(sm.on_raw_key(0x11, 0x1D, true, false, t0 + Duration::from_millis(10)));
        assert!(!sm.on_raw_key(0x11, 0x1D, true, false, t0 + Duration::from_millis(40)));
        assert!(!sm.on_raw_key(0x11, 0x1D, true, true, t0 + Duration::from_millis(80)));
        assert!(!sm.on_raw_key(0x11, 0x1D, false, true, t0 + Duration::from_millis(90)));

        // Within cooldown -> suppressed
        assert!(!sm.on_raw_key(0x11, 0x1D, false, false, t0 + Duration::from_millis(120)));
        assert!(!sm.on_raw_key(0x11, 0x1D, true, false, t0 + Duration::from_millis(130)));
        assert!(!sm.on_raw_key(0x11, 0x1D, true, true, t0 + Duration::from_millis(150)));
        assert!(!sm.on_raw_key(0x11, 0x1D, false, true, t0 + Duration::from_millis(160)));

        // Ctrl+C chord cancels dual-ctrl
        let t2 = t0 + Duration::from_millis(600);
        assert!(!sm.on_raw_key(0x11, 0x1D, false, false, t2));
        assert!(!sm.on_raw_key(
            b'C' as u16,
            0x2E,
            false,
            false,
            t2 + Duration::from_millis(10)
        ));
        assert!(!sm.on_raw_key(0x11, 0x1D, true, false, t2 + Duration::from_millis(20)));
        assert!(!sm.on_raw_key(0x11, 0x1D, true, true, t2 + Duration::from_millis(30)));
        assert!(!sm.on_raw_key(0x11, 0x1D, false, true, t2 + Duration::from_millis(40)));

        // Fresh dual-ctrl after release fires again
        let t3 = t2 + Duration::from_millis(500);
        assert!(!sm.on_raw_key(0xA3, 0x1D, true, false, t3));
        assert!(sm.on_raw_key(0xA2, 0x1D, false, false, t3 + Duration::from_millis(15)));
    }

    #[test]
    fn raw_dual_ctrl_ignores_held_shift_alt_and_win() {
        let now = Instant::now();
        for (vk, scan, extended) in [
            (0x10, 0x2A, false),
            (0xA1, 0x36, false),
            (0x12, 0x38, false),
            (0x12, 0x38, true),
            (0x5B, 0x5B, true),
            (0x5C, 0x5C, true),
        ] {
            let mut sm = RawDualCtrlStateMachine::default();
            assert!(!sm.on_raw_key(vk, scan, extended, false, now));
            assert!(!sm.on_raw_key(0xA2, 0x1D, false, false, now));
            assert!(!sm.on_raw_key(0xA3, 0x1D, true, false, now), "vk={vk:#x}");
            sm.on_raw_key(0xA3, 0x1D, true, true, now);
            sm.on_raw_key(0xA2, 0x1D, false, true, now);
            sm.on_raw_key(vk, scan, extended, true, now);
            assert!(!sm.on_raw_key(0xA2, 0x1D, false, false, now));
            assert!(sm.on_raw_key(0xA3, 0x1D, true, false, now));
        }
    }

    #[test]
    fn captured_frame_validates_buffer_length() {
        assert!(CapturedFrame::new(vec![0u8; 12], 2, 2, 0, 0, vec![]).is_err());
        assert!(CapturedFrame::new(vec![0u8; 16], 2, 2, 0, 0, vec![]).is_ok());
    }

    #[test]
    fn annotation_stack_and_mosaic_interpolation_work() {
        let mut stack = AnnotationStack::default();
        stack.push(Annotation::Shape {
            style: ShapeStyle::Rect,
            x0: 4,
            y0: 4,
            x1: 24,
            y1: 24,
            width: 2,
            color: [239, 68, 68, 255],
        });
        stack.push(Annotation::Arrow {
            style: ArrowStyle::Solid,
            x0: 6,
            y0: 6,
            x1: 28,
            y1: 28,
            width: 3,
            color: [37, 99, 235, 255],
        });
        assert!(stack.can_undo());
        assert!(!stack.can_redo());
        assert!(stack.undo());
        assert!(stack.can_redo());
        assert!(stack.redo());

        let mut rgba = vec![255u8; 64 * 64 * 4];
        for i in 0..(64 * 64) {
            if i % 2 == 0 {
                rgba[i * 4] = 10;
            }
        }
        let mut mosaic_stack = stack.items().to_vec();
        mosaic_stack.push(Annotation::MosaicStroke {
            style: MosaicStyle::Pixelate,
            points: vec![(8, 32), (56, 32)],
            strength: 2,
        });
        composite_annotations_rgba(&mut rgba, 64, 64, 0, 0, &mosaic_stack);
        // Midpoint (32, 32) must be altered by interpolated mosaic stroke
        assert_ne!(rgba[(32 * 64 + 32) * 4], 10);
        assert_ne!(rgba[(32 * 64 + 32) * 4], 255);
    }

    #[test]
    fn default_capture_settings_match_spec() {
        let cfg = CaptureSettings::default();
        assert!(cfg.enabled);
        assert_eq!(cfg.region_hotkey, "F1");
        assert_eq!(cfg.quick_hotkey, "LCtrl+RCtrl");
        assert_eq!(cfg.quick_scope, QuickCaptureScope::CursorMonitor);
        assert_eq!(cfg.compression.preset, cst_image::CompressionPreset::Medium);
        assert_eq!(cfg.compression.max_edge_px, 2560);
    }

    #[test]
    fn lossless_quick_capture_preserves_full_resolution_and_pixels_beyond_12_mib() {
        let width = 3840u32;
        let height = 1200u32;
        let mut rgba = vec![0u8; (width as usize) * (height as usize) * 4];
        let mut state: u32 = 0x1234_5678;
        for chunk in rgba.as_chunks_mut::<4>().0 {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            chunk[0] = (state & 0xFF) as u8;
            chunk[1] = ((state >> 8) & 0xFF) as u8;
            chunk[2] = ((state >> 16) & 0xFF) as u8;
            chunk[3] = 255;
        }
        let frame = CapturedFrame::new(rgba.clone(), width, height, 0, 0, vec![]).unwrap();
        let mut cfg = CaptureSettings::default();
        cfg.compression.preset = cst_image::CompressionPreset::Lossless;
        cfg.compression.max_edge_px = 1920;

        let raw = encode_quick_capture_raw(
            "cap-lossless-4k".to_owned(),
            &cfg,
            frame,
            CapturedEnvContext::default(),
        )
        .expect("lossless encode must succeed above 12 MiB");

        assert_eq!(raw.mime_type, "image/png");
        assert_eq!(raw.width, width, "lossless must not downscale width");
        assert_eq!(raw.height, height, "lossless must not downscale height");
        assert!(
            raw.bytes.len() > MAX_COMPOSER_CAPTURE_BYTES,
            "high-entropy 3840x1000 lossless PNG should exceed 12 MiB, got {}",
            raw.bytes.len()
        );
        let (decoded_rgba, dec_w, dec_h) = cst_image::decode_to_rgba(&raw.bytes).unwrap();
        assert_eq!((dec_w, dec_h), (width, height));
        assert_eq!(decoded_rgba, rgba);
    }
}
