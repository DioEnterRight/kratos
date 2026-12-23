// Build script for both Windows binaries of the workspace — `kratos.exe`
// (package `kratos-app`) and the console launcher `kratos.com` (package
// `kratos-console`, whose build.rs is `include!("../kratos-app/build.rs")`;
// that is why this file uses plain `//` comments: an included file may not
// carry inner doc comments). It embeds the Win32 resources that Explorer,
// the taskbar and the Windows loader read straight out of the executable:
//
// * `RT_ICON` + `RT_GROUP_ICON` 1 — the KRATOS emblem from
//   `crates/kratos-app/assets/kratos.ico` (16–128 px DIB frames incl. the 125 %/150 % sizes, plus a
//   256 px PNG frame), the same icon in both binaries.
// * `RT_VERSION` 1 — file/product version from `CARGO_PKG_VERSION` (the
//   workspace version), with a per-binary description and original file
//   name (Properties → Details, the process name Task Manager shows).
// * `RT_MANIFEST` 1 — `asInvoker`, Common Controls v6, Windows 10/11
//   `supportedOS`, Per-Monitor-V2 DPI awareness, long paths and the UTF-8
//   code page. No `consoleAllocationPolicy`: kratos.exe is a GUI-subsystem
//   program (`#![windows_subsystem = "windows"]`, so a double-click never
//   shows a console on any Windows version) and kratos.com must get a
//   console when Explorer starts it.
//
// The `.res` file is written by hand; the format is small and documented, so
// no extra crates are needed.
//
// * MSVC: `link.exe` / `lld-link` take the `.res` directly; `/MANIFEST:NO`
//   stops the linker from generating a second, conflicting manifest.
// * GNU: the `.res` is converted to a COFF object by `windres` (`$WINDRES`,
//   then `<arch>-w64-mingw32-windres`, `windres`, `llvm-windres`). rustup's
//   self-contained MinGW ships no `windres`, so when none is installed the
//   built-in COFF writer below produces the same object.
// * Other targets: nothing happens. `KRATOS_NO_RESOURCES=1` skips the step.
//
// The tests at the bottom run with
// `rustc --edition 2021 --test crates/kratos-app/build.rs -o build-tests && ./build-tests`.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

const RT_ICON: u16 = 3;
const RT_GROUP_ICON: u16 = 14;
const RT_VERSION: u16 = 16;
const RT_MANIFEST: u16 = 24;

/// en-US; the string table key and the `Translation` value must agree.
const LANG_EN_US: u16 = 0x0409;
/// Code page 1200 (UTF-16LE) for the version string table.
const CODEPAGE_UTF16: u16 = 0x04B0;

// Memory flags `rc.exe` writes (ignored by Win32, kept for fidelity).
const MOVEABLE: u16 = 0x0010;
const PURE: u16 = 0x0020;
const DISCARDABLE: u16 = 0x1000;

/// One entry of a `.res` file. Types and names are numeric ordinals.
#[derive(Clone, Debug, PartialEq)]
struct Resource {
    kind: u16,
    id: u16,
    language: u16,
    memory_flags: u16,
    data: Vec<u8>,
}

/// One frame of an `.ico` file, ready to become an `RT_ICON` resource.
#[derive(Clone, Debug, PartialEq)]
struct IconImage {
    /// Width in pixels; 0 means 256.
    width: u8,
    /// Height in pixels; 0 means 256.
    height: u8,
    color_count: u8,
    planes: u16,
    bit_count: u16,
    /// The DIB (header + XOR + AND mask) or PNG bytes, stored verbatim.
    data: Vec<u8>,
}

/// Resources sharing one name (id), keyed by that id.
type NameGroup<'a> = (u16, Vec<&'a Resource>);
/// Resources sharing one type, keyed by that type.
type TypeGroup<'a> = (u16, Vec<NameGroup<'a>>);

/// Everything `RT_VERSION` and the manifest identity need.
#[derive(Clone, Debug)]
struct VersionSpec {
    /// major, minor, patch, build.
    parts: [u16; 4],
    debug: bool,
    prerelease: bool,
    strings: Vec<(&'static str, String)>,
}

/// What differs between the two Windows binaries this script describes.
#[derive(Clone, Debug, PartialEq)]
struct BinarySpec {
    /// `FileDescription` in the version resource.
    description: &'static str,
    /// `OriginalFilename`: the name the binary ships under.
    original_filename: &'static str,
    /// `InternalName`.
    internal_name: &'static str,
    /// `Comments`.
    comments: &'static str,
    /// `assemblyIdentity` name in the manifest.
    assembly_name: &'static str,
    /// `<description>` in the manifest.
    manifest_description: &'static str,
    /// The icon, relative to the package's manifest directory.
    icon: &'static str,
}

/// The binary a cargo package produces, by package name.
fn binary_spec(package: &str) -> Option<BinarySpec> {
    match package {
        "kratos-app" => Some(BinarySpec {
            description: "KRATOS",
            original_filename: "kratos.exe",
            internal_name: "kratos",
            comments: "Native Windows 11 desktop AI assistant with a holographic Liquid Glass HUD",
            assembly_name: "Kratos.Desktop.Assistant",
            manifest_description: "KRATOS desktop assistant",
            icon: "assets/kratos.ico",
        }),
        "kratos-console" => Some(BinarySpec {
            description: "KRATOS console launcher",
            original_filename: "kratos.com",
            internal_name: "kratos-console",
            comments: "Runs kratos.exe for shells: same arguments, inherited console, exit code passed through",
            assembly_name: "Kratos.Console.Launcher",
            manifest_description: "KRATOS console launcher (kratos.com)",
            icon: "../kratos-app/assets/kratos.ico",
        }),
        _ => None,
    }
}

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-env-changed=WINDRES");
    println!("cargo:rerun-if-env-changed=KRATOS_NO_RESOURCES");
    let package = env::var("CARGO_PKG_NAME").unwrap_or_default();
    let Some(binary) = binary_spec(&package) else {
        panic!("build.rs knows no Windows resources for package `{package}`; add it to binary_spec()");
    };
    println!("cargo:rerun-if-changed={}", binary.icon);

    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    if env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
        // Imported DLLs come from System32 only (LOAD_LIBRARY_SEARCH_SYSTEM32), never from the
        // folder of the program: other programs can write there, and `kratos full-access on` runs
        // from it as administrator.
        println!("cargo:rustc-link-arg-bins=/DEPENDENTLOADFLAG:0x800");
    }
    if env::var("KRATOS_NO_RESOURCES").is_ok_and(|v| !v.is_empty() && v != "0") {
        println!("cargo:warning=KRATOS_NO_RESOURCES is set: {} is built without icon, version info and manifest", binary.original_filename);
        return;
    }
    let out_dir = PathBuf::from(env::var_os("OUT_DIR").expect("cargo sets OUT_DIR for build scripts"));
    let manifest_dir = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").expect("cargo sets CARGO_MANIFEST_DIR"));
    let arch = env::var("CARGO_CFG_TARGET_ARCH").unwrap_or_else(|_| "x86_64".to_owned());
    let target_env = env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();

    let version = version_from_env(&binary);
    let mut resources = Vec::new();
    let icon_path = manifest_dir.join(binary.icon);
    match fs::read(&icon_path).map_err(|e| e.to_string()).and_then(|bytes| parse_ico(&bytes)) {
        Ok(images) => resources.extend(icon_resources(&images, 1, 1)),
        Err(err) => println!("cargo:warning=app icon not embedded ({}): {err}", icon_path.display()),
    }
    resources.push(Resource { kind: RT_VERSION, id: 1, language: LANG_EN_US, memory_flags: MOVEABLE | PURE, data: version_info(&version) });
    let manifest = app_manifest(&binary, &version, manifest_arch(&arch));
    write_file(&out_dir.join(format!("{}.manifest", binary.original_filename)), manifest.as_bytes());
    resources.push(Resource { kind: RT_MANIFEST, id: 1, language: LANG_EN_US, memory_flags: MOVEABLE | PURE, data: manifest.into_bytes() });

    let res_path = out_dir.join("kratos.res");
    write_file(&res_path, &write_res(&resources));

    if target_env == "msvc" {
        println!("cargo:rustc-link-arg-bins={}", res_path.display());
        println!("cargo:rustc-link-arg-bins=/MANIFEST:NO");
        return;
    }

    let Some((machine, reloc_type)) = coff_machine(&arch) else {
        println!("cargo:warning=no COFF machine type for target arch `{arch}`; resources not embedded");
        return;
    };
    let obj_path = out_dir.join("kratos-resources.o");
    if let Err(failures) = windres_convert(&res_path, &obj_path, &arch) {
        for failure in &failures {
            println!("cargo:warning={failure}; using the built-in COFF resource writer");
        }
        write_file(&obj_path, &coff_object(&resources, machine, reloc_type));
    }
    println!("cargo:rustc-link-arg-bins={}", obj_path.display());
}

fn write_file(path: &Path, bytes: &[u8]) {
    if let Err(err) = fs::write(path, bytes) {
        panic!("writing {}: {err}", path.display());
    }
}

/// Version numbers and strings from the cargo package metadata.
fn version_from_env(binary: &BinarySpec) -> VersionSpec {
    let var = |key: &str| env::var(key).unwrap_or_default();
    let num = |key: &str| var(key).parse::<u16>().unwrap_or(0);
    let text = env::var("CARGO_PKG_VERSION").unwrap_or_else(|_| "0.0.0".to_owned());
    let authors = var("CARGO_PKG_AUTHORS");
    let company = if authors.trim().is_empty() {
        "Kratos contributors".to_owned()
    } else {
        authors.split(':').map(str::trim).filter(|a| !a.is_empty()).collect::<Vec<_>>().join(", ")
    };
    let license = var("CARGO_PKG_LICENSE");
    let copyright = if license.trim().is_empty() {
        format!("Copyright (c) {company}")
    } else {
        format!("Copyright (c) {company}. Licensed {license}.")
    };
    VersionSpec {
        parts: [num("CARGO_PKG_VERSION_MAJOR"), num("CARGO_PKG_VERSION_MINOR"), num("CARGO_PKG_VERSION_PATCH"), 0],
        debug: var("PROFILE") == "debug",
        prerelease: !var("CARGO_PKG_VERSION_PRE").is_empty(),
        strings: vec![
            ("CompanyName", company),
            ("FileDescription", binary.description.to_owned()),
            ("FileVersion", text.clone()),
            ("InternalName", binary.internal_name.to_owned()),
            ("LegalCopyright", copyright),
            ("OriginalFilename", binary.original_filename.to_owned()),
            ("ProductName", "KRATOS".to_owned()),
            ("ProductVersion", text),
            ("Comments", binary.comments.to_owned()),
        ],
    }
}

// ---------------------------------------------------------------- .ico ------

fn le16(bytes: &[u8], at: usize) -> Option<u16> {
    let b = bytes.get(at..at.checked_add(2)?)?;
    Some(u16::from_le_bytes([b[0], b[1]]))
}

fn le32(bytes: &[u8], at: usize) -> Option<u32> {
    let b = bytes.get(at..at.checked_add(4)?)?;
    Some(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

/// Splits an `.ico` file into its frames (ICONDIR + ICONDIRENTRY records).
fn parse_ico(bytes: &[u8]) -> Result<Vec<IconImage>, String> {
    if le16(bytes, 0) != Some(0) || le16(bytes, 2) != Some(1) {
        return Err("not an .ico file (ICONDIR reserved/type mismatch)".to_owned());
    }
    let count = usize::from(le16(bytes, 4).ok_or("truncated ICONDIR")?);
    if count == 0 {
        return Err("the .ico file has no images".to_owned());
    }
    let mut images = Vec::with_capacity(count);
    for index in 0..count {
        let entry_at = 6 + index * 16;
        let entry = bytes.get(entry_at..entry_at + 16).ok_or_else(|| format!("ICONDIRENTRY {index} is truncated"))?;
        let size = le32(entry, 8).ok_or("bad entry")? as usize;
        let offset = le32(entry, 12).ok_or("bad entry")? as usize;
        let data = offset
            .checked_add(size)
            .and_then(|end| bytes.get(offset..end))
            .ok_or_else(|| format!("image {index} lies outside the file"))?;
        let mut planes = le16(entry, 4).ok_or("bad entry")?;
        let mut bit_count = le16(entry, 6).ok_or("bad entry")?;
        if data.starts_with(b"\x89PNG\r\n\x1a\n") {
            if planes == 0 {
                planes = 1;
            }
            if bit_count == 0 {
                bit_count = 32;
            }
        } else {
            let header_size = le32(data, 0).ok_or_else(|| format!("image {index} has no DIB header"))?;
            if header_size < 40 || data.len() < header_size as usize {
                return Err(format!("image {index} has an unsupported DIB header ({header_size} bytes)"));
            }
            if planes == 0 {
                planes = le16(data, 12).unwrap_or(1);
            }
            if bit_count == 0 {
                bit_count = le16(data, 14).unwrap_or(32);
            }
        }
        images.push(IconImage { width: entry[0], height: entry[1], color_count: entry[2], planes, bit_count, data: data.to_vec() });
    }
    Ok(images)
}

/// `RT_ICON` frames with ids `first_icon_id..` plus the `RT_GROUP_ICON`
/// directory (GRPICONDIR + GRPICONDIRENTRY records) that references them.
fn icon_resources(images: &[IconImage], first_icon_id: u16, group_id: u16) -> Vec<Resource> {
    let mut out = Vec::with_capacity(images.len() + 1);
    let mut group = Vec::with_capacity(6 + images.len() * 14);
    group.extend_from_slice(&0u16.to_le_bytes());
    group.extend_from_slice(&1u16.to_le_bytes());
    group.extend_from_slice(&(images.len() as u16).to_le_bytes());
    for (index, image) in images.iter().enumerate() {
        let id = first_icon_id + index as u16;
        group.extend_from_slice(&[image.width, image.height, image.color_count, 0]);
        group.extend_from_slice(&image.planes.to_le_bytes());
        group.extend_from_slice(&image.bit_count.to_le_bytes());
        group.extend_from_slice(&(image.data.len() as u32).to_le_bytes());
        group.extend_from_slice(&id.to_le_bytes());
        out.push(Resource { kind: RT_ICON, id, language: LANG_EN_US, memory_flags: MOVEABLE | DISCARDABLE, data: image.data.clone() });
    }
    out.push(Resource {
        kind: RT_GROUP_ICON,
        id: group_id,
        language: LANG_EN_US,
        memory_flags: MOVEABLE | PURE | DISCARDABLE,
        data: group,
    });
    out
}

// --------------------------------------------------------------- .res -------

fn pad4(buf: &mut Vec<u8>) {
    while !buf.len().is_multiple_of(4) {
        buf.push(0);
    }
}

/// Null-terminated UTF-16LE.
fn utf16z(text: &str) -> Vec<u8> {
    text.encode_utf16().chain(std::iter::once(0)).flat_map(u16::to_le_bytes).collect()
}

/// Serialises a 32-bit `.res` file: the empty marker entry, then one
/// RESOURCEHEADER + data (DWORD aligned) per resource.
fn write_res(resources: &[Resource]) -> Vec<u8> {
    let mut out = Vec::new();
    push_res_entry(&mut out, &Resource { kind: 0, id: 0, language: 0, memory_flags: 0, data: Vec::new() });
    for resource in resources {
        push_res_entry(&mut out, resource);
    }
    out
}

fn push_res_entry(out: &mut Vec<u8>, resource: &Resource) {
    // DataSize, HeaderSize, TYPE (0xFFFF + ordinal), NAME (0xFFFF + ordinal),
    // DataVersion, MemoryFlags, LanguageId, Version, Characteristics.
    const HEADER_SIZE: u32 = 32;
    out.extend_from_slice(&(resource.data.len() as u32).to_le_bytes());
    out.extend_from_slice(&HEADER_SIZE.to_le_bytes());
    out.extend_from_slice(&0xFFFFu16.to_le_bytes());
    out.extend_from_slice(&resource.kind.to_le_bytes());
    out.extend_from_slice(&0xFFFFu16.to_le_bytes());
    out.extend_from_slice(&resource.id.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&resource.memory_flags.to_le_bytes());
    out.extend_from_slice(&resource.language.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&resource.data);
    pad4(out);
}

// ------------------------------------------------------------ RT_VERSION ----

/// One VS_VERSIONINFO-style node: wLength, wValueLength, wType, szKey,
/// padding, value, then DWORD-aligned children. `wLength` excludes the
/// padding that may follow the node, as the format specifies.
fn version_node(key: &str, value_type: u16, value: &[u8], value_len: u16, children: &[Vec<u8>]) -> Vec<u8> {
    let mut node = vec![0, 0];
    node.extend_from_slice(&value_len.to_le_bytes());
    node.extend_from_slice(&value_type.to_le_bytes());
    node.extend_from_slice(&utf16z(key));
    pad4(&mut node);
    node.extend_from_slice(value);
    for child in children {
        pad4(&mut node);
        node.extend_from_slice(child);
    }
    let len = u16::try_from(node.len()).expect("version resource node exceeds 64 KiB");
    node[..2].copy_from_slice(&len.to_le_bytes());
    node
}

fn version_info(spec: &VersionSpec) -> Vec<u8> {
    let [major, minor, patch, build] = spec.parts;
    let version_ms = (u32::from(major) << 16) | u32::from(minor);
    let version_ls = (u32::from(patch) << 16) | u32::from(build);
    let mut flags = 0u32;
    if spec.debug {
        flags |= 0x1; // VS_FF_DEBUG
    }
    if spec.prerelease {
        flags |= 0x2; // VS_FF_PRERELEASE
    }
    let fixed_words = [
        0xFEEF_04BD, // dwSignature
        0x0001_0000, // dwStrucVersion
        version_ms,  // dwFileVersionMS
        version_ls,  // dwFileVersionLS
        version_ms,  // dwProductVersionMS
        version_ls,  // dwProductVersionLS
        0x3F,        // dwFileFlagsMask (VS_FFI_FILEFLAGSMASK)
        flags,       // dwFileFlags
        0x0004_0004, // dwFileOS (VOS_NT_WINDOWS32)
        0x1,         // dwFileType (VFT_APP)
        0,           // dwFileSubtype
        0,           // dwFileDateMS
        0,           // dwFileDateLS
    ];
    let fixed: Vec<u8> = fixed_words.iter().flat_map(|w: &u32| w.to_le_bytes()).collect();

    let strings: Vec<Vec<u8>> = spec
        .strings
        .iter()
        .map(|(key, text)| {
            let value = utf16z(text);
            let chars = u16::try_from(value.len() / 2).expect("version string too long");
            version_node(key, 1, &value, chars, &[])
        })
        .collect();
    let table = version_node(&format!("{LANG_EN_US:04X}{CODEPAGE_UTF16:04X}"), 1, &[], 0, &strings);
    let string_file_info = version_node("StringFileInfo", 1, &[], 0, &[table]);
    let translation: Vec<u8> = [LANG_EN_US, CODEPAGE_UTF16].iter().flat_map(|w| w.to_le_bytes()).collect();
    let var = version_node("Translation", 0, &translation, 4, &[]);
    let var_file_info = version_node("VarFileInfo", 1, &[], 0, &[var]);
    version_node("VS_VERSION_INFO", 0, &fixed, fixed.len() as u16, &[string_file_info, var_file_info])
}

// ----------------------------------------------------------- RT_MANIFEST ----

fn manifest_arch(arch: &str) -> &'static str {
    match arch {
        "x86_64" => "amd64",
        "aarch64" => "arm64",
        "x86" => "x86",
        _ => "*",
    }
}

fn app_manifest(binary: &BinarySpec, spec: &VersionSpec, arch: &str) -> String {
    let [major, minor, patch, build] = spec.parts;
    let (name, description) = (binary.assembly_name, binary.manifest_description);
    format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<assembly xmlns="urn:schemas-microsoft-com:asm.v1" manifestVersion="1.0">
  <assemblyIdentity type="win32" name="{name}" version="{major}.{minor}.{patch}.{build}" processorArchitecture="{arch}"/>
  <description>{description}</description>
  <trustInfo xmlns="urn:schemas-microsoft-com:asm.v3">
    <security>
      <requestedPrivileges>
        <requestedExecutionLevel level="asInvoker" uiAccess="false"/>
      </requestedPrivileges>
    </security>
  </trustInfo>
  <compatibility xmlns="urn:schemas-microsoft-com:compatibility.v1">
    <application>
      <!-- Windows 10 and Windows 11 -->
      <supportedOS Id="{{8e0f7a12-bfb3-4fe8-b9a5-48fd50a15a9a}}"/>
    </application>
  </compatibility>
  <dependency>
    <dependentAssembly>
      <assemblyIdentity type="win32" name="Microsoft.Windows.Common-Controls" version="6.0.0.0" processorArchitecture="*" publicKeyToken="6595b64144ccf1df" language="*"/>
    </dependentAssembly>
  </dependency>
  <application xmlns="urn:schemas-microsoft-com:asm.v3">
    <windowsSettings>
      <dpiAware xmlns="http://schemas.microsoft.com/SMI/2005/WindowsSettings">true/pm</dpiAware>
      <dpiAwareness xmlns="http://schemas.microsoft.com/SMI/2016/WindowsSettings">PerMonitorV2, PerMonitor</dpiAwareness>
      <longPathAware xmlns="http://schemas.microsoft.com/SMI/2016/WindowsSettings">true</longPathAware>
      <activeCodePage xmlns="http://schemas.microsoft.com/SMI/2019/WindowsSettings">UTF-8</activeCodePage>
    </windowsSettings>
  </application>
</assembly>
"#
    )
}

// ---------------------------------------------------------- GNU / COFF ------

/// COFF machine type and its image-relative 32-bit relocation (`ADDR32NB`).
fn coff_machine(arch: &str) -> Option<(u16, u16)> {
    match arch {
        "x86_64" => Some((0x8664, 0x0003)),  // IMAGE_REL_AMD64_ADDR32NB
        "x86" => Some((0x014C, 0x0007)),     // IMAGE_REL_I386_DIR32NB
        "aarch64" => Some((0xAA64, 0x0002)), // IMAGE_REL_ARM64_ADDR32NB
        _ => None,
    }
}

/// BFD target name for `windres --target`.
fn windres_target(arch: &str) -> Option<&'static str> {
    match arch {
        "x86_64" => Some("pe-x86-64"),
        "x86" => Some("pe-i386"),
        "aarch64" => Some("pe-aarch64-little"),
        _ => None,
    }
}

fn windres_candidates(arch: &str) -> Vec<String> {
    let mut tools = Vec::new();
    if let Ok(custom) = env::var("WINDRES") {
        if !custom.trim().is_empty() {
            tools.push(custom);
        }
    }
    let prefix = if arch == "x86" { "i686" } else { arch };
    tools.push(format!("{prefix}-w64-mingw32-windres"));
    tools.push("windres".to_owned());
    tools.push("llvm-windres".to_owned());
    tools
}

/// Converts the `.res` into a COFF object with the first working `windres`.
/// `Err` lists the tools that were found but failed (empty: none installed).
fn windres_convert(res: &Path, obj: &Path, arch: &str) -> Result<String, Vec<String>> {
    let mut failures = Vec::new();
    for tool in windres_candidates(arch) {
        let _ = fs::remove_file(obj);
        let mut command = Command::new(&tool);
        command.arg("--input").arg(res).arg("--input-format=res").arg("--output").arg(obj).arg("--output-format=coff");
        if let Some(target) = windres_target(arch) {
            command.arg(format!("--target={target}"));
        }
        match command.output() {
            Ok(output) if output.status.success() && fs::metadata(obj).is_ok_and(|m| m.len() > 0) => return Ok(tool),
            Ok(output) => {
                let stderr = String::from_utf8_lossy(&output.stderr);
                let detail = stderr.lines().next().unwrap_or("no output").trim().to_owned();
                failures.push(format!("`{tool}` failed ({}): {detail}", output.status));
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(err) => failures.push(format!("`{tool}` could not start: {err}")),
        }
    }
    Err(failures)
}

fn align_up(value: usize, to: usize) -> usize {
    value.div_ceil(to) * to
}

/// Builds a COFF object with one `.rsrc` section — resource directory tree
/// (type → name → language), data entries, then the raw data — plus one
/// `ADDR32NB` relocation per data entry, the layout `windres` emits.
fn coff_object(resources: &[Resource], machine: u16, reloc_type: u16) -> Vec<u8> {
    let mut sorted: Vec<&Resource> = resources.iter().collect();
    sorted.sort_by_key(|r| (r.kind, r.id, r.language));
    let mut tree: Vec<TypeGroup> = Vec::new();
    for resource in sorted {
        match tree.last_mut() {
            Some((kind, names)) if *kind == resource.kind => match names.last_mut() {
                Some((id, languages)) if *id == resource.id => languages.push(resource),
                _ => names.push((resource.id, vec![resource])),
            },
            _ => tree.push((resource.kind, vec![(resource.id, vec![resource])])),
        }
    }
    let dir_len = |entries: usize| 16 + 8 * entries;
    let names_dirs_len: usize = tree.iter().map(|(_, names)| dir_len(names.len())).sum();
    let lang_dirs_len: usize = tree.iter().flat_map(|(_, names)| names).map(|(_, langs)| dir_len(langs.len())).sum();
    let leaf_count: usize = tree.iter().flat_map(|(_, names)| names).map(|(_, langs)| langs.len()).sum();
    let root_len = dir_len(tree.len());
    let entries_at = root_len + names_dirs_len + lang_dirs_len;
    let data_at = align_up(entries_at + 16 * leaf_count, 8);

    fn dir_header(sec: &mut Vec<u8>, id_entries: usize) {
        sec.extend_from_slice(&[0; 12]); // Characteristics, TimeDateStamp, Major/MinorVersion
        sec.extend_from_slice(&0u16.to_le_bytes()); // NumberOfNamedEntries
        sec.extend_from_slice(&(id_entries as u16).to_le_bytes());
    }
    fn dir_entry(sec: &mut Vec<u8>, id: u16, target: usize, subdirectory: bool) {
        let flag = if subdirectory { 0x8000_0000 } else { 0 };
        sec.extend_from_slice(&u32::from(id).to_le_bytes());
        sec.extend_from_slice(&(flag | target as u32).to_le_bytes());
    }

    let mut sec = Vec::with_capacity(data_at + resources.iter().map(|r| r.data.len() + 8).sum::<usize>());
    dir_header(&mut sec, tree.len());
    let mut next_dir = root_len;
    for (kind, names) in &tree {
        dir_entry(&mut sec, *kind, next_dir, true);
        next_dir += dir_len(names.len());
    }
    for (_, names) in &tree {
        dir_header(&mut sec, names.len());
        for (id, langs) in names {
            dir_entry(&mut sec, *id, next_dir, true);
            next_dir += dir_len(langs.len());
        }
    }
    let mut next_entry = entries_at;
    for (_, names) in &tree {
        for (_, langs) in names {
            dir_header(&mut sec, langs.len());
            for resource in langs {
                dir_entry(&mut sec, resource.language, next_entry, false);
                next_entry += 16;
            }
        }
    }
    let mut relocations = Vec::with_capacity(leaf_count);
    let mut blobs = Vec::with_capacity(leaf_count);
    let mut next_data = data_at;
    for resource in tree.iter().flat_map(|(_, names)| names).flat_map(|(_, langs)| langs) {
        relocations.push(sec.len() as u32);
        sec.extend_from_slice(&(next_data as u32).to_le_bytes()); // OffsetToData (+ section RVA via reloc)
        sec.extend_from_slice(&(resource.data.len() as u32).to_le_bytes());
        sec.extend_from_slice(&0u32.to_le_bytes()); // CodePage
        sec.extend_from_slice(&0u32.to_le_bytes()); // Reserved
        blobs.push((next_data, &resource.data));
        next_data = align_up(next_data + resource.data.len(), 8);
    }
    for (at, data) in blobs {
        sec.resize(at, 0);
        sec.extend_from_slice(data);
    }
    sec.resize(align_up(sec.len(), 4), 0);

    const FILE_HEADER: usize = 20;
    const SECTION_HEADER: usize = 40;
    // IMAGE_SCN_CNT_INITIALIZED_DATA | IMAGE_SCN_ALIGN_4BYTES | IMAGE_SCN_MEM_READ
    const SECTION_FLAGS: u32 = 0x4030_0040;
    let raw_at = FILE_HEADER + SECTION_HEADER;
    let relocs_at = raw_at + sec.len();
    let symbols_at = relocs_at + relocations.len() * 10;
    let mut obj = Vec::with_capacity(symbols_at + 2 * 18 + 4);
    // IMAGE_FILE_HEADER
    obj.extend_from_slice(&machine.to_le_bytes());
    obj.extend_from_slice(&1u16.to_le_bytes()); // NumberOfSections
    obj.extend_from_slice(&0u32.to_le_bytes()); // TimeDateStamp (reproducible)
    obj.extend_from_slice(&(symbols_at as u32).to_le_bytes());
    obj.extend_from_slice(&2u32.to_le_bytes()); // NumberOfSymbols (section symbol + aux)
    obj.extend_from_slice(&0u16.to_le_bytes()); // SizeOfOptionalHeader
    obj.extend_from_slice(&0u16.to_le_bytes()); // Characteristics

    // IMAGE_SECTION_HEADER
    obj.extend_from_slice(b".rsrc\0\0\0");
    obj.extend_from_slice(&0u32.to_le_bytes()); // VirtualSize
    obj.extend_from_slice(&0u32.to_le_bytes()); // VirtualAddress
    obj.extend_from_slice(&(sec.len() as u32).to_le_bytes());
    obj.extend_from_slice(&(raw_at as u32).to_le_bytes());
    obj.extend_from_slice(&(relocs_at as u32).to_le_bytes());
    obj.extend_from_slice(&0u32.to_le_bytes()); // PointerToLinenumbers
    obj.extend_from_slice(&(relocations.len() as u16).to_le_bytes());
    obj.extend_from_slice(&0u16.to_le_bytes()); // NumberOfLinenumbers
    obj.extend_from_slice(&SECTION_FLAGS.to_le_bytes());

    obj.extend_from_slice(&sec);
    for offset in &relocations {
        obj.extend_from_slice(&offset.to_le_bytes());
        obj.extend_from_slice(&0u32.to_le_bytes()); // symbol 0: the section
        obj.extend_from_slice(&reloc_type.to_le_bytes());
    }
    // Section symbol `.rsrc` (IMAGE_SYM_CLASS_STATIC) + section-definition aux record.
    obj.extend_from_slice(b".rsrc\0\0\0");
    obj.extend_from_slice(&0u32.to_le_bytes()); // Value
    obj.extend_from_slice(&1u16.to_le_bytes()); // SectionNumber
    obj.extend_from_slice(&0u16.to_le_bytes()); // Type
    obj.extend_from_slice(&[3, 1]); // StorageClass, NumberOfAuxSymbols
    obj.extend_from_slice(&(sec.len() as u32).to_le_bytes());
    obj.extend_from_slice(&(relocations.len() as u16).to_le_bytes());
    obj.extend_from_slice(&[0; 12]); // NumberOfLinenumbers, CheckSum, Number, Selection, unused
    obj.extend_from_slice(&4u32.to_le_bytes()); // empty string table
    obj
}

// ------------------------------------------------------------------ tests ---

#[cfg(test)]
mod tests {
    use super::*;

    const ICON: &[u8] = include_bytes!("assets/kratos.ico");

    fn spec() -> VersionSpec {
        VersionSpec {
            parts: [1, 2, 3, 0],
            debug: false,
            prerelease: true,
            strings: vec![("ProductName", "KRATOS".to_owned()), ("FileVersion", "1.2.3-rc.1".to_owned())],
        }
    }

    /// Reads a `.res` file back into (type, name, language, flags, data).
    fn read_res(bytes: &[u8]) -> Vec<(u16, u16, u16, u16, Vec<u8>)> {
        let mut out = Vec::new();
        let mut at = 0;
        while at < bytes.len() {
            assert_eq!(at % 4, 0, "entries are DWORD aligned");
            let data_size = le32(bytes, at).unwrap() as usize;
            let header_size = le32(bytes, at + 4).unwrap() as usize;
            assert_eq!(header_size, 32);
            assert_eq!(le16(bytes, at + 8), Some(0xFFFF));
            assert_eq!(le16(bytes, at + 12), Some(0xFFFF));
            let kind = le16(bytes, at + 10).unwrap();
            let id = le16(bytes, at + 14).unwrap();
            let flags = le16(bytes, at + 20).unwrap();
            let language = le16(bytes, at + 22).unwrap();
            let data = bytes[at + header_size..at + header_size + data_size].to_vec();
            out.push((kind, id, language, flags, data));
            at = align_up(at + header_size + data_size, 4);
        }
        assert_eq!(at, bytes.len());
        out
    }

    /// Parses one version node: (key, wType, value bytes, children).
    fn read_node(bytes: &[u8]) -> (String, u16, Vec<u8>, Vec<Vec<u8>>) {
        let len = usize::from(le16(bytes, 0).unwrap());
        let value_len = usize::from(le16(bytes, 2).unwrap());
        let kind = le16(bytes, 4).unwrap();
        assert!(len <= bytes.len(), "node length {len} exceeds buffer {}", bytes.len());
        let mut at = 6;
        let mut key = Vec::new();
        loop {
            let c = le16(bytes, at).unwrap();
            at += 2;
            if c == 0 {
                break;
            }
            key.push(c);
        }
        let key = String::from_utf16(&key).unwrap();
        at = align_up(at, 4);
        let value_bytes = if kind == 1 { value_len * 2 } else { value_len };
        let value = bytes[at..at + value_bytes].to_vec();
        at += value_bytes;
        let mut children = Vec::new();
        loop {
            at = align_up(at, 4);
            if at >= len {
                break;
            }
            let child_len = usize::from(le16(bytes, at).unwrap());
            assert!(child_len > 0 && at + child_len <= len, "child of {key} overruns its parent");
            children.push(bytes[at..at + child_len].to_vec());
            at += child_len;
        }
        (key, kind, value, children)
    }

    fn utf16_value(bytes: &[u8]) -> String {
        let words: Vec<u16> = bytes.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
        String::from_utf16(&words).unwrap().trim_end_matches('\0').to_owned()
    }

    #[test]
    fn real_icon_has_every_frame() {
        let images = parse_ico(ICON).expect("assets/kratos.ico parses");
        let widths: Vec<u8> = images.iter().map(|i| i.width).collect();
        assert_eq!(widths, vec![16, 20, 24, 30, 32, 40, 48, 64, 96, 128, 0]);
        for image in &images {
            assert_eq!(image.bit_count, 32);
            assert_eq!(image.planes, 1);
            let side = if image.width == 0 { 256 } else { usize::from(image.width) };
            if image.width == 0 {
                assert!(image.data.starts_with(b"\x89PNG\r\n\x1a\n"), "256 px frame is PNG");
            } else {
                // BITMAPINFOHEADER + BGRA rows + AND mask rows padded to 32 bits.
                let and_row = side.div_ceil(32) * 4;
                assert_eq!(image.data.len(), 40 + side * side * 4 + and_row * side, "{side} px DIB size");
                assert_eq!(le32(&image.data, 8), Some((side * 2) as u32), "DIB height covers XOR + AND");
            }
        }
    }

    #[test]
    fn malformed_icons_are_rejected() {
        assert!(parse_ico(&[]).is_err());
        assert!(parse_ico(&[0, 0, 2, 0, 1, 0]).is_err(), "cursor files are not icons");
        assert!(parse_ico(&[0, 0, 1, 0, 0, 0]).is_err(), "zero images");
        let mut truncated = ICON[..6 + 16].to_vec();
        truncated[4] = 1;
        assert!(parse_ico(&truncated).is_err(), "image data out of bounds");
        let mut bad_offset = ICON.to_vec();
        bad_offset[6 + 12..6 + 16].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(parse_ico(&bad_offset).is_err());
    }

    #[test]
    fn group_icon_references_each_frame() {
        let images = parse_ico(ICON).unwrap();
        let resources = icon_resources(&images, 1, 1);
        assert_eq!(resources.len(), images.len() + 1);
        let group = resources.last().unwrap();
        assert_eq!((group.kind, group.id), (RT_GROUP_ICON, 1));
        assert_eq!(group.data.len(), 6 + 14 * images.len());
        assert_eq!(le16(&group.data, 2), Some(1));
        assert_eq!(le16(&group.data, 4), Some(images.len() as u16));
        for (index, image) in images.iter().enumerate() {
            let entry = &group.data[6 + index * 14..6 + (index + 1) * 14];
            assert_eq!(entry[0], image.width);
            assert_eq!(le16(entry, 6), Some(32));
            assert_eq!(le32(entry, 8), Some(image.data.len() as u32));
            assert_eq!(le16(entry, 12), Some(index as u16 + 1));
            assert_eq!(resources[index].kind, RT_ICON);
            assert_eq!(resources[index].id, index as u16 + 1);
            assert_eq!(resources[index].data, image.data);
        }
    }

    #[test]
    fn res_file_round_trips() {
        let resources = vec![
            Resource { kind: RT_MANIFEST, id: 1, language: LANG_EN_US, memory_flags: MOVEABLE | PURE, data: b"<x/>".to_vec() },
            Resource { kind: RT_ICON, id: 7, language: LANG_EN_US, memory_flags: MOVEABLE | DISCARDABLE, data: vec![1, 2, 3] },
        ];
        let bytes = write_res(&resources);
        let entries = read_res(&bytes);
        assert_eq!(entries.len(), 3);
        assert_eq!(entries[0], (0, 0, 0, 0, Vec::new()), "leading 32-bit marker entry");
        assert_eq!(
            &bytes[..32],
            &[0, 0, 0, 0, 32, 0, 0, 0, 0xFF, 0xFF, 0, 0, 0xFF, 0xFF, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]
        );
        assert_eq!(entries[1], (RT_MANIFEST, 1, LANG_EN_US, 0x30, b"<x/>".to_vec()));
        assert_eq!(entries[2], (RT_ICON, 7, LANG_EN_US, 0x1010, vec![1, 2, 3]));
    }

    #[test]
    fn version_info_is_well_formed() {
        let bytes = version_info(&spec());
        let (key, kind, fixed, children) = read_node(&bytes);
        assert_eq!(key, "VS_VERSION_INFO");
        assert_eq!(kind, 0);
        assert_eq!(usize::from(le16(&bytes, 0).unwrap()), bytes.len());
        assert_eq!(fixed.len(), 52);
        assert_eq!(le32(&fixed, 0), Some(0xFEEF_04BD));
        assert_eq!(le32(&fixed, 8), Some(0x0001_0002), "file version 1.2");
        assert_eq!(le32(&fixed, 12), Some(0x0003_0000), "file version .3.0");
        assert_eq!(le32(&fixed, 16), Some(0x0001_0002), "product version 1.2");
        assert_eq!(le32(&fixed, 28), Some(0x2), "pre-release flag");
        assert_eq!(le32(&fixed, 32), Some(0x0004_0004));
        assert_eq!(le32(&fixed, 36), Some(0x1), "VFT_APP");
        assert_eq!(children.len(), 2);

        let (sfi_key, sfi_kind, _, tables) = read_node(&children[0]);
        assert_eq!((sfi_key.as_str(), sfi_kind), ("StringFileInfo", 1));
        let (table_key, _, _, strings) = read_node(&tables[0]);
        assert_eq!(table_key, "040904B0");
        let pairs: Vec<(String, String)> = strings
            .iter()
            .map(|s| {
                let (k, kind, v, _) = read_node(s);
                assert_eq!(kind, 1);
                (k, utf16_value(&v))
            })
            .collect();
        assert_eq!(pairs, vec![("ProductName".into(), "KRATOS".into()), ("FileVersion".into(), "1.2.3-rc.1".into())]);

        let (vfi_key, _, _, vars) = read_node(&children[1]);
        assert_eq!(vfi_key, "VarFileInfo");
        let (var_key, var_kind, translation, _) = read_node(&vars[0]);
        assert_eq!((var_key.as_str(), var_kind), ("Translation", 0));
        assert_eq!(le32(&translation, 0), Some(0x04B0_0409));
    }

    /// Check that every tag of a small XML document is closed in order (a
    /// cheap well-formedness check; CI also parses the manifest as XML).
    fn assert_balanced(xml: &str) {
        let mut stack = Vec::new();
        let mut rest = xml;
        while let Some(open) = rest.find('<') {
            let close = rest[open..].find('>').unwrap() + open;
            let tag = &rest[open + 1..close];
            rest = &rest[close + 1..];
            if tag.starts_with('?') || tag.starts_with('!') || tag.ends_with('/') {
                continue;
            }
            let name = tag.trim_start_matches('/').split_whitespace().next().unwrap().to_owned();
            if tag.starts_with('/') {
                assert_eq!(stack.pop(), Some(name));
            } else {
                stack.push(name);
            }
        }
        assert!(stack.is_empty(), "unclosed tags: {stack:?}");
    }

    #[test]
    fn manifest_carries_every_setting() {
        for package in ["kratos-app", "kratos-console"] {
            let binary = binary_spec(package).unwrap();
            let manifest = app_manifest(&binary, &spec(), manifest_arch("x86_64"));
            for needle in [
                format!(r#"name="{}" version="1.2.3.0" processorArchitecture="amd64""#, binary.assembly_name),
                format!("<description>{}</description>", binary.manifest_description),
                r#"level="asInvoker" uiAccess="false""#.to_owned(),
                "{8e0f7a12-bfb3-4fe8-b9a5-48fd50a15a9a}".to_owned(),
                r#"name="Microsoft.Windows.Common-Controls" version="6.0.0.0""#.to_owned(),
                ">true/pm</dpiAware>".to_owned(),
                ">PerMonitorV2, PerMonitor</dpiAwareness>".to_owned(),
                ">true</longPathAware>".to_owned(),
                ">UTF-8</activeCodePage>".to_owned(),
            ] {
                assert!(manifest.contains(&needle), "{package} manifest is missing {needle}");
            }
            // The GUI exe needs no console policy and the launcher must get a
            // console from Explorer, so neither manifest may carry one.
            assert!(!manifest.contains("consoleAllocationPolicy"), "{package}: {manifest}");
            assert_balanced(&manifest);
        }
        assert_eq!(manifest_arch("aarch64"), "arm64");
        assert_eq!(manifest_arch("x86"), "x86");
        assert_eq!(manifest_arch("riscv64"), "*");
    }

    /// `a/b/../c` → `a/c` (lexical, enough to compare the two icon paths).
    fn lexical(path: &Path) -> PathBuf {
        let mut out = PathBuf::new();
        for part in path.components() {
            match part {
                std::path::Component::ParentDir => {
                    out.pop();
                }
                std::path::Component::CurDir => {}
                other => out.push(other),
            }
        }
        out
    }

    #[test]
    fn binary_specs_describe_both_binaries() {
        let app = binary_spec("kratos-app").unwrap();
        let console = binary_spec("kratos-console").unwrap();
        assert_eq!((app.original_filename, app.internal_name, app.description), ("kratos.exe", "kratos", "KRATOS"));
        assert_eq!((console.original_filename, console.internal_name), ("kratos.com", "kratos-console"));
        assert_ne!(app.assembly_name, console.assembly_name, "distinct assembly identities");
        assert!(binary_spec("kratos-core").is_none());
        // Both packages embed the very same icon file.
        let crates = Path::new("crates");
        assert_eq!(lexical(&crates.join("kratos-app").join(app.icon)), lexical(&crates.join("kratos-console").join(console.icon)));
        assert_eq!(lexical(&crates.join("kratos-console").join(console.icon)), crates.join("kratos-app").join("assets").join("kratos.ico"));
    }

    #[test]
    fn version_strings_follow_the_binary() {
        let console = binary_spec("kratos-console").unwrap();
        let mut version = spec();
        version.strings = vec![
            ("FileDescription", console.description.to_owned()),
            ("OriginalFilename", console.original_filename.to_owned()),
            ("InternalName", console.internal_name.to_owned()),
        ];
        let bytes = version_info(&version);
        let (_, _, _, children) = read_node(&bytes);
        let (_, _, _, tables) = read_node(&children[0]);
        let (_, _, _, strings) = read_node(&tables[0]);
        let pairs: Vec<(String, String)> = strings
            .iter()
            .map(|s| {
                let (k, _, v, _) = read_node(s);
                (k, utf16_value(&v))
            })
            .collect();
        assert_eq!(
            pairs,
            vec![
                ("FileDescription".into(), "KRATOS console launcher".into()),
                ("OriginalFilename".into(), "kratos.com".into()),
                ("InternalName".into(), "kratos-console".into()),
            ]
        );
    }

    #[test]
    fn coff_object_resolves_every_resource() {
        let mut resources = icon_resources(&parse_ico(ICON).unwrap(), 1, 1);
        resources.push(Resource { kind: RT_VERSION, id: 1, language: LANG_EN_US, memory_flags: 0x30, data: version_info(&spec()) });
        resources.push(Resource { kind: RT_MANIFEST, id: 1, language: LANG_EN_US, memory_flags: 0x30, data: b"<assembly/>".to_vec() });
        let (machine, reloc) = coff_machine("x86_64").unwrap();
        let obj = coff_object(&resources, machine, reloc);

        assert_eq!(le16(&obj, 0), Some(0x8664));
        assert_eq!(le16(&obj, 2), Some(1));
        assert_eq!(&obj[20..28], b".rsrc\0\0\0");
        let sec_len = le32(&obj, 36).unwrap() as usize;
        let raw_at = le32(&obj, 40).unwrap() as usize;
        let relocs_at = le32(&obj, 44).unwrap() as usize;
        let reloc_count = usize::from(le16(&obj, 52).unwrap());
        let symbols_at = le32(&obj, 8).unwrap() as usize;
        assert_eq!(raw_at, 60);
        assert_eq!(reloc_count, resources.len());
        assert_eq!(symbols_at, relocs_at + reloc_count * 10);
        assert_eq!(obj.len(), symbols_at + 36 + 4);
        let sec = &obj[raw_at..raw_at + sec_len];

        // Every relocation targets a data entry whose (unrelocated) offset is
        // the section offset of the resource bytes.
        let relocated: Vec<u32> = (0..reloc_count)
            .map(|i| {
                let at = relocs_at + i * 10;
                assert_eq!(le32(&obj, at + 4), Some(0));
                assert_eq!(le16(&obj, at + 8), Some(0x0003));
                le32(&obj, at).unwrap()
            })
            .collect();

        // Walk type → name → language and compare against the input.
        let mut found = Vec::new();
        let walk = |dir: usize| -> Vec<(u16, u32)> {
            assert_eq!(le16(sec, dir + 12), Some(0), "only numeric ids");
            let count = usize::from(le16(sec, dir + 14).unwrap());
            (0..count).map(|i| (le32(sec, dir + 16 + i * 8).unwrap() as u16, le32(sec, dir + 20 + i * 8).unwrap())).collect()
        };
        for (kind, type_dir) in walk(0) {
            assert!(type_dir & 0x8000_0000 != 0);
            for (id, name_dir) in walk((type_dir & 0x7FFF_FFFF) as usize) {
                assert!(name_dir & 0x8000_0000 != 0);
                for (language, entry) in walk((name_dir & 0x7FFF_FFFF) as usize) {
                    assert_eq!(entry & 0x8000_0000, 0, "language level points at data entries");
                    let entry = entry as usize;
                    assert!(relocated.contains(&(entry as u32)), "data entry {entry} has a relocation");
                    let offset = le32(sec, entry).unwrap() as usize;
                    let size = le32(sec, entry + 4).unwrap() as usize;
                    found.push((kind, id, language, sec[offset..offset + size].to_vec()));
                }
            }
        }
        let mut expected: Vec<_> = resources.iter().map(|r| (r.kind, r.id, r.language, r.data.clone())).collect();
        expected.sort_by_key(|e| (e.0, e.1, e.2));
        assert_eq!(found, expected);
        assert_eq!(coff_machine("aarch64"), Some((0xAA64, 0x0002)));
        assert_eq!(coff_machine("x86"), Some((0x014C, 0x0007)));
        assert_eq!(coff_machine("mips"), None);
    }

    #[test]
    fn windres_lookup_order() {
        let tools = windres_candidates("x86_64");
        let tail: Vec<&str> = tools.iter().rev().take(3).rev().map(String::as_str).collect();
        assert_eq!(tail, ["x86_64-w64-mingw32-windres", "windres", "llvm-windres"]);
        assert!(windres_candidates("x86").contains(&"i686-w64-mingw32-windres".to_owned()));
        assert_eq!(windres_target("x86_64"), Some("pe-x86-64"));
        assert_eq!(windres_target("x86"), Some("pe-i386"));
        assert_eq!(windres_target("sparc64"), None);
    }

    #[test]
    fn utf16_and_padding_helpers() {
        assert_eq!(utf16z("K"), vec![b'K', 0, 0, 0]);
        let mut buf = vec![1, 2, 3, 4, 5];
        pad4(&mut buf);
        assert_eq!(buf.len(), 8);
        assert_eq!(align_up(17, 8), 24);
        assert_eq!(align_up(16, 8), 16);
        assert_eq!(le16(&[1], 0), None);
        assert_eq!(le32(&[1, 0, 0, 0], 0), Some(1));
    }
}
