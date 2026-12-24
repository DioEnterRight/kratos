//! Pure, OS-independent logic behind the native Windows backend: key names,
//! pointer motion curves, window tiling geometry, command-line quoting,
//! power-status mapping and secret file names.
//!
//! Nothing in here calls the operating system, so every function is unit
//! tested on Linux CI. The Win32 layer in `platform/windows/` turns these
//! decisions into `SendInput`, `SetWindowPos`, `ShellExecuteExW` and friends.
//! On non-Windows builds the helpers are only reachable from the tests.

#![cfg_attr(not(target_os = "windows"), allow(dead_code))]

pub mod keys;
pub mod layout;
pub mod motion;
pub mod power;
pub mod secretname;
pub mod shellargs;
pub mod winpick;
pub mod zorder;

/// UTF-16 with a terminating NUL, ready for a `PCWSTR` parameter.
pub fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Decode a UTF-16 buffer up to (not including) the first NUL.
pub fn from_wide(buffer: &[u16]) -> String {
    let end = buffer.iter().position(|&c| c == 0).unwrap_or(buffer.len());
    String::from_utf16_lossy(&buffer[..end])
}

/// Case-insensitive "contains" that ignores surrounding whitespace in the
/// needle. An empty needle never matches.
pub fn contains_ci(haystack: &str, needle: &str) -> bool {
    let needle = needle.trim().to_lowercase();
    !needle.is_empty() && haystack.to_lowercase().contains(&needle)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wide_strings_round_trip_with_terminator() {
        let w = wide("Kratos ✓ ünïcode");
        assert_eq!(*w.last().unwrap(), 0);
        assert_eq!(from_wide(&w), "Kratos ✓ ünïcode");
        // Text after an embedded NUL is ignored, a missing NUL reads to the end.
        assert_eq!(from_wide(&[0x41, 0, 0x42]), "A");
        assert_eq!(from_wide(&[0x41, 0x42]), "AB");
        assert_eq!(from_wide(&[]), "");
        // Surrogate pairs survive the trip.
        assert_eq!(from_wide(&wide("🎧")), "🎧");
    }

    #[test]
    fn contains_ci_ignores_case_and_empty_needles() {
        assert!(contains_ci("Visual Studio Code", "  studio "));
        assert!(contains_ci("SPOTIFY Premium", "spotify"));
        assert!(!contains_ci("Notepad", ""));
        assert!(!contains_ci("Notepad", "word"));
    }
}
