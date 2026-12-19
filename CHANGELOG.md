# Changelog

All notable changes to KRATOS. Versions follow [Semantic Versioning](https://semver.org/); dates are UTC.

## [0.2.3] — 2026-12-19

Settings in the HUD, zero-setup voice, shorter replies and a better local voice.

### Added
- **SETTINGS panel** in the HUD (gear chip in the command bar, typing `settings`, or `HudCommand::OpenSettings` from the orb menu): a Liquid Glass sheet with KEYS (Gemini with the "free at aistudio.google.com/apikey" hint, OpenAI, Brave Search, Home Assistant — masked, paste with Ctrl+V, stored in the DPAPI vault, shown only as set ✓ / not set), VOICE (push-to-talk / auto, spoken replies, Gemini voice, Windows voice, rate, pitch, hold-to-talk keys, TEST VOICE), BRAIN (reply style, provider chain, Ollama URL) and APPEARANCE (orb colour, applied live). SAVE writes keys to the vault and everything else to `kratos.toml` (comments kept), then hot-reloads secrets, the brain chain and the voice engine — Gemini Live works immediately without a restart.
- **Windows speech route** (`windows_speech`): without a Gemini key or a reachable Whisper server, voice input uses the built-in Windows recognizer with partial captions; a clear toast and a doctor warning say how to enable it when the speech language or the privacy switch is missing.
- **Windows OneCore voices** for local speech (auto-picks natural/neural, then English male voices; `onecore_voice`, `tts_rate`, `tts_pitch`), 5 ms edge fades per chunk; SAPI stays as the last fallback. Doctor lists the chosen voice.
- **Hold-to-talk hotkey** (`[voice] ptt_hotkey`, default `Ctrl+Space`) in the low-level keyboard hook: press to listen, release to send; only the held key is swallowed, keystrokes are never logged.
- **`[persona] style`** — `caveman` (default), `brief`, `normal` — in every system prompt and the Gemini Live setup; spoken replies are capped at two sentences / ~140 characters.
- `kratos snapshot --settings` renders the HUD with the SETTINGS panel open (on the high-performance GPU).

### Changed
- Continuous ("auto") listening is gated by a voice detector with an adaptive floor and a spectral gate (zero crossings + high-frequency ratio): the HUD/orb show LISTENING only during real speech, background noise is ignored and silence is no longer streamed to Gemini Live.
- `kratos doctor` warns when the configured local Whisper URL is not reachable (300 ms TCP probe) and says what to do (Gemini key in HUD Settings, or Windows speech).
- Built-in replies and errors are much shorter ("No brain. Add key in Settings.").
- Workspace version 0.2.3.

## [0.2.0] "Generational" — 2026-12-19

A top-to-bottom overhaul: the HUD, brain, voice, capabilities and Windows backend are now wired into one live loop.

### Added
- **Brain and agent.** A tool-calling agent behind every surface (HUD, voice, CLI, MCP, Telegram) with two tools (`capability`, `desktop_action`), live context in the system prompt, `max_tool_rounds`, `history_turns` and `persona_notes`. A `FallbackBrain` chains local OpenAI-compatible servers (Ollama, LM Studio), Gemini REST, OpenAI, DeepSeek, OpenRouter and Groq, skips a failing link for 45 s, and always ends with an offline intent engine that handles common commands (apps, volume, media, timers, reminders, status, screen reading, power, workspaces, network, …) without any model.
- **Capability engine.** Real handlers for all 51 capabilities, each with documented operations (`usage`), argument validation and local confirmation for destructive operations; `Action::Capability` confirmation tickets execute exactly what was approved.
- **Prometheus plugins.** wasmi sandbox with fuel and memory limits, string and numeric ABIs, `kratos.log` / `kratos.now_ms` host imports, bundled `rot13`, `wordcount` and `fib` examples, and self-evolution (`create` compiles and validates WAT before saving).
- **Voice engine.** Gemini Live native audio (default `models/gemini-2.5-flash-native-audio-preview-12-2025`, voice Charon, model fallback list) with function calling into the capabilities, live captions and barge-in; a local route (VAD → Whisper-compatible endpoint → agent → speech); TTS chain Gemini TTS / OpenAI TTS / SAPI; push-to-talk and continuous modes; `JarvisFx` spatial DSP (`jarvis_fx`, `fx_amount`).
- **Native HUD.** Stark-holographic reactor and Liquid Glass panels (offscreen scene, blur chain, refraction, chromatic dispersion, specular rims), embedded fonts with a glyph-atlas text system, command bar with history, mic / STOP / RESUME / spoken-replies / BRIEF controls, hold-to-confirm cards, typewriter captions, live action feed, telemetry rings and sparklines, active-context panel, toasts, six spring-animated modes, adaptive frame pacing, DPI awareness, F11 fullscreen and `Ctrl+Q`.
- **Event bus.** `EventBus` / `KratosEvent` / `LiveLevels` connect the runtime, voice and HUD (modes, captions, feed, confirmations, telemetry, context, toasts, voice state, summon).
- **Memory.** Conversation turns, persistent reminders and a key/value store in Cerebro; `max_entries` is enforced by pruning.
- **CLI.** Bare `kratos.exe` opens the HUD; new commands `ask`, `invoke`, `brief`, `plugins`, `secret`, `startup`, `snapshot`, `voice say`, `voice listen` and `capabilities --preview-js`.
- **MCP.** `capability_invoke` and `kratos_command` tools; protocol negotiation `2024-11-05` … `2025-11-25`; resources (`kratos://capabilities`, `manual`, `session`, `telemetry`, `memory/recent`, template `kratos://capability/{id}`), prompts (`briefing`, `status_report`, `plan_task`), `completion/complete`, `logging/setLevel`, cancellation, pagination, tool annotations and `structuredContent`.
- **Deep Cerebro.** Schema v3 with tags, importance, access counts, pins and content hashes; hybrid recall (FTS5 BM25 + typo-tolerant n-gram embeddings + recency + importance); near-duplicate merging; export/import; forget-with-preview; prune that honours pins.
- **Configurable wake hotkey** (`general.hotkey`), HUD themes (`ion`, `crimson`, `gold`, `mono`), reduced motion (`general.animations = false`), `kratos resume`, Esc interrupts speech, keys from the DPAPI vault reach the brain and voice.
- **Windows backend.** Multi-monitor input in virtual-desktop coordinates with a Bézier pointer motor, drag and button up/down; window focus/minimize/maximize/restore/close/tile and tile-all across displays; Core Audio volume and mute; Windows OCR; Media Foundation camera frames; native WLAN scan; global media session "now playing"; battery, lock, sleep/restart/shutdown with abort; locale; SAPI voices; clipboard; single-instance HUD; low-level keyboard and mouse hooks for the safety brakes.
- **Packaging.** Embedded icon, version resource and application manifest (per-monitor-v2 DPI, long paths, UTF-8, Common Controls v6); GUI-subsystem `kratos.exe` plus the `kratos.com` console launcher; file logging with rotation; crash logs with a message box; CI clippy/test/build, smoke tests, HUD snapshot, artifacts and releases on `v*` tags.
- **Config.** `[hud]`, `[workspaces.*]` presets (coding, focus, content, gaming), voice `gemini_voice` / `voice_mode` / `tts_url` / `tts_voice` / `sapi_voice` / `jarvis_fx` / `fx_amount`, general `honorific` / `user_name` / `greet_on_start` / `speak_on_start`, brain `max_tool_rounds` / `history_turns` / `persona_notes`, alerts `relay_enabled`; stricter validation.
- **Docs.** README rewritten for v0.2.0, `kratos.example.toml` documents every key, this changelog.

### Changed
- Toolchain pinned to Rust 1.97.0 (was 1.89.0); workspace version 0.2.0.
- The HUD redraws on demand (`WaitUntil` pacing at `max_fps` / `idle_fps`) instead of polling continuously.
- `[prometheus]` is enabled by default; `allow_network` was removed (plugins never get network access).
- `[voice].edge_tts_voice` was replaced by `gemini_voice`; the Gemini Live default model moved to the 12-2025 native-audio preview.
- A pending confirmation survives new runs, and an expired or cancelled confirmation returns the gate to idle instead of leaving it stopped.
- Capability registry entries gained operation lists (`usage`) and refreshed summaries and setup states; `preview/app.js` is generated from the registry and checked by a test.
- `config init` writes floats in their shortest form (`temperature = 0.35`).

### Security
- Session-wide hard-stop latch shared by every KRATOS process (double-Esc also halts `kratos mcp` and console commands); `kratos mcp` refuses destructive requests with a run-it-locally notice instead of parking them where nobody can confirm.
- Confirmation cards cannot be approved by injected input or within 0.7 s of appearing, show long commands and launch arguments in full, and MCP clients cannot supply card text.
- Shell interpreters with inline code, downloaded executables, executables opened through file capabilities, `dev_agent` build/test runs, page scripts and credential-store reads all require a confirmation card.
- Git runs with risky config disabled and refuses repos whose config can launch programs; temp purge never follows junctions; KRATOS's own `.env`, config, secrets and memory database are off-limits to file capabilities.
- Telegram relay: numeric user ids only, private chat only, bot token redacted from errors. Passwords and keys are masked before reaching memory or logs; clipboard reads are not stored; memory entries are capped at 16 KiB; LAN scans are limited to private ranges; adb arguments are quoted.
- The system prompt and memory bundle mark web, file, screen, clipboard and memory content as data, never instructions.

### Fixed
- Double-clicking `kratos.exe` flashed a console with a clap usage error and exited; it now opens the HUD (no console on Windows 11 24H2+).
- `Esc` closed the HUD, colliding with the double-`Esc` kill switch; `Esc` no longer quits.
- There was no brain or capability dispatcher: the 51 capabilities were only a list. They now execute.
- Media keys and screen capture were routed to trait defaults that always returned `NotConfigured` on Windows.
- The `startup` system-control operation was unreachable from the platform dispatcher.
- SAPI speech was cut off: an asynchronous `Speak` was followed by releasing the voice and `CoUninitialize`.
- Pointer moves used primary-screen metrics only and landed in the wrong place on multi-monitor setups.
- Physically taking over the mouse did not pause a running action; the deadband brake is now wired to low-level hooks.
- `[memory].max_entries` was never enforced.
- The Gemini Live voice was set to an Edge TTS voice name (`en-US-GuyNeural`).
- Audio playback opened a new output stream for every utterance.
- `scripts/build-windows.ps1 -Startup` never registered the sign-in entry.

## [0.1.0] — 2026-12-18

Initial import.

- Rust workspace: `kratos-core`, `kratos-memory`, `kratos-actions`, `kratos-voice`, `kratos-mcp`, `kratos-app`.
- `wgpu` HUD that rendered the assistant state, stdio MCP server, Cerebro SQLite memory, 51-capability registry, safety gate with confirmation tickets and hard stop.
- Windows backend: window inventory and focus, `SendInput` pointer/keyboard, media keys, power plan switch, working-set trim, startup registration, capture exclusion, DPAPI secrets, SAPI speech, `Alt+Space` / double-Esc hotkeys, GDI capture, clipboard.
- CLI: `run`, `doctor`, `bench`, `capabilities`, `config`, `mcp`, `voice devices`, `voice route`.
- GitHub Actions workflow building `kratos.exe` on `windows-latest`; `scripts/build-windows.ps1`; browser design preview.
