/// Formats a stored voice hotkey spec (e.g. `"RAlt"`, `"F2"`, `"Ctrl+Shift+V"`) into user-facing Chinese text.
pub fn format_voice_hotkey_label(raw: &str) -> String {
    match raw.trim().to_ascii_lowercase().as_str() {
        "" | "ralt" | "altright" | "rightalt" => "右 Alt".to_owned(),
        "lalt" | "altleft" | "leftalt" => "左 Alt".to_owned(),
        "rctrl" | "controlright" | "rightctrl" => "右 Ctrl".to_owned(),
        "lctrl" | "controlleft" | "leftctrl" => "左 Ctrl".to_owned(),
        _ => raw
            .split('+')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join(" + "),
    }
}

pub fn is_standalone_modifier_hotkey(spec: &str) -> bool {
    matches!(
        spec.trim().to_ascii_lowercase().as_str(),
        "ralt" | "lalt" | "rctrl" | "lctrl"
    )
}

/// Checks whether a standalone modifier voice hotkey (`RAlt`, `LAlt`, `RCtrl`, `LCtrl`) is currently
/// pressed on Windows via Win32 `GetKeyState`, distinguishing left vs right keys cleanly.
pub fn is_standalone_modifier_down(spec: &str) -> bool {
    modifier_down(spec, true)
}

pub(crate) fn modifier_down(spec: &str, require_alone: bool) -> bool {
    #[cfg(windows)]
    {
        use windows::Win32::UI::Input::KeyboardAndMouse::{
            GetKeyState, VK_LCONTROL, VK_LMENU, VK_LSHIFT, VK_LWIN, VK_RCONTROL, VK_RMENU,
            VK_RSHIFT, VK_RWIN,
        };
        let is_down = |vk: u16| -> bool {
            // SAFETY: Win32 GetKeyState reads current thread keyboard state for a valid VK code.
            ((unsafe { GetKeyState(i32::from(vk)) } as u16) & 0x8000) != 0
        };
        let shift = is_down(VK_LSHIFT.0) || is_down(VK_RSHIFT.0);
        let win = is_down(VK_LWIN.0) || is_down(VK_RWIN.0);
        if require_alone && (shift || win) {
            return false;
        }
        let lalt = is_down(VK_LMENU.0);
        let ralt = is_down(VK_RMENU.0);
        let lctrl = is_down(VK_LCONTROL.0);
        let rctrl = is_down(VK_RCONTROL.0);
        if !require_alone {
            return match spec.trim().to_ascii_lowercase().as_str() {
                "ralt" => ralt,
                "lalt" => lalt,
                "rctrl" => rctrl,
                "lctrl" => lctrl,
                _ => false,
            };
        }
        match spec.trim().to_ascii_lowercase().as_str() {
            // Strictly require standalone Right Alt without LCtrl so AltGr layouts (`LCtrl+RAlt`)
            // and `Ctrl+Alt` shortcuts never accidentally trigger dictation.
            "ralt" => ralt && !lalt && !lctrl && !rctrl,
            "lalt" => lalt && !ralt && !lctrl && !rctrl,
            "rctrl" => rctrl && !lctrl && !lalt && !ralt,
            "lctrl" => lctrl && !rctrl && !lalt && !ralt,
            _ => false,
        }
    }
    #[cfg(not(windows))]
    {
        let _ = (spec, require_alone);
        false
    }
}

/// Captures a standalone modifier key (`RAlt`, `LAlt`, `RCtrl`, `LCtrl`) while recording a voice
/// hotkey in Settings.
pub fn detect_recorded_modifier_hotkey() -> Option<String> {
    for spec in ["RAlt", "LAlt", "RCtrl", "LCtrl"] {
        if is_standalone_modifier_down(spec) {
            return Some(spec.to_owned());
        }
    }
    None
}

/// Checks whether a non-modifier GPUI keystroke matches a configured voice hotkey spec.
pub fn matches_non_modifier_hotkey(spec: &str, ks: &gpui::Keystroke) -> bool {
    if is_standalone_modifier_hotkey(spec) {
        return false;
    }
    let Some(recorded) = crate::settings::keystroke_to_hotkey_spec(ks) else {
        return false;
    };
    cst_capture::HotkeySpec::parse(&recorded).is_ok_and(|key| {
        cst_capture::HotkeySpec::parse(spec).is_ok_and(|configured| configured == key)
    })
}

pub(crate) fn released_main_key(spec: &str, released: &str) -> bool {
    use cst_capture::HotkeySpec::Standard;
    matches!((cst_capture::HotkeySpec::parse(spec), cst_capture::HotkeySpec::parse(released)),
        (Ok(Standard { vk, .. }), Ok(Standard { vk: key, .. })) if vk == key)
}

pub(crate) fn lost_required_modifier(spec: &str, current: gpui::Modifiers) -> bool {
    spec.split('+')
        .any(|part| match part.trim().to_ascii_lowercase().as_str() {
            "control" | "ctrl" => !current.control,
            "shift" => !current.shift,
            "alt" => !current.alt,
            _ => false,
        })
}

#[test]
fn release_uses_only_the_original_chord() {
    let ctrl = gpui::Modifiers {
        control: true,
        ..Default::default()
    };
    assert!(!lost_required_modifier("F2", Default::default()));
    assert!(!lost_required_modifier("Ctrl+V", ctrl));
    assert!(lost_required_modifier("Control+V", Default::default()));
    assert!(lost_required_modifier("Shift+Ctrl+V", ctrl));
    assert!(released_main_key("V+Control", "v"));
    assert!(!released_main_key("F2", "f3"));
    assert!(released_main_key("F2", "f2"));
    assert!(!released_main_key("Ctrl+V", "shift"));
    assert!(released_main_key("Ctrl+PrintScreen", "prtsc"));
}
