//! The protected copy: the only `kratos.exe` that is ever started as
//! administrator without a prompt.
//!
//! The installed `kratos.exe` belongs to the user, so any program of that
//! user can replace it. Full access therefore starts a copy in
//! `%ProgramFiles%\KRATOS Full Access`, a folder only administrators can
//! change. The copy is made while the user's approval is running elevated, from
//! the very file that approval started, and stays what it is: an update of
//! KRATOS does not touch it until the next approval.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// The folder below Program Files.
pub const FOLDER: &str = "KRATOS Full Access";
/// The program in it.
const EXE: &str = "kratos.exe";
/// Where the copy came from: the installed `kratos.exe`, then its version. The uninstaller reads line one.
const ORIGIN: &str = "origin.txt";

/// `C:\Program Files\KRATOS Full Access`.
pub fn folder() -> Option<PathBuf> {
    static ONCE: OnceLock<Option<PathBuf>> = OnceLock::new();
    ONCE.get_or_init(|| imp::program_files().map(|p| p.join(FOLDER))).clone()
}

/// The protected `kratos.exe`, present or not.
pub fn exe() -> Option<PathBuf> {
    folder().map(|f| f.join(EXE))
}

/// Whether this process runs from the protected copy.
pub fn is_this_process() -> bool {
    static ONCE: OnceLock<bool> = OnceLock::new();
    *ONCE.get_or_init(|| match (std::env::current_exe(), exe()) {
        (Ok(own), Some(copy)) => same_path(&own.display().to_string(), &copy.display().to_string()),
        _ => false,
    })
}

/// Two spellings of one Windows path. Characters outside ASCII are skipped:
/// console tools print them in a code page we do not know.
pub fn same_path(a: &str, b: &str) -> bool {
    let plain = |s: &str| -> String {
        let s = s.trim().trim_matches('"');
        s.chars().filter(char::is_ascii).map(|c| if c == '/' { '\\' } else { c.to_ascii_lowercase() }).filter(|c| *c != '?').collect()
    };
    let (a, b) = (plain(a), plain(b));
    !a.is_empty() && a == b
}

/// What `origin.txt` says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Origin {
    pub exe: PathBuf,
    pub version: String,
}

fn origin_text(origin: &Origin) -> String {
    // the byte order mark tells the uninstaller that this is UTF-8
    format!("\u{feff}{}\r\n{}\r\n", origin.exe.display(), origin.version)
}

fn parse_origin(text: &str) -> Option<Origin> {
    let mut lines = text.trim_start_matches('\u{feff}').lines().map(str::trim);
    let exe = lines.next().filter(|l| !l.is_empty())?;
    Some(Origin { exe: PathBuf::from(exe), version: lines.next().unwrap_or_default().to_string() })
}

/// Where the protected copy came from.
pub fn origin() -> Option<Origin> {
    parse_origin(&std::fs::read_to_string(folder()?.join(ORIGIN)).ok()?)
}

/// The same file content.
pub fn same_build(a: &Path, b: &Path) -> bool {
    use std::io::Read;
    let open = |p: &Path| std::fs::File::open(p).and_then(|f| Ok((f.metadata()?.len(), f)));
    let (Ok((len_a, mut a)), Ok((len_b, mut b))) = (open(a), open(b)) else { return false };
    if len_a != len_b {
        return false;
    }
    let (mut x, mut y) = (vec![0u8; 1 << 16], vec![0u8; 1 << 16]);
    let mut left = len_a;
    while left > 0 {
        let n = left.min(x.len() as u64) as usize;
        if a.read_exact(&mut x[..n]).is_err() || b.read_exact(&mut y[..n]).is_err() || x[..n] != y[..n] {
            return false;
        }
        left -= n as u64;
    }
    true
}

/// The first link (junction, symbolic link or mounted folder) on the way to `path`.
pub fn link_on_the_way(path: &Path) -> Option<PathBuf> {
    path.ancestors().find(|p| std::fs::symlink_metadata(p).is_ok_and(|m| m.file_type().is_symlink())).map(Path::to_path_buf)
}

// ---------------------------------------------------------------------------
// Who can change it
// ---------------------------------------------------------------------------

/// One entry of an access list.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Ace {
    allow: bool,
    /// Only a template for things created inside; says nothing about the object itself.
    inherit_only: bool,
    mask: u32,
    sid: String,
}

/// Owner and access list of a file or folder; no list means everybody may do everything.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Security {
    owner: String,
    dacl: Option<Vec<Ace>>,
}

/// SYSTEM, Administrators and the Windows installer service. Whoever acts as one of them already is administrator.
const ADMINISTRATORS: [&str; 3] = ["S-1-5-18", "S-1-5-32-544", "S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464"];

const DELETE: u32 = 0x1_0000;
const WRITE_DAC: u32 = 0x4_0000;
const WRITE_OWNER: u32 = 0x8_0000;
const GENERIC_ALL: u32 = 0x1000_0000;
const GENERIC_WRITE: u32 = 0x4000_0000;
const FILE_DELETE_CHILD: u32 = 0x40;
/// Write or add a file, append or add a folder, and write either kind of attributes.
const FILE_WRITE_ANY: u32 = 0x2 | 0x4 | 0x10 | 0x100;

/// Enough to put something else in the place of a folder below.
const REPLACE: u32 = DELETE | FILE_DELETE_CHILD | WRITE_DAC | WRITE_OWNER | GENERIC_ALL;
/// Any change at all.
const CHANGE: u32 = REPLACE | GENERIC_WRITE | FILE_WRITE_ANY;

/// The first account outside [`ADMINISTRATORS`] that has one of `rights`.
/// Deny entries are ignored: they can only make this stricter than Windows.
fn others_with(security: &Security, rights: u32) -> Option<&str> {
    let outsider = |sid: &str| !ADMINISTRATORS.contains(&sid);
    // an owner can always rewrite the access list
    if outsider(&security.owner) {
        return Some(&security.owner);
    }
    let Some(dacl) = &security.dacl else { return Some("S-1-1-0") };
    dacl.iter().find(|a| a.allow && !a.inherit_only && a.mask & rights != 0 && outsider(&a.sid)).map(|a| a.sid.as_str())
}

/// `Ok` when only administrators can change the protected copy or put something in its place.
pub fn trusted() -> Result<(), String> {
    let folder = folder().ok_or("Windows did not name the Program Files folder")?;
    let exe = folder.join(EXE);
    if let Some(link) = link_on_the_way(&exe) {
        return Err(format!("{} is a link", link.display()));
    }
    let checks = [(exe.as_path(), CHANGE), (folder.as_path(), CHANGE)].into_iter();
    for (path, rights) in checks.chain(folder.ancestors().skip(1).map(|p| (p, REPLACE))) {
        let security = imp::security(path).map_err(|e| format!("the rights of {} cannot be read: {e}", path.display()))?;
        if let Some(sid) = others_with(&security, rights) {
            tracing::warn!("{} can be changed by {sid}", path.display());
            return Err(format!("other programs can change {}", path.display()));
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Making and removing it (elevated only)
// ---------------------------------------------------------------------------

/// Copy the running program into the protected folder. `home` is recorded as its origin.
pub fn install(home: &Path) -> Result<PathBuf, String> {
    let folder = folder().ok_or("Windows did not name the Program Files folder")?;
    let program = imp::running_program().map_err(|e| format!("reading the running kratos.exe: {e}"))?;
    let made = || -> std::io::Result<()> {
        match std::fs::create_dir(&folder) {
            Err(e) if e.kind() != std::io::ErrorKind::AlreadyExists => return Err(e),
            _ => {}
        }
        imp::protect(&folder, true)?;
        clear(&folder, |name| name.ends_with(".old") || name.ends_with(".new"));
        let origin = Origin { exe: home.to_path_buf(), version: env!("CARGO_PKG_VERSION").into() };
        put(&folder, EXE, &program)?;
        put(&folder, ORIGIN, origin_text(&origin).as_bytes())
    };
    made().map_err(|e| format!("writing {}: {e}", folder.display()))?;
    trusted()?;
    Ok(folder.join(EXE))
}

/// Write `name` completely, then put it in place. A program that is running steps aside.
fn put(folder: &Path, name: &str, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let (fresh, target) = (folder.join(format!("{name}.new")), folder.join(name));
    let mut file = std::fs::File::create(&fresh)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    drop(file);
    imp::protect(&fresh, false)?;
    if std::fs::rename(&fresh, &target).is_err() {
        set_aside(&target)?;
        std::fs::rename(&fresh, &target)?;
    }
    Ok(())
}

/// Rename a program that is still running out of the way; Windows deletes it at the next restart.
fn set_aside(path: &Path) -> std::io::Result<()> {
    let aside = path.with_extension(format!("{}.old", kratos_core::unix_ms()));
    std::fs::rename(path, &aside)?;
    imp::delete_at_restart(&aside);
    Ok(())
}

/// Delete the files in `folder` whose lower-case name matches; those that are in use step aside.
fn clear(folder: &Path, matches: impl Fn(&str) -> bool) {
    for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
        let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
        if matches(&name) && std::fs::remove_file(entry.path()).is_err() && !name.ends_with(".old") {
            if let Err(e) = set_aside(&entry.path()) {
                tracing::warn!("{} stays: {e}", entry.path().display());
            }
        }
    }
}

/// Remove the copy and its folder. What is still running goes at the next restart.
pub fn remove() -> Result<(), String> {
    let Some(folder) = folder().filter(|f| f.exists()) else { return Ok(()) };
    if let Some(link) = link_on_the_way(&folder) {
        return Err(format!("{} is a link; nothing behind it was removed", link.display()));
    }
    clear(&folder, |name| name == EXE || name == ORIGIN || name.ends_with(".old") || name.ends_with(".new"));
    if std::fs::remove_dir(&folder).is_err() {
        // works only once the folder is empty, so a copy made before the restart is safe
        imp::delete_at_restart(&folder);
    }
    if folder.join(EXE).exists() {
        return Err(format!("{} could not be removed", folder.join(EXE).display()));
    }
    Ok(())
}

/// Write `bytes` to a new file only administrators can change, hand its path to `f`, remove it.
pub fn with_protected_file<R>(name: &str, bytes: &[u8], f: impl FnOnce(&Path) -> R) -> std::io::Result<R> {
    let folder = folder().ok_or_else(|| std::io::Error::other("Windows did not name the Program Files folder"))?;
    put(&folder, name, bytes)?;
    let path = folder.join(name);
    let result = f(&path);
    let _ = std::fs::remove_file(&path);
    Ok(result)
}

#[cfg(windows)]
mod imp {
    use super::{Ace, Security};
    use std::io::{self, Read};
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::fs::OpenOptionsExt;
    use std::path::{Path, PathBuf};
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Authorization::{
        ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, GetNamedSecurityInfoW, SetNamedSecurityInfoW,
        SDDL_REVISION_1, SE_FILE_OBJECT,
    };
    use windows_sys::Win32::Security::{
        GetAce, GetSecurityDescriptorDacl, GetSecurityDescriptorOwner, ACCESS_ALLOWED_ACE, ACE_HEADER, ACL, DACL_SECURITY_INFORMATION,
        INHERIT_ONLY_ACE, OWNER_SECURITY_INFORMATION, PROTECTED_DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID,
    };
    use windows_sys::Win32::Storage::FileSystem::{MoveFileExW, FILE_SHARE_READ, MOVEFILE_DELAY_UNTIL_REBOOT};
    use windows_sys::Win32::System::Com::CoTaskMemFree;
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::System::ProcessStatus::K32GetMappedFileNameW;
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    use windows_sys::Win32::UI::Shell::{FOLDERID_ProgramFiles, SHGetKnownFolderPath};

    /// Administrators and SYSTEM may do everything, users may read and start. Nothing comes from the parent.
    const FOLDER_RIGHTS: &str = "O:BAG:BAD:P(A;OICI;FA;;;BA)(A;OICI;FA;;;SY)(A;OICI;FRFX;;;BU)";
    const FILE_RIGHTS: &str = "O:BAG:BAD:P(A;;FA;;;BA)(A;;FA;;;SY)(A;;FRFX;;;BU)";

    fn wide(path: &Path) -> Vec<u16> {
        path.as_os_str().encode_wide().chain(std::iter::once(0)).collect()
    }

    fn check(error: u32) -> io::Result<()> {
        if error == 0 {
            Ok(())
        } else {
            Err(io::Error::from_raw_os_error(error as i32))
        }
    }

    /// A security descriptor Windows allocated.
    struct Descriptor(PSECURITY_DESCRIPTOR);

    impl Drop for Descriptor {
        fn drop(&mut self) {
            // SAFETY: allocated by an API documented to be freed with LocalFree, once.
            unsafe { LocalFree(self.0) };
        }
    }

    /// Program Files as Windows knows it; the environment of this process can be edited by others.
    pub fn program_files() -> Option<PathBuf> {
        let mut raw: *mut u16 = std::ptr::null_mut();
        // SAFETY: a constant folder id, no token; the string is freed below in every case.
        let hr = unsafe { SHGetKnownFolderPath(&FOLDERID_ProgramFiles, 0, std::ptr::null_mut(), &mut raw) };
        let path = (hr >= 0 && !raw.is_null()).then(|| {
            // SAFETY: on success `raw` is a NUL-terminated string.
            unsafe {
                let len = (0..).take_while(|&i| *raw.add(i) != 0).count();
                PathBuf::from(String::from_utf16_lossy(std::slice::from_raw_parts(raw, len)))
            }
        });
        // SAFETY: documented to be freed by the caller; null is allowed.
        unsafe { CoTaskMemFree(raw.cast()) };
        path
    }

    fn sid_text(sid: PSID) -> io::Result<String> {
        let mut text: *mut u16 = std::ptr::null_mut();
        // SAFETY: `sid` points into a live security descriptor.
        if unsafe { ConvertSidToStringSidW(sid, &mut text) } == 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: on success `text` is a NUL-terminated string, freed once here.
        unsafe {
            let len = (0..).take_while(|&i| *text.add(i) != 0).count();
            let owned = String::from_utf16_lossy(std::slice::from_raw_parts(text, len));
            LocalFree(text.cast());
            Ok(owned)
        }
    }

    pub fn security(path: &Path) -> io::Result<Security> {
        let name = wide(path);
        let (mut owner, mut dacl): (PSID, *mut ACL) = (std::ptr::null_mut(), std::ptr::null_mut());
        let mut raw: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
        // SAFETY: a NUL-terminated path; owner and list point into the descriptor owned below.
        check(unsafe {
            GetNamedSecurityInfoW(
                name.as_ptr(),
                SE_FILE_OBJECT,
                OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
                &mut owner,
                std::ptr::null_mut(),
                &mut dacl,
                std::ptr::null_mut(),
                &mut raw,
            )
        })?;
        let _descriptor = Descriptor(raw);
        let owner = sid_text(owner)?;
        if dacl.is_null() {
            return Ok(Security { owner, dacl: None });
        }
        let mut entries = Vec::new();
        // SAFETY: `dacl` is a valid list for as long as the descriptor lives.
        for i in 0..u32::from(unsafe { (*dacl).AceCount }) {
            let mut entry: *mut core::ffi::c_void = std::ptr::null_mut();
            // SAFETY: the index is below the entry count.
            if unsafe { GetAce(dacl, i, &mut entry) } == 0 {
                return Err(io::Error::last_os_error());
            }
            // SAFETY: every entry starts with this header.
            let header = unsafe { *entry.cast::<ACE_HEADER>() };
            let inherit_only = u32::from(header.AceFlags) & INHERIT_ONLY_ACE != 0;
            entries.push(match header.AceType {
                // allowed, and allowed under a condition: the same layout
                0 | 9 => {
                    let ace = entry.cast::<ACCESS_ALLOWED_ACE>();
                    // SAFETY: these entry types have this layout; the SID starts at SidStart.
                    let (mask, sid) = unsafe { ((*ace).Mask, sid_text((&raw mut (*ace).SidStart).cast())?) };
                    Ace { allow: true, inherit_only, mask, sid }
                }
                // denied
                1 | 6 | 10 | 12 => Ace { allow: false, inherit_only, mask: 0, sid: String::new() },
                // anything else: assume the worst
                other => Ace { allow: true, inherit_only, mask: u32::MAX, sid: format!("entry type {other}") },
            });
        }
        Ok(Security { owner, dacl: Some(entries) })
    }

    pub fn protect(path: &Path, folder: bool) -> io::Result<()> {
        let rights = wide(Path::new(if folder { FOLDER_RIGHTS } else { FILE_RIGHTS }));
        let mut raw: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
        // SAFETY: a NUL-terminated constant; the descriptor is owned below.
        if unsafe { ConvertStringSecurityDescriptorToSecurityDescriptorW(rights.as_ptr(), SDDL_REVISION_1, &mut raw, std::ptr::null_mut()) }
            == 0
        {
            return Err(io::Error::last_os_error());
        }
        let descriptor = Descriptor(raw);
        let (mut owner, mut dacl): (PSID, *mut ACL) = (std::ptr::null_mut(), std::ptr::null_mut());
        let (mut present, mut defaulted) = (0, 0);
        // SAFETY: the descriptor is valid and outlives owner and list, which point into it.
        let read = unsafe {
            GetSecurityDescriptorOwner(descriptor.0, &mut owner, &mut defaulted) != 0
                && GetSecurityDescriptorDacl(descriptor.0, &mut present, &mut dacl, &mut defaulted) != 0
        };
        if !read {
            return Err(io::Error::last_os_error());
        }
        let name = wide(path);
        // SAFETY: a NUL-terminated path; owner and list are alive until `descriptor` drops.
        check(unsafe {
            SetNamedSecurityInfoW(
                name.as_ptr(),
                SE_FILE_OBJECT,
                OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
                owner,
                std::ptr::null_mut(),
                dacl,
                std::ptr::null_mut(),
            )
        })
    }

    /// Current name (`\Device\HarddiskVolume3\…`) of the file this program was started from. It follows a rename.
    fn image_name() -> io::Result<String> {
        let mut buf = vec![0u16; 32_768];
        // SAFETY: the address of our own main module; the buffer length is passed.
        let n = unsafe {
            K32GetMappedFileNameW(GetCurrentProcess(), GetModuleHandleW(std::ptr::null()).cast(), buf.as_mut_ptr(), buf.len() as u32)
        } as usize;
        if n == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(String::from_utf16_lossy(&buf[..n]))
    }

    /// Content of the file this program was started from: what the user approved, even if another
    /// program has put a different kratos.exe in its place since.
    pub fn running_program() -> io::Result<Vec<u8>> {
        let name = image_name()?;
        // without the right to delete or write shared, nobody can swap the file while it is open
        let mut file = std::fs::OpenOptions::new().read(true).share_mode(FILE_SHARE_READ).open(format!(r"\\?\GLOBALROOT{name}"))?;
        if image_name()? != name {
            return Err(io::Error::other("the program file was moved while it was being read"));
        }
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes)?;
        Ok(bytes)
    }

    pub fn delete_at_restart(path: &Path) {
        let name = wide(path);
        // SAFETY: a NUL-terminated path; a null target means "delete".
        if unsafe { MoveFileExW(name.as_ptr(), std::ptr::null(), MOVEFILE_DELAY_UNTIL_REBOOT) } == 0 {
            tracing::warn!("{} stays: {}", path.display(), io::Error::last_os_error());
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        /// Set for the copy of this test program that [`a_swapped_program_file_is_not_copied`] starts.
        const PROBE: &str = "KRATOS_IMAGE_PROBE";

        #[test]
        fn a_swapped_program_file_is_not_copied() {
            if let Some(expected) = std::env::var_os(PROBE) {
                let own = std::env::current_exe().unwrap();
                std::fs::rename(&own, own.with_extension("moved")).unwrap();
                std::fs::write(&own, "something else").unwrap();
                let read = running_program().unwrap();
                assert!(read == std::fs::read(expected).unwrap(), "read {} bytes of another file", read.len());
                return;
            }
            let dir = tempfile::tempdir().unwrap();
            let original = std::env::current_exe().unwrap();
            let copy = dir.path().join("program.exe");
            std::fs::copy(&original, &copy).unwrap();
            let run = std::process::Command::new(&copy)
                .args(["--exact", "fullaccess::copy::imp::tests::a_swapped_program_file_is_not_copied"])
                .env(PROBE, &original)
                .output()
                .unwrap();
            assert!(run.status.success(), "{}{}", String::from_utf8_lossy(&run.stdout), String::from_utf8_lossy(&run.stderr));
        }

        #[test]
        fn windows_folders_are_protected_and_ours_are_not() {
            let programs = program_files().unwrap();
            assert!(programs.is_dir());
            assert_eq!(super::super::others_with(&security(&programs).unwrap(), super::super::REPLACE), None);
            let dir = tempfile::tempdir().unwrap();
            let own = security(dir.path()).unwrap();
            assert!(super::super::others_with(&own, super::super::CHANGE).is_some(), "{own:?}");
        }
    }
}

#[cfg(not(windows))]
mod imp {
    use super::Security;
    use std::io;
    use std::path::{Path, PathBuf};

    fn unsupported<T>() -> io::Result<T> {
        Err(io::Error::new(io::ErrorKind::Unsupported, "full access is a Windows feature"))
    }
    pub fn program_files() -> Option<PathBuf> {
        None
    }
    pub fn security(_path: &Path) -> io::Result<Security> {
        unsupported()
    }
    pub fn protect(_path: &Path, _folder: bool) -> io::Result<()> {
        unsupported()
    }
    pub fn running_program() -> io::Result<Vec<u8>> {
        unsupported()
    }
    pub fn delete_at_restart(_path: &Path) {}
}

#[cfg(test)]
mod tests {
    use super::*;

    const ADMINS: &str = "S-1-5-32-544";
    const USERS: &str = "S-1-5-32-545";
    const SOMEONE: &str = "S-1-5-21-1-2-3-1001";
    const READ_AND_START: u32 = 0x12_00A9;

    fn allow(sid: &str, mask: u32) -> Ace {
        Ace { allow: true, inherit_only: false, mask, sid: sid.into() }
    }

    fn owned_by(owner: &str, dacl: Vec<Ace>) -> Security {
        Security { owner: owner.into(), dacl: Some(dacl) }
    }

    #[test]
    fn only_administrators_may_change_the_copy() {
        let ours = vec![allow(ADMINS, 0x1F_01FF), allow("S-1-5-18", 0x1F_01FF), allow(USERS, READ_AND_START)];
        assert_eq!(others_with(&owned_by(ADMINS, ours.clone()), CHANGE), None);
        assert_eq!(others_with(&owned_by(SOMEONE, ours.clone()), CHANGE), Some(SOMEONE), "an owner can rewrite the list");
        assert_eq!(others_with(&Security { owner: ADMINS.into(), dacl: None }, CHANGE), Some("S-1-1-0"), "no list = everybody");
        for right in [0x2, 0x4, 0x10, 0x40, 0x100, DELETE, WRITE_DAC, WRITE_OWNER, GENERIC_WRITE, GENERIC_ALL] {
            let mut list = ours.clone();
            list.push(allow(USERS, READ_AND_START | right));
            assert_eq!(others_with(&owned_by(ADMINS, list), CHANGE), Some(USERS), "{right:#x}");
        }
    }

    #[test]
    fn templates_and_deny_entries_do_not_count_as_rights() {
        let template = Ace { inherit_only: true, ..allow("S-1-3-0", GENERIC_ALL) };
        let denied = Ace { allow: false, ..allow(USERS, GENERIC_ALL) };
        assert_eq!(others_with(&owned_by(ADMINS, vec![template, denied]), CHANGE), None);
    }

    #[test]
    fn a_drive_where_users_may_add_folders_is_fine_but_one_they_may_delete_in_is_not() {
        // C:\ as Windows sets it up: signed-in users may create folders
        let drive = |mask| owned_by(ADMINISTRATORS[2], vec![allow(ADMINS, 0x1F_01FF), allow("S-1-5-11", mask)]);
        assert_eq!(others_with(&drive(0x4), REPLACE), None);
        assert_eq!(others_with(&drive(0x4 | FILE_DELETE_CHILD), REPLACE), Some("S-1-5-11"));
    }

    #[test]
    fn paths_are_compared_the_way_windows_does() {
        assert!(same_path(r"C:\Program Files\KRATOS Full Access\kratos.exe", r#""c:/program files/kratos full access/KRATOS.EXE""#));
        assert!(!same_path(r"C:\Program Files\KRATOS Full Access\kratos.exe", r"C:\Users\me\kratos.exe"));
        assert!(same_path("C:\\Users\\J\u{f6}rg\\kratos.exe", "C:\\Users\\J\u{fffd}rg\\kratos.exe"), "unknown code page");
        assert!(!same_path("", ""));
    }

    #[test]
    fn the_origin_survives_a_round_trip() {
        let origin = Origin { exe: PathBuf::from("C:\\Users\\J\u{f6}rg\\KRATOS\\kratos.exe"), version: "1.2.3".into() };
        assert_eq!(parse_origin(&origin_text(&origin)), Some(origin));
        assert_eq!(parse_origin("\u{feff}\r\n"), None);
    }

    #[test]
    fn builds_are_told_apart_by_content() {
        let dir = tempfile::tempdir().unwrap();
        let file = |name: &str, bytes: &[u8]| {
            let path = dir.path().join(name);
            std::fs::write(&path, bytes).unwrap();
            path
        };
        let long = vec![7u8; 200_000];
        let mut changed = long.clone();
        changed[199_999] = 8;
        let a = file("a", &long);
        assert!(same_build(&a, &file("b", &long)));
        assert!(!same_build(&a, &file("c", &changed)));
        assert!(!same_build(&a, &file("d", &long[1..])));
        assert!(!same_build(&a, &dir.path().join("missing")));
    }
}
