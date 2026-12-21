//! Secret storage through the Windows Data Protection API (DPAPI).
//!
//! Each secret is encrypted with `CryptProtectData` for the current Windows
//! user and written as an opaque blob under `%APPDATA%\Kratos\secrets`. Only
//! the same user on the same machine can decrypt it again. Plaintext buffers
//! are wiped before they are freed.
//!
//! File names come from [`secret_file_stem`]: safe names (`GEMINI_API_KEY`)
//! keep their historic file, anything else (`Kratos:api-key`) is
//! percent-encoded. Blobs written by older versions under the legacy
//! underscore mapping are still found, and migrate on the next store.

use crate::platform::logic::secretname::{legacy_secret_stem, secret_file_stem};
use kratos_core::{KratosError, Result};
use std::path::PathBuf;
use std::ptr;
use windows_sys::Win32::Foundation::LocalFree;
use windows_sys::Win32::Security::Cryptography::{CryptProtectData, CryptUnprotectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB};

fn store_dir() -> Result<PathBuf> {
    let base = std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("USERPROFILE").map(|p| PathBuf::from(p).join("AppData").join("Roaming")))
        .ok_or_else(|| KratosError::Backend("APPDATA is not set; cannot locate the per-user secret store".into()))?;
    Ok(base.join("Kratos").join("secrets"))
}

/// Current file for a secret name.
fn blob_path(name: &str) -> Result<PathBuf> {
    let stem = secret_file_stem(name).ok_or_else(|| KratosError::Denied("secret name is empty or too long".into()))?;
    Ok(store_dir()?.join(format!("{stem}.bin")))
}

/// File an older version would have used, when it differs from the current one.
fn legacy_path(name: &str) -> Option<PathBuf> {
    let legacy = store_dir().ok()?.join(format!("{}.bin", legacy_secret_stem(name)?));
    (blob_path(name).ok()? != legacy).then_some(legacy)
}

/// Overwrite a buffer in place so the plaintext does not linger in memory.
fn wipe(buf: &mut [u8]) {
    for byte in buf.iter_mut() {
        // SAFETY: `byte` is a valid, aligned, uniquely borrowed u8.
        unsafe { ptr::write_volatile(byte, 0) };
    }
    std::sync::atomic::compiler_fence(std::sync::atomic::Ordering::SeqCst);
}

fn protect(plain: &[u8]) -> Result<Vec<u8>> {
    let input = CRYPT_INTEGER_BLOB { cbData: plain.len() as u32, pbData: plain.as_ptr() as *mut u8 };
    let mut output = CRYPT_INTEGER_BLOB { cbData: 0, pbData: ptr::null_mut() };
    // SAFETY: `input` points to `plain` for the duration of the call; DPAPI allocates `output.pbData`.
    let ok =
        unsafe { CryptProtectData(&input, ptr::null(), ptr::null(), ptr::null(), ptr::null(), CRYPTPROTECT_UI_FORBIDDEN, &mut output) };
    if ok == 0 {
        return Err(KratosError::Backend(format!("CryptProtectData failed: {}", std::io::Error::last_os_error())));
    }
    // SAFETY: on success DPAPI returns a LocalAlloc'd buffer of `output.cbData` bytes.
    let bytes = unsafe { std::slice::from_raw_parts(output.pbData, output.cbData as usize) }.to_vec();
    // SAFETY: frees the DPAPI-allocated output buffer.
    unsafe { LocalFree(output.pbData as _) };
    Ok(bytes)
}

fn unprotect(blob: &[u8]) -> Result<Vec<u8>> {
    let input = CRYPT_INTEGER_BLOB { cbData: blob.len() as u32, pbData: blob.as_ptr() as *mut u8 };
    let mut output = CRYPT_INTEGER_BLOB { cbData: 0, pbData: ptr::null_mut() };
    // SAFETY: `input` points to `blob` for the duration of the call; DPAPI allocates `output.pbData`.
    let ok = unsafe {
        CryptUnprotectData(&input, ptr::null_mut(), ptr::null(), ptr::null(), ptr::null(), CRYPTPROTECT_UI_FORBIDDEN, &mut output)
    };
    if ok == 0 {
        return Err(KratosError::Backend(format!(
            "CryptUnprotectData failed (the secret belongs to another Windows user or is corrupt): {}",
            std::io::Error::last_os_error()
        )));
    }
    // SAFETY: on success DPAPI returns a LocalAlloc'd buffer of `output.cbData` bytes.
    let plain = unsafe { std::slice::from_raw_parts_mut(output.pbData, output.cbData as usize) };
    let bytes = plain.to_vec();
    wipe(plain);
    // SAFETY: frees the DPAPI-allocated output buffer after its contents were wiped.
    unsafe { LocalFree(output.pbData as _) };
    Ok(bytes)
}

/// Encrypt `value` for the current user and store it under `name`.
pub fn store(name: &str, value: &str) -> Result<String> {
    let path = blob_path(name)?;
    let mut plain = value.as_bytes().to_vec();
    let blob = protect(&plain);
    wipe(&mut plain);
    let blob = blob?;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| KratosError::Backend(format!("cannot create {}: {e}", dir.display())))?;
    }
    std::fs::write(&path, &blob).map_err(|e| KratosError::Backend(format!("cannot write {}: {e}", path.display())))?;
    // The new file supersedes any blob stored under the legacy name.
    if let Some(legacy) = legacy_path(name) {
        let _ = std::fs::remove_file(legacy);
    }
    Ok(format!("secret `{name}` stored with DPAPI ({} bytes)", blob.len()))
}

/// Decrypt the stored secret `name`. Fails cleanly if nothing is stored.
pub fn load(name: &str) -> Result<String> {
    let path = blob_path(name)?;
    let blob = match std::fs::read(&path) {
        Ok(blob) => blob,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => match legacy_path(name).map(std::fs::read) {
            Some(Ok(blob)) => blob,
            _ => return Err(KratosError::Other(format!("no DPAPI secret is stored as `{name}`"))),
        },
        Err(e) => return Err(KratosError::Backend(format!("cannot read {}: {e}", path.display()))),
    };
    let mut plain = unprotect(&blob)?;
    let text = String::from_utf8_lossy(&plain).to_string();
    wipe(&mut plain);
    Ok(text)
}

/// Delete the stored secret `name` (no error if it was never stored).
pub fn remove(name: &str) -> Result<String> {
    let path = blob_path(name)?;
    let mut removed = false;
    for p in std::iter::once(path).chain(legacy_path(name)) {
        match std::fs::remove_file(&p) {
            Ok(()) => removed = true,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(KratosError::Backend(format!("cannot delete {}: {e}", p.display()))),
        }
    }
    Ok(if removed { format!("secret `{name}` removed") } else { format!("secret `{name}` was not stored") })
}

/// Encrypt arbitrary bytes for the current Windows user (the voice lock voiceprint).
pub fn protect_bytes(plain: &[u8]) -> Result<Vec<u8>> {
    protect(plain)
}

/// Decrypt bytes sealed by [`protect_bytes`] for this user.
pub fn unprotect_bytes(blob: &[u8]) -> Result<Vec<u8>> {
    unprotect(blob)
}

/// True when the per-user store directory can be resolved (used by `doctor`).
pub fn available() -> bool {
    store_dir().is_ok()
}
