# Project notes

freecode reads this file before every change. Add anything it should always remember about this project.

## Kratos build
- Target: pure-Rust Windows 11 desktop assistant named Kratos; Linux cloud workspace cannot run Win32/DXGI/GPU/camera/audio, so Windows code needs `cargo check --target x86_64-pc-windows-msvc`.
- Workspace crates: `kratos-core`, `kratos-memory`, `kratos-actions`, `kratos-voice`, `kratos-mcp`, `kratos-app`. Rust toolchain pinned to 1.89.0; `sysinfo` pinned to 0.38.4 for that MSRV.
- `preview/` is a dependency-free browser-only HUD mock. It is isolated from the Rust app and simulates desktop control. Do not claim its controls touch the host.
- `preview/app.js` mirrors the 51-capability registry from `crates/kratos-actions/src/registry.rs`; keep the two in sync.
- Preview is served with `python3 -m http.server 3000 --directory preview --bind 0.0.0.0` (HTTP/1.0 default; HTTP/1.1 hung the preview health check).

## Windows build facts (2026-12)
- Windows code is type-checked from Linux with the GNU target: `cargo check -p kratos-app --target x86_64-pc-windows-gnu` and `cargo clippy -p kratos-app --target x86_64-pc-windows-gnu -- -D warnings` (the MSVC target needs `lib.exe`). `gcc-mingw-w64-x86-64` + `rustup target add x86_64-pc-windows-gnu` are required.
- The 3 GB Linux VM cannot build the release exe: rustc compiling the `windows` crate for wgpu gets OOM-killed. Do not ship a `dist/kratos.exe` from here. The exe comes from `.github/workflows/build-windows.yml` (runs on `windows-latest`, uploads artifact `kratos-windows-x64`, attaches it to Releases for `v*` tags) or `scripts/build-windows.ps1` on Windows.
- SAPI TTS uses `windows` crate **0.61** (features `Win32_Media_Speech`, `Win32_Media_Audio`, `Win32_System_Com`). It is pinned to 0.61 on purpose: wgpu uses `windows` 0.62 with a huge feature set and Cargo unifies features per major version, so depending on 0.62 here makes that build even heavier.
- `platform/windows/` is a directory module: `mod.rs` (backend + `system_control` + `platform_checks`), `secrets.rs` (DPAPI), `tts.rs` (SAPI), `hotkeys.rs` (`Alt+Space` RegisterHotKey + double-Esc low-level hook; HUD polls it in `about_to_wait`), `capture.rs` (GDI + PNG), `clipboard.rs`.
- Rust 2021 edition: `unsafe fn` bodies are not implicitly unsafe, so blocks need explicit `unsafe {}`.
- `GlobalFree` lives in `windows_sys::Win32::Foundation` (not `System::Memory`).
- `scripts/build-windows.ps1` and the GitHub workflow both expect `doctor --json` fields `.ok`, `.config_path`, `.config_exists`, `.checks[].{level,label,detail}` and `bench --json` fields `.memory.{entries,search.p50_ms,search.p95_ms,remember_total_ms,embed_us_per_call}`, `.telemetry.p50_ms`.
- `.gitignore` ignores `target/`, `dist/`, reports, local config and `.freecode*`; `uploads/` is workspace tooling, not project source.
