# KRATOS

KRATOS is a native Windows 11 desktop AI assistant written entirely in Rust: a `wgpu` Liquid Glass HUD, a stdio MCP server for AI clients, native voice plumbing (capture, DSP, Gemini Live), a SQLite memory ("Cerebro"), and a registry of 51 desktop capabilities behind a hardware-gated safety layer. No Electron, no WebView, no Python in the product — one `.exe` built from `crates/`.

> The `preview/` folder is a **browser design mock only**. It never touches your desktop, microphone or files. The real app is the `kratos` binary built from the Rust workspace.

## Get the exe without building: GitHub Actions

No `kratos.exe` ships inside this folder. Instead, `.github/workflows/build-windows.yml` builds it for you on a real Windows machine (GitHub's `windows-latest` runner, MSVC toolchain) and hands you the binary as a download. You do not need Rust or Visual Studio on your PC for this route.

1. Put this project in a GitHub repository: create an empty repository on GitHub, then from the project folder run `git init`, `git add .`, `git commit -m "KRATOS"`, `git branch -M main`, `git remote add origin https://github.com/<you>/<repo>.git`, `git push -u origin main`. (The included `.gitignore` keeps `target/` and local config out.)
2. On GitHub open the **Actions** tab and select **Build Windows exe**. It starts on its own for every push; **Run workflow** starts it manually.
3. When the run turns green, open it and download **`kratos-windows-x64`** from the **Artifacts** section. The download is a ZIP containing `kratos.exe` (the run's summary page shows its size and SHA-256).
4. Unzip it anywhere and run, in PowerShell:
   ```powershell
   .\kratos.exe doctor          # checks this PC; missing API keys are only warnings
   .\kratos.exe run             # opens the native HUD (Esc closes it)
   .\kratos.exe capabilities    # lists the 51 capabilities
   ```

To get a permanent download link, push a version tag (`git tag v0.1.0`, `git push origin v0.1.0`): the workflow then also attaches `kratos.exe` to a **GitHub Release**, so `Releases` always has the latest exe. The workflow needs no secrets and uploads nothing but the exe.

The exe is built with the same release profile as the local build (`opt-level = "z"`, fat LTO, `panic = abort`, stripped), so it is the same size-optimised binary section 2 produces.

## 1. What you need on Windows 11 (x64)

| Requirement | Why | Install |
|---|---|---|
| Rust **1.89 or newer** (rustup, default MSVC toolchain) | builds `kratos` | `winget install --id Rustlang.Rustup -e` then open a new terminal |
| "Desktop development with C++" (MSVC linker) | links the `.exe` | `winget install --id Microsoft.VisualStudio.2022.BuildTools -e --override "--wait --passive --add Microsoft.VisualStudio.Workload.VCTools --includeRecommended"` |
| A GPU with DX12/Vulkan drivers | the HUD renders with `wgpu` | already present on Windows 11 laptops |

You do **not** need Node, Python, Electron or a browser to run KRATOS.

## 2. Build and run (one click)

From a terminal in the project folder:

```powershell
powershell -ExecutionPolicy Bypass -File scripts\build-windows.ps1
```

The script checks the toolchain, builds the release binary (`target\release\kratos.exe`), runs `kratos doctor --json` and `kratos bench --json` (saving `doctor-report.json` and `bench-report.json`), optionally registers the per-user startup entry, and then launches the HUD. Useful switches: `-SkipBuild`, `-Startup`, `-NoLaunch`, `-NoStartupPrompt`.

Manual equivalent:

```powershell
cargo build --release -p kratos-app
.\target\release\kratos.exe doctor
.\target\release\kratos.exe run
```

If the size of `target\release\kratos.exe` exceeds 22 MB the script warns; it is built with `opt-level = "z"`, fat LTO, `panic = abort` and symbol stripping to stay compact.

## 3. First run

```powershell
.\target\release\kratos.exe run                 # opens the HUD (Esc closes it)
.\target\release\kratos.exe run --mode listening # start in a given mode
.\target\release\kratos.exe run --minimized      # start minimized to the taskbar
```

`--mode` accepts `idle`, `listening`, `thinking`, `executing`, `halted`. The HUD is a single native window (no WebView) with the window title showing live FPS. `run --minimized` is what the sign-in startup entry launches; click the taskbar button to bring the HUD forward.

While the HUD is open on Windows 11:

- **Alt+Space** brings the HUD to the front in listening mode (registered as a global hotkey, so it works from any app). If another app already owns Alt+Space, Kratos prints a notice and keeps running.
- **Esc Esc** (two Esc presses within about 0.4 s) is the hard stop: the HUD switches to the halted, crimson state. The key is never swallowed, so the foreground app still receives it.
- The HUD window excludes itself from screen capture (`WDA_EXCLUDEFROMCAPTURE`), so it does not appear in screenshots or recordings.

The startup entry is `HKCU\Software\Microsoft\Windows\CurrentVersion\Run\Kratos` = `"<path>\kratos.exe" run --minimized`. Remove it any time with:

```powershell
Remove-ItemProperty -Path HKCU:\Software\Microsoft\Windows\CurrentVersion\Run -Name Kratos
```

## 4. Command reference

`kratos --help` lists everything. `--config <FILE>` is global and overrides the config path for any command.

| Command | What it does |
|---|---|
| `kratos run [--mode M] [--minimized]` | Opens the native wgpu HUD. Needs a real desktop GPU session. |
| `kratos doctor [--json]` | Environment/config health report (version, config, capabilities, memory DB, brain, voice route, audio devices, platform checks). **Exits non-zero if any check fails.** Never prints secret values. |
| `kratos bench [--json] [--entries N]` | Measures memory recall latency (`N` synthetic entries, default 2000), embedding throughput, capability lookup and telemetry snapshot latency. |
| `kratos capabilities [--json]` | Lists the 51 native capabilities (grouped in text mode). |
| `kratos config show` | Prints the effective configuration as TOML. |
| `kratos config path` | Prints the config file path that would be used. |
| `kratos config init [--force]` | Writes an example `kratos.toml` with every key at its default value. |
| `kratos mcp [--print-config]` | Runs the MCP server on stdin/stdout, or prints a ready-to-paste client config. |
| `kratos voice devices` | Lists capture/playback audio devices via `cpal`. |
| `kratos voice route` | Shows which voice route the current config/key selects (`gemini_live`, `local_stt` or `unavailable`). |

## 5. Connect an MCP client

```powershell
.\target\release\kratos.exe mcp --print-config
```

This prints JSON in the standard `mcpServers` shape:

```json
{
  "mcpServers": {
    "kratos": {
      "command": "C:\\path\\to\\kratos.exe",
      "args": ["mcp"]
    }
  }
}
```

Paste it into your MCP client's config. The server speaks newline-delimited JSON-RPC over stdio (`initialize`, `tools/list`, `tools/call`, `ping`). Tools:

| Tool | Purpose |
|---|---|
| `desktop_observe` | Snapshot of windows, system and session state. |
| `desktop_act` | Request one desktop action. **Destructive actions are never executed from MCP** — they become a pending confirmation for the local HUD only. |
| `overlay_annotate` | Queue an annotation for the HUD overlay. |
| `session_status` | Current safety mode, epoch and pending confirmation. |
| `session_resume` | Always reports `false`: a stop can only be cleared locally in the HUD (`resume_locally`). |
| `session_stop` | Hard stop. Blocks every action until resumed locally in the HUD. |
| `system_snapshot` | Compact system telemetry (CPU, memory, process count…). |
| `memory_remember` | Store a memory in Cerebro. |
| `memory_search` | Semantic + full-text recall from Cerebro. |
| `capabilities_list` | The 51-capability registry. |

Safety model in three lines: MCP can never approve its own destructive action; the hard stop is sticky from the remote side; only the HUD's local confirmation executes a pending action, and the confirmation ticket is single-use and expires (`safety.confirm_ttl_secs`).

## 6. Configuration

Resolution order: `--config <FILE>` → `%KRATOS_CONFIG%` → the per-user config path printed by `kratos config path`.

```powershell
.\target\release\kratos.exe config init   # writes kratos.toml with all defaults + comments
notepad (.\target\release\kratos.exe config path)
```

Every key with its default value is shown in [`kratos.example.toml`](kratos.example.toml). Sections: `[general]`, `[brain]`, `[voice]`, `[safety]`, `[memory]`, `[iot]`, `[alerts]`, `[chronos]`, `[prometheus]`, `[gesture]`, `[sentry]`, `[browser]`, `[weather]`.

**Secrets never go in `kratos.toml`.** The file stores only the *names* of environment variables. Put the values in the environment or in a `.env` file next to `kratos.toml` (same folder; `KEY=value` lines, `#` comments allowed):

| Env var (default name) | Used for |
|---|---|
| `KRATOS_API_KEY` | Cloud brain API key (`[brain].api_key_env`) |
| `GEMINI_API_KEY` | Gemini Live voice route (`[voice].gemini_key_env`) |
| `WHISPER_API_KEY` | Local/remote Whisper STT (`[voice].whisper_api_key_env`) |
| `OPENAI_API_KEY` | OpenAI-compatible TTS (`[voice].tts_api_key_env`) |
| `HOME_ASSISTANT_TOKEN` | Home Assistant scenes (`[iot].token_env`) |
| `BRAVE_SEARCH_API_KEY` | Web search (`[browser].search_api_key_env`) |

Telegram and WhatsApp names are not fixed defaults: you choose the env var names in `[alerts]` (`telegram_bot_token_env`, `telegram_chat_id_env`, `whatsapp_api_key_env`), and each is empty by default, so those integrations stay off until you fill them in.

All of these are optional for a first run: without keys `kratos doctor` reports warnings, and `kratos run` still opens the HUD.

## 7. What is native on Windows 11 — and what is not yet wired

Everything below is compiled only for Windows (`cfg(windows)`) in `crates/kratos-app/src/platform/`. The first seven rows existed before; the DPAPI, SAPI, hotkey, GDI capture and clipboard rows were added later and type-check cleanly against the Windows target with clippy, but like the rest they have not been executed on a real Windows machine from this workspace (see section 9).

| Area | Status |
|---|---|
| Window inventory and focus/minimize/maximize (`EnumWindows`, `ShowWindow`, `SetForegroundWindow`) | native |
| Synthetic input via `SendInput`: pointer, left/right/middle click, double-click, wheel, Unicode typing, named keys, chords/hotkeys | native |
| Media keys (play/pause, next, previous, stop, mute, volume) | native |
| Power plan switch via `powercfg` (Balanced ↔ High Performance) | native |
| Working-set trim (`EmptyWorkingSet`) | native |
| Startup registration in `HKCU\...\Run` | native |
| Exclude the HUD window from screen capture (`SetWindowDisplayAffinity`, `WDA_EXCLUDEFROMCAPTURE`) | native |
| DPAPI secret storage (`secret_store` / `secret_load` / `secret_remove`, per-user encrypted blobs in `%APPDATA%\Kratos\secrets`) | native |
| Speech synthesis via SAPI 5 `SpVoice` (`speak`) | native |
| Global hotkeys: `Alt+Space` wake and double-Esc kill switch, wired into the HUD (`hotkeys` module) | native |
| GDI primary-screen capture with PNG output (`capture_screen`, returns `width`, `height`, `png_base64`) | native |
| Clipboard text get/set (`clipboard` with `{"op":"get"}` or `{"op":"set","text":"…"}`) | native |

Not implemented yet (the code returns an explicit "not configured" error rather than pretending): WebAssembly plugin runtime (`[prometheus]` / `run_wasm_plugin`), camera features (gesture control, sentry motion, biometric frame), BLE/drone/Android hardware bridges, and the full HUD-driven conversational loop (the HUD currently renders state; the model/voice loop is exposed through the MCP server, `kratos doctor`/`bench` and the `kratos-voice` crate APIs).

The portable crates (`kratos-core`, `kratos-memory`, `kratos-actions`, `kratos-voice`, `kratos-mcp`) pass their tests on Linux, the host used to assemble this project; the code is written to be portable and on non-Windows hosts most hardware hooks deliberately return `NotConfigured`.

These native features are reachable through `NativeHooks::system_control(op, arg)` (the same entry point the MCP bridge uses): `snapshot`, `processes`, `desktop_dir`, `host_info`, `media`, `power_plan`, `trim_working_set`, `list_windows`, `window_control`, `act`, `overlay`, `startup`, `speak`, `clipboard`, `capture_screen`, `secret_store`, `secret_load`, `secret_remove`.

`kratos doctor` reports the Windows backend per feature (capture, DPAPI store, hotkeys, synthetic input, speech, clipboard) alongside the portable checks.

## 8. Browser preview (design mock only)

`preview/` is a static, dependency-free mock of the HUD look: open it with any static server, e.g.

```sh
python3 -m http.server 3000 --directory preview
```

then visit `http://localhost:3000/`. `index.html` loads additive layers in this order: `styles.css`, `hud-v2.css`, `holo.css`, `hud-extension.css`, `wires.css`, `hud-chrome.css`, and scripts `app.js`, `holo.js`, `hud-extension.js`, `wires.js`, `hud-chrome.js`. Every number in the preview is simulated. `preview/app.js` mirrors the 51-capability list from `crates/kratos-actions/src/registry.rs` — keep the two in sync when that list changes.

## 9. Verify your build

```sh
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo check -p kratos-app --target x86_64-pc-windows-msvc   # type-checks the Windows-only modules from any OS
# on a Linux machine without MSVC's lib.exe, the MinGW target is the stand-in:
cargo check -p kratos-app --target x86_64-pc-windows-gnu
cargo clippy -p kratos-app --target x86_64-pc-windows-gnu -- -D warnings
```

The cloud workspace this project was assembled in is Linux: it runs the portable tests, clippy, the naga shader validation tests and a Windows *type-check* against the `x86_64-pc-windows-gnu` target (the `msvc` target check needs MSVC's `lib.exe`, which the cloud VM does not have). A MinGW release build of the exe was attempted there but ran out of memory in the VM while compiling `windows`, so no binary ships in this folder. The HUD has not been seen on a real GPU and the Windows-only modules (DPAPI, SAPI, hotkeys, GDI capture, clipboard) compile for Windows but have not been executed on Windows yet; the first real-hardware check is `doctor` and `run` either on the exe downloaded from the GitHub Actions run (see the section at the top) or after the one-click build on your Windows 11 laptop. The cloud VM also has too little memory to link the release exe itself, which is why the workflow exists.

## 10. Project layout

```
crates/
  kratos-core/     config, secrets names, safety gate (confirmation tickets, hard stop), shared types
  kratos-memory/   Cerebro: SQLite + FTS5 + embeddings recall
  kratos-actions/  the 51-capability registry, telemetry, files, network, PlatformHooks trait
  kratos-voice/    DSP, cpal audio, Gemini Live realtime session and voice routing
  kratos-mcp/      MCP stdio server, tool schemas, client config
  kratos-app/      the `kratos` binary: CLI, bridge, doctor, bench, wgpu HUD, platform backends
preview/           browser-only HUD design mock (not the product)
scripts/           build-windows.ps1 one-click Windows handoff
.github/workflows/build-windows.yml  CI that builds kratos.exe on a Windows runner and uploads it
```
