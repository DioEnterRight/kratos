//! Global hotkeys, media keys and key labels. The key table itself (names,
//! virtual keys, chords) lives in `kratos_core::keys`, shared with the gate.

use kratos_core::MediaAction;

pub use kratos_core::keys::*;

/// `RegisterHotKey` modifier flags (`MOD_NOREPEAT` is added by the caller).
pub const MOD_ALT: u32 = 0x1;
pub const MOD_CONTROL: u32 = 0x2;
pub const MOD_SHIFT: u32 = 0x4;
pub const MOD_WIN: u32 = 0x8;

/// A system-wide hotkey such as `Alt+Space` or `Ctrl+Shift+K`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GlobalHotkey {
    /// `MOD_*` flags.
    pub modifiers: u32,
    pub vk: u16,
}

impl GlobalHotkey {
    pub const ALT_SPACE: Self = Self { modifiers: MOD_ALT, vk: VK_SPACE };

    /// Parse `Alt+Space`, `Ctrl+Shift+K`, `Win+J`, `Ctrl+Alt+F12`, ...
    /// (case-insensitive). Exactly one non-modifier key is required; bare
    /// keys are only accepted for F1–F24 and Pause so a hotkey can never
    /// swallow normal typing, and Esc needs a modifier because double-Esc is
    /// the kill switch.
    pub fn parse(spec: &str) -> Option<Self> {
        let mut modifiers = 0u32;
        let mut key: Option<u16> = None;
        for part in split_combo(spec) {
            match part.to_lowercase().as_str() {
                "ctrl" | "control" | "ctl" => modifiers |= MOD_CONTROL,
                "alt" | "option" => modifiers |= MOD_ALT,
                "shift" => modifiers |= MOD_SHIFT,
                "win" | "windows" | "super" | "meta" | "cmd" => modifiers |= MOD_WIN,
                _ => {
                    let vk = vk_from_name(&part)?;
                    if key.is_some() || is_modifier(vk) {
                        return None;
                    }
                    key = Some(vk);
                }
            }
        }
        let vk = key?;
        let function_key = (VK_F1..VK_F1 + 24).contains(&vk) || vk == VK_PAUSE;
        if modifiers == 0 && !function_key {
            return None;
        }
        Some(Self { modifiers, vk })
    }

    /// [`GlobalHotkey::parse`], falling back to `Alt+Space` (with the reason)
    /// for an invalid specification.
    pub fn parse_or_default(spec: &str) -> (Self, Option<String>) {
        match Self::parse(spec) {
            Some(hotkey) => (hotkey, None),
            None => (
                Self::ALT_SPACE,
                Some(format!("invalid hotkey \"{spec}\"; using Alt+Space (examples: Alt+Space, Ctrl+Shift+K, Win+J, Ctrl+Alt+F12)")),
            ),
        }
    }

    /// True when the held modifiers are exactly this hotkey's modifiers.
    pub fn modifiers_match(&self, ctrl: bool, alt: bool, shift: bool, win: bool) -> bool {
        let held = (if ctrl { MOD_CONTROL } else { 0 })
            | (if alt { MOD_ALT } else { 0 })
            | (if shift { MOD_SHIFT } else { 0 })
            | (if win { MOD_WIN } else { 0 });
        held == self.modifiers
    }

    /// Display form, e.g. `Ctrl+Shift+K`.
    pub fn label(&self) -> String {
        let mut parts: Vec<String> = Vec::new();
        for (flag, name) in [(MOD_CONTROL, "Ctrl"), (MOD_ALT, "Alt"), (MOD_SHIFT, "Shift"), (MOD_WIN, "Win")] {
            if self.modifiers & flag != 0 {
                parts.push(name.to_string());
            }
        }
        parts.push(vk_label(self.vk));
        parts.join("+")
    }
}

/// Short display name of a virtual key (`K`, `F12`, `Space`, `VK 0x5D`).
pub fn vk_label(vk: u16) -> String {
    match vk {
        0x30..=0x39 | 0x41..=0x5A => char::from(vk as u8).to_string(),
        v if (VK_F1..VK_F1 + 24).contains(&v) => format!("F{}", v - VK_F1 + 1),
        VK_SPACE => "Space".into(),
        VK_RETURN => "Enter".into(),
        VK_TAB => "Tab".into(),
        VK_ESCAPE => "Esc".into(),
        VK_BACK => "Backspace".into(),
        VK_DELETE => "Delete".into(),
        VK_INSERT => "Insert".into(),
        VK_HOME => "Home".into(),
        VK_END => "End".into(),
        VK_PRIOR => "PageUp".into(),
        VK_NEXT => "PageDown".into(),
        VK_LEFT => "Left".into(),
        VK_UP => "Up".into(),
        VK_RIGHT => "Right".into(),
        VK_DOWN => "Down".into(),
        VK_PAUSE => "Pause".into(),
        VK_OEM_MINUS => "-".into(),
        VK_OEM_PLUS => "=".into(),
        VK_OEM_COMMA => ",".into(),
        VK_OEM_PERIOD => ".".into(),
        VK_OEM_2 => "/".into(),
        VK_OEM_3 => "`".into(),
        VK_OEM_1 => ";".into(),
        VK_OEM_7 => "'".into(),
        VK_OEM_4 => "[".into(),
        VK_OEM_5 => "\\".into(),
        VK_OEM_6 => "]".into(),
        other => format!("VK 0x{other:02X}"),
    }
}

/// The media/volume key for a [`MediaAction`].
pub fn media_vk(action: MediaAction) -> u16 {
    match action {
        MediaAction::PlayPause => VK_MEDIA_PLAY_PAUSE,
        MediaAction::Next => VK_MEDIA_NEXT_TRACK,
        MediaAction::Previous => VK_MEDIA_PREV_TRACK,
        MediaAction::Stop => VK_MEDIA_STOP,
        MediaAction::Mute => VK_VOLUME_MUTE,
        MediaAction::VolumeUp => VK_VOLUME_UP,
        MediaAction::VolumeDown => VK_VOLUME_DOWN,
    }
}

/// Parse a media action from the forms the engine and models send:
/// `"play_pause"`, `"next"`, `{"action": "next"}`.
pub fn parse_media_action(value: &serde_json::Value) -> Option<MediaAction> {
    let raw = value.as_str().or_else(|| value.get("action").and_then(serde_json::Value::as_str))?;
    let key: String = raw.chars().filter(|c| !matches!(c, ' ' | '_' | '-')).collect::<String>().to_lowercase();
    Some(match key.as_str() {
        "playpause" | "play" | "pause" | "toggle" | "resume" => MediaAction::PlayPause,
        "next" | "nexttrack" | "skip" => MediaAction::Next,
        "previous" | "prev" | "previoustrack" | "back" => MediaAction::Previous,
        "stop" => MediaAction::Stop,
        "mute" | "volumemute" => MediaAction::Mute,
        "volumeup" | "louder" | "up" => MediaAction::VolumeUp,
        "volumedown" | "quieter" | "down" => MediaAction::VolumeDown,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn named_keys_are_forgiving() {
        assert_eq!(vk_from_name("Enter"), Some(VK_RETURN));
        assert_eq!(vk_from_name("  esc "), Some(VK_ESCAPE));
        assert_eq!(vk_from_name("Page Down"), Some(VK_NEXT));
        assert_eq!(vk_from_name("page_up"), Some(VK_PRIOR));
        assert_eq!(vk_from_name("PgDn"), Some(VK_NEXT));
        assert_eq!(vk_from_name("arrow-left"), Some(VK_LEFT));
        assert_eq!(vk_from_name("Print Screen"), Some(VK_SNAPSHOT));
        assert_eq!(vk_from_name("cmd"), Some(VK_LWIN));
        assert_eq!(vk_from_name("context menu"), Some(VK_APPS));
        assert_eq!(vk_from_name("volume up"), Some(VK_VOLUME_UP));
        assert_eq!(vk_from_name(" "), Some(VK_SPACE));
        assert_eq!(vk_from_name("space"), Some(VK_SPACE));
        assert_eq!(vk_from_name(""), None);
        assert_eq!(vk_from_name("hyperdrive"), None);
    }

    #[test]
    fn function_and_numpad_keys_cover_their_ranges() {
        assert_eq!(vk_from_name("f1"), Some(0x70));
        assert_eq!(vk_from_name("F12"), Some(0x7B));
        assert_eq!(vk_from_name("f24"), Some(0x87));
        assert_eq!(vk_from_name("f25"), None);
        assert_eq!(vk_from_name("f0"), None);
        assert_eq!(vk_from_name("numpad 5"), Some(0x65));
        assert_eq!(vk_from_name("num0"), Some(0x60));
        assert_eq!(vk_from_name("kp9"), Some(0x69));
        assert_eq!(vk_from_name("numpad10"), None);
    }

    #[test]
    fn single_characters_map_to_layout_keys() {
        assert_eq!(vk_from_name("a"), Some(0x41));
        assert_eq!(vk_from_name("Z"), Some(0x5A));
        assert_eq!(vk_from_name("7"), Some(0x37));
        assert_eq!(vk_from_name("-"), Some(VK_OEM_MINUS));
        assert_eq!(vk_from_name("+"), Some(VK_OEM_PLUS));
        assert_eq!(vk_from_name("/"), Some(VK_OEM_2));
        assert_eq!(vk_from_name("é"), None);
        assert_eq!(vk_for_char('\n'), Some(VK_RETURN));
    }

    #[test]
    fn key_classes() {
        for vk in [VK_SHIFT, VK_CONTROL, VK_MENU, VK_LSHIFT, VK_RMENU, VK_LWIN, VK_RWIN] {
            assert!(is_modifier(vk), "{vk:#x}");
            assert!(is_passive(vk), "{vk:#x}");
        }
        assert!(!is_modifier(VK_CAPITAL));
        assert!(is_passive(VK_CAPITAL));
        assert!(!is_passive(VK_ESCAPE));
        assert!(!is_passive(0x41));
        assert!(is_extended(VK_LEFT) && is_extended(VK_DELETE) && is_extended(VK_MEDIA_PLAY_PAUSE) && is_extended(VK_RCONTROL));
        assert!(!is_extended(0x41) && !is_extended(VK_LCONTROL) && !is_extended(VK_RETURN));
    }

    #[test]
    fn combos_split_including_the_plus_key() {
        assert_eq!(split_combo("ctrl+shift+s"), vec!["ctrl", "shift", "s"]);
        assert_eq!(split_combo(" Ctrl + Alt + Del "), vec!["Ctrl", "Alt", "Del"]);
        assert_eq!(split_combo("ctrl++"), vec!["ctrl", "+"]);
        assert_eq!(split_combo("ctrl+shift++"), vec!["ctrl", "shift", "+"]);
        assert_eq!(split_combo("+"), vec!["+"]);
        assert_eq!(split_combo("ctrl+"), vec!["ctrl"]);
        assert!(split_combo("   ").is_empty());
    }

    #[test]
    fn chords_put_modifiers_first_and_dedupe() {
        let s = vk_from_name("s").unwrap();
        assert_eq!(order_chord(&[s, VK_CONTROL, VK_SHIFT]), vec![VK_CONTROL, VK_SHIFT, s]);
        assert_eq!(order_chord(&[VK_CONTROL, VK_CONTROL, s, s]), vec![VK_CONTROL, s]);
        assert!(order_chord(&[]).is_empty());
    }

    #[test]
    fn global_hotkeys_parse_common_forms() {
        assert_eq!(GlobalHotkey::parse("Alt+Space"), Some(GlobalHotkey::ALT_SPACE));
        assert_eq!(GlobalHotkey::parse("alt + space"), Some(GlobalHotkey::ALT_SPACE));
        assert_eq!(GlobalHotkey::parse("Ctrl+Shift+K"), Some(GlobalHotkey { modifiers: MOD_CONTROL | MOD_SHIFT, vk: 0x4B }));
        assert_eq!(GlobalHotkey::parse("WIN+J"), Some(GlobalHotkey { modifiers: MOD_WIN, vk: 0x4A }));
        assert_eq!(GlobalHotkey::parse("Super+j"), Some(GlobalHotkey { modifiers: MOD_WIN, vk: 0x4A }));
        assert_eq!(GlobalHotkey::parse("Ctrl+Alt+F12"), Some(GlobalHotkey { modifiers: MOD_CONTROL | MOD_ALT, vk: 0x7B }));
        assert_eq!(GlobalHotkey::parse("Control+Alt+Enter"), Some(GlobalHotkey { modifiers: MOD_CONTROL | MOD_ALT, vk: VK_RETURN }));
        assert_eq!(GlobalHotkey::parse("Ctrl+Shift+Up"), Some(GlobalHotkey { modifiers: MOD_CONTROL | MOD_SHIFT, vk: VK_UP }));
        assert_eq!(GlobalHotkey::parse("Ctrl+Alt+/"), Some(GlobalHotkey { modifiers: MOD_CONTROL | MOD_ALT, vk: VK_OEM_2 }));
        assert_eq!(GlobalHotkey::parse("Ctrl+Esc"), Some(GlobalHotkey { modifiers: MOD_CONTROL, vk: VK_ESCAPE }));
        assert_eq!(GlobalHotkey::parse("Ctrl++"), Some(GlobalHotkey { modifiers: MOD_CONTROL, vk: VK_OEM_PLUS }));
        assert_eq!(GlobalHotkey::parse("Win+0"), Some(GlobalHotkey { modifiers: MOD_WIN, vk: 0x30 }));
        // Bare function keys and Pause are allowed.
        assert_eq!(GlobalHotkey::parse("F9"), Some(GlobalHotkey { modifiers: 0, vk: 0x78 }));
        assert_eq!(GlobalHotkey::parse("f24"), Some(GlobalHotkey { modifiers: 0, vk: 0x87 }));
        assert_eq!(GlobalHotkey::parse("Pause"), Some(GlobalHotkey { modifiers: 0, vk: VK_PAUSE }));
    }

    #[test]
    fn global_hotkeys_reject_unsafe_or_invalid_specs() {
        for bad in ["", "   ", "Space", "K", "Esc", "Ctrl+Alt", "Ctrl+K+J", "Ctrl+Hyperdrive", "Alt+LCtrl", "Shift"] {
            assert_eq!(GlobalHotkey::parse(bad), None, "{bad:?}");
        }
        let (fallback, warning) = GlobalHotkey::parse_or_default("Ctrl+Nope");
        assert_eq!(fallback, GlobalHotkey::ALT_SPACE);
        assert!(warning.unwrap().contains("Ctrl+Nope"));
        assert_eq!(GlobalHotkey::parse_or_default("Win+J"), (GlobalHotkey { modifiers: MOD_WIN, vk: 0x4A }, None));
    }

    #[test]
    fn global_hotkey_labels_and_modifier_matching() {
        assert_eq!(GlobalHotkey::ALT_SPACE.label(), "Alt+Space");
        assert_eq!(GlobalHotkey::parse("shift+ctrl+k").unwrap().label(), "Ctrl+Shift+K");
        assert_eq!(GlobalHotkey::parse("Ctrl+Alt+F12").unwrap().label(), "Ctrl+Alt+F12");
        assert_eq!(GlobalHotkey::parse("Win+/").unwrap().label(), "Win+/");
        assert_eq!(vk_label(0x5D), "VK 0x5D");
        let hk = GlobalHotkey::parse("Ctrl+Shift+K").unwrap();
        assert!(hk.modifiers_match(true, false, true, false));
        assert!(!hk.modifiers_match(true, true, true, false));
        assert!(!hk.modifiers_match(true, false, false, false));
        assert!(GlobalHotkey::ALT_SPACE.modifiers_match(false, true, false, false));
    }

    #[test]
    fn media_actions_parse_from_engine_and_model_shapes() {
        assert_eq!(parse_media_action(&json!("play_pause")), Some(MediaAction::PlayPause));
        assert_eq!(parse_media_action(&json!({"action": "next"})), Some(MediaAction::Next));
        assert_eq!(parse_media_action(&json!("Volume-Down")), Some(MediaAction::VolumeDown));
        assert_eq!(parse_media_action(&json!("eject")), None);
        assert_eq!(parse_media_action(&json!(42)), None);
        // Round trip with the serde names the engine uses.
        for action in [
            MediaAction::PlayPause,
            MediaAction::Next,
            MediaAction::Previous,
            MediaAction::Stop,
            MediaAction::VolumeUp,
            MediaAction::VolumeDown,
            MediaAction::Mute,
        ] {
            assert_eq!(parse_media_action(&serde_json::to_value(action).unwrap()), Some(action));
            assert!(is_extended(media_vk(action)));
        }
    }
}
