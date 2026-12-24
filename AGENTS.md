# Project notes

Coding agents read this file before every change. Add anything they should always remember about this project.

## What KRATOS is
- A native Windows 11 x64 J.A.R.V.I.S.-class assistant in pure Rust, shipped as `kratos.exe` (GUI subsystem, crate `kratos-app`, binary `kratos`) plus the `kratos.com` console launcher (crate `kratos-console`). Keep both in one folder. Version 0.2.5.
- Product rules: no Electron, WebView, Python or Node in the product; Win32/WinRT through the `windows` / `windows-sys` crates; low CPU/GPU/RAM (no busy loops, never block the winit thread or an audio callback).
- `preview/` is a dependency-free browser design showcase. It simulates everything and never touches the host; never claim its controls do.

## Commands handed to the user (hard rule)
- Never give the user commands that delete, mirror or overwrite files outside a fresh folder: no `robocopy /MIR`, `Remove-Item -Recurse`, `del /s`, `rd /s`, `git clean`, `git reset --hard`.
- Every copy/extract block must first check it is in the expected folder and stop if not (`if (-not (Test-Path .\Cargo.toml)) { throw "wrong folder" }`), and prefer a dry run (`robocopy /L`) before any copy.
- Pushing a source zip: `git clone` into a new empty folder, `Expand-Archive` into it, then `git add/commit/push`. Nothing in that flow deletes files.

## Toolchain
- Rust **1.97.0**, pinned in `rust-toolchain.toml` and in CI (`dtolnay/rust-toolchain`). Edition 2021.
- In the cloud VM `static.rust-lang.org` is blocked, so `rustup` cannot install toolchains, targets or `rust-src`. The installed `stable` is 1.97.0: run cargo with `RUSTUP_TOOLCHAIN=stable`. The Windows std is built from source with `-Zbuild-std`; if `rust-src` is missing, sparse-clone `library/` of rust-lang/rust at the toolchain's commit (`rustc -vV`) and symlink it to `$(rustc --print sysroot)/lib/rustlib/src/rust/library`.
- Never share one `CARGO_TARGET_DIR` between different copies of this repo: Cargo names workspace crates by their workspace-relative path, so a build can silently reuse another copy's artifacts. If you must share, run `find crates -name '*.rs' -exec touch {} +` before every cargo command.
- Linux build deps: `libasound2-dev` + `pkg-config` (cpal/ALSA), `gcc-mingw-w64-x86-64` (windows-gnu builds), `mesa-vulkan-drivers` (lavapipe, for offscreen HUD snapshots), `wine64` (smoke tests).
- `sysinfo` is pinned to `=0.38.4`. `windows` is pinned to **0.61** on purpose: wgpu pulls `windows` 0.62 with a large feature set and Cargo unifies features per major version, so 0.62 here would make that build heavier.
- Release binaries: windows-gnu cross-build (`RUSTC_BOOTSTRAP=1 cargo build --release -Zbuild-std=std,panic_abort --target x86_64-pc-windows-gnu -p kratos-app -p kratos-console`, ~2.5 min warm, ~1.5 GB peak). MSVC builds come from CI.
- **Release tooling:** `scripts/check-release.ps1 -Tag vX.Y.Z` checks a published release (files, checksums, attestation, version, doctor). `scripts/publish-release.sh` and `publish-mobile.sh` are the only way assets get onto a release (`mobile/RELEASE.md`). `soak.yml` + `scripts/soak.ps1` use the real HUD for 20 minutes on a runner and fail on growing handles, GDI/USER objects, threads or memory; fix the leak, do not raise the allowance.

## Workspace layout
- `kratos-core`: `config` (all `[sections]` incl. `[hud]`, `[orb]`, validation, `Secrets` + `with_credential_store`, `user_data_dir()` = `%APPDATA%\Kratos`), `safety` (`SafetyGate`), `events` (`EventBus`, `KratosEvent` incl. `Stats`/`Lock`, `LiveLevels` with 48-band spectra), `types`.
- `kratos-memory`: Cerebro schema v3 (tags, importance, pins, content hash), hybrid recall (FTS5 BM25 + word/char-trigram embeddings + recency + importance), near-duplicate merge, export/import, turns, reminders, key/value, `prune`.
- `kratos-actions`: `registry` (53 capabilities), `engine/` (dispatch for all 53 ids), `engine/uia.rs` = `desktop_control` ops `ui_snapshot`/`ui_act`, `uia` (pure UI Automation logic: compaction, fuzzy names, destructive labels, app maps, verifier; the Windows half is `kratos-app/src/platform/windows/uia.rs`), `agent` (tools: `capability`, `desktop_action`, `app_action`, `app_list_actions`, `skill`, `ui_snapshot`, `ui_act`), `brain` (`FallbackBrain`), `intent`, `timeparse`, `apps`, `prometheus` (wasmi plugins), `telemetry`, `files`, `network`, `host`.
- `kratos-voice`: `dsp`, `audio` (cpal capture, `StreamingPlayer` with soft limiter), `spectrum` (in-crate FFT → 48 bands), `realtime` (Gemini Live over `BidiGenerateContent` incl. tool calls and typed text), `duplex` (`gemini-live-duplex-1`: the Live Interactions API, takes no text), `omni` (Qwen on Model Studio), `wire` (the writer task of both), `link` (one sink/stream for all three, used by the engine), `models` (which model a session gets: used up until midnight Pacific, benched after two refusals), `check` (`kratos live-check [--model NAME]`, hidden: one real session, every protocol step printed; proves what the docs leave open, costs one free session), `speech`, `engine` (`VoiceEngine` + `VoiceHost`), `speaker` (voice lock: MFCC + GMM speaker verification, `SpeakerGate`/`VoiceLockGate`), `enroll` (enrollment recorder/session), `uplink_lock` (per-route voice lock glue used by `engine`).
- `kratos-connectors`: MCP *client* (stdio with a kill-on-close Job Object; Streamable HTTP + SSE; OAuth 2.1 PKCE loopback, RFC 9728/8414 discovery, RFC 7591 registration), `Hub` (tool registry `<server>__<tool>`, write classification, untrusted wrapping, rate limit), native `google` (Gmail/Calendar/Drive), `github`, `spotify`, `catalog`. The engine's `connectors` capability and `Agent::all_tools` expose it; tokens live only in the DPAPI vault (`Kratos:connector:<name>`).
- `kratos-mcp`: stdio JSON-RPC server (tools, resources, prompts, completion, logging), `DesktopBridge` trait (new methods need default bodies).
- `kratos-console`: the `kratos.com` launcher (forwards args/stdio to `kratos.exe`, returns its exit code).
- `kratos-app`: `main`, `cli`, `commands`, `runtime`, `live` (real data for `kratos snapshot`), `link` (HUD/runtime contract), `bridge`, `doctor`, `bench`, `logging`, `crash`, `hud/` (`frame.rs` = Rust↔WGSL uniform contract; `core.rs` arc core, `fx.rs` bloom/glass/wing compositor, `orb/` particle orb + overlay window + glass panel, `cursor.rs`, `detail.rs` micro-instruments, `ui.rs`/`state.rs`/`input.rs`/`gpu.rs`, `text.rs` with embedded OFL fonts), `platform/` (facade + Windows backend), `build.rs`.

## Contracts that tests or scripts depend on
- **App pack:** every `apppack/*.toml` entry must pass `apppack::tests::every_embedded_pack_file_parses_and_validates_cleanly` (≥150 apps, ≥1500 actions). Never invent shortcuts or URIs; pack shortcuts only go to a verified foreground window (`apppack/exec.rs`). WhatsApp stays out of the pack.
- **Preview sync:** `registry::preview_js()` must appear verbatim in `preview/app.js` (test `preview_registry_is_in_sync`). Regenerate with `kratos capabilities --preview-js`.
- **doctor/bench JSON** (used by scripts and CI): `doctor --json` → `.ok`, `.config_path`, `.config_exists`, `.checks[].{level,label,detail}` (`Ok`/`Warn`/`Fail`); `bench --json` → `.memory.{entries,search.p50_ms,search.p95_ms,remember_total_ms,embed_us_per_call}`, `.telemetry.p50_ms`. Add fields freely; never rename these.
- **CI smoke tests:** `kratos --version`, `kratos capabilities --json` = exactly 53 entries.
- **Config:** `kratos.example.toml` must parse to exactly `KratosConfig::default()`. Notable defaults: `general.theme = "orb"` (palette follows `orb.color`, default `#FF3B1F`), `orb.size = 120`, `hud.lock_on_start = true`, `hud.transparent = false` (opaque by default: transparent composition left some GPUs with a blank window).
- **frame.rs:** WGSL structs mirror `CoreParams`/`FxParams` field-for-field; sizes are pinned by tests.

- **UI maps:** Cerebro key/value keys `uia.map.*` are operational data (per-app UI Automation locators). They must stay on disk in every memory mode and are not user memories.
- **Agent tools:** `agent::tools()` = `capability`, `desktop_action`, `ui_snapshot`, `ui_act` (in that order; Gemini Live gets the same list).

## Windows specifics
- Type-check from Linux (zero warnings): `RUSTUP_TOOLCHAIN=stable RUSTC_BOOTSTRAP=1 cargo clippy -Zbuild-std=std,panic_abort --target x86_64-pc-windows-gnu --workspace --all-targets -- -D warnings`. MSVC is verified by CI.
- **Two binaries:** `kratos.exe` uses `#![windows_subsystem = "windows"]`, so a double-click never shows a console. `kratos.com` (PATHEXT resolves .COM first) runs `kratos.exe` with inherited stdio and `KRATOS_CONSOLE_LAUNCHER=v1;pid=…;event=…`, ignores Ctrl+C itself and returns the child's exit code. CLI paths attach to the parent console and restore redirected handles; MCP over pipes works through either binary.
- **Resources:** `build.rs` (shared by both crates via `include!`) writes a `.res`: icon group from `assets/kratos.ico`, version info from `CARGO_PKG_VERSION`, manifest (asInvoker, Common Controls v6, Win10/11, PerMonitorV2, longPathAware, UTF-8 code page). MSVC links it directly with `/MANIFEST:NO`; GNU uses windres (`$WINDRES`, mingw, llvm-windres) or a built-in COFF writer. `KRATOS_NO_RESOURCES=1` skips it.
- HUD single instance: mutex `Local\KratosHudSingleton`; a second launch focuses window class `KratosHud`.
- COM/WinRT runs on threads the backend owns (MTA); winit's main thread is STA. SAPI lives on a persistent thread.
- **Full access** (`kratos-app/src/fullaccess/`, `kratos_connectors::rights`): the task `\KRATOS\FullAccess` may only ever start the copy in `%ProgramFiles%\KRATOS Full Access` (administrators write, users read). `fullaccess::judge` decides whether it may be used; anything unexpected means a normal start plus one sentence. Start programs with `rights::command` (never `Command::new` with a name or path from settings, a routine or `PATH`), run file work through the engine's `FILE_WORK` list or `file_work`, and use `fullaccess::home_exe()` instead of `current_exe()` for anything that is stored (sign-in entry, shortcuts, MCP config). `scripts/test-installer.ps1` holds the end-to-end checks.
- Input injection uses virtual-desktop coordinates; low-level hooks ignore injected events; the HUD refuses confirm holds from injected input (`platform::last_press_injected()`).
- In `unsafe fn` bodies use explicit `unsafe {}` blocks with `// SAFETY:` comments.
- Data: `%APPDATA%\Kratos\` holds `kratos.toml`, `.env`, `cerebro.db`, `orb.json`, `plugins\`, `secrets\` (DPAPI, percent-encoded names), `logs\` (`kratos.log` rotated at 5 MB, `crash-*.log`), `voiceprint.bin` (voice lock, DPAPI-sealed), `captures\`, `trash\`, `browser-profile\`.

## Safety invariants (never weaken)
- Remote callers can ask, never approve: the Telegram relay creates pending confirmations; `kratos mcp` (its own process) refuses destructive requests with a run-it-locally notice. No remote path reaches `SafetyGate::confirm_local`.
- Hard stop: double-Esc raises the session-wide latch `Local\KratosHardStop`, halting every KRATOS process. It is cleared only locally (HUD RESUME, `resume` typed in the HUD, or `kratos resume`). `session_resume` over MCP always refuses.
- Safety words are handled before any model sees the text (`kratos_core::stop_command`, whole utterance or first word, English + Hindi): soft `stop`/`cancel`/`enough`/`ruko`/`bas` cancel the turn in flight, speech, pending Gemini calls and the Live session without latching; hard `halt`/`abort`/`freeze`/`kill switch`/`emergency stop` latch the hard stop. The voice engine checks streaming partial and final transcripts and typed text; a stop word is never forwarded to a model and never waits behind a running turn. The presentation lock (`lock`/`unlock`) never weakens gating.
- Action-layer brakes (`kratos-actions/src/guard.rs`, enforced in `CapabilityEngine::invoke_inner` / `Agent::execute_tool`): same app ≤ 1 launch per 10 s, ≤ 3 launches per 30 s unless the utterance asked for N copies; > 3 identical model calls in 60 s latch the hard stop. Gemini Live call ids execute at most once (ledger in `kratos-voice` engine); feedback turns ("do it faster next time") never run tools.
- Confirmation tickets are single-use, expire after `confirm_ttl_secs`, need a 1 s physical hold after a 0.7 s arm delay, and execute only the exact action shown.
- `Esc` is never swallowed by the double-Esc hook; `Esc` in the HUD never quits.
- Secrets: config stores only names; `Secrets` is not `Debug`/`Serialize`; never log secret values.
- Camera features open the device only for the scan and release it afterwards.

## Coding rules
- No `todo!()`, `unimplemented!()`, placeholder bodies, fake data or fake return strings. Missing hardware/credentials → `KratosError::NotConfigured("what to set up")`.
- Zero warnings: `cargo clippy --workspace --all-targets --locked -- -D warnings` on Linux and the windows-gnu clippy above; `cargo fmt --all --check` (rustfmt.toml: max_width 140).
- Every WGSL shader is validated with naga in a unit test; GPU renders are `#[ignore]` tests or `kratos snapshot`.
- Keep pure logic in cfg-independent modules so it is tested on Linux.
- `preview/` dev server (dev tooling only, not shipped): `python3 -m http.server 3000 --directory preview --bind 0.0.0.0`.
- Wine smoke tests: the windows-gnu release binaries pass (24 pass / 0 fail). Wine lacks `pdh.dll!PdhEnumObjectsW` (sysinfo CPU), so `bench`, `system_monitor`/`system_utility` and the HUD runtime abort under Wine only.
- Clippy `missing_const_for_thread_local` is allowed on the engine's `thread_local!` statics (false positive on the windows-gnu std build).
