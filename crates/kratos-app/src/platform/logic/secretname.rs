//! File names for DPAPI-protected secrets.
//!
//! Secret names can be vault names (`Kratos:api-key`) or environment names
//! (`GEMINI_API_KEY`). Names made only of `[A-Za-z0-9_.-]` map to themselves
//! (so secrets stored by earlier versions keep their files); every other
//! UTF-8 byte is percent-encoded (`:` → `%3A`). Windows device names (`CON`,
//! `NUL`, `COM1`, …) get their first character encoded so they never collide
//! with devices.

/// Longest accepted file stem (well inside `MAX_PATH` for the store dir).
pub const MAX_STEM: usize = 180;

fn is_safe(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-')
}

fn is_device_name(stem: &str) -> bool {
    let base = stem.split('.').next().unwrap_or("").trim_end().to_ascii_uppercase();
    matches!(base.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || (base.len() == 4 && (base.starts_with("COM") || base.starts_with("LPT")) && base.as_bytes()[3].is_ascii_digit())
}

/// The file stem (without `.bin`) for a secret name, or `None` for an empty
/// or overlong name.
pub fn secret_file_stem(name: &str) -> Option<String> {
    let name = name.trim();
    if name.is_empty() {
        return None;
    }
    let mut stem = String::with_capacity(name.len());
    for (i, b) in name.bytes().enumerate() {
        if is_safe(b) && !(i == 0 && is_device_name(name)) {
            stem.push(char::from(b));
        } else {
            stem.push_str(&format!("%{b:02X}"));
        }
    }
    (stem.len() <= MAX_STEM).then_some(stem)
}

/// The stem versions before 0.2 used (unsafe characters replaced by `_`),
/// so secrets stored under names like `Kratos:api-key` remain readable.
/// Only those vault names: for any other name the old file can be the current
/// file of another secret (`GEMINI.API.KEY` and `GEMINI_API_KEY`).
pub fn legacy_secret_stem(name: &str) -> Option<String> {
    let clean: String = name.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' }).collect();
    let ours = clean == name || name.starts_with("Kratos:");
    (ours && !clean.trim_matches('_').is_empty() && clean.len() <= 96).then_some(clean)
}

/// Decode a stem produced by [`secret_file_stem`] back to the secret name.
#[cfg(test)]
pub fn decode_stem(stem: &str) -> Option<String> {
    let bytes = stem.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hex = stem.get(i + 1..i + 3)?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn safe_names_keep_their_file_names() {
        for name in ["GEMINI_API_KEY", "openai-key", "TELEGRAM_BOT_TOKEN", "v1.2_token"] {
            assert_eq!(secret_file_stem(name).as_deref(), Some(name));
        }
        // Already-safe names produce exactly the legacy file name too.
        assert_eq!(secret_file_stem("GEMINI_API_KEY"), legacy_secret_stem("GEMINI_API_KEY"));
    }

    #[test]
    fn vault_names_are_percent_encoded_and_reversible() {
        assert_eq!(secret_file_stem("Kratos:api-key").as_deref(), Some("Kratos%3Aapi-key"));
        assert_eq!(secret_file_stem("a/b\\c d").as_deref(), Some("a%2Fb%5Cc%20d"));
        assert_eq!(secret_file_stem("pässwort").as_deref(), Some("p%C3%A4sswort"));
        for name in ["Kratos:api-key", "a/b\\c d", "pässwort", "%already%", "x:y:z", "CON", "nul.backup", "COM1"] {
            let stem = secret_file_stem(name).unwrap();
            assert!(stem.bytes().all(|b| is_safe(b) || b == b'%'), "{stem}");
            assert_eq!(decode_stem(&stem).as_deref(), Some(name), "{stem}");
        }
        // Distinct names never share a file.
        assert_ne!(secret_file_stem("a:b"), secret_file_stem("a_b"));
        assert_ne!(secret_file_stem("a%3Ab"), secret_file_stem("a:b"));
    }

    #[test]
    fn device_names_and_limits() {
        assert_eq!(secret_file_stem("CON").as_deref(), Some("%43ON"));
        assert_eq!(secret_file_stem("nul.backup").as_deref(), Some("%6Eul.backup"));
        assert_eq!(secret_file_stem("COM1").as_deref(), Some("%43OM1"));
        assert_eq!(secret_file_stem("CONSOLE").as_deref(), Some("CONSOLE"));
        assert_eq!(secret_file_stem("COMX").as_deref(), Some("COMX"));
        assert_eq!(secret_file_stem("   "), None);
        assert_eq!(secret_file_stem(&"k".repeat(MAX_STEM)).map(|s| s.len()), Some(MAX_STEM));
        assert_eq!(secret_file_stem(&"k".repeat(MAX_STEM + 1)), None);
        assert_eq!(secret_file_stem(&":".repeat(61)), None);
    }

    #[test]
    fn legacy_stems_match_the_old_mapping() {
        assert_eq!(legacy_secret_stem("Kratos:gemini-api-key").as_deref(), Some("Kratos_gemini-api-key"));
        assert_eq!(legacy_secret_stem(":::"), None);
        for name in ["GEMINI.API.KEY", "GEMINI:API:KEY"] {
            assert_eq!(legacy_secret_stem(name), None, "{name} must not reach the file of GEMINI_API_KEY");
        }
        assert_eq!(legacy_secret_stem(&"a".repeat(97)), None);
        assert_eq!(decode_stem("bad%zz"), None);
        assert_eq!(decode_stem("trunc%4"), None);
    }
}
