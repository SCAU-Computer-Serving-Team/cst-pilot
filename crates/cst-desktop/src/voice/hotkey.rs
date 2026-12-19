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
        if shift || win {
            return false;
        }
        let lalt = is_down(VK_LMENU.0);
        let ralt = is_down(VK_RMENU.0);
        let lctrl = is_down(VK_LCONTROL.0);
        let rctrl = is_down(VK_RCONTROL.0);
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
        let _ = spec;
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
    recorded.eq_ignore_ascii_case(spec.trim())
}
