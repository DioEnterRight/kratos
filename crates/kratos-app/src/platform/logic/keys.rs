//! Key names → Windows virtual-key codes, chord parsing and key classes.
//!
//! Names are forgiving because they come from language models and MCP
//! clients: `"Page Down"`, `"page_down"` and `"pgdn"` are the same key.
//! Punctuation uses the US layout here; the Win32 layer asks `VkKeyScanW`
//! first so the user's real keyboard layout wins for printable characters.

use kratos_core::MediaAction;

pub const VK_BACK: u16 = 0x08;
pub const VK_TAB: u16 = 0x09;
pub const VK_RETURN: u16 = 0x0D;
pub const VK_SHIFT: u16 = 0x10;
pub const VK_CONTROL: u16 = 0x11;
pub const VK_MENU: u16 = 0x12;
pub const VK_PAUSE: u16 = 0x13;
pub const VK_CAPITAL: u16 = 0x14;
pub const VK_ESCAPE: u16 = 0x1B;
pub const VK_SPACE: u16 = 0x20;
pub const VK_PRIOR: u16 = 0x21;
pub const VK_NEXT: u16 = 0x22;
pub const VK_END: u16 = 0x23;
pub const VK_HOME: u16 = 0x24;
pub const VK_LEFT: u16 = 0x25;
pub const VK_UP: u16 = 0x26;
pub const VK_RIGHT: u16 = 0x27;
pub const VK_DOWN: u16 = 0x28;
pub const VK_SNAPSHOT: u16 = 0x2C;
pub const VK_INSERT: u16 = 0x2D;
pub const VK_DELETE: u16 = 0x2E;
pub const VK_LWIN: u16 = 0x5B;
pub const VK_RWIN: u16 = 0x5C;
pub const VK_APPS: u16 = 0x5D;
pub const VK_SLEEP: u16 = 0x5F;
pub const VK_NUMPAD0: u16 = 0x60;
pub const VK_MULTIPLY: u16 = 0x6A;
pub const VK_ADD: u16 = 0x6B;
pub const VK_SUBTRACT: u16 = 0x6D;
pub const VK_DECIMAL: u16 = 0x6E;
pub const VK_DIVIDE: u16 = 0x6F;
pub const VK_F1: u16 = 0x70;
pub const VK_NUMLOCK: u16 = 0x90;
pub const VK_SCROLL: u16 = 0x91;
pub const VK_LSHIFT: u16 = 0xA0;
pub const VK_RSHIFT: u16 = 0xA1;
pub const VK_LCONTROL: u16 = 0xA2;
pub const VK_RCONTROL: u16 = 0xA3;
pub const VK_LMENU: u16 = 0xA4;
pub const VK_RMENU: u16 = 0xA5;
pub const VK_BROWSER_BACK: u16 = 0xA6;
pub const VK_VOLUME_MUTE: u16 = 0xAD;
pub const VK_VOLUME_DOWN: u16 = 0xAE;
pub const VK_VOLUME_UP: u16 = 0xAF;
pub const VK_MEDIA_NEXT_TRACK: u16 = 0xB0;
pub const VK_MEDIA_PREV_TRACK: u16 = 0xB1;
pub const VK_MEDIA_STOP: u16 = 0xB2;
pub const VK_MEDIA_PLAY_PAUSE: u16 = 0xB3;
pub const VK_LAUNCH_APP2: u16 = 0xB7;
pub const VK_OEM_1: u16 = 0xBA;
pub const VK_OEM_PLUS: u16 = 0xBB;
pub const VK_OEM_COMMA: u16 = 0xBC;
pub const VK_OEM_MINUS: u16 = 0xBD;
pub const VK_OEM_PERIOD: u16 = 0xBE;
pub const VK_OEM_2: u16 = 0xBF;
pub const VK_OEM_3: u16 = 0xC0;
pub const VK_OEM_4: u16 = 0xDB;
pub const VK_OEM_5: u16 = 0xDC;
pub const VK_OEM_6: u16 = 0xDD;
pub const VK_OEM_7: u16 = 0xDE;

/// Multi-character key names (already normalized: lowercase, no spaces,
/// underscores or hyphens).
const NAMED: &[(&str, u16)] = &[
    ("enter", VK_RETURN),
    ("return", VK_RETURN),
    ("tab", VK_TAB),
    ("esc", VK_ESCAPE),
    ("escape", VK_ESCAPE),
    ("space", VK_SPACE),
    ("spacebar", VK_SPACE),
    ("backspace", VK_BACK),
    ("back", VK_BACK),
    ("bksp", VK_BACK),
    ("delete", VK_DELETE),
    ("del", VK_DELETE),
    ("insert", VK_INSERT),
    ("ins", VK_INSERT),
    ("home", VK_HOME),
    ("end", VK_END),
    ("pageup", VK_PRIOR),
    ("pgup", VK_PRIOR),
    ("prior", VK_PRIOR),
    ("pagedown", VK_NEXT),
    ("pgdn", VK_NEXT),
    ("pgdown", VK_NEXT),
    ("left", VK_LEFT),
    ("arrowleft", VK_LEFT),
    ("leftarrow", VK_LEFT),
    ("up", VK_UP),
    ("arrowup", VK_UP),
    ("uparrow", VK_UP),
    ("right", VK_RIGHT),
    ("arrowright", VK_RIGHT),
    ("rightarrow", VK_RIGHT),
    ("down", VK_DOWN),
    ("arrowdown", VK_DOWN),
    ("downarrow", VK_DOWN),
    ("ctrl", VK_CONTROL),
    ("control", VK_CONTROL),
    ("ctl", VK_CONTROL),
    ("lctrl", VK_LCONTROL),
    ("leftctrl", VK_LCONTROL),
    ("lcontrol", VK_LCONTROL),
    ("rctrl", VK_RCONTROL),
    ("rightctrl", VK_RCONTROL),
    ("rcontrol", VK_RCONTROL),
    ("shift", VK_SHIFT),
    ("lshift", VK_LSHIFT),
    ("leftshift", VK_LSHIFT),
    ("rshift", VK_RSHIFT),
    ("rightshift", VK_RSHIFT),
    ("alt", VK_MENU),
    ("option", VK_MENU),
    ("lalt", VK_LMENU),
    ("leftalt", VK_LMENU),
    ("ralt", VK_RMENU),
    ("rightalt", VK_RMENU),
    ("altgr", VK_RMENU),
    ("win", VK_LWIN),
    ("windows", VK_LWIN),
    ("super", VK_LWIN),
    ("meta", VK_LWIN),
    ("cmd", VK_LWIN),
    ("command", VK_LWIN),
    ("start", VK_LWIN),
    ("lwin", VK_LWIN),
    ("rwin", VK_RWIN),
    ("apps", VK_APPS),
    ("menu", VK_APPS),
    ("contextmenu", VK_APPS),
    ("application", VK_APPS),
    ("capslock", VK_CAPITAL),
    ("caps", VK_CAPITAL),
    ("numlock", VK_NUMLOCK),
    ("scrolllock", VK_SCROLL),
    ("printscreen", VK_SNAPSHOT),
    ("prtsc", VK_SNAPSHOT),
    ("prtscn", VK_SNAPSHOT),
    ("print", VK_SNAPSHOT),
    ("snapshot", VK_SNAPSHOT),
    ("pause", VK_PAUSE),
    ("break", VK_PAUSE),
    ("multiply", VK_MULTIPLY),
    ("numpadmultiply", VK_MULTIPLY),
    ("add", VK_ADD),
    ("numpadadd", VK_ADD),
    ("subtract", VK_SUBTRACT),
    ("numpadsubtract", VK_SUBTRACT),
    ("decimal", VK_DECIMAL),
    ("numpaddecimal", VK_DECIMAL),
    ("divide", VK_DIVIDE),
    ("numpaddivide", VK_DIVIDE),
    ("volumeup", VK_VOLUME_UP),
    ("volup", VK_VOLUME_UP),
    ("volumedown", VK_VOLUME_DOWN),
    ("voldown", VK_VOLUME_DOWN),
    ("volumemute", VK_VOLUME_MUTE),
    ("mute", VK_VOLUME_MUTE),
    ("medianext", VK_MEDIA_NEXT_TRACK),
    ("nexttrack", VK_MEDIA_NEXT_TRACK),
    ("mediaprev", VK_MEDIA_PREV_TRACK),
    ("mediaprevious", VK_MEDIA_PREV_TRACK),
    ("prevtrack", VK_MEDIA_PREV_TRACK),
    ("previoustrack", VK_MEDIA_PREV_TRACK),
    ("mediastop", VK_MEDIA_STOP),
    ("mediaplaypause", VK_MEDIA_PLAY_PAUSE),
    ("playpause", VK_MEDIA_PLAY_PAUSE),
    ("play", VK_MEDIA_PLAY_PAUSE),
    ("browserback", VK_BROWSER_BACK),
    ("browserforward", VK_BROWSER_BACK + 1),
    ("browserrefresh", VK_BROWSER_BACK + 2),
    ("browserstop", VK_BROWSER_BACK + 3),
    ("browsersearch", VK_BROWSER_BACK + 4),
    ("browserfavorites", VK_BROWSER_BACK + 5),
    ("browserhome", VK_BROWSER_BACK + 6),
    ("launchmail", 0xB4),
    ("mail", 0xB4),
    ("launchmedia", 0xB5),
    ("launchapp1", 0xB6),
    ("launchapp2", VK_LAUNCH_APP2),
    ("calculator", VK_LAUNCH_APP2),
    ("sleep", VK_SLEEP),
    ("minus", VK_OEM_MINUS),
    ("dash", VK_OEM_MINUS),
    ("hyphen", VK_OEM_MINUS),
    ("plus", VK_OEM_PLUS),
    ("equals", VK_OEM_PLUS),
    ("equal", VK_OEM_PLUS),
    ("comma", VK_OEM_COMMA),
    ("period", VK_OEM_PERIOD),
    ("dot", VK_OEM_PERIOD),
    ("slash", VK_OEM_2),
    ("forwardslash", VK_OEM_2),
    ("backquote", VK_OEM_3),
    ("backtick", VK_OEM_3),
    ("grave", VK_OEM_3),
    ("tilde", VK_OEM_3),
    ("semicolon", VK_OEM_1),
    ("quote", VK_OEM_7),
    ("apostrophe", VK_OEM_7),
    ("leftbracket", VK_OEM_4),
    ("lbracket", VK_OEM_4),
    ("openbracket", VK_OEM_4),
    ("backslash", VK_OEM_5),
    ("rightbracket", VK_OEM_6),
    ("rbracket", VK_OEM_6),
    ("closebracket", VK_OEM_6),
];

/// US-layout virtual key for one printable character (no shift state).
pub fn vk_for_char(ch: char) -> Option<u16> {
    match ch {
        'a'..='z' => Some(ch.to_ascii_uppercase() as u16),
        'A'..='Z' | '0'..='9' => Some(ch as u16),
        ' ' => Some(VK_SPACE),
        '\n' | '\r' => Some(VK_RETURN),
        '\t' => Some(VK_TAB),
        '-' | '_' => Some(VK_OEM_MINUS),
        '=' | '+' => Some(VK_OEM_PLUS),
        ',' | '<' => Some(VK_OEM_COMMA),
        '.' | '>' => Some(VK_OEM_PERIOD),
        '/' | '?' => Some(VK_OEM_2),
        '`' | '~' => Some(VK_OEM_3),
        ';' | ':' => Some(VK_OEM_1),
        '\'' | '"' => Some(VK_OEM_7),
        '[' | '{' => Some(VK_OEM_4),
        '\\' | '|' => Some(VK_OEM_5),
        ']' | '}' => Some(VK_OEM_6),
        _ => None,
    }
}

/// Resolve a key name such as `enter`, `Page Down`, `f11`, `numpad 5`, `a`
/// or `-` to a virtual-key code.
pub fn vk_from_name(name: &str) -> Option<u16> {
    // A literal single space is the space bar (it would vanish when trimmed).
    if name == " " {
        return Some(VK_SPACE);
    }
    let trimmed = name.trim();
    let mut chars = trimmed.chars();
    if let (Some(only), None) = (chars.next(), chars.next()) {
        return vk_for_char(only);
    }
    let key: String = trimmed.chars().filter(|c| !matches!(c, ' ' | '_' | '-')).collect::<String>().to_lowercase();
    if key.is_empty() {
        return None;
    }
    if let Some((_, vk)) = NAMED.iter().find(|(n, _)| *n == key) {
        return Some(*vk);
    }
    // f1..f24
    if let Some(n) = key.strip_prefix('f').and_then(|d| d.parse::<u16>().ok()) {
        if (1..=24).contains(&n) {
            return Some(VK_F1 + n - 1);
        }
    }
    // numpad0..9 / num0..9 / kp0..9
    for prefix in ["numpad", "num", "kp"] {
        if let Some(n) = key.strip_prefix(prefix).and_then(|d| d.parse::<u16>().ok()) {
            if n <= 9 {
                return Some(VK_NUMPAD0 + n);
            }
        }
    }
    None
}

/// Shift, Ctrl, Alt and Win in all their left/right variants: keys that are
/// held while the rest of a chord is pressed.
pub fn is_modifier(vk: u16) -> bool {
    matches!(vk, VK_SHIFT | VK_CONTROL | VK_MENU | VK_LSHIFT..=VK_RMENU | VK_LWIN | VK_RWIN)
}

/// Keys that do not signal "the user is typing": modifiers plus the lock
/// toggles. Used by the physical-takeover brake.
pub fn is_passive(vk: u16) -> bool {
    is_modifier(vk) || matches!(vk, VK_CAPITAL | VK_NUMLOCK | VK_SCROLL)
}

/// Keys that must be sent with `KEYEVENTF_EXTENDEDKEY`.
pub fn is_extended(vk: u16) -> bool {
    matches!(
        vk,
        VK_RMENU
            | VK_RCONTROL
            | VK_INSERT
            | VK_DELETE
            | VK_HOME
            | VK_END
            | VK_PRIOR
            | VK_NEXT
            | VK_LEFT
            | VK_UP
            | VK_RIGHT
            | VK_DOWN
            | VK_NUMLOCK
            | VK_SNAPSHOT
            | VK_DIVIDE
            | VK_LWIN
            | VK_RWIN
            | VK_APPS
            | 0x03
            | VK_BROWSER_BACK..=VK_LAUNCH_APP2
    )
}

/// Split a combo such as `ctrl+shift+s` or `ctrl++` into key names.
pub fn split_combo(combo: &str) -> Vec<String> {
    let t = combo.trim();
    if t.is_empty() {
        return Vec::new();
    }
    if t == "+" {
        return vec!["+".to_string()];
    }
    let (body, plus_key) = match t.strip_suffix("++") {
        Some(rest) => (rest, true),
        None => (t, false),
    };
    let mut keys: Vec<String> = body.split('+').map(str::trim).filter(|s| !s.is_empty()).map(str::to_string).collect();
    if plus_key {
        keys.push("+".to_string());
    }
    keys
}

/// Chord order for `SendInput`: modifiers first (in the order given), then
/// the other keys; duplicates are dropped.
pub fn order_chord(vks: &[u16]) -> Vec<u16> {
    let mut out: Vec<u16> = Vec::with_capacity(vks.len());
    for &vk in vks.iter().filter(|&&vk| is_modifier(vk)).chain(vks.iter().filter(|&&vk| !is_modifier(vk))) {
        if !out.contains(&vk) {
            out.push(vk);
        }
    }
    out
}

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
