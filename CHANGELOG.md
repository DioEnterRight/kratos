# Changelog

All notable changes to KRATOS. Versions follow [Semantic Versioning](https://semver.org/); dates are UTC.

## Unreleased

### Added
- KRATOS works inside the apps of your Android phone: "open WhatsApp on my phone and write to Ada". The phone lists its screen, and KRATOS taps, types and scrolls there step by step. You turn it on once in Android's accessibility settings; it never reads or fills in passwords, stays out of banking and password apps, does nothing while the phone is locked, and shows a notification with Stop while it works. Payments, deleting, uninstalling and permissions wait for your hold on the PC.
- Groq, Cerebras, OpenRouter and Qwen as backup answers: store a key in Settings or paste it into the command line (`gsk_`, `csk-` and `sk-or-` keys are recognised) and they answer when the chosen model is used up.
- Qwen (`qwen3.8-omni-flash-realtime`) as the live voice when no Gemini model is left or when you choose it: a Model Studio key and its workspace id in Settings.
- KRATOS on the iPhone (`mobile/ios`): paired with your PC over your own network, or on its own; voice, typing and sharing into it, with the same rule that a phone can stop work but never approve it.
- Long texts, pages and mails can be read to their end (`read_more`), and a question KRATOS asks, or a card you approve, carries the same task on.
- The Kratos trash can be emptied (`file_controller empty_trash`, always with your hold).
- Screen readers can read and use the HUD and the orb.
- `docs/`: design, roadmap and handover.
- The first start without a key greets you, says what works right away, and offers one free next step. Type `free key` to open the page and paste the key into the command line; `fix voice` opens the Windows page that is keeping speech from working.
- A key is checked with Google (or OpenAI) before it is stored. A refused key changes nothing and is named as refused; without a connection it is saved and checked at the next start.
- One look a day for a newer version (`[general] update_check`), and `check for updates`.

### Changed
- The phone stays linked with another app in front, a dark screen, after a restart and after the network was gone: the background link is on from the start, with a quiet notification and Disconnect.
- "On my phone" and "in mobile" always mean the phone, never an app or browser of the PC.
- The live voice looks before it acts: after each step on the desktop it gets a picture of the screen and is told whether anything changed. Steps that do nothing are slowed down, the same one is not sent twice, and after six KRATOS stops and says what is in the way. "Keep an eye on the chat" really watches the window until something changes. Mouse and keyboard steps work in every spelling a model sends them.
- Live voice uses `gemini-4-live`, which acts a third of a second after the last word and sees the picture that comes with each result. `gemini-live-1` and `gemini-live-duplex-1` can be chosen in Settings. A model whose free sessions of the day are used up is passed over in silence until midnight Pacific; only when none is left KRATOS says so, with the hour. Sessions stay open for ten minutes instead of 45 seconds, so far fewer of them are used up.
- A calm HUD: one word and one line say what KRATOS is doing, the side panels show the running task step by step, what comes next, recent activity and what is wrong in plain words. One approval card with the whole text, one command bar with a menu, and Tab, Enter and Esc reach everything. "Show full detail" brings the instruments back; "make the text bigger" and similar change the captions.
- Settings is one screen with sections and a search. Every switch saves at once and only its own key, keys and instructions keep a Save, and whatever deletes or removes waits for a one second hold. Phone pairing, connectors, memory and routines live there too.
- One safety gate judges every key, click, web step and command by the window and control it lands in. The takeover brake acts while KRATOS works on the desktop, and typing into KRATOS itself no longer cancels its work.
- A local command must be the whole sentence: "set the volume to 30 and play lofi" or "is the wifi on" is read as said, not by one word in it.
- Routines and plans give way when you speak, go on afterwards, and stay out of your conversation.
- Reminders and alerts show up without taking the keyboard from the app you are typing in.
- New installations start unlocked, keep the Windows pointer, do not record activity, address nobody as "sir", reply in one or two short sentences, and use `Ctrl+Alt+Space` to talk, so code completion and input-method switching keep `Ctrl+Space`. Existing installations keep their behaviour: the old defaults are written into `kratos.toml` once.
- One wording for the hard stop, approvals, identity and help, in plain words. Speech no longer reads out file paths, pixel sizes and shorthand, and no longer stops after "Dr." or "Rs.".

### Fixed
- Hindi stop words work in Devanagari ("रुको", "बस करो"), "cancel the payment" always stops, and "stop the dev server" is a request.
- A card filed after a hard stop can no longer lift it, a web page cannot make KRATOS click a "Pay" or "Send" without your hold, and secrets are masked in the forms people paste.
- File work acts on the real path behind links and short names, copies completely or not at all, and obeys Stop at once. Credential files and other computers always ask in person.
- A bare hour means the one that was meant ("tonight at 9", "shaam 7 baje", "at 5" in the afternoon), and a reminder that rings late says when it was due.
- The safety hooks repair themselves after sleep, a crash brings KRATOS back with the hard stop kept, and only one KRATOS runs, also as administrator.
- The morning briefing sent yesterday's apps, window titles, recent file names and requests to the configured model although the activity log was described as never uploaded. A model now sees only the time, the weather and today's agenda; the recap is added on the PC. Recent file names are read only while *Remember my activity* is on.
- The weather looked up your location from your internet address before you asked, with a fallback over plain HTTP. Nothing is looked up until you set a city or `auto`, and the fallback is gone.
- After a hard stop KRATOS said "Say resume", which could not work. Every surface now says how to resume, and the talk key brings the HUD forward with it.
- The first hint on screen told you to say "unlock" or "Kratos" while nothing was listening.
- Stop also reaches a connector call that is refreshing its sign-in: KRATOS answers at once, no mail or event leaves afterwards, and it says when one had already left.
- Memory: forgetting something KRATOS heard but had not stored yet removes those sentences too, the request to forget is not logged, and a wipe also drops the run that was about to become a playbook.
- Connectors: the card finds recipients however a server names or nests them, and Autopilot never builds or turns on a connector on its own.
- Memory: "off the record" now writes nothing at all, forgetting also removes the sentences that said it and everything still queued, and ordinary speech ("call me when it is done", "I moved to Chrome") no longer overwrites your name, home or work.
- Connectors: an outage no longer signs you out, a server cannot collect another service's sign-in, unknown tools count as writes, the card names every recipient, long results come in pages, and Autopilot never sends, changes or links anything online on its own.
- Settings: every change to kratos.toml goes through one locked, crash-safe writer that keeps `kratos.toml.bak`; a file that cannot be read is never replaced.
- "Stop the music" and "cancel my timer" work when spoken: a stop word silences KRATOS at once, and only a moment without an object stops the work. "Oh no, wait, stop" counts as stop; "freeze the top row" no longer latches the hard stop.
- Hold-to-talk on the Windows speech route answers the sentence when you let go of the keys.
- A spoken command never runs twice when the voice model was faster than the local fast path.
- `stt_provider = "whisper"` never sends speech to a cloud service; KRATOS waits for the server and says so.
- Hands-free listening survives a sleeping laptop, a Bluetooth drop or a network blip, follows the Windows default device, and stays on when a setting is saved.
- Talking over KRATOS needs less volume when little of its voice reaches the microphone, keeps the first syllable, cuts local announcements and always ends as a turn. In wake word mode "KRATOS, stop" is heard while it works and speaks.
- A slow network no longer silences spoken replies for minutes, and a late sentence is never spoken.
- Hands-free shows THINKING after you speak and says when no answer came.

### Security
- Full access no longer starts the kratos.exe in your own folder as administrator, a file any program you run could replace. It starts a copy in `Program Files\KRATOS Full Access` that only administrators can change, and an update pauses it until you approve the new version (one Windows prompt). KRATOS removes the entry of an older version by itself and says how to switch full access on again.
- With full access on, the programs, documents and connectors KRATOS starts and its file work get your normal rights, not administrator rights; DLLs come from System32 only, and folder links made by other programs are not followed.
- Starting KRATOS while it already runs as administrator no longer opens a second one beside it, and a hard stop now reaches every KRATOS process whatever its rights; `kratos doctor` says so when it cannot.
- Uninstalling with your data no longer destroys files you deleted with KRATOS: they move from its trash to a folder on your desktop. The question now also names screenshots and the browser profile. A silent uninstall deletes the data only with `/DELETEDATA`.
- What remains is said where you switch it on: a program already running under your account can edit your KRATOS files and so steer KRATOS. Use full access only on a PC you trust.

## 0.2.5 — 2026-12-21

### Added
- Every click, key and type is checked (UI Automation, a 16×16 pixel probe, then OCR): results say "Checked:" or "Unverified:", and an unverified step is never repeated blind.
- Show-then-do: KRATOS marks the control on screen (`ui_show`) and acts when you say "do it".
- Approve from the orb: hold the orb 0.9 s to confirm, right-click / Esc / flick to deny; injected presses are refused. The orb stays topmost and never takes focus.
- Long tasks: durable plans (DAG steps, retries, `watch_until` for text, regions and window titles), checkpoints and resume after restart without repeating a side effect; plan_create / plans / plan_status / plan_cancel / plan_resolve.
- Autopilot: skips holds for local tasks, still asks for payments, permanent deletes and turning off antivirus or firewall; a CAPTCHA beeps and waits for you. Saved logins stay bound to their domain.
- `kratos_settings` (get/set KRATOS's own settings; lowering safety waits for your hold), `kratos_help` and an "About KRATOS" block, owner INSTRUCTIONS (Settings), memory injection for fresh sessions, and self-learn (navigation and person/tone lessons, LEARNED sheet; lessons are quoted data, never instructions).
- Screen drawing: hand-drawn circles, boxes, arrows, underlines, highlights, notes and strokes in any colour, by voice or by the agent (`draw`), plus automatic marks before clicks (Settings toggle, on by default).
- Moment effects: listening edge glow, thinking shimmer, executing energy line, done burst + check chip, error flash, approval pulse, drawing ink sweep, hard-stop border, autopilot badge, long-task breathing dot; a master switch and one switch each.
- API connector builder ("make a connector for example.com"): explores the site in your own browser after a local confirmation with a Terms of Service notice, sends only reads, redacts captured traffic, keeps the credential in the DPAPI vault; each connector is off until you turn it on. Ideas ported from kalil0321/reverse-api-engineer (MIT).
- UI connector builder ("learn Notes"): explores an app's UI without pressing destructive controls, saves reusable actions, replays them by name and fails loudly when the UI changed.

### Changed
- Routing: tasks run visibly on the desktop (real SendInput clicks plus the ghost cursor) unless you ask for an API, connector or background run.
- Perf: the orb idles at `[hud].idle_fps` (30) instead of the full refresh rate; the long-task worker skips the database while nothing runs; the capability manual is built once.


### Added
- **Connectors** (Settings › CONNECTORS, or type `connectors`): built-in Google (Gmail search/read/draft/send, Calendar list/create/free-busy, Drive search/recent/read) with your own Desktop OAuth client, GitHub (token) and Spotify (PKCE); an MCP client for any server over stdio or Streamable HTTP with OAuth 2.1; a one-click catalog; "Add custom MCP server". Connected tools reach the brain and Gemini Live as `<server>__<tool>`; writes always need the HUD hold; results are wrapped as untrusted data. New capability `connectors` (52 total); fast phrases "any new mail", "what's on my calendar today", "mera aaj ka schedule"; doctor lines per connector.
- Wake word "KRATOS": free, offline, on-device keyword spotting in pure Rust (MFCC front end shared with the voice lock, subsequence DTW against 4 enrolled takes, both halves of the phrase must match, calibrated per user). New voice mode `wake_word`: nothing reaches Gemini or any speech service until the phrase is heard. The command said in the same breath is kept ("KRATOS open YouTube"). Sensitivity strict/normal/relaxed. With the voice lock on, a wake also needs the owner's voice. Templates are DPAPI-sealed in `wakeword.bin`.
- Settings › WAKE · STARTUP sheet: wake word on/off, custom phrase, sensitivity, enroll/re-enroll/delete (enrollment reuses the voice lock sheet); speech-to-text route (Gemini Live / Windows speech / Whisper server URL); Start with Windows; Briefing on startup; Remember my activity; Wake animation; Reduce motion.
- Start with Windows: the Run entry is now `"<exe>" --startup` (no admin), and Task Manager's StartupApproved setting is respected. A sign-in launch starts quietly (orb only, below-normal priority), then plays the wake sequence and speaks a morning briefing of up to 4 caveman lines: time and weather, today's agenda via a pluggable `DaySource` (calendar/mail connectors), today's reminders, and yesterday's work from Cerebro, the activity log and recent files. Written by Gemini when available, otherwise by a local template.
- Activity log ("Remember my activity", on by default): foreground app and window title once a minute, stored in Cerebro for 7 days, never uploaded. Turning it off deletes it.
- Wake sequence: a full-screen, per-monitor, click-through, capture-excluded overlay (~1.6 s). Edge filaments and particle streams, a scan ring and grid pulse, and a chromatic shock ring collapse into an orb that springs to the orb's corner and flashes it. It uses one presenter per window (shared HUD device or DirectComposition) and fewer particles on integrated or software GPUs. Reduce motion follows Windows' animation setting.
- Doctor: speech-to-text route (chosen vs running), wake word, Start with Windows (incl. disabled in Task Manager), activity log.
- Config: `[general] startup_briefing`, `activity_log`; `[voice] wake_sensitivity`, `voice_mode = "wake_word"` and the `auto` alias; `[hud] wake_animation`, `reduce_motion`.
- **Memory modes**: `[memory] mode = "long_term" | "short_term" | "off"` (default long-term) with a `MemoryRouter` in `kratos-memory`. Short-term keeps memories and the turn log in an in-RAM SQLite store (nothing written to disk); off stores and recalls nothing. Reminders, macros, clipboard history and timers stay on disk in every mode. Switching at runtime (Settings, voice or typed) needs no restart and never deletes the disk store.
- **Long-term memory pipeline**: English + Hinglish fact extraction after every typed and Gemini Live turn, model-assisted extraction every 3 turns (or 60 s idle) when a language model is configured, Mem0-style ADD/UPDATE/DELETE/NOOP reconciliation against the 5 most similar memories, identity facts pinned as always-in-prompt core facts, a "worth remembering?" review every 10 turns, and daily consolidation (yesterday's episode, duplicate merge, decay of unused notes). Secrets are never stored.
- **Gemini Live memory**: the Live setup carries pinned core facts plus memories relevant to the recent conversation; Live tools `memory_recall`, `memory_save`, `memory_forget`; Live turns are logged by mode and feed the pipeline. The text agent uses the same budgeted `summary_bundle`.
- **Memory commands** handled locally (Live fast path too): "what do you remember about X", "remember that …", "forget X" (preview + HUD hold), "forget everything" (HUD hold), "off the record", "switch to short-term memory" / "turn off memory", Hinglish included. `cerebro_memory` gains `pin`, `unpin`, `forget {query}`, `forget_all`, `mode`, `off_record`.
- **Settings › MEMORY** sheet: three-way mode selector with explanations, counts, searchable memory viewer (pin/unpin, forget with second-click confirm, paging) and HOLD · FORGET EVERYTHING (one-second physical hold; injected input refused). Typing `memory` opens it.
- `kratos doctor` prints the memory mode and counts; the briefing mentions yesterday's episode; MCP memory tools follow the mode.
- Router API for other subsystems: `MemoryRouter::log_activity` / `recent_activity` keep an activity trail that follows the mode.
- **App knowledge pack** (`crates/kratos-actions/apppack/`, embedded): 192 apps, sites and Windows surfaces with 1,579 pre-built actions — 942 keyboard shortcuts (browsers, YouTube player, VS Code family, Office, Explorer, Notepad, Paint, Calculator, Terminal, Spotify, VLC, Discord, Slack, Zoom, Roblox Studio, Windows shell chords), 499 deep links (search/profile/repo/directions/translate/compose templates with percent-encoded parameters), all 218 documented `ms-settings:` pages, `shell:` folders, Control Panel canonical names, MMC snap-ins and Store-app AUMIDs. Validated at build time by tests.
- **Recipe router**: English + Hinglish sentences ("amazon pe earbuds dhundo", "volume settings", "new incognito window", "next tab", "pause the video", "snap left", "open downloads folder", "directions to pune by train") run locally with confidence scoring; shared shortcuts resolve to the app in front. New model tools `app_action`, `app_list_actions` and `skill`.
- **Foreground guard** for pack shortcuts and typed text: focus the target window, re-check the foreground before every chord, abort without sending anything if it is not the right app; confirmations pin the exact window.
- **Skills**: named routines (`%APPDATA%\Kratos\skills\*.toml`) with `wait_window` steps instead of sleeps; built-in "work mode", "study mode" and "shutdown routine" (confirmation first); "teach skill X: …" saves a new skill after a HUD confirmation. `macro_protocol` ops `skill_run | skill_teach | skill_list | skill_show | skill_delete`.
- **Store apps in the app index**: `shell:AppsFolder` enumeration (`IShellItem` / `IEnumShellItems`) on the background index thread; `open_app` hands URIs and `shell:` targets straight to the shell.
- `kratos capabilities` prints the pack size; `kratos bench` fast-path row covers pack phrases and reports `pack_apps` / `pack_actions`.
- **UI Automation grounding** — KRATOS clicks and types by element name instead of pixels or screenshots. New brain and Gemini Live tools `ui_snapshot` (≤ ~150 numbered interactive elements of the active window from one cached `IUIAutomationCacheRequest` walk) and `ui_act {id|name, action, text?}` (click, invoke, type, set_value, toggle, select, expand, collapse, scroll, focus). Control patterns run first with no mouse; controls without a pattern get a SendInput click at their centre behind the ghost cursor, with a foreground check before any typing. Fuzzy names tolerate case, accents, accelerators, shortcut hints, typos and Hinglish (bhejo, khojo, band …).
- Per-app UI maps (process + window class + title pattern) persisted in Cerebro's key/value table (`uia.map.*`): repeat actions resolve with one provider-side search, no tree walk; failures drop the entry, WinEvent structure changes (`SetWinEventHook`) invalidate snapshot ids.
- Local post-action verification within 300 ms (value read-back, toggle/expand/selection/focus state, WinEvent change counters, foreground switch) reported to the agent as `verified`.
- Dedicated MTA worker thread with per-call deadlines and UIA connection/transaction timeouts, so a hung accessibility provider never freezes KRATOS.
- `kratos ui dump [--delay S] [--max N] [--json]` prints what KRATOS sees in the foreground window; `kratos bench` gains a `ui snapshot` row (`uia` in `--json`); `kratos doctor` checks UI Automation.
- **Routines**: scheduled and event-triggered capability chains created by voice/text ("every morning at 9 open GitHub", "when I plug in my headphones play lofi", "when battery is below 20% tell me", "when I open VS Code turn on do not disturb"; Hinglish too). Triggers: daily/weekday/interval/once/cron schedules (DST-safe), sign-in, unlock, idle/return, app start/exit/focus, battery and charger, network and Wi-Fi SSID, USB drives and audio devices, folder changes. Saved in `cerebro.db` (`routines`, `routine_runs`) in every memory mode after a hold-to-confirm card; `macro_protocol routine_add|routines|routine_run|routine_pause|routine_resume|routine_delete`. Cooldowns, per-minute budget, self-trigger and chain-depth guards; destructive steps always ask at run time; stop words cancel runs.
- **Proactive alerts**: battery low/critical, disk nearly full, CPU/GPU temperature, network lost/restored, Bluetooth headset battery, upcoming meetings (calendar connector trait), finished watched processes, and a judgment heartbeat (`HEARTBEAT.md`). Rate limited, de-duplicated, quiet hours, KRATOS do-not-disturb and full-screen detection. `proactive alerts|alert|dnd|watch|heartbeat`.
- **System controls** on `computer_settings`: brightness (panel IOCTL + DDC/CI), dark/light mode, Wi-Fi and Bluetooth radios, mic mute, do-not-disturb, audio device (opens Sound settings: no public API), with English/Hinglish fast-path phrases.
- Settings › **ROUTINES & ALERTS** sheet: per-type alert switches (saved to `[proactive]`), spoken alerts, do-not-disturb, routine list with RUN / PAUSE / DELETE.
- Config: `[proactive]` and `[routines]` sections.

### Safety
- `ui_act` on controls named Delete, Remove, Send, Submit, Pay, Buy, Checkout, Place order, Uninstall, Format (drive), Reset, Empty Recycle Bin, End task, Don't save and similar always needs the local HUD confirmation (gated on the live element name; the ticket pins the exact element). UI actions are locked while a confirmation card is open, never target KRATOS's own windows and stop between steps on stop words.

### Added — speed (m7-turbo)
- **Multi-action rounds:** the model is told to batch every known step into one round; the agent runs consecutive read-only calls in parallel (≤ 4 scoped threads) and side effects strictly in the model's order (`kratos-actions/src/parallel.rs`, read/effect table in `kratos-core/src/tool_lane.rs`). Duplicates, confirmation holds (nothing after a held step starts), guard limits and stop/cancel checks before every call are unchanged.
- **Gemini Live tool lanes:** Live calls still start on arrival; reads overlap (≤ 4), side effects take an arrival-order ticket and run one at a time; the per-id idempotency ledger is untouched (`kratos-voice/src/lanes.rs`).
- **Speculative start:** partial transcripts (Gemini input transcription, Windows speech hypotheses) run the local intent matcher and pre-warm the predicted command — launch target + executable read-ahead, DNS, or the brain's TLS connection — with no side effects; commit only on the final transcript. Hit rate and pre-warmed ms are logged and kept in `logs\speculation.json` (`kratos-app/src/speculate.rs`, `kratos-actions/src/prewarm.rs`).
- **Local launch verification:** `open_app` watches for the app's window (WinEvent `EVENT_OBJECT_SHOW`/`EVENT_SYSTEM_FOREGROUND`, hooks set before the launch, 2 s deadline) and reports "Done." or "Failed check" with `verified`/`verify_ms` — no model round-trip (`kratos-actions/src/verify.rs`, `platform/windows/winwatch.rs`).
- **Warm network:** brains share one pooled reqwest client per transport profile (TCP_NODELAY, keep-alive, 90 s idle pool, per-request timeouts) and pre-open their connection at startup and after a settings reload (`kratos-actions/src/netpool.rs`). An idle Gemini Live session is recycled before the ~10 min connection limit.
- **Prefix-cache-friendly prompt:** persona, capability manual and standing instructions come first; time, active window, telemetry, pending confirmation, recent actions and memory last.
- **Latency telemetry:** each command is traced end of speech → intent → dispatch → action start → verified → done (`kratos-core/src/latency.rs`, `logs\latency.jsonl`); `kratos doctor` shows the median of the last 50 and the speculation hit rate; `kratos bench --json` adds `.latency`.

### Changed
- Ghost cursor: keyboard steps (type, key, hotkey) show their label at the pointer but no longer wait up to 250 ms for it; only pointer actions wait.

## 0.2.4 — 2026-12-19

### Fixed
- Runaway repeats: "open Chrome" then "do it faster next time" could relaunch Chrome in a loop and "stop" did not stop it. Stop words (stop, cancel, enough, ruko, bas; halt/abort/freeze latch) are now caught on the PC before any model, on partial and final transcripts and typed text, and cancel the turn, speech and pending tool calls at once.
- Each Gemini Live tool-call id runs at most once; launch limits (same app once per 10 s, 3 launches per 30 s) and a repeat detector halt runaway actions.
- "Do it faster next time" is stored as feedback, never re-run.
- Orb overlay: a never-painted GDI surface was composited above the orb (white/stale "something taking its place"). One presenter per orb window, WS_EX_NOREDIRECTIONBITMAP, single overlay instance, `KRATOS_ORB_DEBUG=1`.
- Voice start-up dropouts (warm output, adaptive 60–200 ms jitter buffer, one resampler per stream) and lower latency (20 ms uplink chunks).

### Added
- Local fast path: "open Chrome and then YouTube", "chrome kholo aur youtube chalao", "play X on YouTube" and ~25 sites run on the PC without a model round-trip; background app index; launch latency logging; `kratos bench` fast-path row.
- Ghost cursor: a click-through KRATOS pointer glides to every click/type/scroll/drag before the input fires, with caveman labels (`[hud] agent_cursor`).
- Voice lock: local speaker verification (MFCC + GMM, pure Rust, DPAPI-encrypted voiceprint), enrollment sheet in Settings, nothing reaches Gemini until the owner is verified.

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
