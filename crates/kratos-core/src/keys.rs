//! Key names → Windows virtual-key codes, chord parsing and key classes.
//!
//! The one table for the input motor and the safety gate: what the motor
//! would press is exactly what the gate judged, whatever the spelling.
//! Names are forgiving because they come from language models and MCP
//! clients: `"Page Down"`, `"page_down"` and `"pgdn"` are the same key.
//! Punctuation uses the US layout here; the Win32 layer asks `VkKeyScanExW`
//! first so the user's real keyboard layout wins for printable characters.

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
