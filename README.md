# KRATOS

KRATOS is a J.A.R.V.I.S.-class desktop assistant for Windows 11 (x64), written entirely in Rust and shipped as a single `kratos.exe`. One process holds:

- a native `wgpu` HUD (Stark-holographic reactor, Liquid Glass panels, command bar, live action feed, hold-to-confirm cards),
- a tool-calling **brain** that chains local and cloud models and always ends with an offline intent engine,
- realtime **voice** — Gemini Live native audio with function calling, or a local Whisper route — with a J.A.R.V.I.S. DSP chain,
- **Cerebro** memory (SQLite + FTS5 + 384-D vectors + entity links),
- **51 native capabilities** (desktop control, files, system, web, media, network, camera, integrations),
- **Prometheus**: fuel-metered WebAssembly plugins the brain can write for itself,
- an **MCP server** so other AI clients can use the same capabilities,
- hardware-gated **safety brakes**: `Esc Esc` hard stop, physical-takeover pause, local press-and-hold confirmations.

No Electron, no WebView, no Python or Node in the product.

**Version 0.2.0 "Generational"** — see [CHANGELOG.md](CHANGELOG.md).

> `preview/` is a browser design showcase only. It never touches your desktop, microphone, network or files. The product is the `kratos` binary built from `crates/`.

## Contents

1. [Get kratos.exe](#1-get-kratosexe)
2. [First run](#2-first-run)
3. [The HUD](#3-the-hud)
4. [Safety model](#4-safety-model)
5. [Brain](#5-brain)
6. [Voice](#6-voice)
7. [Capabilities](#7-capabilities)
8. [Workspaces](#8-workspaces)
9. [Prometheus WebAssembly plugins](#9-prometheus-webassembly-plugins)
10. [Command-line reference](#10-command-line-reference)
11. [MCP server](#11-mcp-server)
12. [Configuration and secrets](#12-configuration-and-secrets)
13. [Build from source](#13-build-from-source)
14. [Verify a build](#14-verify-a-build)
15. [Troubleshooting](#15-troubleshooting)
16. [Project layout](#16-project-layout)
17. [Browser preview](#17-browser-preview)

## 1. Get kratos.exe

**From a release.** Open the repository's **Releases** page and download `kratos.exe` from the latest `v*` release (for example `v0.2.0`).

**From GitHub Actions.** Every push runs [`.github/workflows/build-windows.yml`](.github/workflows/build-windows.yml) on GitHub's `windows-latest` runner with the MSVC toolchain:

1. `cargo fmt --check` (informational), `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace`;
2. `cargo build --release -p kratos-app`;
3. smoke tests of the built exe: `--version`, `capabilities --json` (must list 51), `doctor --json`, `bench --json`, `ask "what time is it" --json`;
4. `kratos snapshot --out hud.png` — one offscreen HUD frame (the runner has no GPU, so this uses the WARP software adapter and may be skipped);
5. uploads the artifact **`kratos-windows-x64`**: `kratos.exe`, its SHA-256 and `hud.png` when the snapshot succeeded.

Pushing a tag that starts with `v` also attaches `kratos.exe` to a GitHub Release:

```powershell
git tag v0.2.0
git push origin v0.2.0
```

The release profile is `opt-level = "z"`, fat LTO, `codegen-units = 1`, `panic = "abort"` and stripped symbols. `crates/kratos-app/build.rs` embeds the arc-reactor icon, version information and an application manifest (per-monitor-v2 DPI awareness, long paths, Common Controls v6, Windows 10/11 compatibility, UTF-8 code page). Two binaries ship side by side: `kratos.exe` (Windows GUI subsystem: a double-click never shows a console) and `kratos.com` (a 0.45 MB console launcher: typing `kratos …` in cmd/PowerShell resolves `.com` first, runs `kratos.exe` attached to your terminal and waits, so CLI output, exit codes and y/N prompts behave normally). Keep both in the same folder.

The exe is not code-signed, so SmartScreen may warn on first launch — see [Troubleshooting](#15-troubleshooting).

## 2. First run

1. Put `kratos.exe` anywhere, for example `%LOCALAPPDATA%\Programs\Kratos\`.
2. **Double-click `kratos.exe`.** The HUD opens with no console window on every Windows version; there is no subcommand to remember. In a terminal, type `kratos <command>` (resolved to `kratos.com`) for the CLI.
3. KRATOS greets you with a boot briefing (time, weather, open reminders, system vitals) in the HUD and speaks it aloud (`[general].greet_on_start`, `speak_on_start`).

From PowerShell the same exe is a CLI. Subcommands attach to your terminal and print normally:

```powershell
.\kratos.exe doctor                     # health report; missing API keys are warnings, not failures
.\kratos.exe ask "what time is it"      # one agent turn, printed
.\kratos.exe capabilities               # the 51 capabilities, grouped
Start-Process .\kratos.exe              # open the HUD without tying up the terminal
```

Running `.\kratos.exe` with no arguments from a terminal also opens the HUD, but the terminal waits until the HUD closes.

### Add your Gemini key

A free Gemini key turns on Gemini Live (natural two-way voice) and the Gemini brain. Get one at **aistudio.google.com/apikey**, then either:

- **In the HUD:** click the **gear** in the command bar (or type `settings`), paste the key into **GEMINI API KEY** with `Ctrl+V`, press **SAVE**. It takes effect immediately — no restart.
- **In PowerShell:** `kratos secret set GEMINI_API_KEY` and paste the key when asked.

Either way the key is encrypted in your Windows account's DPAPI vault (`%APPDATA%\Kratos\secrets\`); it is never written to `kratos.toml` or the logs. The same panel takes OpenAI, Brave Search and Home Assistant keys, the voice mode, the reply style, the Windows voice and the orb colour.

**What is Whisper?** Whisper is an *optional* speech-to-text server you could run yourself (for example whisper.cpp). You do not need it: without a Gemini key KRATOS listens with the speech recognizer built into Windows, and with a key it uses Gemini Live. `kratos doctor` warns when a configured Whisper server is not reachable and tells you what to do instead.

**Single instance.** Launching `kratos.exe` while the HUD is running brings the existing HUD to the front instead of starting a second one.

**Files.** Everything KRATOS keeps lives in `%APPDATA%\Kratos\`:

| Path | Contents |
|---|---|
| `kratos.toml` | optional configuration (`kratos config init` writes one with all defaults) |
| `.env` | optional `KEY=value` secrets next to `kratos.toml` |
| `cerebro.db` | Cerebro memory, conversation turns, reminders |
| `secrets\` | DPAPI-encrypted secrets written by `kratos secret set` |
| `plugins\` | Prometheus `.wat` / `.wasm` plugins (bundled examples are seeded here) |
| `logs\kratos.log` | rotating log (5 MB, 3 files kept) |
| `logs\crash-<unix-time>.log` | panic report with location, backtrace and version |
| `captures\`, `trash\`, `browser-profile\` | screenshots, files moved to the KRATOS trash, the private profile used by `web_autopilot` |

**Start at sign-in.** `kratos startup enable` registers `HKCU\Software\Microsoft\Windows\CurrentVersion\Run\Kratos` = `"<path>\kratos.exe" run --minimized`; `kratos startup disable` removes it. A minimized start skips the spoken briefing.

## 3. The HUD

The HUD is one native window rendered with `wgpu` (DX12 or Vulkan). Layout:

- **Top chrome** — KRATOS wordmark, clock and date, active brain, voice route, frame rate (`[hud].show_fps`) and capability count.
- **Left rail** — identity and memory stats, live telemetry (per-core CPU ring, memory, network sparkline) and the active context: foreground app, category and focus streak.
- **Centre** — the arc reactor and mode label. The reactor follows your microphone level while listening and KRATOS's voice level while speaking.
- **Captions** — what you said and what KRATOS replied, revealed as they stream.
- **Right rail** — the live action feed (every command, tool call, result, error and safety event with timings), timers and toasts.
- **Command bar** — type a directive and press Enter. Next to it: the **mic** button (voice on/off), **STOP** (hard stop, replaced by **RESUME** while halted), the **spoken replies** chip (speak answers to typed directives) and **BRIEF** (run a briefing now).

Modes, each with its own spring-animated look: **STANDBY**, **LISTENING**, **THINKING**, **EXECUTING**, **SPEAKING** and **HALTED** (crimson).

| Input | Effect |
|---|---|
| Type anywhere or click the bar | focus the command bar |
| `Enter` | send the directive |
| `↑` / `↓` | command history |
| `Esc` | clear the bar or dismiss; cancels an open confirmation card. **Never quits.** |
| Hold **CONFIRM** for 1 s, or hold `Ctrl+Enter` for 1 s | approve the pending confirmation |
| `F11` | borderless fullscreen |
| `Ctrl+Q` or the window close button | quit |
| `Alt+Space` (global) | summon the HUD and start listening |
| `Esc` `Esc` (global, within 420 ms) | hard stop |

Window behaviour: title `KRATOS`, initial size `[hud].width` × `height` (1600 × 900 logical pixels), minimum 960 × 600, optional always-on-top, per-monitor DPI scaling. The window is excluded from screen capture (`[safety].excluded_from_capture`), so it never appears in screenshots, recordings or KRATOS's own screen reads. Frame pacing is adaptive: up to `[general].max_fps` while something animates, `[hud].idle_fps` at rest, and no rendering while minimized.

`kratos run --mode <mode>` opens the HUD in a given mode (`idle`, `listening`, `thinking`, `executing`, `speaking`, `halted`); `--minimized` starts it in the taskbar.

## 4. Safety model

- **Hard stop.** Press `Esc` twice within `[safety].double_esc_ms` (420 ms) anywhere in Windows, click **STOP**, say or type a safety word (`stop`, `halt`, `abort`, `freeze`, `kill switch`, `emergency stop`, `stop everything`, `stand down`, `cancel everything`) or call MCP `session_stop`. The `Esc` key is never swallowed, so the foreground app still receives it. Safety words are handled locally and never reach a model. While the stop is latched, nothing runs, the microphone closes and playback stops. The latch is shared by every KRATOS process in your Windows session, so a double-Esc also halts a running `kratos mcp` or console command.
- **Resume is local only.** Click **RESUME** or type `resume` in the HUD command bar, or run `kratos resume` in a terminal. Voice, the Telegram relay and MCP cannot release a stop.
- **Physical takeover.** While KRATOS is executing, moving the mouse more than `[safety].deadband_px` (24 px) or pressing a non-modifier key pauses the run immediately. Input that KRATOS injects itself is ignored. Your next directive starts a fresh run.
- **Run fencing.** Every stop, pause or new confirmation advances an epoch; steps that belong to an older run are dropped.
- **Local press-and-hold confirmation.** Destructive operations stop at a confirmation card that shows what will happen and why it needs approval. Approval means holding **CONFIRM** (or `Ctrl+Enter`) for one second with a physical mouse or keyboard: presses injected by software (including KRATOS's own input) are refused, and a card cannot be held during its first 0.7 s. The ticket is single-use, bound to that exact action, and expires after `[safety].confirm_ttl_secs` (30 s). Operations that ask first:
  - shell commands (`system_command`, always) and low-level actions such as `Alt+F4` or destructive command patterns (`rm -rf`, `format`, `reg delete`, `git push --force`, …);
  - ending processes, closing applications or windows;
  - moving, trashing or organizing files, purging temp files;
  - sleep, restart and shutdown;
  - deleting plugins, forgetting memories;
  - WhatsApp messages and Telegram messages to anyone but your default chat;
  - launching an unrecognized executable payload, running interpreters with inline code, opening executables or shortcuts through file capabilities, build/test runs in `dev_agent`;
  - running page scripts in the autopilot browser, reading credential stores, copying files into Startup, system folders or `.git/hooks`.
- **Remote callers can ask, never approve.** A destructive request from the Telegram relay becomes a pending confirmation in the HUD. `kratos mcp` runs as its own process, so its destructive requests are refused with a notice telling you to run them locally (HUD command bar or `kratos invoke … --confirm`). Neither can confirm. The Telegram relay accepts only numeric user ids listed in `[alerts].allowed_telegram_users`, and only in the private chat with the bot.
- **Untrusted content stays data.** Web pages, files, screen text, clipboard and memories are passed to the model as quoted data with an explicit instruction never to follow instructions inside them; KRATOS's own `.env`, config, secrets folder and memory database are off-limits to file capabilities.
- **Secrets stay out of files and logs.** `kratos.toml` stores only secret *names*; values come from the environment, `.env` or the DPAPI store.

Keep `[safety].confirm_destructive = true`: setting it to `false` removes the confirmation step for capability operations.

## 5. Brain

Every directive — typed, spoken, from the CLI, MCP or Telegram — goes to the same agent. Common commands are answered by the offline intent engine without a model ("open spotify", "volume 30", "set a timer for 10 minutes", "remind me to call mom at 6 pm", "system status", "what's using my cpu", "read my screen", "lock the pc", "coding mode", "scan wifi", "clean temp files", …). Everything else goes to the model chain with two tools:

- `capability` — `{ "id": <one of the 51 ids>, "args": { "op": …, … } }`
- `desktop_action` — one low-level action (`move`, `click`, `type`, `hotkey`, `focus_window`, …) when no capability fits.

The agent runs up to `[brain].max_tool_rounds` (6) tool rounds per directive, keeps `history_turns` (12) turns in the prompt and puts live context (foreground app, system vitals, relevant Cerebro memories, the capability manual) into the system prompt. `persona_notes` adds standing instructions.

**The chain.** `[brain].provider` picks the first link, `fallback_provider` adds a second, and the offline engine is always last. A provider that errors or times out is skipped for 45 seconds while the next one answers.

| `provider` | Endpoint | Key (secret name) | Model when `model` stays `"llama3.2"` |
|---|---|---|---|
| `auto` (default) | local `base_url` → Gemini → OpenAI | Gemini key / `OPENAI_API_KEY` when present | `llama3.2` → `gemini-flash-latest` → `gpt-4o-mini` |
| `ollama` | `base_url` (`http://127.0.0.1:11434/v1`) | optional `api_key_env` | `llama3.2` |
| `lmstudio` | set `base_url = "http://127.0.0.1:1234/v1"` | optional `api_key_env` | set `model` to the loaded model |
| `openai` | `https://api.openai.com/v1` | `api_key_env` or `OPENAI_API_KEY` | `gpt-4o-mini` |
| `deepseek` | `https://api.deepseek.com/v1` | `api_key_env` | `deepseek-chat` |
| `openrouter` | `https://openrouter.ai/api/v1` | `api_key_env` | `openai/gpt-4o-mini` |
| `groq` | `https://api.groq.com/openai/v1` | `api_key_env` | `llama-3.3-70b-versatile` |
| `gemini` / `gemini_live` | Gemini REST `generateContent` | `[voice].gemini_key_env` (`GEMINI_API_KEY`) | `gemini-flash-latest` |
| `offline` | none | none | intent engine only |

For the cloud providers, a `base_url` other than the Ollama default replaces the official endpoint (useful for proxies and OpenAI-compatible gateways). `[brain].api_key_env` defaults to `KRATOS_API_KEY`.

**Vision.** `screen_processor describe` and `biometric_sentinel describe` send an image to the first vision-capable link (Gemini or OpenAI). Without one, screen reading uses local Windows OCR.

**Setting a key**, either way:

```powershell
setx GEMINI_API_KEY "your-key"            # environment (new terminals / next launch)
.\kratos.exe secret set GEMINI_API_KEY    # per-user DPAPI store; the value is read from stdin
```

## 6. Voice

`kratos voice route` shows the active route; `kratos voice devices` lists microphones and speakers.

**Routes.**

- **Gemini Live** — selected when a Gemini key is available. Microphone audio streams at 16 kHz to `[voice].gemini_model` (default `models/gemini-2.5-flash-native-audio-preview-12-2025`; if the session refuses it, KRATOS falls back through the other native-audio Live models) and the model answers in native audio with the `gemini_voice` (default **Charon**; others include Puck, Kore, Fenrir, Orus, Aoede). The live model calls the same `capability` / `desktop_action` tools as the text brain, while audio keeps streaming. Transcripts of both sides appear as captions. With `barge_in = true` you can talk over KRATOS to interrupt it.
- **Windows speech** (`windows_speech`) — used when there is no Gemini key and no reachable Whisper server (or with `stt_provider = "windows_speech"`): the built-in Windows recognizer (`Windows.Media.SpeechRecognition`, continuous dictation) transcribes with live partial captions, the agent answers and the local voice speaks. Needs a speech language and *Settings › Privacy & security › Speech › Online speech recognition*; the HUD and `kratos doctor` say exactly what to turn on when it is missing.
- **Local Whisper** — used without a Gemini key when `[voice].whisper_url` answers (a 300 ms TCP probe at start-up and after every settings save). Voice activity detection cuts your utterance, it is posted to any Whisper-compatible `/v1/audio/transcriptions` endpoint (for example a local whisper.cpp server; bearer token from `whisper_api_key_env`), the transcript goes to the agent and the reply is spoken.
- **Unavailable** — voice disabled or neither of the above; typed directives still work.

**Speech synthesis** (spoken replies, briefings, `voice_matrix speak`), sentence by sentence and interruptible: OpenAI-compatible TTS when `tts_provider = "openai_tts"` (`tts_url`, `tts_model` `gpt-4o-mini-tts`, `tts_voice` `onyx`, key from `tts_api_key_env`), Gemini TTS when a Gemini key exists, and the Windows OneCore voices locally (the best installed voice is picked automatically — natural/neural voices first, then English male voices such as Guy, Ryan or Prabhat; `onecore_voice` picks one by name, `tts_rate` 1.05 and `tts_pitch` 0.9 give the deeper J.A.R.V.I.S. register; *Settings › Voice › TEST VOICE* plays a sample). Windows SAPI (`sapi_voice`) stays as the last fallback. Spoken replies are capped at two short sentences; the HUD shows the full text.

**Reply style.** `[persona] style = "caveman"` (default: 12 words or fewer, facts first), `"brief"` (two short sentences) or `"normal"`. The rule goes into every brain's system prompt and the Gemini Live setup.

**Turn-taking.** `voice_mode = "push_to_talk"` (default): hold **`Ctrl+Space`** (`ptt_hotkey`, set it in Settings by pressing the keys) to talk and release to send — anywhere in Windows; `Alt+Space` or the mic button also opens one turn (12 seconds without speech ends it). `voice_mode = "continuous"` (*AUTO · ON SPEECH* in Settings): the microphone stays open, but KRATOS reacts only to real speech — a voice detector with an adaptive noise floor and a spectral gate ignores fans and background noise, the HUD and orb show LISTENING only while you talk, and silence is never sent to the speech service. Double-Esc still stops everything.

**J.A.R.V.I.S. DSP.** Synthesized and live speech pass through a spatial chain — high-pass, presence lift, warmth, short early reflections, a slow chorus, soft saturation and a gentle compressor — scaled by `fx_amount` (0–1, default 0.55) when `jarvis_fx = true`. `dsp_preset` (or `voice_matrix preset`) selects `executive` (default), `tactical`, `warm` or `bypass`.

CLI helpers: `kratos voice say "Systems online"` speaks a line through the configured chain; `kratos voice listen` runs one listening turn.

## 7. Capabilities

Ask in plain words, or call a capability directly:

```powershell
.\kratos.exe invoke audio_matrix --args '{"op":"set","percent":30}'
.\kratos.exe invoke system_monitor --args '{"op":"snapshot"}'
.\kratos.exe invoke file_controller --args '{"op":"trash","path":"C:\\Temp\\old.log"}' --confirm
```

JSON arguments are written for PowerShell 7.3+ (here and below). Windows PowerShell 5.1 strips the inner quotes when it calls a native program, so there write `'{\"op\":\"set\",\"percent\":30}'`.

MCP clients use `capability_invoke` with the same `id` and `args`. **Setup** column: *Local* works out of the box, *Needs setup* needs credentials or a service in `kratos.toml`, *Hardware* needs a device (camera, Wi-Fi adapter, Android phone over ADB). Operations marked as destructive in the [safety model](#4-safety-model) wait for a local confirmation.

#### Autonomy & evolution (9)

| ID | Name | Setup | What it does | Operations (`args.op`) |
|---|---|---|---|---|
| `self_evolution` | Self-evolution | Local | Run and author fuel-limited WebAssembly tool plugins in the Prometheus sandbox. | `list \| run {plugin, input} \| call {plugin, function, args:[numbers]} \| create {name, wat} \| delete {name}` |
| `chronos_predictive` | Predictive context | Local | Watch the foreground app, track focus streaks and offer overdrive power plans and working-set trims. | `status \| overdrive {on: bool} \| history` |
| `gesture_control` | Gesture control | Hardware | On-demand camera gestures (swipe, wave) mapped to media and volume; the camera is released after every scan. | `scan {seconds?, apply?: bool, camera?}` |
| `cerebro_memory` | Memory graph | Local | Embedded SQLite FTS5 plus 384-D vector and entity-graph recall. | `remember {content, kind?, importance?} \| recall {query, limit?} \| recent \| links {query} \| forget {id} \| stats \| prune` |
| `iot_overlord` | Smart home | Needs setup | Home Assistant scenes and services: coding cyan, crimson alert, amber focus, stealth. | `scene {name} \| service {domain, service, entity_id} \| list` |
| `workspace_matrix` | Workspace matrix | Local | Mood presets that arrange apps, folders, pages, audio and lighting in one step. | `list \| apply {name}` |
| `macro_protocol` | Macro protocol | Local | Record, list and replay named capability chains with step logs. | `record {name, steps:[{id, args}]} \| list \| show {name} \| run {name} \| delete {name}` |
| `proactive` | Proactive briefing | Local | Boot and wake briefing from memory, git state, reminders, weather and system vitals. | `briefing` |
| `purge_protocol` | Purge protocol | Local | Dry-run and confirmed cleanup of stale files in user temp folders. | `scan {days?} \| purge {days?}` |

#### Interface & voice (3)

| ID | Name | Setup | What it does | Operations (`args.op`) |
|---|---|---|---|---|
| `voice_matrix` | Voice matrix | Local | Executive DSP voice presets and native speech synthesis routing. | `speak {text} \| preset {name: executive\|tactical\|warm\|bypass} \| presets \| voices` |
| `screen_processor` | Screen understanding | Local | Capture the display without the HUD, read it with local Windows OCR or a vision model. | `capture \| ocr \| describe {prompt?} \| active` |
| `audio_matrix` | Audio matrix | Local | Precise master volume, mute and presets through Windows Core Audio. | `get \| set {percent} \| up {step?} \| down {step?} \| mute \| unmute \| toggle_mute \| preset {name: silent\|quiet\|focus\|normal\|loud\|max} \| devices` |

#### Desktop & workstation (14)

| ID | Name | Setup | What it does | Operations (`args.op`) |
|---|---|---|---|---|
| `desktop_control` | Desktop control | Local | Bézier pointer motor, paced typing, shortcuts and window management. | `act {action} \| move {x, y, motion?: human\|instant} \| click {x, y, button?} \| type {text} \| hotkey {keys:[..]} \| windows \| focus\|minimize\|maximize\|restore\|close {title} \| tile {title, zone} \| cursor` |
| `clipboard_control` | Smart clipboard | Local | Clipboard read/write with persistent history and text transforms. | `read \| write {text} \| history {limit?} \| transform {kind: uppercase\|lowercase\|title_case\|trim\|pretty_json\|base64\|unbase64\|url_encode\|url_decode\|slug\|sort_lines\|dedupe\|count}` |
| `open_app` | App launcher | Local | Launch applications, Start Menu shortcuts and documents by spoken name. | `open {app, args?} \| list {query?} \| close {app}` |
| `process_manager` | Process manager | Local | Inspect resource-heavy processes and end tasks behind a local confirmation. | `list {limit?, sort?: cpu\|memory} \| find {name} \| kill {pid\|name}` |
| `system_monitor` | System monitor | Local | CPU, memory, network throughput, uptime and storage telemetry. | `snapshot \| disks` |
| `system_command` | System command | Local | Run shell commands only after local hardware-gated confirmation. | `run {command, cwd?}` |
| `power_controls` | Power controls | Local | Power plans, working-set trims, battery status, lock and confirmed sleep, restart or shutdown. | `plan {performance: bool} \| trim \| battery \| lock \| sleep \| restart \| shutdown \| cancel_shutdown` |
| `code_helper` | Coding copilot | Local | Inspect repositories, find risky markers and run focused checks. | `scan {path?} \| markers {path?}` |
| `dev_agent` | Dev agent | Local | Run test, build and lint commands in a project and summarise failures. | `detect {path?} \| test {path?} \| build {path?} \| lint {path?}` |
| `git_sentinel` | Git sentinel | Local | Branch, dirty-state, recent-commit and diff summaries for a repository. | `status {path?} \| log {path?, n?} \| diff {path?} \| branches {path?} \| scan` |
| `war_room` | War room | Local | Tile windows across displays, switch to overdrive and arm telemetry in one move. | `engage \| tile {layout?: grid\|columns} \| monitors` |
| `quick_timer` | Quick timer | Local | Start, check and cancel lightweight session timers. | `start {seconds\|duration, label?} \| list \| cancel {id\|label?}` |
| `system_utility` | System utility | Local | Hostname, OS, CPU, disk usage, environment names, locale and PATH diagnostics. | `info \| path_check` |
| `computer_settings` | Computer settings | Local | Open native display, sound, Bluetooth, power and Windows Update pages. | `open {page}` |

#### Files & knowledge (4)

| ID | Name | Setup | What it does | Operations (`args.op`) |
|---|---|---|---|---|
| `file_controller` | File operations | Local | List, search, organise with undo and recycle files safely. | `list {path} \| search {query, root?} \| organize {path?, dry_run?} \| undo \| trash {path} \| restore {name} \| trash_list \| open {path} \| reveal {path} \| mkdir {path} \| copy {from, to} \| move {from, to}` |
| `file_processor` | File processing | Local | Hash, inspect, de-duplicate and preview text and image metadata. | `hash {path} \| info {path} \| preview {path} \| duplicates {root} \| resize_image {path, max_edge, out?}` |
| `workspace_recall` | Workspace recall | Local | Recall recent projects, paths and unfinished work from memory and disk. | `recent \| remember {path, note?} \| continue` |
| `reminder` | Reminder | Local | Persistent due-date reminders that feed the boot briefing and watcher. | `add {text (with time phrase) \| text, when} \| list \| done {id} \| snooze {id, minutes?}` |

#### Network & security (6)

| ID | Name | Setup | What it does | Operations (`args.op`) |
|---|---|---|---|---|
| `network_auditor` | Network auditor | Local | Listening sockets from the OS table, HTTPS reachability and local port checks. | `audit {url?} \| check {host, port}` |
| `network_scanner` | Network scanner | Local | Local-subnet host discovery, port probe and ARP table parser. | `scan {subnet?, ports?} \| arp` |
| `airspace_sentinel` | Wireless airspace | Hardware | Nearby Wi-Fi networks, signal and security via the native Windows WLAN API. | `scan` |
| `sentry_protocol` | Security sentry | Hardware | On-demand camera motion sentry with snapshots, cooldown and Telegram alerts. | `arm {minutes?, threshold?} \| disarm \| status \| check` |
| `biometric_sentinel` | Biometric sentry | Hardware | Capture an identity frame, enroll a local frame signature, verify it or describe who is present. | `capture \| enroll {name} \| verify {name?} \| describe` |
| `background_monitor` | Background watchdog | Local | Find noisy background processes and report resource outliers. | `scan` |

#### Web & media (8)

| ID | Name | Setup | What it does | Operations (`args.op`) |
|---|---|---|---|---|
| `media_controller` | Media controls | Local | Play, pause, skip and now-playing through native media keys and Windows media sessions. | `play_pause \| next \| previous \| stop \| now_playing` |
| `weather_report` | Weather report | Local | Open-Meteo current conditions and short forecast for your place. | `now {place?}` |
| `web_search` | Web search | Local | Search with SearXNG, Brave or keyless DuckDuckGo HTML. | `{query, limit?} \| open {query}` |
| `web_autopilot` | Web autopilot | Local | Drive a Chromium tab over the DevTools Protocol: navigate, click, type, read. | `launch \| navigate {url} \| click {selector} \| type {selector, text} \| read {selector?} \| eval {script} \| screenshot \| title` |
| `browser_control` | Browser control | Local | Open URLs, list CDP targets and evaluate page scripts in a debugging browser. | `open {url} \| tabs \| eval {expression} \| close_tab {id}` |
| `youtube_video` | YouTube control | Local | Open YouTube searches or play the top result in the default browser. | `search {query} \| play {query} \| open {url}` |
| `video_player` | Video player | Local | Open a local video in the system player with resume bookmarks. | `play {path} \| recent \| resume` |
| `meeting_scribe` | Meeting scribe | Needs setup | Timestamped meeting notes, microphone recording and Whisper-compatible transcription. | `start {title} \| note {text} \| stop \| record {seconds} \| transcribe {path}` |

#### Integrations (7)

| ID | Name | Setup | What it does | Operations (`args.op`) |
|---|---|---|---|---|
| `send_message` | Messaging | Needs setup | Send Telegram messages or WhatsApp Web bridge payloads from configured credentials. | `telegram {text, chat_id?} \| whatsapp {to, text}` |
| `omni_telepathy` | Omni relay | Needs setup | Long-poll the Telegram bot for remote commands from allow-listed users. | `status \| poll \| enable \| disable` |
| `cloud_watchtower` | Cloud watchtower | Local | Probe endpoints with timed HTTPS requests and report status/latency. | `probe {urls:[..]} \| add {url} \| remove {url} \| list \| check` |
| `flight_finder` | Travel scout | Local | Build flight/hotel search links and remember travel constraints. | `search {from, to, date?, return_date?, adults?} \| hotels {city, checkin?, checkout?} \| remember {note}` |
| `drone_swarm` | Drone swarm | Local | Fan out read-only tasks to parallel worker threads and merge their reports. | `run {tasks:[{id, args}]}` |
| `android_bridge` | Android bridge | Hardware | Use a connected ADB device for notifications, taps, text and screenshots. | `devices \| notifications \| screenshot \| tap {x, y} \| text {text} \| key {code} \| open {url} \| battery` |
| `game_updater` | Game updater | Local | Find Steam/Epic clients and installed games and open their update queues. | `scan \| update {app?}` |

## 8. Workspaces

A workspace preset opens apps, pages and folders, sets the volume and power plan, triggers a Home Assistant scene, tiles the windows and announces itself — in one step. Four presets ship by default:

| Preset | Opens | Volume | Scene | Overdrive | Tiles |
|---|---|---|---|---|---|
| `coding` | VS Code (`code`), Windows Terminal (`wt`), github.com | 25 | `coding` | yes | yes |
| `focus` | — | 10 | `amber_focus` | — | no |
| `content` | OBS (`obs64`), YouTube Studio | 45 | — | yes | yes |
| `gaming` | Steam | 60 | `stealth_blackout` | yes | no |

Apply one by saying or typing `coding`, `coding mode`, `coding setup`, `engage coding mode` (and so on), or with `kratos invoke workspace_matrix --args '{"op":"apply","name":"coding"}'`. Define your own as `[workspaces.<name>]` tables in `kratos.toml` — every field is described in [`kratos.example.toml`](kratos.example.toml).

## 9. Prometheus WebAssembly plugins

Plugins are `.wasm` binaries or `.wat` text files in `%APPDATA%\Kratos\plugins` (`[prometheus].plugin_dir`). They run in the `wasmi` interpreter with:

- a **fuel** budget per call (`[prometheus].fuel`, default 50 000 000) — running out aborts the call with a clear error;
- a **memory** cap (`max_memory_mb`, default 64 MB), one instance, one memory;
- **no ambient authority** — the only host imports are `kratos.log(ptr: i32, len: i32)` (up to 64 lines of 4 KB per call, returned with the result) and `kratos.now_ms() -> i64`. No filesystem, network or desktop access;
- 4 MB limits on input and output, 256 KB on WAT source.

Two calling conventions:

- **String ABI** — export `memory`, `alloc(len: i32) -> i32` and `run(ptr: i32, len: i32) -> i64`. KRATOS allocates the input, writes UTF-8 into it and calls `run`, which returns `(out_ptr << 32) | out_len`. Output that parses as JSON is returned as JSON.
- **Numeric ABI** — call any exported function whose parameters are `i32`/`i64`/`f32`/`f64` with a list of numbers.

Bundled examples (written when the plugin folder is empty): `rot13` and `wordcount` (string ABI) and `fib` (numeric ABI).

```powershell
.\kratos.exe plugins list
.\kratos.exe plugins run rot13 "Hello, sir"
.\kratos.exe invoke self_evolution --args '{"op":"call","plugin":"fib","function":"fib","args":[30]}'
```

**Self-evolution:** `self_evolution create {name, wat}` compiles, validates and test-instantiates new WAT source before saving it, so the brain can write a tool and use it in the same conversation. Deleting a plugin asks for confirmation.

## 10. Command-line reference

`kratos --help` lists everything; `--config <FILE>` works with every command. Without a subcommand, `kratos` opens the HUD.

| Command | What it does |
|---|---|
| `kratos` / `kratos run [--mode M] [--minimized]` | Open the HUD (single instance; a second launch focuses the first). |
| `kratos doctor [--json]` | Health report: version, target, config, data/log/plugin folders, brain chain, voice route and devices, memory, plugins, Windows backend checks. Exits non-zero when a check fails; missing keys are warnings. Never prints secret values. |
| `kratos bench [--json] [--entries N]` | Memory recall latency over `N` synthetic entries (default 2000), embedding throughput, capability lookup and telemetry latency. |
| `kratos capabilities [--json] [--preview-js]` | List the 51 capabilities; `--preview-js` prints the array mirrored in `preview/app.js`. |
| `kratos ask <text…> [--json]` | One agent turn: prints the reply and every action taken. |
| `kratos invoke <capability> [--args JSON] [--confirm] [--json]` | Run one capability. For a destructive operation, `--confirm` prints its summary and asks `y/N` on the terminal before running it; without `--confirm` KRATOS only reports that confirmation is required. |
| `kratos brief [--speak] [--no-weather]` | Print (and optionally speak) the proactive briefing; `--no-weather` skips the network lookup. |
| `kratos voice devices` | List capture and playback devices. |
| `kratos voice route` | Show the selected voice route. |
| `kratos voice say <text>` | Speak a line through the configured TTS chain and DSP. |
| `kratos voice listen` | Run one listening turn on the active route. |
| `kratos plugins list` | List Prometheus plugins with their ABI and exports. |
| `kratos plugins run <name> [input]` | Run a string-ABI plugin. |
| `kratos secret set <NAME>` | Store a secret in the per-user DPAPI store (value read from stdin, not echoed where the console allows). |
| `kratos secret get <NAME> [--reveal]` / `remove <NAME>` | Show whether a secret is stored (masked unless `--reveal`) or delete it. |
| `kratos startup enable` / `disable` | Add or remove the sign-in entry (`run --minimized`). |
| `kratos snapshot --out FILE [--width W] [--height H] [--mode M]` | Render one HUD frame offscreen to a PNG (hardware adapter first, then the WARP software adapter). |
| `kratos config show` / `path` / `init [--force]` | Print the effective config, print the config path, or write a file with every default. |
| `kratos mcp [--print-config]` | Run the MCP server on stdin/stdout, or print a ready-to-paste client config. |
| `kratos resume` | Release a hard stop latched by double-Esc or STOP in any KRATOS process of this Windows session (the console counts as local). |

Global flags: `--config <FILE>` and `-v/--verbose` (debug logging, mirrored to stderr for console commands). Logs go to `%APPDATA%\Kratos\logs\kratos.log` (rotated at 5 MB, 3 kept); a panic writes `crash-<time>.log` next to it and, for the HUD, shows a message box with the path.

## 11. MCP server

```powershell
.\kratos.exe mcp --print-config
```

prints the standard `mcpServers` block:

```json
{
  "mcpServers": {
    "kratos": {
      "command": "C:\\path\\to\\kratos.exe",
      "args": ["mcp"],
      "env": {}
    }
  }
}
```

The server speaks newline-delimited JSON-RPC 2.0 over stdio, negotiates MCP protocol versions `2024-11-05` through `2025-11-25`, and keeps stdout for protocol messages only (logs go to the log file). Tools:

| Tool | Purpose |
|---|---|
| `desktop_observe` | Capture a monitor (HUD excluded): geometry, cursor, active window and a base64 PNG. |
| `desktop_act` | One low-level action (move, click, type, key, hotkey, scroll, drag, window control, shell, clipboard, media). Destructive actions return `pending_confirmation`. |
| `overlay_annotate` | Draw box, circle or arrow annotations on the overlay. |
| `session_status` | Safety mode, revision, pending confirmation, brain, memory count. |
| `session_stop` | Latch the hard stop. |
| `session_resume` | Always refused remotely — a stop is cleared only in the HUD. |
| `system_snapshot` | CPU, memory, swap, processes, uptime, network throughput. |
| `memory_remember` / `memory_search` | Write to and search Cerebro. |
| `capabilities_list` | The 51 capabilities with groups, setup state and operations. |
| `capability_invoke` | Run a capability by `id` with `args`; destructive operations return `needs_confirmation`. |
| `kratos_command` | Give KRATOS a natural-language directive; it plans, runs capabilities and reports what it did. |

### Resources and prompts

KRATOS also exposes read-only **resources** (`resources/list`, `resources/read`, `resources/templates/list`):

| URI | Contents |
|---|---|
| `kratos://capabilities` | The 51-capability registry (id, name, group, setup state, usage ops) as JSON |
| `kratos://manual` | Markdown operator manual: every capability with its usage |
| `kratos://session` | Safety mode, epoch, pending local confirmation |
| `kratos://telemetry` | Live system snapshot (CPU, memory, disks, processes) |
| `kratos://memory/recent` | Most recent Cerebro memories |
| `kratos://capability/{id}` | Template: one capability's details (ids autocomplete via `completion/complete`) |

**Prompts** (`prompts/list`, `prompts/get`):

| Prompt | Arguments | Purpose |
|---|---|---|
| `briefing` | `focus` (optional) | J.A.R.V.I.S.-style situation briefing from live state |
| `status_report` | `detail` (optional) | System and session status report |
| `plan_task` | `goal` (required), `constraints`, `dry_run` (optional) | Plan a desktop task against the real capability set |

The server also supports `logging/setLevel` (log lines arrive as `notifications/message`), `completion/complete` for capability ids and prompt arguments, `notifications/cancelled` and cursor pagination on every list method. JSON-RPC batches are accepted only from `2025-03-26` clients (later protocol versions removed batching). `desktop_act` accepts raw input actions only; capabilities go through `capability_invoke`, and the engine writes their confirmation-card text itself, so a client can never put its own words on a confirmation card.

`kratos mcp` runs as its own process, separate from the HUD. It can never approve its own destructive request and cannot clear a hard stop: destructive operations come back as `needs_confirmation`, and you run them yourself from the HUD command bar or with `kratos invoke <capability> --args ... --confirm` in a terminal. Every MCP call is written to the log file.

## 12. Configuration and secrets

Config resolution: `--config <FILE>` → `%KRATOS_CONFIG%` → `%APPDATA%\Kratos\kratos.toml` (`kratos config path`). A missing file means built-in defaults. Every key, its default and its valid values are in [`kratos.example.toml`](kratos.example.toml):

```powershell
.\kratos.exe config init       # writes kratos.toml with every default
notepad (.\kratos.exe config path)
```

Sections: `[general]`, `[brain]`, `[voice]`, `[safety]`, `[memory]`, `[iot]`, `[alerts]`, `[chronos]`, `[prometheus]`, `[gesture]`, `[sentry]`, `[browser]`, `[weather]`, `[hud]`, `[workspaces.*]`. Invalid values (an unknown provider, `max_fps` outside 1–240, an unknown `voice_mode`, …) are reported with the offending key.

**Secrets never go in `kratos.toml`.** Keys ending in `_env` hold the *name* of a secret. Each name is resolved from the process environment, then from `.env` next to `kratos.toml` (`KEY=value` lines, `#` comments), then from the per-user DPAPI store (`kratos secret set NAME`; up to 96 characters, and characters other than letters, digits, `-` and `_` are stored as `_`).

| Secret name (default) | Config key | Used for |
|---|---|---|
| `GEMINI_API_KEY` | `[voice].gemini_key_env` | Gemini Live voice, Gemini brain, Gemini TTS, vision |
| `KRATOS_API_KEY` | `[brain].api_key_env` | OpenAI / DeepSeek / OpenRouter / Groq brain |
| `OPENAI_API_KEY` | `[voice].tts_api_key_env` | OpenAI TTS; also the OpenAI brain in `auto` |
| `WHISPER_API_KEY` | `[voice].whisper_api_key_env` | bearer token for the Whisper endpoint (optional for local servers) |
| `HOME_ASSISTANT_TOKEN` | `[iot].token_env` | Home Assistant scenes and services |
| `BRAVE_SEARCH_API_KEY` | `[browser].search_api_key_env` | Brave web search (optional; SearXNG or keyless DuckDuckGo otherwise) |
| your choice | `[alerts].telegram_bot_token_env`, `telegram_chat_id_env`, `whatsapp_api_key_env` | Telegram messages and relay, WhatsApp bridge — empty by default, so off |

Everything is optional for a first run: without keys KRATOS uses a local Ollama if one is running and otherwise the offline intent engine, and voice falls back as described in [Voice](#6-voice).

**Telegram relay.** Set the bot token and chat id names in `[alerts]`, list your Telegram user id or `@username` in `allowed_telegram_users`, and set `relay_enabled = true` (or `omni_telepathy enable`). Messages from anyone else are ignored. Remote directives run like voice directives: they cannot confirm destructive actions or release a hard stop.

## 13. Build from source

| Requirement | Install |
|---|---|
| Rust **1.97.0** (pinned in `rust-toolchain.toml`) | `winget install --id Rustlang.Rustup -e`, then `rustup toolchain install 1.97.0` if rustup does not fetch it on the first build |
| MSVC linker ("Desktop development with C++") | `winget install --id Microsoft.VisualStudio.2022.BuildTools -e --override "--wait --passive --add Microsoft.VisualStudio.Workload.VCTools --includeRecommended"` |
| GPU drivers with DX12 or Vulkan | present on Windows 11 machines |

One-click build from the project folder:

```powershell
powershell -ExecutionPolicy Bypass -File scripts\build-windows.ps1
```

The script checks the toolchain, builds `target\release\kratos.exe`, writes `doctor-report.json` and `bench-report.json`, optionally registers the sign-in entry and launches the HUD. Switches: `-SkipBuild` (reuse the existing exe), `-InstallToolchain` (install Rust 1.97 with clippy and rustfmt if missing), `-Startup` (register the sign-in entry via `kratos startup enable` without asking), `-RemoveStartup` (remove it), `-NoStartupPrompt` (never ask), `-NoLaunch` (do not open the HUD). The HUD is started with `Start-Process`, so the terminal stays free.

`crates/kratos-app/build.rs` embeds the icon, version information and the application manifest (DPI awareness, long paths, UTF-8 code page, for both `kratos.exe` and the `kratos.com` launcher from `crates/kratos-console`). MSVC links the generated `.res` directly; the GNU toolchain uses `windres` (`WINDRES` overrides the tool) or a built-in resource writer. Set `KRATOS_NO_RESOURCES=1` to skip resource embedding.

Manual equivalent:

```powershell
cargo build --release -p kratos-app
.\target\release\kratos.exe doctor
.\target\release\kratos.exe
```

## 14. Verify a build

```sh
cargo test --workspace                                   # includes naga validation of every WGSL shader and the preview sync test
cargo clippy --workspace --all-targets -- -D warnings
```

From Linux, the Windows-only code is type-checked against the MinGW target. Install `gcc-mingw-w64-x86-64` (plus `libasound2-dev` and `pkg-config` for the portable crates); when the prebuilt Windows standard library is not available, build it from source with the `rust-src` component:

```sh
RUSTC_BOOTSTRAP=1 cargo check -Zbuild-std=std,panic_abort --target x86_64-pc-windows-gnu -p kratos-app
RUSTC_BOOTSTRAP=1 cargo clippy -Zbuild-std=std,panic_abort --target x86_64-pc-windows-gnu -p kratos-app -- -D warnings
```

If `rustup target add x86_64-pc-windows-gnu` works on your machine, the plain `cargo check --target x86_64-pc-windows-gnu -p kratos-app` is enough.

What these checks cover: the portable crates and HUD logic run their tests on Linux and Windows; the Windows backend is compiled and linted for Windows in CI; the CI runner executes the exe's CLI smoke tests. A GitHub runner has no GPU, microphone, speakers or camera, so the HUD on a real GPU, audio, camera, OCR and Wi-Fi paths are first exercised on your PC — start with `kratos doctor`.

## 15. Troubleshooting

- **Start with `kratos doctor`.** It reports every subsystem with a level and a detail line (`--json`: `checks[].level` is `Ok`, `Warn` or `Fail`) and exits non-zero when any check fails.
- **Logs.** `%APPDATA%\Kratos\logs\kratos.log`. A crash writes `crash-<unix-time>.log` there and, when no console is attached, shows a message box pointing to it.
- **SmartScreen ("Windows protected your PC").** The exe is unsigned: choose **More info → Run anyway**, or remove the downloaded-file mark with `Unblock-File .\kratos.exe`.
- **The HUD does not open or stays black.** Update GPU drivers. `kratos snapshot --out test.png` renders a frame offscreen (hardware adapter, then WARP); if that works, the window path is at fault — check the log. Remote Desktop sessions and VMs without GPU acceleration may only offer the software adapter.
- **`Alt+Space` does nothing.** Another app owns the hotkey (PowerToys Run uses `Alt+Space` by default). KRATOS logs a warning and keeps running; use the mic button, or change the other app's shortcut.
- **A console window flashes on double-click.** Expected on Windows builds older than 11 24H2; the console is released immediately.
- **Nothing happens when I double-click again.** KRATOS is single-instance: the existing HUD comes to the front (it may be minimized to the taskbar).
- **"Hard stop is latched".** Click **RESUME** or type `resume` in the HUD.
- **No voice.** `kratos voice route` and `kratos voice devices`; allow microphone access under *Settings → Privacy & security → Microphone → Let desktop apps access your microphone*.
- **Screen reading (OCR) fails.** Windows OCR needs an installed OCR language: *Settings → Time & language → Language & region → your language → Language options → Optical character recognition*.
- **Camera features report "not configured".** Enable `[gesture]` / `[sentry]` and allow camera access for desktop apps in *Privacy & security → Camera*.
- **Wi-Fi scan is empty.** The WLAN AutoConfig service must be running, and recent Windows 11 builds may also require location access for desktop apps (*Privacy & security → Location*) before nearby networks are reported.
- **Web autopilot cannot connect.** `web_autopilot launch` starts a Chromium-based browser (Edge or Chrome) with remote debugging on `[browser].cdp_url`; or start one yourself with `--remote-debugging-port=9222`.
- **Android bridge.** Needs `adb` on `PATH` and a device with USB debugging authorized.

## 16. Project layout

```
crates/
  kratos-core/     config + validation, secret names, SafetyGate (tickets, hard stop, run epochs),
                   EventBus / KratosEvent / LiveLevels, shared types (Action, AssistantMode, MonitorInfo)
  kratos-memory/   Cerebro: SQLite + FTS5 + 384-D embeddings + entity links; turns, reminders, key/value
  kratos-actions/  registry (51 capabilities), engine/ (capability handlers: desktop, knowledge, web,
                   security, autonomy), agent (tool loop), brain (provider chain + offline fallback),
                   intent (offline engine), timeparse, apps (app index), prometheus (WASM),
                   telemetry, files, network, host (PlatformHooks)
  kratos-voice/    dsp (JarvisFx, VAD, resampler), audio (cpal capture, streaming player),
                   realtime (Gemini Live), speech (Whisper, OpenAI TTS, Gemini TTS), engine (VoiceEngine)
  kratos-mcp/      MCP stdio server and tool schemas
  kratos-app/      the `kratos` binary: CLI (main), runtime (wiring and worker threads), link (HUD <-> runtime),
                   bridge (MCP), doctor, bench, logging, crash, hud/ (wgpu renderer, text system, WGSL shaders),
                   platform/ (Windows backend), build.rs (icon, version, manifest), assets/ (icon, fonts)
preview/           browser design showcase (not the product)
scripts/           build-windows.ps1 one-click build
.github/workflows/ build-windows.yml — CI build, smoke tests, artifacts, releases
```

## 17. Browser preview

`preview/` is a static, dependency-free design showcase of the HUD. Every number in it is simulated, its command bar parses a handful of phrases locally, and it never touches the microphone, network or desktop. Serve it with any static server:

```sh
python3 -m http.server 3000 --directory preview
```

then open `http://localhost:3000/`. `preview/app.js` embeds the capability array generated from `crates/kratos-actions/src/registry.rs` (`kratos capabilities --preview-js`); the `preview_registry_is_in_sync` test fails if the two drift apart.

## License

MIT OR Apache-2.0.
