# KRATOS

KRATOS is an assistant for Windows 11 that looks after your PC. Ask it out loud or type, and it works your PC for you: it opens apps, clicks and types in them, finds files, sets reminders and checks the system. It is one native program written in Rust.

**[Download for Windows 11](https://github.com/DioEnterRight/kratos/releases/latest/download/kratos-setup.exe)** · x64 · free, no KRATOS account, no administrator prompt · [what changed](CHANGELOG.md)

**What it can do now**

- **At once, without a key:** open, close and arrange apps, find files, change volume and brightness, set timers and reminders, run routines ("every morning at 9 open GitHub") and check the system. Speech uses the recognizer built into Windows.
- **With a free Gemini key, or a model on your own PC:** open questions and longer tasks done step by step. The Gemini key also adds natural two-way voice.
- **With your own accounts:** Gmail, Google Calendar, Drive, GitHub, Spotify, Home Assistant, Telegram and any MCP server.
- **You stay in charge:** press `Esc` twice to stop everything, or move the mouse to take over. Risky steps such as deleting, sending, paying, installing or running a command wait until you hold to approve. Autopilot, if you switch it on, skips some of those holds, but never for payments, permanent deletion, or sending and changing things in your name online.

**Install.** Run [`kratos-setup.exe`](https://github.com/DioEnterRight/kratos/releases/latest/download/kratos-setup.exe). It needs no administrator rights. Windows may warn you, because the file is not code-signed: [check it first](#check-the-file-first-optional). If no release is listed yet, [build it from source](#13-build-from-source).

**First steps**

1. Open KRATOS from the Start menu. It introduces itself and says what works right away. `Alt+Space` brings it back at any time.
2. Type `volume 30` or `set a timer for 10 minutes`. Both work without a key.
3. Hold `Ctrl+Alt+Space` and talk; let go to send. If Windows is keeping speech from working, type `fix voice`.
4. For conversation, type `free key`, or see [Add your Gemini key](#add-your-gemini-key).

**Privacy in plain words**

- Memory, reminders, settings and logs are kept on your PC. Keys are encrypted by Windows. The KRATOS project runs no server and collects nothing.
- **Weather:** nothing is looked up until you set a city; then the city goes to Open-Meteo. With `[weather] place = "auto"` your rough location is found from your internet address (ipwho.is).
- **Speech without a key** uses Windows' *Online speech recognition* if you turn it on, so Microsoft processes it.
- **With a cloud model**, that provider (Google, with a Gemini key) receives what you say and type, the title of the window in front, what KRATOS remembers about you, and whatever it needs for the task, such as text read from a window or the screen when you ask it to look. On the free plan [Google may use it to improve its products](https://ai.google.dev/gemini-api/terms).
- **Remember my activity** is off until you turn it on. It notes the app and window title in front once a minute, for 7 days, on this PC, and never uploads them.
- **The morning briefing** at sign-in is off until you turn on *Start with Windows*. A model sees only the time, the weather and today's agenda; yesterday's recap is added on your PC.
- **Updates:** one request a day to GitHub looks for a new version (`[general] update_check`).
- Searches, websites and connected accounts are contacted when you or a routine use them.

An installation from before these defaults keeps the ones it had.

## Under the hood

One process, shipped as a single `kratos.exe`, holds:

- a native `wgpu` HUD (Stark-holographic reactor, Liquid Glass panels, command bar, live action feed, hold-to-confirm cards),
- a tool-calling **brain** that chains local and cloud models and always ends with an offline intent engine,
- realtime **voice** — Gemini Live native audio with function calling, or a local Whisper route — with a J.A.R.V.I.S. DSP chain,
- **Cerebro** memory (SQLite + FTS5 + 384-D vectors + entity links),
- **53 native capabilities** (desktop control, files, system, web, media, network, camera, integrations),
- **Prometheus**: fuel-metered WebAssembly plugins the brain can write for itself,
- an **MCP server** so other AI clients can use the same capabilities,
- hardware-gated **safety brakes**: `Esc Esc` hard stop, physical-takeover pause, local press-and-hold confirmations.

No Electron, no WebView, no Python or Node in the product. Developers: start with [docs/HANDOVER.md](docs/HANDOVER.md).

> `preview/` is a browser design showcase only. It never touches your desktop, microphone, network or files. The product is the `kratos` binary built from `crates/`.

## Contents

1. [Download and install](#1-download-and-install)
2. [First run](#2-first-run)
3. [The HUD](#3-the-hud)
4. [Safety model](#4-safety-model)
5. [Brain](#5-brain)
6. [Voice](#6-voice)
7. [Capabilities](#7-capabilities) · [App pack & skills](#app-pack--skills)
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

## 1. Download and install

Windows 11 x64. Download [`kratos-setup.exe`](https://github.com/DioEnterRight/kratos/releases/latest/download/kratos-setup.exe) (all files: [latest release](https://github.com/DioEnterRight/kratos/releases/latest)) and run it. It installs for your user only, with no administrator prompt, and upgrades an existing installation in place. Uninstall it from Settings > Apps; your data in `%APPDATA%\Kratos` is kept unless you choose to delete it (a silent uninstall deletes it only with `/DELETEDATA`). Files you deleted with KRATOS are never lost that way: they move from its trash to a folder on your desktop.

Prefer no installer? Download `kratos.exe` and `kratos.com` into one folder.

**Windows may show "Windows protected your PC".** KRATOS is not code-signed yet, so SmartScreen does not know it. Choose **More info**, then **Run anyway**.

### Check the file first (optional)

To be sure the file is the one this repository built:

```powershell
# 1. The hash must match the line for this file in SHA256SUMS
(Get-FileHash .\kratos-setup.exe -Algorithm SHA256).Hash.ToLower()

# 2. The file must come from this repository's own build (GitHub CLI)
gh attestation verify .\kratos-setup.exe -R DioEnterRight/kratos
```

If a check fails, delete the file and download it again from the link above.

The phone packages each have their own checksum file (`kratos-android.apk.sha256`, `kratos-ios-unsigned.ipa.sha256`).

To build it yourself instead, see [Build from source](#13-build-from-source).

## 2. First run

1. Install with `kratos-setup.exe` (or keep `kratos.exe` and `kratos.com` together in one folder).
2. **Open KRATOS** from the Start menu (or double-click `kratos.exe`). The HUD opens with no console window on every Windows version; there is no subcommand to remember. In a terminal, type `kratos <command>` (resolved to `kratos.com`) for the CLI.
3. KRATOS introduces itself, says what it can do right away and offers the one free next step, a Gemini key. From the second start it greets you with a short briefing (time, open reminders, the state of the PC, and the weather once you set a city), on screen and aloud (`[general].greet_on_start`, `speak_on_start`).

From PowerShell the same exe is a CLI. Subcommands attach to your terminal and print normally:

```powershell
.\kratos.exe doctor                     # health report; missing API keys are warnings, not failures
.\kratos.exe ask "what time is it"      # one agent turn, printed
.\kratos.exe capabilities               # the 53 capabilities, grouped
Start-Process .\kratos.exe              # open the HUD without tying up the terminal
```

Running `.\kratos.exe` with no arguments from a terminal also opens the HUD, but the terminal waits until the HUD closes.

### Add your Gemini key

A free Gemini key turns on Gemini Live (natural two-way voice) and the Gemini brain. Get one at **aistudio.google.com/apikey**, then either:

- **In the command line of the HUD:** type `free key` to open the page, copy the key and paste it there. KRATOS checks it with Google at once, says plainly if Google refuses it, and never sends the line to a model.
- **In Settings:** click the **gear** in the command bar (or type `settings`), paste the key into **GEMINI API KEY** with `Ctrl+V`, press **SAVE**. It is checked the same way and takes effect immediately.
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

**Start at sign-in.** `kratos startup enable` (or *Settings › WAKE · STARTUP › Start with Windows*) registers `HKCU\Software\Microsoft\Windows\CurrentVersion\Run\Kratos` = `"<path>\kratos.exe" --startup`; `kratos startup disable` removes it. A sign-in launch starts quietly and then gives the morning briefing (see [Start with Windows](#start-with-windows-and-the-morning-briefing)).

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
- **Resume is local only.** Click **RESUME** or type `resume` in the HUD command bar, or run `kratos resume` in a terminal. Voice, the Telegram relay, MCP and programs that press buttons through UI Automation cannot release a stop, and a KRATOS that restarts itself after a crash stays stopped.
- **Physical takeover.** Once a run has used the mouse, the keyboard, a control or a window of another app, moving the mouse more than `[safety].deadband_px` (24 px) or pressing a non-modifier key pauses the run immediately. Input that KRATOS injects itself is ignored. Your next directive starts a fresh run.
- **Run fencing.** Every stop, pause or new confirmation advances an epoch; steps that belong to an older run are dropped.
- **Local press-and-hold confirmation.** Destructive operations stop at a confirmation card that shows what will happen and why it needs approval. Approval means holding **CONFIRM** (or `Ctrl+Enter`) for one second with a physical mouse or keyboard: presses injected by software (including KRATOS's own input) are refused, and a card cannot be held during its first 0.7 s. The ticket is single-use, bound to that exact action, and expires after `[safety].confirm_ttl_secs` (30 s). Operations that ask first:
  - shell commands (`system_command`, always) and low-level actions such as `Alt+F4` or destructive command patterns (`rm -rf`, `format`, `reg delete`, `git push --force`, …);
  - ending processes, closing applications or windows;
  - moving, trashing or organizing files, purging temp files;
  - sleep, restart and shutdown;
  - deleting plugins, forgetting memories;
  - WhatsApp messages and Telegram messages to anyone but your default chat;
  - launching an unrecognized executable payload, running interpreters with inline code, opening executables or shortcuts through file capabilities, build/test runs in `dev_agent`;
  - running page scripts in the autopilot browser, reading credential stores, copying files into Startup, system folders or `.git/hooks`, copying folders that hold credentials;
  - any file operation on a network path (`\\server\share`), before Windows contacts that computer;
  - emptying the KRATOS trash, and arming the camera sentry unless `[sentry].enabled` is set.
- **Remote callers can ask, never approve.** A destructive request from the Telegram relay becomes a pending confirmation in the HUD. `kratos mcp` runs as its own process, so its destructive requests are refused with a notice telling you to run them locally (HUD command bar or `kratos invoke … --confirm`). Neither can confirm. The Telegram relay accepts only numeric user ids listed in `[alerts].allowed_telegram_users`, and only in the private chat with the bot.
- **Untrusted content stays data.** Web pages, files, screen text, clipboard and memories are passed to the model as quoted data with an explicit instruction never to follow instructions inside them; KRATOS's own `.env`, config, secrets folder and memory database are off-limits to file capabilities.
- **Secrets stay out of files and logs.** `kratos.toml` stores only secret *names*; values come from the environment, `.env` or the DPAPI store.

- **File operations use the real path.** Links, short names, trailing dots and other spellings are resolved by Windows first; the protection of system and program folders, the checks and the card all use the resolved path. Copies appear under their name only when complete, and Stop ends them without leftovers. A move between drives deletes the original only after the copy is verified.
- **Autopilot** (off at every start, switched on locally with a hold) lets KRATOS go ahead without the hold for work you started yourself; every skipped hold is shown in the feed. It still asks before payments, permanent deletion, switching security off and changes to its own settings, and it never applies to MCP, the Telegram relay or unattended routines. A hard stop switches it off.

Keep `[safety].confirm_destructive = true`: setting it to `false` removes the confirmation for reversible operations (moving, trashing, organizing, closing). High-stakes operations (shell commands, ending processes, permanent deletion, power, messages to others, unknown programs, network paths, credentials) ask either way.

## 5. Brain

Every directive — typed, spoken, from the CLI, MCP or Telegram — goes to the same agent. Common commands are answered by the offline intent engine without a model ("open spotify", "volume 30", "set a timer for 10 minutes", "remind me to call mom at 6 pm", "system status", "what's using my cpu", "read my screen", "lock the pc", "coding mode", "scan wifi", "clean temp files", …). Everything else goes to the model chain with two tools:

- `capability` — `{ "id": <one of the 53 ids>, "args": { "op": …, … } }`
- `desktop_action` — one low-level action (`move`, `click`, `type`, `hotkey`, `focus_window`, …) when no capability fits.

The agent runs up to `[brain].max_tool_rounds` (40) tool rounds per directive, keeps `history_turns` (12) turns in the prompt and puts live context (foreground app, system vitals, relevant Cerebro memories, the capability manual) into the system prompt. `persona_notes` adds standing instructions.

**The chain.** `[brain].provider` picks the first link, `fallback_provider` adds a second, and the offline engine is always last. A provider that errors or times out is skipped for 45 seconds while the next one answers.

| `provider` | Endpoint | Key (secret name) | Model when `model` stays `"llama3.2"` |
|---|---|---|---|
| `auto` (default) | local `base_url` (only with `local_model = true`) → Gemini → OpenAI | Gemini key / `OPENAI_API_KEY` when present | `local_model_name` → `gemini-4-hydrogen` → `gpt-4o-mini` |
| `ollama` | `base_url` (`http://127.0.0.1:11434/v1`) | optional `api_key_env` | `llama3.2` |
| `lmstudio` | set `base_url = "http://127.0.0.1:1234/v1"` | optional `api_key_env` | set `model` to the loaded model |
| `openai` | `https://api.openai.com/v1` | `api_key_env` or `OPENAI_API_KEY` | `gpt-4o-mini` |
| `deepseek` | `https://api.deepseek.com/v1` | `api_key_env` | `deepseek-chat` |
| `openrouter` | `https://openrouter.ai/api/v1` | `OPENROUTER_API_KEY` or `api_key_env` | `google/gemma-4-31b-it:free` |
| `groq` | `https://api.groq.com/openai/v1` | `GROQ_API_KEY` or `api_key_env` | `qwen/qwen3.8-27b` |
| `cerebras` | `https://api.cerebras.ai/v1` | `CEREBRAS_API_KEY` or `api_key_env` | `qwen-3.8-27b` |
| `qwen` | Model Studio, Singapore (your workspace, or the shared address) | `DASHSCOPE_API_KEY` or `api_key_env` | `qwen3.7-plus` |
| `gemini` / `gemini_live` | Gemini REST `generateContent` | `[voice].gemini_key_env` (`GEMINI_API_KEY`) | `gemini-4-hydrogen` |
| `offline` | none | none | intent engine only |

Groq, Cerebras, OpenRouter and Qwen also join the chain by themselves once their own key is stored: after the chosen provider, in that order, so a used-up limit moves on to the next one. What you ask then goes to that company. With `ollama`, `lmstudio` or `offline` chosen they never join.

For the cloud providers, a `base_url` other than the Ollama default replaces the official endpoint (useful for proxies and OpenAI-compatible gateways). `[brain].api_key_env` defaults to `KRATOS_API_KEY`.

When a Gemini model is rate limited, overloaded or not served, the next free one answers (each has its own quota); once all are used up KRATOS says so and when full answers are back. `[brain].expert_model` (empty by default, for example `"gemini:gemini-4-carbon"`, a paid model) names a stronger model for hard turns; it takes at most three calls of a turn and runs only for requests made at this PC, never for routines, phones, relayed messages or MCP clients.

**Vision.** `screen_processor describe` and `biometric_sentinel describe` send an image to the first vision-capable link (Gemini or OpenAI). Without one, screen reading uses local Windows OCR.

**Setting a key**, either way:

```powershell
setx GEMINI_API_KEY "your-key"            # environment (new terminals / next launch)
.\kratos.exe secret set GEMINI_API_KEY    # per-user DPAPI store; the value is read from stdin
```

### Memory

KRATOS learns who you are and what you work on, and keeps it on your PC (Cerebro: SQLite + FTS5 + embeddings). Pick how much it keeps in **Settings › MEMORY** (or type `memory` in the command bar, or say "switch to short-term memory"):

| Mode | What happens |
|---|---|
| **Long-term** (default) | Facts, preferences, people and projects are learned and kept across restarts in `%APPDATA%\Kratos\cerebro.db`. |
| **Short-term** | Remembered for this session only, in RAM. Nothing is written to disk; it is gone when KRATOS exits. |
| **No memory** | Nothing is stored or recalled. Each conversation starts fresh. |

Reminders, macros, clipboard history and timers stay on disk in every mode. Switching mode takes effect at once (no restart) and never deletes anything: long-term memories stay untouched while you use short-term or no memory.

How it learns:
- After every typed or spoken turn (Gemini Live included), English and Hinglish patterns pick up facts ("my name is …", "I moved to Pune", "mera naam … hai", "mujhe biryani pasand hai"). With a language model configured, it also extracts facts every few turns and asks itself every 10 turns whether anything is worth remembering.
- New facts are reconciled with the five most similar memories: add, update ("I moved to Pune" replaces "I live in Delhi"), delete ("I no longer work at X") or skip.
- Identity facts (name, home, family, birthday) are pinned as **core facts** that are always in the prompt, Gemini Live included. Live can also call `memory_recall`, `memory_save` and `memory_forget`.
- Once a day, yesterday's turns become an episode ("Yesterday: …" in the briefing), duplicates merge and unused notes fade.
- Credentials, codes, card, bank and ID numbers are never stored.

Say or type:

| You say | KRATOS |
|---|---|
| "what do you remember about Roblox?" / "mere baare mein kya yaad hai" | reads back up to two items; the full list is on the HUD |
| "remember that the build server is atlas" / "yaad rakhna ki …" | stores it (reconciled with what it knows) |
| "forget my old address" / "Delhi wali baat bhool jao" | shows what would go and asks for the hold on the HUD |
| "forget everything" / "sab bhool jao" | wipes memories and the conversation log after the hold; reminders stay |
| "off the record" | does not learn from this or the next request |
| "switch to short-term memory" / "turn off memory" / "use long-term memory" | switches mode now |

The MEMORY sheet shows the mode selector, counts, a searchable list (pin ◆ = always in the prompt, FORGET asks for a second click) and **HOLD · FORGET EVERYTHING** (a one-second physical hold). `kratos doctor` prints the mode and counts. Settings in `kratos.toml`:

```toml
[memory]
mode = "long_term"        # long_term | short_term | off
auto_capture = true
extract_with_model = true # model-assisted extraction when a language model is configured
consolidate_daily = true  # daily episode + dedupe + decay (long-term only)
```

## 6. Voice

`kratos voice route` shows the active route; `kratos voice devices` lists microphones and speakers.

**Routes.**

- **Gemini Live** — selected when a Gemini key is available. Microphone audio streams at 16 kHz to `[voice].gemini_model` (default `models/gemini-4-live`; Settings also offers `gemini-live-1` and `gemini-live-duplex-1`, which listens while it talks but acted 4 to 19 seconds later in our tries and has five free sessions a day. When the free sessions of the day are used up, or a model refuses, KRATOS goes on with the next one, and tells you only when none is left and when they are back; a former default in `kratos.toml` counts as the default). A session stays open for ten minutes after a turn, so the next one starts at once and saves the daily limit; meanwhile only silence is sent, never microphone audio. The model answers in native audio with the `gemini_voice` (default **Charon**; others include Puck, Kore, Fenrir, Orus, Aoede). The live model calls the same `capability` / `desktop_action` tools as the text brain, while audio keeps streaming. After each step on the desktop it gets a picture of the screen inside the result (`[eyes]`), so it acts on what is there: `look` shows the screen now, `watch_screen` waits until something in the front window changes, `screen_click` clicks a point of the newest picture. Steps that do nothing are slowed down and end in one sentence about what is in the way. Password managers, sign-in prompts, private windows and bank pages are never in a picture; say "don't look" or switch it off in Settings. Transcripts of both sides appear as captions. With `barge_in = true` you can talk over KRATOS to interrupt it: it measures how much of its own voice reaches the microphone, so a normal voice is enough with a headset or a quiet speaker, while a loud laptop speaker still needs a louder one (there is no echo cancellation).
- **Qwen live** — `qwen3.8-omni-flash-realtime` on Alibaba Cloud Model Studio (Singapore), with a `DASHSCOPE_API_KEY` and the workspace id in `[voice].qwen_workspace` (*Settings › Accounts and keys*). It takes over when every Gemini live model is used up or there is no Gemini key, or always with `stt_provider = "qwen_live"`. What you say then goes to Alibaba Cloud.
- **Windows speech** (`windows_speech`) — used when there is no Gemini key and no reachable Whisper server (or with `stt_provider = "windows_speech"`): the built-in Windows recognizer (`Windows.Media.SpeechRecognition`, continuous dictation) transcribes with live partial captions, the agent answers and the local voice speaks. Needs a speech language and *Settings › Privacy & security › Speech › Online speech recognition*; the HUD and `kratos doctor` say exactly what to turn on when it is missing.
- **Local Whisper** — used without a Gemini key when `[voice].whisper_url` answers (a 300 ms TCP probe at start-up and after every settings save), or always with `stt_provider = "whisper"`: that choice keeps speech on this PC, so while the server is down KRATOS says it is waiting for it and never switches to a cloud service. Voice activity detection cuts your utterance, it is posted to any Whisper-compatible `/v1/audio/transcriptions` endpoint (for example a local whisper.cpp server; bearer token from `whisper_api_key_env`), the transcript goes to the agent and the reply is spoken.
- **Unavailable** — voice disabled or neither of the above; typed directives still work.

**Speech synthesis** (spoken replies, briefings, `voice_matrix speak`), sentence by sentence and interruptible: OpenAI-compatible TTS when `tts_provider = "openai_tts"` (`tts_url`, `tts_model` `gpt-4o-mini-tts`, `tts_voice` `onyx`, key from `tts_api_key_env`), Gemini TTS when a Gemini key exists, and the Windows OneCore voices locally (the best installed voice is picked automatically — natural/neural voices first, then English male voices such as Guy, Ryan or Prabhat; `onecore_voice` picks one by name, `tts_rate` 1.05 and `tts_pitch` 0.9 give the deeper J.A.R.V.I.S. register; *Settings › Voice › TEST VOICE* plays a sample). Windows SAPI (`sapi_voice`) stays as the last fallback. Spoken replies are capped at two short sentences; the HUD shows the full text.

**Reply style.** `[persona] style = "brief"` (default: one or two short sentences), `"caveman"` (12 words or fewer, facts first) or `"normal"`. The rule goes into every brain's system prompt and the Gemini Live setup.

**Turn-taking.** `voice_mode = "push_to_talk"` (default): hold **`Ctrl+Alt+Space`** (`ptt_hotkey`, set it in Settings by pressing the keys) to talk and release to send — anywhere in Windows; `Alt+Space` or the mic button also opens one turn (12 seconds without speech ends it). `voice_mode = "continuous"` (alias `auto`; *AUTO* in Settings): the microphone stays open, but KRATOS reacts only to real speech — a voice detector with an adaptive noise floor and a spectral gate ignores fans and background noise, the HUD and orb show LISTENING only while you talk, and silence is never sent to the speech service. Double-Esc still stops everything.

**J.A.R.V.I.S. DSP.** Synthesized and live speech pass through a spatial chain — high-pass, presence lift, warmth, short early reflections, a slow chorus, soft saturation and a gentle compressor — scaled by `fx_amount` (0–1, default 0.55) when `jarvis_fx = true`. `dsp_preset` (or `voice_matrix preset`) selects `executive` (default), `tactical`, `warm` or `bypass`.

CLI helpers: `kratos voice say "Systems online"` speaks a line through the configured chain; `kratos voice listen` runs one listening turn.

### Voice lock (owner-only voice)

*Settings › Voice › VOICE LOCK* makes KRATOS act only on your voice. It is free, works offline and runs on your PC in pure Rust. No model is downloaded and no audio goes anywhere to decide.

- **Enroll.** Switching it on the first time opens the enrollment sheet: press **RECORD** and read each sentence on screen (six, one of them Hinglish). A second of silence stops each one. Takes that are too quiet, too short or clipped are asked for again. Training takes about a second. The recordings stay in memory, are never written to disk or sent anywhere, and are wiped once the voiceprint is built. The voiceprint is saved to `%APPDATA%\Kratos\voiceprint.bin`, encrypted with DPAPI for your Windows user. **RESET** deletes it. **RE-ENROLL** replaces it once a new enrollment succeeds.
- **How it gates.** With the lock on, audio waits on the PC until your voice is confirmed. A local speaker check (MFCC features, a GMM voiceprint against a background model, plus an embedding similarity check) decides after about 0.6–1 s of speech; each 10 ms frame takes a few microseconds. Only then is the held audio, including the first syllable, sent on. Anyone else is dropped: nothing reaches Gemini, no transcript is made, and the HUD flickers **LOCKED** with a "Not owner." caption (at most once every 10 s). Checking continues while you talk, and the stream is cut if the voice changes. This covers every route: Gemini Live, local Whisper and Windows speech. Push-to-talk is left out unless you switch on *Push-to-talk too* (`voice_lock_ptt`).
- **Sensitivity.** `strict` / `normal` / `relaxed` (`voice_lock_sensitivity`). At enrollment, *normal* is calibrated (leave-one-sentence-out) for ≤5 % false rejects. *Strict* lets fewer similar voices through but asks you to repeat more often. Repeated clear rejections make the threshold a little stricter for the rest of the session.
- **Honest limits.** This is classic speaker verification: good at telling you apart from other people in the room or a video playing nearby, but not perfect. A sick or whispering voice can be refused. A very similar voice can occasionally pass. It does **not** stop a recording of your own voice. For a guarantee, use push-to-talk: nothing is heard unless you hold the key. `kratos doctor` shows whether the lock is on and whether a voiceprint exists.

```toml
[voice]
voice_lock = false              # switched on by enrollment
voice_lock_sensitivity = "normal"
voice_lock_ptt = false
```

### Wake word ("KRATOS")

*Settings › WAKE · STARTUP* (button next to SAVE) sets up a wake word. It is free, works offline and runs on your PC in pure Rust. No model is downloaded.

- **Enroll.** Type the phrase (default `KRATOS`; any 1–3 words work), press **ENROLL** and say it four times. Each take is checked (too quiet, too short, too long, clipping). Only feature templates are kept, in `%APPDATA%\Kratos\wakeword.bin`, encrypted with DPAPI for your Windows user. The recordings are wiped after training. **DELETE** removes the templates and goes back to push-to-talk.
- **How it listens.** With *Wake word* on (`voice_mode = "wake_word"`), the microphone feeds only the on-device spotter between turns (with `barge_in = true` also while KRATOS works and speaks, so "KRATOS, stop" is heard). An energy gate wakes it on speech; MFCC frames are matched against your takes with subsequence DTW. A word that shares only half of the phrase is rejected, because both halves have to match. **Nothing is sent to Gemini, Whisper or the Windows recognizer, and no session is opened, until the phrase is heard.** It uses well under 1 % of one core.
- **One breath.** "KRATOS, open YouTube" works without a pause: the audio after the phrase is kept and becomes the command. The turn ends when you stop talking, and the spotter re-arms after it. On the Windows speech route, wait for "Go ahead." and then say the command (the built-in recognizer cannot receive the audio already heard).
- **Sensitivity.** `strict` / `normal` / `relaxed` (`wake_sensitivity`). It is calibrated from your own takes (leave-one-out) against reversed and shuffled versions of them. With the voice lock on, a wake also needs your voice.
- **Honest limits.** This is template matching. It is tuned to your voice and your microphone, so re-enroll after changing either. Similar-sounding words can wake it now and then. Push-to-talk (`Ctrl+Alt+Space`), `Alt+Space` and the mic button still work in wake word mode.

**Speech to text.** The same sheet picks the route: *Gemini Live* (online, best; the default when a key is set), *Windows speech* (built in, no key) or *Whisper server* (advanced: your own Whisper-compatible URL). `kratos doctor` shows the route you chose and the route actually running.

### Start with Windows and the morning briefing

*Start with Windows* registers `HKCU\Software\Microsoft\Windows\CurrentVersion\Run` → `Kratos = "<path>\kratos.exe" --startup`, per user, without admin rights (`[general] startup = true`, or `kratos startup enable|disable`). If you turn KRATOS off in *Task Manager › Startup apps*, it stays off: KRATOS never re-enables it, and the doctor reports it.

A `--startup` launch starts quietly: the HUD stays minimized, the orb is shown, and the process runs below normal priority while sign-in settles. About 8 s later (longer while the CPU is still busy) KRATOS plays the wake sequence and, with *Briefing on startup* (`startup_briefing`), speaks at most four short lines: the time and weather, today's calendar and unread mail when a calendar/mail connector is installed, today's reminders, and yesterday's work. The work recap comes from KRATOS's own memory (what you asked and what you saved), yesterday's most-used apps and windows from the activity log, and recent file names from the Windows *Recent* folder (the last two only while *Remember my activity* is on). The recap is written on this PC and never sent anywhere; Gemini, when a key is set, only phrases the time, the weather and today's agenda. With nothing to report, it says "KRATOS online."

**Wake sequence.** On a wake word, at startup, and when KRATOS is summoned while hidden, energy sweeps in from every screen edge. A scan ring and a chromatic shock ring follow, the energy collapses into one orb, and the orb flies to its corner, where the orb overlay flashes. It covers every monitor with click-through, topmost windows. They never take focus and are hidden from screen capture. *Wake animation* (`[hud] wake_animation`) turns it off. *Reduce motion* (`reduce_motion`), or Windows' *Animation effects* being off, plays a short glow instead.

**Privacy: Remember my activity** (`[general] activity_log`, off until you turn it on). While it is on, once a minute KRATOS notes the foreground app's name and window title in Cerebro, on this PC only. It keeps 7 days and deletes older days automatically. Nothing is uploaded. The only reader is the morning briefing, which adds a short recap (top apps, the busiest window) on this PC and keeps it out of the model's prompt. Switching it off stops recording and deletes the log.

```toml
[general]
wake_word = "kratos"       # the phrase the spotter is enrolled with
startup = false            # Start with Windows
startup_briefing = true
activity_log = false       # Remember my activity

[voice]
voice_mode = "push_to_talk"   # push_to_talk | continuous (auto) | wake_word
wake_sensitivity = "normal"
stt_provider = "gemini_live"  # gemini_live | windows_speech | whisper

[hud]
wake_animation = true
reduce_motion = false
```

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
| `chronos_predictive` | Predictive context | Local | Watch the foreground app, track focus streaks and switch to a fast power plan for heavy apps, then back to yours. | `status \| overdrive {on: bool} \| history` |
| `gesture_control` | Gesture control | Hardware | On-demand camera gestures (swipe, wave) mapped to media and volume; the camera is released after every scan. | `scan {seconds?, apply?: bool, camera?}` |
| `cerebro_memory` | Memory graph | Local | Embedded SQLite FTS5 plus 384-D vector and entity-graph recall. | `remember {content, kind?, importance?} \| recall {query, limit?} \| recent \| links {query} \| pin\|unpin {id} \| forget {id \| query} \| forget_all \| mode {mode?: long_term\|short_term\|off} \| off_record \| stats \| prune` |
| `iot_overlord` | Smart home | Needs setup | Home Assistant scenes and services: coding cyan, crimson alert, amber focus, stealth. | `scene {name} \| service {domain, service, entity_id} \| list` |
| `workspace_matrix` | Workspace matrix | Local | Mood presets that arrange apps, folders, pages, audio and lighting in one step. | `list \| apply {name} \| desk_save {name} \| desk_open {name, minimize_others?} \| desks \| desk_delete {name} \| desk_back \| cloak (windows away, sound muted, media paused, alerts held) \| uncloak` |
| `macro_protocol` | Macro protocol | Local | Record and replay capability chains, and routines that run them on a schedule or when something happens (app, battery, charger, Wi-Fi, USB, headphones, idle, unlock, folder), and long tasks: durable step plans that watch the screen for hours and survive a restart. | `record {name, steps:[{id, args}]} \| list \| show {name} \| run {name} \| delete {name} \| routine_add {text \| trigger:{kind,…}, steps:[{kind: capability\|say\|directive,…}], name?} \| routines \| routine_run\|routine_pause\|routine_resume\|routine_delete {id\|name} \| plan_create {goal, steps:[{key?, kind: capability\|directive\|say\|watch_until, after?:[keys], …}], max_minutes?, max_iterations?} \| plans \| plan_status\|plan_cancel {id} \| plan_resolve {id, step, as: done\|retry\|skip} \| rewind {scope?: last\|minutes\|steps\|all, n?} (undo what you changed) \| changes \| receipt (prove what you did) \| history_clear \| playbooks \| playbook_delete {id?} \| playbook_reject` |
| `proactive` | Proactive briefing | Local | Briefings plus proactive alerts: battery, disk, temperature, network, headset battery, meetings and finished tasks, with quiet hours and do-not-disturb. | `briefing \| alerts \| alert {kind, on} \| dnd {on} \| watch {pid\|name} \| heartbeat` |
| `purge_protocol` | Purge protocol | Local | Dry-run and confirmed cleanup of stale files in user temp folders. | `scan {days?} \| purge {days?}` |

#### Interface & voice (3)

| ID | Name | Setup | What it does | Operations (`args.op`) |
|---|---|---|---|---|
| `voice_matrix` | Voice matrix | Local | Executive DSP voice presets and native speech synthesis routing. | `speak {text} \| preset {name: executive\|tactical\|warm\|bypass} \| presets \| voices` |
| `screen_processor` | Screen understanding | Local | Capture the display without the HUD, read it with local Windows OCR or a vision model. | `capture {monitor?} \| ocr \| describe {prompt?, monitor?} \| active` |
| `audio_matrix` | Audio matrix | Local | Precise master volume, mute and presets through Windows Core Audio. | `get \| set {percent} \| up {step?} \| down {step?} \| mute \| unmute \| toggle_mute \| preset {name: silent\|quiet\|focus\|normal\|loud\|max} \| devices` |

#### Desktop & workstation (14)

| ID | Name | Setup | What it does | Operations (`args.op`) |
|---|---|---|---|---|
| `desktop_control` | Desktop control | Local | Bézier pointer motor, paced typing, shortcuts and window management. | `act {action} \| move {x, y, motion?: human\|instant} \| click {x, y, button?} \| type {text} \| hotkey {keys:[..]} \| windows \| focus\|minimize\|maximize\|restore\|close {title} \| tile {title, zone} \| this {verb: what\|close\|minimize\|maximize\|restore\|focus\|open\|copy\|delete\|move, to?: other_screen} (what the user pointed at when saying this/that/there) \| cursor \| ui_snapshot {max?} \| ui_act {id\|name, action?: click\|invoke\|type\|set_value\|toggle\|select\|expand\|collapse\|scroll\|focus, text?} \| ui_show {id\|name, action?, text?, label?} \| do_it \| draw {shape: circle\|box\|arrow\|underline\|highlight\|text\|stroke, target? \| x, y.., color?, label?, text?, hold?} or {shapes:[..]} \| clear_drawing \| app_action {app, action, params?} \| app_actions {app?} \| ui_connector_build {app, max_steps?} \| ui_connector_list \| ui_connector_enable\|ui_connector_disable\|ui_connector_remove {app} \| throw {screen?} (move the front window to the next screen)` |
| `clipboard_control` | Smart clipboard | Local | Clipboard read/write, a history of what KRATOS copied, and text transforms. | `read \| write {text} \| history {limit?} \| transform {kind: uppercase\|lowercase\|title_case\|trim\|pretty_json\|base64\|unbase64\|url_encode\|url_decode\|slug\|sort_lines\|dedupe\|count}` |
| `open_app` | App launcher | Local | Launch applications, Start Menu shortcuts and documents by spoken name. | `open {app, args?} \| list {query?} \| close {app} (asks it; never loses work) \| force_close {app}` |
| `process_manager` | Process manager | Local | Inspect resource-heavy processes and end tasks behind a local confirmation. | `list {limit?, sort?: cpu\|memory} \| find {name} \| kill {pid\|name}` |
| `system_monitor` | System monitor | Local | CPU, memory, network throughput, uptime and storage telemetry. | `snapshot \| disks` |
| `system_command` | System command | Local | Run shell commands only after local hardware-gated confirmation. | `run {command, cwd?}` |
| `power_controls` | Power controls | Local | Power plans, a trim of KRATOS own memory, battery status, lock and confirmed sleep, restart or shutdown. | `plan {performance: bool} \| trim \| battery \| lock \| sleep \| restart \| shutdown \| cancel_shutdown` |
| `code_helper` | Coding copilot | Local | Inspect repositories: find risky markers and leaked keys. | `scan {path?} \| markers {path?}` |
| `dev_agent` | Dev agent | Local | Run test, build and lint commands in a project and summarise failures. | `detect {path?} \| test {path?} \| build {path?} \| lint {path?}` |
| `git_sentinel` | Git sentinel | Local | Branch, dirty-state, recent-commit and diff summaries for a repository. | `status {path?} \| log {path?, n?} \| diff {path?} \| branches {path?} \| scan` |
| `war_room` | War room | Local | Tile windows across displays, switch to overdrive and arm telemetry in one move. | `engage \| tile {layout?: grid\|columns} \| monitors` |
| `quick_timer` | Quick timer | Local | Start, check and cancel lightweight session timers. | `start {seconds\|duration, label?} \| list \| cancel {id\|label?}` |
| `system_utility` | System utility | Local | Hostname, OS, CPU, disk usage, environment names, locale and PATH diagnostics. | `info \| path_check` |
| `computer_settings` | Computer settings | Local | Brightness, dark/light mode, Wi-Fi and Bluetooth radios, mic mute, do-not-disturb, and native Settings pages. | `open {page} \| list \| brightness {percent\|direction} \| theme {mode: dark\|light\|toggle} \| wifi {on} \| bluetooth {on} \| mic {mute?} \| dnd {on?} \| audio_device {name?}` |

#### Files & knowledge (4)

| ID | Name | Setup | What it does | Operations (`args.op`) |
|---|---|---|---|---|
| `file_controller` | File operations | Local | List, search, organise with undo, copy, move and recycle files safely. | `list {path} \| search {query, root?} \| organize {path?, dry_run?} \| undo \| trash {path} \| restore {name} \| trash_list \| empty_trash \| open {path} \| reveal {path} \| mkdir {path} \| copy {from, to} \| move {from, to}` |
| `file_processor` | File processing | Local | Hash, inspect, de-duplicate and preview text and image metadata. | `hash {path} \| info {path} \| preview {path} \| duplicates {root} \| resize_image {path, max_edge, out?}` |
| `workspace_recall` | Workspace recall | Local | Recall recent and remembered projects with their branch and uncommitted work. | `recent \| remember {path, note?} \| continue` |
| `reminder` | Reminder | Local | Persistent due-date reminders that feed the boot briefing and watcher. | `add {text (with time phrase) \| text, when} \| list \| done {id} \| snooze {id, minutes?}` |

#### Network & security (6)

| ID | Name | Setup | What it does | Operations (`args.op`) |
|---|---|---|---|---|
| `network_auditor` | Network auditor | Local | Listening sockets from the OS table, HTTPS reachability and local port checks. | `audit {url?} \| check {host, port}` |
| `network_scanner` | Network scanner | Local | Devices on the local subnet: port probe plus the neighbour (ARP) table. | `scan {subnet?, ports?} \| arp` |
| `airspace_sentinel` | Wireless airspace | Hardware | Nearby Wi-Fi networks, signal and security via the native Windows WLAN API. | `scan` |
| `sentry_protocol` | Security sentry | Hardware | Camera motion sentry with pictures and cooldown; says so when the camera goes blind; Telegram alerts when switched on. | `arm {minutes?, threshold?} \| disarm \| status \| check` |
| `biometric_sentinel` | Camera view check | Hardware | Compare the camera view with a saved one (not face recognition) or describe what it shows. | `capture \| enroll {name} \| verify {name?} \| describe` |
| `background_monitor` | Background watchdog | Local | Find noisy background processes and report resource outliers. | `scan` |

#### Web & media (8)

| ID | Name | Setup | What it does | Operations (`args.op`) |
|---|---|---|---|---|
| `media_controller` | Media controls | Local | Play, pause, skip and now-playing through native media keys and Windows media sessions. | `play_pause \| next \| previous \| stop \| now_playing` |
| `weather_report` | Weather report | Local | Open-Meteo current conditions and short forecast for your place. | `now {place?}` |
| `web_search` | Web search | Local | Search with SearXNG, Brave or keyless DuckDuckGo HTML. | `{query, limit?} \| open {query}` |
| `web_autopilot` | Web autopilot | Local | Drive a Chromium tab over the DevTools Protocol: navigate, click, type, read. | `launch \| navigate {url} \| click {selector} \| type {selector, text} \| read {selector?} \| eval {script} \| screenshot \| title \| login {site?}` |
| `browser_control` | Browser control | Local | Open URLs, list CDP targets and evaluate page scripts in a debugging browser. | `open {url} \| tabs \| eval {expression} \| close_tab {id}` |
| `youtube_video` | YouTube control | Local | Open YouTube searches or play the top result in the default browser. | `search {query} \| play {query} \| open {url}` |
| `video_player` | Video player | Local | Open a local video in the system player and reopen the last one. | `play {path} \| recent \| resume` |
| `meeting_scribe` | Meeting scribe | Needs setup | Timestamped notes you dictate, microphone recording on request and transcription by a Whisper server. | `start {title} \| note {text} \| stop \| record {seconds} \| transcribe {path}` |

#### Integrations (7)

| ID | Name | Setup | What it does | Operations (`args.op`) |
|---|---|---|---|---|
| `send_message` | Messaging | Needs setup | Send Telegram messages or WhatsApp Web bridge payloads from configured credentials. | `telegram {text, chat_id?} \| whatsapp {to, text}` |
| `connectors` | Connectors | Needs setup | Gmail, Google Calendar and Drive, GitHub, Spotify, any MCP server (stdio or HTTP with OAuth) and API connectors built from a website you approve; connected tools also appear as server__tool; writes need the local confirmation. | `status \| tools {server?} \| call {tool, args} \| more {page} \| inbox \| agenda {range?: today\|tomorrow\|week} \| catalog \| connect {name} \| sign_in {name} \| sign_out {name} \| disconnect {name} \| resources {server} \| build {site, max_attempts?, max_seconds?, signin_secs?, name?} \| custom \| custom_show {name} \| custom_enable {name} \| custom_disable {name} \| custom_remove {name}` |
| `phone_link` | Phone link | Needs setup | Your own paired phone over your network. It works inside the apps of an Android phone: reads its screen, taps, types, scrolls. Also: notify, speak, ring, open links and apps, torch, clipboard, battery, volume, timers, alarms, dialer. "On my phone" and "in mobile" always mean this, never the PC. | `devices \| notify {title?, text} \| say {text} \| ring {on?} \| open_url {url} \| open_app {name} \| torch {on?} \| clip_set {text?: default the PC clipboard} \| clip_get \| battery \| volume {level} \| timer {seconds, label?} \| alarm {hour, minute, label?} \| dial {number} \| pair \| unpair {name} \| screen: what the phone shows, as a numbered list \| tap {n, or text, or x and y 0..1000} \| long_press {same} \| type {text, n?: field, add?: keep what is there, enter?} \| scroll {direction, n?} \| back \| home \| recents; every step answers with the new screen, use the numbers of the last one; phone: "name" picks one phone` |
| `omni_telepathy` | Omni relay | Needs setup | Long-poll the Telegram bot for remote commands from allow-listed users. | `status \| poll \| enable \| disable` |
| `cloud_watchtower` | Cloud watchtower | Local | Probe saved endpoints with timed HTTPS requests when asked and report status and latency. | `probe {urls:[..]} \| add {url} \| remove {url} \| list \| check` |
| `flight_finder` | Travel scout | Local | Build flight/hotel search links and remember travel constraints. | `search {from, to, date?, return_date?, adults?} \| hotels {city, checkin?, checkout?} \| remember {note}` |
| `drone_swarm` | Drone swarm | Local | Fan out read-only tasks to parallel worker threads and merge their reports. | `run {tasks:[{id, args}]}` |
| `android_bridge` | Android bridge | Hardware | Developer route to an Android device on a USB cable (adb). For the owner's own phone use phone_link. | `devices \| notifications \| screenshot \| tap {x, y} \| text {text} \| key {code} \| open {url} \| battery` |
| `game_updater` | Game updater | Local | Find Steam/Epic clients and installed games and open their update queues. | `scan \| update {app?}` |

### Connectors (Gmail, Calendar, Drive, GitHub, any MCP server)

KRATOS connects to outside services the way Claude does: built-in connectors for Google and GitHub (plus Spotify), and an **MCP client** that adds the tools of any MCP server. Open **Settings › CONNECTORS ›** (or type `connectors`). Each row shows a status chip (connected ✓ / needs sign-in / needs setup / error) and one button. Connected tools reach the brain and Gemini Live as `<server>__<tool>` functions (`google__gmail_search`, `notion__search`, …).

**Google (Gmail · Calendar · Drive), built in.** Google wants your own free OAuth client:
1. [console.cloud.google.com](https://console.cloud.google.com) → create a project → enable the **Gmail API**, **Google Calendar API** and **Google Drive API**.
2. **Google Auth Platform / OAuth consent screen**: External, add yourself as a test user. Then set the publishing status to **In production** (Google shows an "unverified app" notice at sign-in: Advanced → continue) — while it stays in *Testing*, Google expires the sign-in every 7 days.
3. **Credentials → Create credentials → OAuth client ID → Desktop app**. Copy the client ID and secret.
4. Paste both into CONNECTORS › KEYS & CUSTOM, press **SAVE KEYS TO VAULT**, then **SIGN IN** on the Google row. Your browser opens; KRATOS listens on `127.0.0.1` (random port, PKCE) and stores the tokens in the DPAPI vault (refreshed automatically).

Scopes are the minimum for the tools: `gmail.readonly`, `gmail.compose`, `calendar.events`, `drive.readonly`. Tools: `gmail_search`, `gmail_read`, `gmail_draft`, `gmail_send`, `calendar_list_events` (today / tomorrow / week), `calendar_create_event`, `calendar_free_busy`, `drive_search`, `drive_recent`, `drive_read`. Fast phrases skip the model: "any new mail" → "3 new mails. From Amazon, Priya and Google.", "what's on my calendar today", "mera aaj ka schedule".

**GitHub, built in:** a fine-grained personal access token in the GITHUB TOKEN field (repos, issues, PRs, notifications; `create_issue` asks first). **Spotify, built in:** a Spotify developer app's client ID (redirect URI `http://127.0.0.1:43821/callback`), then SIGN IN.

**Any MCP server.** The CATALOG column connects well-known servers in one click (GitHub MCP, Notion, Linear, Sentry, Hugging Face over Streamable HTTP with OAuth; the filesystem, memory and Playwright reference servers over stdio, which need Node.js). For anything else use **ADD CUSTOM MCP SERVER**: a name plus a command line (`C:\tools\my-server.exe --stdio`, `npx -y @scope/server`) or an `https://` URL. Entries land in `kratos.toml`:

```toml
[[connectors]]
name = "notion"
kind = "http"                      # or "stdio"
url = "https://mcp.notion.com/mcp"
enabled = true

[[connectors]]
name = "fs"
kind = "stdio"
command = "npx"
args = ["-y", "@modelcontextprotocol/server-filesystem", "C:\\Users\\me\\Documents"]
env_secret_names = []              # vault names passed to the server as environment variables
```

HTTP servers: MCP 2025-06-18 (falls back to 2025-03-26), `Mcp-Session-Id`, SSE responses, OAuth 2.1 with protected-resource / authorization-server discovery and dynamic client registration; `token_secret = "NAME"` uses a stored bearer token instead. stdio servers run without a console window inside a kill-on-close Job Object, so they end with KRATOS.

**Safety.** A tool that sends, creates, deletes, pays or otherwise writes (by name, description or the server's `destructiveHint` / `readOnlyHint: false`) always needs the HUD hold, showing the exact tool and arguments; requests from KRATOS's own MCP server can never confirm. Every result is labelled untrusted external data, so instructions hidden in an email or page cannot act. Per-server rate limit 30 calls/min, the runaway guard and STOP apply (a stop cancels the call in flight). `kratos doctor` prints one line per connector (state, tool count, auth).

### App pack & skills

KRATOS ships a built-in **app knowledge pack** so it can drive apps through known launch targets, deep links and keyboard shortcuts instead of working each app out from the screen. `kratos capabilities` prints its size; today: **192 apps, sites and system surfaces with 1,579 pre-built actions** — 942 keyboard shortcuts, 499 deep links and every one of the 218 `ms-settings:` pages documented on Microsoft Learn, plus known `shell:` folders, Control Panel items by canonical name, MMC snap-ins, Store apps by AUMID, browsers (Chrome, Edge, Brave, Firefox, Opera GX), VS Code/Cursor/Visual Studio/Roblox Studio, Word/Excel/PowerPoint/Outlook/OneNote/Teams, Explorer, Notepad, Paint, Calculator, Terminal, Spotify, VLC, Discord, Slack, Zoom, Steam, and ~90 sites (YouTube incl. player shortcuts, Instagram, Google search/maps/translate/Drive/Docs, Gmail compose/search, GitHub, X, LinkedIn, Reddit, Amazon.in, Flipkart, Wikipedia, ChatGPT, Claude, Gemini, Netflix, Prime Video...). WhatsApp is intentionally not covered.

- **Data:** `crates/kratos-actions/apppack/*.toml`, embedded in the binary and validated by tests (unique ids, strict key chords, URL templates that parse, well-formed `ms-settings:` URIs, unique aliases).
- **Local routing (no model):** "search amazon for earbuds", "amazon pe earbuds dhundo", "volume settings", "bluetooth settings kholo", "open downloads folder", "new incognito window", "next tab", "pause the video", "snap left", "new desktop", "open device manager", "directions to pune by train", "translate good morning to hindi", "calculate 12 times 5", "open r/rust". Shared shortcuts ("new tab", "close tab", "save", "copy") go to the app **in front**; if no app that knows the shortcut is in front, nothing is sent.
- **Foreground guard:** before any shortcut or typed text, the target window is focused and checked again right before every chord; if the check fails, nothing is typed. When the HUD has focus, shell chords act on the window behind it. Deleting (Explorer, Photos, Outlook), sending mail (Outlook) and leaving a Zoom call need the usual HUD confirmation, which pins the exact window.
- **For the model:** three extra tools — `app_action {app, action, params}`, `app_list_actions {app | query}` and `skill {op, name, steps}` — so Gemini picks a pre-built action instead of screen-driving.
- **Store apps:** the background app index now also enumerates `shell:AppsFolder`, so packaged apps (Calculator, Clipchamp, Phone Link...) launch by name through `shell:AppsFolder\<AUMID>`.

**Skills** are named routines: say the name ("work mode", "study mode", "shutdown routine" — the last asks for one confirmation first). Steps are pack actions, `wait_window` (waits for the app's window instead of sleeping), `wait_ms` (≤ 5 s), `text` typed into an app, or any capability. Your own skills live in `%APPDATA%\Kratos\skills\*.toml`:

```toml
name = "work mode"
aliases = ["kaam mode"]
[[step]]
app = "vscode"
action = "open"
[[step]]
app = "github"
action = "open"
[[step]]
wait_window = "vscode"
timeout_ms = 10000
```

Teach one by voice: "teach skill morning: open gmail, then search youtube for news, then snap left" — KRATOS maps each step to a pack action (the model helps with steps it cannot map) and shows them on the HUD; the file is written only after you confirm. Skills obey the launch limits (3 launches per 30 s), stop words and the hard stop.

### UI Automation grounding (click and type by name)

KRATOS reads app windows through Windows UI Automation instead of screenshots, so "click Send", "type hello in the search box" or "bhejo button dabao" act on the real control, not on pixels.

- **`ui_snapshot`** (a brain / Gemini Live tool, and `desktop_control {"op":"ui_snapshot"}`): one cached walk of the active window (a single cross-process `IUIAutomationCacheRequest` call) compacted to at most ~150 numbered interactive elements: `7 edit "Search" ="rust" [focused]`. When the HUD has focus, the front-most app window behind it is read. Ids stay valid until the window's layout changes.
- **`ui_act {id | name, action, text?}`**: actions are `click`, `invoke`, `type`, `set_value`, `toggle`, `select`, `expand`, `collapse`, `scroll` (`text` = up/down/left/right) and `focus`. Names match fuzzily: case, accents, `&` accelerators and `(Ctrl+S)` hints are ignored, common Hinglish words are understood (bhejo → send, khojo → search, band → close …), and enabled, on-screen controls near the last focus win. Control patterns (Invoke, Value, Toggle, SelectionItem, ExpandCollapse, Scroll) run first with no mouse at all; only a control without a pattern gets a real click at its centre, behind the ghost cursor, after bringing its window to the front. Keys are never typed into a window that is not in the foreground.
- **Fast repeats:** every action that works is remembered in a per-app UI map (process + window class + title pattern → AutomationId/Name, role and ordinal), stored in Cerebro's operational key/value table (`uia.map.*`). The next "click Send" in that app is one provider-side search, no tree walk. An entry that fails is dropped; WinEvent structure changes invalidate snapshot ids.
- **Local verification:** after each action KRATOS probes the element for up to 300 ms (value read-back, toggle/expand/selection state, focus, WinEvent change counters, foreground switch) and reports `verified` or what it saw, without asking a model.
- **Safety:** buttons named Delete, Remove, Send, Submit, Pay, Buy, Checkout, Place order, Uninstall, Format (drive), Reset, Empty Recycle Bin, End task, Don't save and similar always need the local HUD confirmation; the confirmed ticket acts on exactly that element. UI actions are locked while a card is open, KRATOS never operates its own windows, and `stop`/`ruko` cancels between steps. A hung accessibility provider cannot freeze KRATOS: every call has a deadline on a dedicated MTA worker thread.
- **Try it on your PC:** `kratos ui dump` waits 3 s (switch to any window), then prints exactly what KRATOS sees there (`--delay N`, `--max N`, `--json`). `kratos bench` times a real walk of the foreground window.

### Routines, proactive alerts and system controls

**Routines** run capability chains on their own. Say or type them; KRATOS shows a hold-to-confirm card with the exact routine before saving it to `cerebro.db` (kept in every memory mode):

- `every morning at 9 open GitHub and read my calendar` · `every weekday at 8 am open Outlook` · `every 30 minutes remind me to drink water` · `roz subah 9 baje github kholo`
- `when I plug in my headphones play lofi` · `when battery is below 20% tell me` · `when I open VS Code turn on do not disturb` · `when the internet goes down tell me` · `when I connect to HomeNet wifi open Spotify` · `when a new file lands in Downloads tell me` · `when I unlock my PC brief me` · `when I'm idle for 10 minutes lock the PC`
- Manage: `list my routines`, `run routine morning`, `pause the morning routine`, `delete routine 3`, or Settings › ROUTINES & ALERTS.

Triggers (all native, no WMI): schedules (daily, weekdays, intervals, once, 5-field cron; DST-safe), sign-in, unlock, idle/return (`GetLastInputInfo`), app start/exit (process table diff, only while such routines exist) and focus (`SetWinEventHook`), battery thresholds and charger (`RegisterPowerSettingNotification`), network up/down and Wi-Fi SSID (`NotifyNetworkConnectivityHintChange`), USB drives and audio endpoints (`RegisterDeviceNotification` + Core Audio), folders (`ReadDirectoryChangesW`).
Safety: every step goes through the capability engine (launch limiter, runaway detector); destructive steps park a confirmation card and the run stops there; stop words cancel running routines; a routine never re-triggers itself, chains stop at `[routines] max_chain_depth`, each routine has a cooldown and all routines share a per-minute budget.

**Proactive alerts** (`[proactive]`): battery low/critical, disk nearly full, CPU/GPU temperature where Windows exposes sensors, network lost/restored, Bluetooth headset battery where the driver reports it, upcoming meetings (once a calendar connector is installed), and `tell me when cargo finishes`. Short caveman lines, spoken and toasted, de-duplicated and rate-limited; quiet hours, do-not-disturb and full-screen/presentation mode make them silent toasts. A judgment heartbeat (every `heartbeat_minutes`, needs a language model) reads a state digest and `%APPDATA%\Kratos\HEARTBEAT.md` and stays silent unless something needs you. Per-type switches live in Settings › ROUTINES & ALERTS.

**System controls** (fast path, English and Hinglish): `brightness 60`, `dim the screen`, `dark mode on`, `wifi off`, `bluetooth band karo`, `mute my mic`, `do not disturb`. Brightness uses the laptop panel IOCTL and DDC/CI for monitors; theme writes `AppsUseLightTheme`/`SystemUsesLightTheme` and broadcasts the change; radios use `Windows.Devices.Radios`; mic mute uses the default communications capture endpoint. Windows has no public API for its own Focus/do-not-disturb or for changing the default audio device, so KRATOS silences its own alerts and opens the right Settings page instead.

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
| `kratos bench [--json] [--entries N]` | Memory recall latency over `N` synthetic entries (default 2000), embedding throughput, capability lookup, telemetry latency and UI Automation (a read-only walk of the foreground window on Windows, plus compaction and name resolution). |
| `kratos capabilities [--json] [--preview-js]` | List the 53 capabilities; `--preview-js` prints the array mirrored in `preview/app.js`. |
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
| `kratos startup enable` / `disable` | Add or remove the Start-with-Windows entry (`kratos --startup`). |
| `kratos snapshot --out FILE [--width W] [--height H] [--mode M]` | Render one HUD frame offscreen to a PNG (hardware adapter first, then the WARP software adapter). |
| `kratos config show` / `path` / `init [--force]` | Print the effective config, print the config path, or write a file with every default. |
| `kratos mcp [--print-config]` | Run the MCP server on stdin/stdout, or print a ready-to-paste client config. |
| `kratos ui dump [--delay S] [--max N] [--json]` | After `S` seconds (default 3; switch to the window meanwhile), print the numbered UI Automation element list of the foreground window, exactly as the brain sees it, with walk timing. |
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
| `capabilities_list` | The 53 capabilities with groups, setup state and operations. |
| `capability_invoke` | Run a capability by `id` with `args`; destructive operations return `needs_confirmation`. |
| `kratos_command` | Give KRATOS a natural-language directive; it plans, runs capabilities and reports what it did. |

### Resources and prompts

KRATOS also exposes read-only **resources** (`resources/list`, `resources/read`, `resources/templates/list`):

| URI | Contents |
|---|---|
| `kratos://capabilities` | The 53-capability registry (id, name, group, setup state, usage ops) as JSON |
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
| `KRATOS_API_KEY` | `[brain].api_key_env` | OpenAI / DeepSeek brain (also read for a chosen Groq, Cerebras, OpenRouter or Qwen without its own key) |
| `GROQ_API_KEY`, `CEREBRAS_API_KEY`, `OPENROUTER_API_KEY` | fixed | backup answers from console.groq.com, cloud.cerebras.ai and openrouter.ai |
| `DASHSCOPE_API_KEY` | fixed (workspace id: `[voice].qwen_workspace`) | Qwen live voice and backup answers, modelstudio.console.alibabacloud.com |
| `OPENAI_API_KEY` | `[voice].tts_api_key_env` | OpenAI TTS; also the OpenAI brain in `auto` |
| `WHISPER_API_KEY` | `[voice].whisper_api_key_env` | bearer token for the Whisper endpoint (optional for local servers) |
| `HOME_ASSISTANT_TOKEN` | `[iot].token_env` | Home Assistant scenes and services |
| `BRAVE_SEARCH_API_KEY` | `[browser].search_api_key_env` | Brave web search (optional; SearXNG or keyless DuckDuckGo otherwise) |
| your choice | `[alerts].telegram_bot_token_env`, `telegram_chat_id_env`, `whatsapp_api_key_env` | Telegram messages and relay, WhatsApp bridge — empty by default, so off |

Everything is optional for a first run: without keys KRATOS uses the offline intent engine, or a local Ollama once you switch it on in Settings (`[brain].local_model`), and voice falls back as described in [Voice](#6-voice).

**Telegram relay.** Set the bot token and chat id names in `[alerts]`, list your numeric Telegram user id in `allowed_telegram_users` (`@usernames` are not accepted: they can change hands), and set `relay_enabled = true` (or `omni_telepathy enable`). Messages from anyone else are ignored. Remote directives run like voice directives: they cannot confirm destructive actions or release a hard stop. A command that waited longer than two minutes, because the PC was off, is not run; KRATOS answers that it came too late.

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

The script checks the toolchain, builds the release binaries, copies `kratos.exe` and `kratos.com` to `dist\`, writes `doctor-report.json` and `bench-report.json`, optionally registers the sign-in entry and launches the HUD. Switches: `-SkipBuild` (reuse the existing exe), `-InstallToolchain` (install Rust 1.97 with clippy and rustfmt if missing), `-Startup` (register the sign-in entry via `kratos startup enable` without asking), `-RemoveStartup` (remove it), `-NoStartupPrompt` (never ask), `-NoLaunch` (do not open the HUD). The HUD is started with `Start-Process`, so the terminal stays free.

`crates/kratos-app/build.rs` embeds the icon, version information and the application manifest (DPI awareness, long paths, UTF-8 code page, for both `kratos.exe` and the `kratos.com` launcher from `crates/kratos-console`). MSVC links the generated `.res` directly; the GNU toolchain uses `windres` (`WINDRES` overrides the tool) or a built-in resource writer. Set `KRATOS_NO_RESOURCES=1` to skip resource embedding.

Manual equivalent:

```powershell
cargo build --release -p kratos-app -p kratos-console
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
- **SmartScreen ("Windows protected your PC").** The files are unsigned. [Verify your download](#check-the-file-first-optional), then choose **More info → Run anyway**.
- **The HUD does not open or stays black.** Update GPU drivers. `kratos snapshot --out test.png` renders a frame offscreen (hardware adapter, then WARP); if that works, the window path is at fault — check the log. Remote Desktop sessions and VMs without GPU acceleration may only offer the software adapter.
- **`Alt+Space` does nothing.** Another app owns the hotkey (PowerToys Run uses `Alt+Space` by default). KRATOS logs a warning and keeps running; use the mic button, or change the other app's shortcut.
- **A console window flashes on double-click.** Expected on Windows builds older than 11 24H2; the console is released immediately.
- **Nothing happens when I double-click again.** KRATOS is single-instance: the existing HUD comes to the front (it may be minimized to the taskbar).
- **"Hard stop is latched".** Click **RESUME** or type `resume` in the HUD.
- **No voice.** `kratos voice route` and `kratos voice devices`; allow microphone access under *Settings → Privacy & security → Microphone → Let desktop apps access your microphone*.
- **Screen reading (OCR) fails.** Windows OCR needs an installed OCR language: *Settings → Time & language → Language & region → your language → Language options → Optical character recognition*.
- **Camera features report "not configured".** Connect a camera and allow camera access for desktop apps in *Privacy & security → Camera*.
- **Wi-Fi scan is empty.** The WLAN AutoConfig service must be running, and recent Windows 11 builds may also require location access for desktop apps (*Privacy & security → Location*) before nearby networks are reported.
- **Web autopilot cannot connect.** `web_autopilot launch` starts a Chromium-based browser (Edge or Chrome) with remote debugging on `[browser].cdp_url`; or start one yourself with `--remote-debugging-port=9222`.
- **Android bridge.** Needs `adb` on `PATH` and a device with USB debugging authorized.

## 16. Project layout

```
crates/
  kratos-core/     config + validation, secret names, SafetyGate (tickets, hard stop, run epochs),
                   EventBus / KratosEvent / LiveLevels, shared types (Action, AssistantMode, MonitorInfo)
  kratos-memory/   Cerebro: SQLite + FTS5 + 384-D embeddings + entity links; turns, reminders, key/value
  kratos-actions/  registry (53 capabilities), engine/ (capability handlers: desktop, knowledge, web,
                   security, autonomy), agent (tool loop), brain (provider chain + offline fallback),
                   intent (offline engine), timeparse, apps (app index), prometheus (WASM),
                   telemetry, files, network, host (PlatformHooks)
  kratos-voice/    dsp (JarvisFx, VAD, resampler), audio (cpal capture, streaming player),
                   realtime (Gemini Live), speech (Whisper, OpenAI TTS, Gemini TTS), engine (VoiceEngine)
  kratos-mcp/      MCP stdio server and tool schemas
  kratos-connectors/ MCP client, OAuth, built-in Google, GitHub and Spotify, custom API connectors
  kratos-phone/    PC side of the phone link: pairing, encryption, WebSocket server
  kratos-console/  the `kratos.com` console launcher
  kratos-app/      the `kratos` binary: CLI (main), runtime (wiring and worker threads), link (HUD <-> runtime),
                   bridge (MCP), doctor, bench, logging, crash, hud/ (wgpu renderer, text system, WGSL shaders),
                   platform/ (Windows backend), build.rs (icon, version, manifest), assets/ (icon, fonts)
docs/              handover, design documents and roadmap
mobile/protocol/   the contract between this PC and the phone apps
preview/           browser design showcase (not the product)
scripts/           build-windows.ps1 one-click build; release, installer-test and source-zip scripts
packaging/windows/ kratos.iss (per-user installer)
.github/workflows/ build-windows.yml (build, installer, release), branch-check.yml (fmt, clippy, tests, cargo-deny)
```

## 17. Browser preview

`preview/` is a static, dependency-free design showcase of the HUD. Every number in it is simulated, its command bar parses a handful of phrases locally, and it never touches the microphone, network or desktop. Serve it with any static server:

```sh
python3 -m http.server 3000 --directory preview
```

then open `http://localhost:3000/`. `preview/app.js` embeds the capability array generated from `crates/kratos-actions/src/registry.rs` (`kratos capabilities --preview-js`); the `preview_registry_is_in_sync` test fails if the two drift apart.

## License

[MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE), at your option.
