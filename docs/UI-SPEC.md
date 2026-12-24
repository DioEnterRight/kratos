# KRATOS UI spec (Mark III): settings, screens, copy, stress

Implements `DESIGN.md`. Where this file and `DESIGN.md` disagree, `DESIGN.md` wins.

**Reading the references.** Base path is `crates/`. `H/` = `kratos-app/src/hud/`, `R` = `kratos-app/src/runtime.rs`,
`C/` = `kratos-core/src/`, `A/` = `kratos-actions/src/`. `NEW` means it does not exist yet. Line numbers were taken from
0.2.5 and drift: search for the name or the quoted string, not the line. This is a specification of the target. "Current"
columns quote 0.2.5; some of those strings have changed since.

## 0. Decisions

| # | Conflict | Decision |
|---|---|---|
| D1 | "Changes apply at once" against the batched `SettingsUpdate` + SAVE button | Each control builds a full `SettingsUpdate` from the current snapshot with one field changed. Toggles and segments send at once, sliders and steppers 300 ms after the last change, text fields on Enter or focus loss (invalid value: inline error under the row, nothing sent). Only secrets and Instructions keep an explicit Save. Precondition: the panel refreshes its snapshot on every `publish_settings` (R:421), including changes made by voice, or a full update built from a stale snapshot silently reverts them. |
| D2 | Wake sheet has its own SAVE, and `startup::save` rejects the whole save while wake word is on but not enrolled (`kratos-app/src/startup.rs` ~150) | Apply per control through `WakePrefs`. Choosing "Wake word" without a recording opens enrollment first and saves only when it succeeds. "Start with Windows" must save even if the wake word is not ready. |
| D3 | Wake word appears twice (listening segment and wake sheet toggle) | One segmented control, "How you talk to KRATOS". The separate toggle goes. |
| D4 | Credentials live in two places (settings Keys column, connectors sheet) | All secrets live in "Accounts and keys". A connector's "Set up" jumps there with the field focused and a "Back to Connectors" chip. |
| D5 | Calm default against the existing instrument detail | `[hud] density = "calm" \| "full"` (NEW). Full adds margin columns, session id, scope and extra callouts, real data only. Decoration with no data behind it is removed in both. |
| D6 | "Calm J.A.R.V.I.S. register." (`H/settings_view.rs:456`) breaks the no-film-names rule | "Full, courteous sentences." |
| D7 | Honorific (`sir`) against plain UI words | The honorific stays in spoken and chat replies. Labels, status lines, toasts and buttons never use it. |
| D8 | Brain and voice state shown in left wing, right wing and settings | Connection status appears once, bottom of the right wing. The left wing keeps only the machine line. |
| D9 | Orb arc and core words are tracked capitals | Sentence case everywhere. The `KRATOS` wordmark is the only capitals. |
| D10 | Autopilot exists only as a voice setting | It gets a row in Privacy and safety. Turning it on takes a hold, as the engine already requires (`A/engine/settings.rs:356`). |

---

## 1. Settings map

**Frame.** A vertical light rail (tick scale, sliding marker, 11 labels) left of one scrolling column, max 640 px.
Order: General, Voice, Brain, Accounts and keys, Connectors, Memory, Routines and alerts, Phone, Privacy and safety,
Appearance, About. Last section is remembered. `Esc` closes. Tab and arrows reach every control, with a visible focus ring.
"More" is a disclosure at the foot of a section, closed by default, remembered per section.

**Columns.** Src: `U` in today's UI, `V` voice or settings tool only, `F` `kratos.toml` only, `N` new or from a
feature branch. Apply: `live`, `restart`, `live?` or `restart?` (not verified, check before shipping the label).
Tier: `B` basic, `M` behind More, `T` stays in `kratos.toml`. A restart row shows "Restart KRATOS to apply" with a
Restart button after a change.

**Save paths.** `SettingsUpdate` (C/settings.rs:243) has no field for any `F` or `N` row, unless the row names a `SettingsHit`. Each needs a new update
field or a `kratos.toml` setter, plus its place in the snapshot, before the control can ship.

### 1.1 General

| ID | Src | Key or action · where | Label | Description | Control · values | Depends | Apply | Tier |
|---|---|---|---|---|---|---|---|---|
| G1 | U | `general.startup` C/config.rs:43; `WakeHit::StartWithWindows` H/wake.rs:48 | Start with Windows | Opens quietly when you sign in. | toggle | note under row when Task Manager has it disabled | live | B |
| G2 | U | `general.startup_briefing` C/config.rs:59; `WakeHit::Briefing` H/wake.rs:49 | Morning briefing | A short summary when KRATOS starts with Windows. | toggle | G1 on | live (next start) | B |
| G3 | F | `general.hotkey` C/config.rs:42 | Summon keys | Opens KRATOS from anywhere. | key capture, default Alt + Space | none | restart? | B |
| G4 | F | `general.honorific` C/config.rs:50 | What to call you | Used in spoken and written replies. | text, default empty = no title | none | live? | B |
| G5 | N | `[hud] pace` NEW | Pace | How fast KRATOS moves the pointer and types. | segmented: Calm, Normal, Fast; default Normal | none | live | B |
| G6 | F | `general.user_name` C/config.rs:52 | Your name | For greetings and messages. | text | none | live? | M |
| G7 | F | `general.greet_on_start` C/config.rs:54 | Greet me on start | Says hello when it opens. | toggle | none | live (next start) | M |
| G8 | F | `general.speak_on_start` C/config.rs:56 | Say the greeting aloud | Uses your chosen voice. | toggle | G7 on | live (next start) | M |
| G9 | F | `weather.place` C/config.rs:464 | Weather location | A city, or automatic. | text, "auto" shows as Automatic | none | live? | M |

`general.language` (C/config.rs:44) stays in `kratos.toml` (T): the interface is English only, so a picker would
promise translation that does not exist.

### 1.2 Voice

| ID | Src | Key or action · where | Label | Description | Control · values | Depends | Apply | Tier |
|---|---|---|---|---|---|---|---|---|
| V1 | F | `voice.enabled` C/config.rs:138 | Voice | Talk to KRATOS and hear it answer. | toggle | off: every row below dimmed | live? | B |
| V2 | U | `voice.voice_mode` C/config.rs:165; `SettingsHit::Mode` H/settings.rs:80; `WakeHit::WakeWord` H/wake.rs:41 | How you talk to KRATOS | When the microphone listens. | segmented: Hold a key (`push_to_talk`), Open mic (`continuous`, `auto`), Wake word (`wake_word`) | Wake word with no recording opens enrollment | live | B |
| V3 | F | `voice.input_device` C/config.rs:139 | Microphone | | picker: System default, then devices | V1 | live? | B |
| V4 | F | `voice.output_device` C/config.rs:140 | Speaker | | picker: System default, then devices | V1 | live? | B |
| V5 | U | `voice.ptt_hotkey` C/config.rs:178; `Field::Ptt` H/settings.rs:64 | Hold-to-talk keys | Works in every listening mode. | key capture; while capturing: "Press the keys" | V1 | live | B |
| V6 | U | `voice.gemini_voice` C/config.rs:160; `GeminiVoice` H/settings.rs:93 | Live voice | The voice used with a Gemini key. | stepper: Charon, Puck, Kore, Fenrir, Aoede, Leda, Orus, Zephyr | no Gemini key: dimmed, "Add a Gemini key" link | live | B |
| V7 | U | `voice.onecore_voice` C/config.rs:170; `TtsVoice` H/settings.rs:95 | Offline voice | The Windows voice used without a key. | stepper: System default, installed voices | none | live | B |
| V8 | U | `TestVoice` H/settings.rs:102 | Test voice | Plays one sentence. | button | V1 | live | B |
| V9 | U | `voice.speak_replies` C/config.rs:167; `Speak` H/settings.rs:81 | Speak typed replies | Also answer aloud when you type. | toggle | V1 | live | B |
| V10 | U | `voice.stt_provider` C/config.rs:143; `WakeHit::Stt` H/wake.rs:47; C/wakeprefs.rs:13-21 | Speech to text | What turns your speech into text. | segmented: Gemini, Windows, Own server | Gemini needs its key | live | B |
| V11 | U | `voice.whisper_url` C/config.rs:146; `WakeField::Whisper` | Server address | A Whisper-compatible server you run. | text | V10 = Own server | live | B |
| V12 | U | `general.wake_word` C/config.rs:41; `WakeField::Phrase` | Wake phrase | One to three words. Say it any way you like. | text, 2 to 24 letters | V2 = Wake word; a change asks to record again | live | B |
| V13 | U | `voice.wake_sensitivity` C/config.rs:196; `WakeHit::Sensitivity` H/wake.rs:43 | Wake sensitivity | Strict ignores more, Relaxed catches more. | segmented: Strict, Normal, Relaxed | V2 = Wake word | live | B |
| V14 | U | `WakeHit::Enroll` H/wake.rs:44 | Record wake phrase | Say it four times. Stays on this PC. | button: Record / Record again | V2 = Wake word | live | B |
| V15 | U | `WakeHit::Delete` H/wake.rs:45 | Delete wake recording | Goes back to hold-to-talk. | button, hold to confirm (NEW confirm) | recording exists | live | M |
| V16 | U | `voice.voice_lock` C/config.rs:190; `VoiceLock` H/settings.rs:108 | Only my voice | Checks it is you, on this PC, before open mic or wake phrase audio is sent. Hold-to-talk is separate. | toggle | no recording: opens enrollment | live | B |
| V17 | U | `voice.voice_lock_sensitivity` C/config.rs:192; `LockSensitivity` :110 | How strict | Strict refuses more often. | segmented: Strict, Normal, Relaxed | V16 on | live | B |
| V18 | U | `voice.voice_lock_ptt` C/config.rs:194; `LockPtt` :112 | Check hold-to-talk too | Off: hold-to-talk audio is sent without this check. | toggle, directly under V16 | V16 on | live | B |
| V19 | U | `ReEnroll` H/settings.rs:113 | Record your voice | Six short sentences. | button: Record / Record again | none | live | B |
| V20 | U | `ResetLock` H/settings.rs:114 | Delete voiceprint | Removes your voice recording from this PC. | button, hold to confirm (NEW confirm; today one click deletes) | voiceprint exists | live | M |
| V21 | U | `voice.patience_ms` C/config.rs:201; `Patience` :101 | Pause before replying | Longer waits while you think mid-sentence. | slider: 0.6, 0.75, 0.9, 1.0, 1.1, 1.2, 1.4, 1.7, 2.0 s | V1 | live | M |
| V22 | U | `voice.tts_rate` C/config.rs:173; `Rate` :97 | Speaking speed | | slider 0.5× to 3.0×, step 0.05, default 1.05× | V1 | live | M |
| V23 | U | `voice.tts_pitch` C/config.rs:176; `Pitch` :99 | Pitch | | slider 0.0 to 2.0, step 0.05, default 0.90 | V1 | live | M |
| V24 | F | `voice.barge_in` C/config.rs:154 | Interrupt by talking | Stops speaking when you start. | toggle | V1 | live? | M |
| V25 | F | `voice.tts_provider` C/config.rs:145 | Spoken replies use | Leave on Automatic unless you need one. | picker: Automatic (`auto`), Gemini (`gemini_live`), Windows (`windows_sapi`), OpenAI (`openai_tts`) | the chosen service needs its key | live? | M |
| V26 | F | `voice.jarvis_fx` C/config.rs:185 | Spatial voice effect | Adds a little depth to the offline voice. | toggle, default on | V1 | live? | M |
| V27 | F | `voice.fx_amount` C/config.rs:188 | Effect strength | | slider 0 to 100%, default 55% | V26 on | live? | M |

### 1.3 Brain

| ID | Src | Key or action · where | Label | Description | Control · values | Depends | Apply | Tier |
|---|---|---|---|---|---|---|---|---|
| B1 | U | `persona.style` C/config.rs:595; `Style` H/settings.rs:104 | Reply length | (selected value's line) | segmented: Tiny = "Up to 12 words, facts first." (`caveman`); Short = "Two short sentences." (`brief`); Full = "Full, courteous sentences." (`normal`) | none | live | B |
| B2 | U | `snapshot.brain_chain` H/settings_view.rs:459 | Answers come from | The first that is reachable answers. | read-only ordered list, "Gemini, then local model, then offline commands" | none | live | B |
| B3 | U | `snapshot.voice_route` H/settings_view.rs:473 | Voice goes through | | read-only, one phrase | V1 | live | B |
| B4 | U | `brain.local_model`; `SettingsHit::LocalModel` | Use a local model | Runs on this PC with Ollama. KRATOS never downloads models. | toggle, default off | none | live? | B |
| B5 | F | `brain.local_model_name` | Local model name | A model you already installed in Ollama. | text, default `qwen3.5:4b-q4_K_M` | B4 on | live? | M |
| B6 | U | `brain.base_url` C/config.rs:94; `Field::Ollama` | Ollama address | Usually http://127.0.0.1:11434/v1. | text, http or https | B4 on | live | M |
| B7 | U | `persona.instructions` C/config.rs:599; `InstrHit::{Open,Field,Save,Revert,Clear}` H/instructions.rs:18-30 | Your instructions | What KRATOS should always do. Do not put passwords here. | multiline, 4000 characters; Save, Undo changes, Clear | none | live (next reply) | B |
| B8 | F | `brain.provider` C/config.rs:92 (list at :858) | Provider | Leave on Automatic unless you need one service. | picker: Automatic, Gemini, Gemini Live, OpenAI, DeepSeek, OpenRouter, Groq, Ollama, LM Studio, Offline only | none | live | M |

Stay in `kratos.toml` (T): `brain.model`, `temperature`, `max_tokens`, `request_timeout_secs`, `max_tool_rounds`,
`history_turns`, `fallback_*`, `api_key_env`, `api_key_credential` (C/config.rs:93-108). A wrong value fails quietly
and there is no safe list to pick from.

### 1.4 Accounts and keys

Header: "Keys are stored encrypted by Windows on this PC, never in the settings file."
Every secret row: masked field, Save (on Enter too), then "Saved" with Replace and Remove (Remove is NEW).

| ID | Src | Key or action · where | Label | Description | Control · values | Depends | Apply | Tier |
|---|---|---|---|---|---|---|---|---|
| A1 | U | `KEY_SLOTS[0]` C/settings.rs:37; `Field::Key(0)` | Gemini key | Live voice and the cloud brain. Free at aistudio.google.com/apikey. | secret | none | live | B |
| A2 | U | `Field::Key(1)` | OpenAI key | Optional. OpenAI voice and brain. | secret | none | live | B |
| A3 | U | `Field::Key(2)` | Brave Search key | Optional. Better web search. | secret | none | live | B |
| A4 | U | `Field::Key(3)` | Home Assistant token | A long-lived token from your Home Assistant profile. | secret | none | live | M |
| A5 | F | `iot.home_assistant_url` C/config.rs:316 | Home Assistant address | | text, http or https | A4 | live? | M |
| A6 | F | `iot.enabled` C/config.rs:315 | Smart home | Control Home Assistant scenes and devices. | toggle | A4, A5 | live? | M |
| A7 | U | `CField::GoogleId` H/connectors.rs:61 | Google client ID | For Gmail, Calendar and Drive. Create a free desktop OAuth client at console.cloud.google.com. | secret | none | live | B |
| A8 | U | `CField::GoogleSecret` H/connectors.rs:62 | Google client secret | From the same OAuth client. | secret | none | live | B |
| A9 | U | `CField::GithubToken` H/connectors.rs:63 | GitHub token | For repositories and issues. | secret | none | live | B |
| A10 | U | `CField::SpotifyId` H/connectors.rs:64 | Spotify client ID | From your app at developer.spotify.com. | secret | none | live | B |
| A11 | U | `ConnectorsHit::SaveKeys` H/connectors.rs:88 | Save | | button, enabled only with typed text | any A7-A10 typed | live | B |
| A12 | F | `alerts.telegram_bot_token_credential` C/config.rs:344 | Telegram bot token | Lets KRATOS message you, and take commands if you turn that on. | secret (needs a new key slot) | none | live? | M |
| A13 | F | `alerts.allowed_telegram_users` C/config.rs:347 | Who can send commands | Only these Telegram users are obeyed. | list of IDs | A14 on | live? | M |
| A14 | F | `alerts.relay_enabled` C/config.rs:349 | Telegram commands | Accept commands from the users above. Approvals still happen on this PC. | toggle, default off | A12, A13 | live? | M |

### 1.5 Connectors

Header: "Anything that sends or changes data asks you first." One scrolling list (today rows past the sheet height
are unreachable).

| ID | Src | Key or action · where | Label | Description | Control · values | Depends | Apply | Tier |
|---|---|---|---|---|---|---|---|---|
| C1 | U | `ConnectorsHit::Row` H/connectors.rs:92; actions :116-123; chips C/connectors.rs:271-277 | (connector name) | Status in words plus tool count: "Connected, 12 tools". | button: Connect, Sign in, Disconnect, Try again, Set up, Turn on, Turn off; busy "Working" | "Set up" jumps to A7-A10 | live | B |
| C2 | U | `ConnectorsHit::Remove` H/connectors.rs:94 | Remove | Deletes a custom connector. | button, hold to confirm (NEW confirm) | custom rows only | live | B |
| C3 | U | learned app toggle H/connectors_view.rs:149 | (app name) | KRATOS learned how to use this app's screen. | button: Turn on / Turn off | group "Apps KRATOS learned" | live | B |
| C4 | U | `CField::CustomName` H/connectors.rs:65 | Name | | text | custom block | live | M |
| C5 | U | `CField::CustomTarget` H/connectors.rs:66 | Command or address | A program to run, or an https:// MCP address. | text | custom block | live | M |
| C6 | U | `ConnectorsHit::Add` H/connectors.rs:90 | Add and connect | | button | C4 and C5 filled | live | M |

### 1.6 Memory

| ID | Src | Key or action · where | Label | Description | Control · values | Depends | Apply | Tier |
|---|---|---|---|---|---|---|---|---|
| M1 | U | `memory.mode` C/config.rs:290; `MemHit::Mode` H/memory.rs:30; hints C/memview.rs:24-28 | Memory | (selected value's line) | segmented: Long-term, This session, Off | none | live | B |
| M2 | U | counts H/memory_view.rs:178-182 | What is stored | "214 memories, 6 pinned. 3 open reminders." | read-only sentence | M1 not Off | live | B |
| M3 | U | `MemHit::Search` H/memory.rs:32 | Search memories | | text, 120 characters | M1 not Off | live | B |
| M4 | U | `MemHit::Pin` H/memory.rs:34 | Pin | Always included when KRATOS answers. | toggle per row | | live | B |
| M5 | U | `MemHit::Delete` H/memory.rs:36 | Forget | | button, second press "Forget this?" | | live | B |
| M6 | U | `MemHit::Page` H/memory.rs:38 | (list) | Becomes one scrolling list. | scroll | | live | B |
| M7 | U | `MemHit::Wipe` H/memory.rs:40 | Forget everything | Deletes every memory, the conversation log, the activity log and everything KRATOS learned, with its playbooks and the unfinished task. Reminders stay. | hold 1 s; session mode says "Forget this session" | M1 not Off | live | B |
| M8 | U | `LearnHit::{Open,Row,Field,Save,Delete,Clear,Page}` H/learned.rs:21-37 | Things KRATOS learned | How it got things done in apps and how you like people addressed. Stays on this PC. | list with edit (Save), Delete, Clear all (hold); Page becomes scroll | M1 not Off | live | B |
| M9 | F | `memory.auto_capture` C/config.rs:288 | Learn from conversations | Saves facts you mention without being asked. | toggle | M1 not Off | live | M |

Fixed footnote: "Reminders, timers, saved routines and clipboard history are kept on disk in every mode."

### 1.7 Routines and alerts

| ID | Src | Key or action · where | Label | Description | Control · values | Depends | Apply | Tier |
|---|---|---|---|---|---|---|---|---|
| R1 | U | `proactive.enabled`; `RoutinesHit::Enabled` H/routines.rs:28 | Alerts | KRATOS tells you when something needs you. | toggle | none | live | B |
| R2 | U | `proactive.speak`; `RoutinesHit::Speak` H/routines.rs:29 | Say alerts aloud | Off shows them silently. | toggle | R1 | live | B |
| R3 | U | `proactive.dnd` C/proactive.rs:83; `RoutinesHit::Dnd` H/routines.rs:30 | Do not disturb | Shows alerts without speaking until you turn this off. | toggle | R1 | live | B |
| R4 | F | `proactive.quiet_hours` C/proactive.rs:81 | Quiet hours | No spoken alerts in this window. | time range, default 23:00 to 07:00; Off | R1 | live? | B |
| R5 | U | `proactive.alert_*`; `RoutinesHit::Alert` H/routines.rs:27; names C/proactive.rs:40-63 | Alert types | | 9 toggles: Battery low or critical, Disk nearly full, CPU or GPU temperature, Network lost or back, Headset battery, Upcoming meetings, Long task finished, Check-ins, Routine results | R1 | live | B |
| R6 | U | `RoutinesHit::Run` H/routines.rs:31 | Run now | | button per routine | R1 and routine active | live | B |
| R7 | U | `RoutinesHit::Pause` H/routines.rs:32 | Pause / Resume | | button per routine | | live | B |
| R8 | U | `RoutinesHit::Delete` H/routines.rs:33 | Delete | | hold to confirm | | live | B |
| R9 | F | `proactive.heartbeat_minutes` C/proactive.rs:99 | Check in every | | picker (proposed; valid is 0 or 5 and up): Off, 15, 30, 60 minutes | R1 | live? | M |
| R10 | F | `proactive.max_alerts_per_10min` C/proactive.rs:85 | Most alerts in 10 minutes | | stepper 1 to 60, default 4 | R1 | live? | M |
| R11 | F | `proactive.battery_low`, `battery_critical`, `disk_free_percent`, `cpu_temp_c`, `gpu_temp_c`, `headset_battery`, `meeting_lead_minutes`, `process_min_secs` | Alert levels | Battery 20% and 10%, free disk 10%, CPU 90 °C, GPU 85 °C, headset 15%, meetings 10 min before, tasks over 60 s. | 8 steppers | R1 | live? | M |

The routine list scrolls; today only 7 rows are reachable (`MAX_ROWS`).

### 1.8 Phone

| ID | Src | Key or action · where | Label | Description | Control · values | Depends | Apply | Tier |
|---|---|---|---|---|---|---|---|---|
| P1 | N | `phone.enabled` C/config.rs:43-47; `PhoneCommand::Enable` | Phone link | Use your phone with this PC on the same network. | toggle, default off. Status line = `PhoneView::headline()` | none | live? | B |
| P2 | N | `PhoneCommand::Pair`, `EndPairing`, `CopyLink` | Pair a phone | Text = `PhoneView::hint()`. | button; then QR code, countdown "m:ss", Copy link, Cancel | P1 on | live | B |
| P3 | N | `PhoneCommand::Remove` | Unpair | Removes this phone's access. | per-phone button, hold to confirm; row shows kind and Connected / Not connected | paired | live | B |
| P4 | N | `phone.allow_screen`; `PhoneCommand::AllowScreen` | Phones can see the screen | Off unless you turn it on. | toggle | P1 on | live? | B |
| P6 | N | `phone.allow_clipboard` | Phones can use the clipboard | Off unless you turn it on. | toggle | P1 on | live? | B |
| P5 | N | `phone.port` | Port | Change only if another app uses 47815. | number 1 to 65535 | P1 on | restart? | M |

Keep the `headline()` and `hint()` strings from `C/phone.rs` as written. Footnote: "Approvals always happen on this PC."

### 1.9 Privacy and safety

Top, read-only: "Touch the mouse and KRATOS pauses. Press Esc twice to stop everything." (values from `safety.*`).

| ID | Src | Key or action · where | Label | Description | Control · values | Depends | Apply | Tier |
|---|---|---|---|---|---|---|---|---|
| S1 | V,F | `safety.confirm_destructive` C/config.rs:262 | Ask before risky changes | Moving files, closing windows and forgetting memories wait for your hold. | toggle; turning off takes a hold | none | live, saved | B |
| S2 | V | `autopilot` A/engine/settings.rs:37; C/safety.rs:72 | Autopilot | Skips the hold for tasks you start. Payments, permanent deletion and security switches still ask. Off after a hard stop or restart. | toggle; turning on takes a hold | none | live, not saved | B |
| S3 | U | `HudCommand::FullAccess` (`FullAccess` H/settings.rs:91) | Full access | Lets KRATOS control administrator windows. Windows asks once. | toggle | none | live | B |
| S4 | U | `general.activity_log` C/config.rs:63; `WakeHit::Activity` H/wake.rs:50 | Remember my activity | Front app and window title once a minute, kept 7 days on this PC. Off deletes it. | toggle | none | live | B |
| S5 | F | `chronos.enabled` C/config.rs:355 | Notice what I am working on | Tracks the front app to suggest help, and uses full power while a heavy app is in front. | toggle | none | live? | B |
| S6 | F | `hud.lock_on_start` C/config.rs:494 | Start locked | Wake it with the keys or a click. | toggle | none | restart? | M |
| S7 | F | `hud.relock_after_secs` C/config.rs:496 | Lock after | | picker (proposed): Never, 1, 5, 15, 60 minutes; default Never | none | live? | M |
| S8 | F | `safety.confirm_ttl_secs` C/config.rs:261 | Approval expires after | | stepper 10 to 120 s (proposed; `validate` only requires more than 0), default 30 | none | live? | M |
| S9 | F | `safety.excluded_from_capture` C/config.rs:264 | Hide from screen recording | KRATOS does not appear in captures. | toggle | none | restart? | M |
| S10 | F | `gesture.enabled` C/config.rs:405 | Camera gestures | The camera opens only when you ask. | toggle | camera present | live? | M |
| S11 | F | `sentry.enabled` C/config.rs:421 | Camera sentry | Watches for movement when you arm it. | toggle | camera present | live? | M |
| S12 | F | `prometheus.enabled` C/config.rs:389 | Custom tools | Lets KRATOS run tools it writes, in a sandbox. | toggle | none | live? | M |

Stay in `kratos.toml` (T): `safety.deadband_px`, `double_esc_ms`, `pause_on_physical_input` (C/config.rs:259-263).
The brakes are shown, not adjustable, matching the tool's own refusal (`A/engine/settings.rs:125`).

### 1.10 Appearance

| ID | Src | Key or action · where | Label | Description | Control · values | Depends | Apply | Tier |
|---|---|---|---|---|---|---|---|---|
| AP1 | U | `orb.color` C/config.rs:564; `Swatch` H/settings.rs:106 | Colour | One accent for the core, orb, cursor and phone. | 6 swatches with names on focus: Cyan #00E5FF, Red #FF3B1F, Green #34FF7A, Amber #FFC23D, Violet #A66BFF, White #F4F8FF | none | live | B |
| AP2 | N | `[hud] density` NEW | Detail | Full adds instrument readouts around the edges. | segmented: Calm, Full; default Calm | none | live | B |
| AP3 | U | `hud.agent_cursor` C/config.rs:499; `AgentCursor` :83 | KRATOS cursor | A second pointer shows where KRATOS is clicking. | toggle | none | live | B |
| AP4 | U | `hud.auto_draw` C/config.rs:518; `AutoDraw` :89 | Draw on screen to explain | Circles and arrows over the thing it means. | toggle | none | live | B |
| AP5 | U | `hud.reduce_motion` C/config.rs:503; `WakeHit::ReduceMotion` | Reduce motion | Fades replace movement. | toggle | none | live | B |
| AP6 | U | `hud.wake_animation` C/config.rs:501; `WakeHit::Animation` | Wake animation | | toggle | AP5 off | live | B |
| AP7 | U | `hud.effects` C/config.rs:505; `Effects` :85 | Screen effects | A short light cue at the screen edge when something changes. | toggle | none | live | B |
| AP8 | U | `hud.effect_*` C/config.rs:506-515; `Effect(0..9)` :87; C/moments.rs:77-86 | Which effects | | 10 toggles in one scrolling grid: Listening, Thinking, Working, Done, Problem, Approval, Drawing, Hard stop, Autopilot, Watching | AP7 on | live | M |
| AP9 | F | `orb.enabled` C/config.rs:560 | Desktop orb | A small orb that stays on your desktop. | toggle | none | restart | B |
| AP10 | F | `orb.show` C/config.rs:562 | Show the orb | | picker: Automatically, Always, Never | AP9 on | restart | M |
| AP11 | F | `orb.size` C/config.rs:566 | Orb size | | slider 64 to 512 px, default 120 | AP9 on | restart? | M |
| AP12 | F | `orb.corner` C/config.rs:571 | Orb corner | | picker: Bottom right, Bottom left, Top right, Top left | AP9 on | restart? | M |
| AP13 | F | `orb.system_cursor` C/config.rs:573 | Use the KRATOS pointer everywhere | Restored when KRATOS quits. | toggle | none | restart? | M |
| AP14 | F | `hud.auto_draw_secs` C/config.rs:520 | Drawings stay for | | stepper 2 to 30 s (proposed; valid 1 to 600), default 6 | AP4 on | live? | M |
| AP15 | F | `hud.always_on_top` C/config.rs:477 | Keep window on top | | toggle | none | restart | M |
| AP16 | F | `hud.parallax` C/config.rs:491 | Depth effect | The view shifts slightly with the pointer. | toggle | AP5 off | live? | M |

Stay in `kratos.toml` (T): `general.theme` (the colour swatch is the one accent control), `general.animations`
(covered by Reduce motion), `general.max_fps`, `hud.idle_fps`, `show_fps`, `transparent`, `backdrop`, `width`,
`height`, `orb.particles`.

### 1.11 About

| ID | Src | Key or action · where | Label | Description | Control | Apply | Tier |
|---|---|---|---|---|---|---|---|
| X1 | U | `info.version` H/ui.rs:1603 | Version | "KRATOS 0.2.5" | read-only | | B |
| X2 | U | `info.capabilities`, `info.plugins` H/ui.rs:1616 | What KRATOS can do | "53 abilities, 3 custom tools" | opens the list | | B |
| X3 | U | `info.host` H/ui.rs:1949 | This PC | name, Windows version | read-only | | M |
| X4 | N | existing health checks (`kratos-app/src/startup.rs` `doctor_checks`) | Diagnostics | Raw details and error codes live here only. | "Run checks", then "Copy report" (no secrets) | live | B |
| X5 | N | | Open settings file / Open logs | For advanced use. | two buttons | | M |

### 1.12 Every other key stays in `kratos.toml`

Checked against `KratosConfig` and `ProactiveConfig` of 0.2.5. Keys added since need a row or a reason: the `[sense]` switches
(`natural_pause`, `sounds`, `sound_volume`, `etas`, `habit_offers`, `away_card`, `away_after_mins`, `clipboard_guard`,
`throw_window`) belong in Routines and alerts. `general.briefing_projects` belongs under Morning briefing in General,
`general.update_check` beside Version in About, `brain.expert_model` in Brain behind More, and the `[history]` switches
(`rewind`, `receipts`, `pointer`) in Privacy and safety, because each keeps a record of what you did.

| Keys | Why not in Settings |
|---|---|
| `general.assistant_name` | the name is KRATOS |
| `general.workspace_dir`, `memory.db_path`, `prometheus.plugin_dir`, `gesture.model_path` | file locations; a wrong one loses data or breaks a feature |
| `general.theme`, `general.animations`, `general.max_fps`, `general.language` | covered by Colour and Reduce motion, or technical |
| `brain.model`, `brain.api_key_env`, `brain.api_key_credential`, `brain.fallback_provider`, `brain.fallback_model`, `brain.fallback_base_url`, `brain.temperature`, `brain.max_tokens`, `brain.request_timeout_secs`, `brain.max_tool_rounds`, `brain.history_turns` | model tuning with no safe list to pick from |
| `brain.persona_notes` | legacy; read as Your instructions and dropped on the next save |
| `voice.whisper_model`, `voice.whisper_api_key_env`, `voice.tts_api_key_env`, `voice.tts_model`, `voice.tts_url`, `voice.tts_voice`, `voice.sapi_voice`, `voice.dsp_preset`, `voice.input_sample_rate`, `voice.output_sample_rate`, `voice.gemini_model`, `voice.gemini_endpoint`, `voice.gemini_key_env`, `voice.gemini_key_credential` | endpoints, model ids and env names; `dsp_preset` stays a voice command |
| `safety.deadband_px`, `safety.double_esc_ms`, `safety.pause_on_physical_input` | safety brakes are shown, not loosened |
| `memory.max_entries`, `memory.vector_dim`, `memory.extract_with_model`, `memory.consolidate_daily` | storage internals |
| `iot.token_env`, `iot.token_credential`, `iot.presets` | env names and hand-written scene maps |
| `alerts.telegram_bot_token_env`, `alerts.telegram_chat_id_env`, `alerts.whatsapp_bridge_url`, `alerts.whatsapp_api_key_env` | env names and a self-hosted bridge |
| `chronos.poll_ms`, `chronos.overdrive_apps`, `chronos.trim_working_set`, `chronos.switch_power_plan`, `chronos.idle_release_secs`, `chronos.watcher_interval_secs` | tuning |
| `prometheus.fuel`, `prometheus.max_memory_mb` | sandbox limits |
| `gesture.camera_index`, `gesture.frame_interval_ms`, `gesture.volume_step`, `sentry.camera_index`, `sentry.motion_threshold`, `sentry.cooldown_secs`, `sentry.alert_on_motion` | camera tuning |
| `browser.cdp_url`, `browser.default_search_url`, `browser.search_api_key_env`, `browser.searx_url`, `browser.youtube_home` | developer endpoints |
| `weather.latitude`, `weather.longitude` | G9 takes a place name; coordinates override it |
| `hud.width`, `hud.height`, `hud.show_fps`, `hud.transparent`, `hud.backdrop`, `hud.idle_fps`, `orb.particles` | window and renderer internals |

`hud.effect_listening`, `effect_thinking`, `effect_executing`, `effect_done`, `effect_error`, `effect_approval`,
`effect_drawing`, `effect_halt`, `effect_autopilot` and `effect_watching` are row AP8.

### 1.13 Coverage and removals

- **Every control in today's settings, connectors, wake, memory, routines, instructions, learned and voice-lock sheets
  has a row above**, except navigation (`Close`, `Sheet`, `OpenSettings`, `OpenWake`, `OpenMemory`, `Connectors`,
  `RoutinesHit::Open`, `InstrHit::Open`, `LearnHit::Open`), which the rail and `Esc` replace.
- Enrollment stays a modal (`EnrollHit::{Primary,Cancel}` H/voicelock.rs:20-27), opened from V14, V16, V19.

Proposed removals (no setting is lost):

| Remove | Where | Why |
|---|---|---|
| Global SAVE button | H/settings.rs:77 | D1 |
| Wake sheet SAVE | H/wake.rs:39 | D2 |
| Wake word on/off toggle | H/wake.rs:41 | D3, merged into V2 |
| Six sub-sheet buttons in footer and fourth column | H/settings_view.rs:335, 560-562 and `open_button` calls | the rail replaces them |
| PREV/NEXT and page counters | H/learned_view.rs:162-166, H/memory_view.rs:229 | scroll |
| Section numbers 01 to 04 | H/settings_view.rs:359-496 | decoration |
| Keyboard legend footers | H/settings_view.rs:566, H/wake_view.rs:398, H/connectors_view.rs:390, H/routines_view.rs:234, H/learned_view.rs:217 | keys work as expected; Esc is on the close button tooltip |
| Raw provider chain and route in mono | H/settings_view.rs:459-478 | B2 and B3 say it in words |

---

## 2. Screens

Drawn at 1600×900. `[x]` = existing state field in `H/state.rs`. `{NEW y}` = needs a new event or field.

### 2.0 New data the screens need

| NEW | Shape | Used by | Until it exists |
|---|---|---|---|
| `KratosEvent::Task` | goal, steps [label, state: done/doing/next/failed], index | Now wing, pill, orbit | show only the newest running feed row as the single step; never invent steps |
| `KratosEvent::UpNext` | items [kind: reminder/timer/routine/meeting, label, at] | Now wing idle | show counts from `stats.reminders`, `stats.timers` |
| `KratosEvent::Health` | NoKey, BadKey, NoNetwork, Quota{retry_at}, NoMic, LocalModelMissing | status line, Activity foot | map the current brain and voice error strings |
| `FeedEntry.outcome` | checked, unverified, failed | Activity | `ok` true shows "Done", false "Failed", none shows nothing; never claim "checked" |
| `ConfirmView.target`, `.undoable` | what it acts on; yes/no/unknown | approval | show `summary` and `reason`; omit the undo line |
| `gate_mode` reason for stop | enum: you, voice, phone, MCP, runaway | stopped screen | `halted_reason` text through the copy deck |

### 2.1 Idle

```
                                   Tuesday 22 December · 16:56                       [gear]
  Now                                      .-"""-.                     Activity
  Up next                                /   core    \                 16:52  Opened Chrome           Done
  17:30  Call the dentist                \           /                 16:40  Found 3 large files     Done
  in 12 min  Tea timer                     '-.___.-'                   16:12  Couldn't reach GitHub   Failed
                                            Ready
  Suggestion                     Hold Ctrl + Alt + Space and talk, or type.   [talk_hint]
  "Save this desk before you go?"
                                  you   what's using my memory
                                  KRATOS  Chrome, mostly. 3.1 GB.

  CPU 14%  Memory 52%  Disk 61%      [mic] Ask KRATOS…                     [⋯]   Voice ready · Brain ready · Phone off
```

| Region | Source | Rule |
|---|---|---|
| Date and time | clock | above core |
| State word "Ready" | [`mode`, `gate_mode`, `sealed`] | 28 px |
| Status line | [`prefs`, `voice_active`, `voice_route`] | one hint. The talk keys come from `voice.ptt_hotkey` (`talk_hint`), never from fixed text; never "Last · {tool}" (Activity already says it) |
| Conversation | [`captions.user`, `captions.kratos`] | last exchange, 3 lines max |
| Up next | {NEW UpNext}; fallback [`stats.reminders`, `stats.timers`] | 3 items max |
| Suggestion | [`context.overdrive`] or {NEW} | at most one, dismissible |
| Machine line | [`telemetry`, `battery`] | expands on hover or when a value is in warning |
| Core callouts | [`telemetry`] | calm: hidden until hover or a problem; 4 max |
| Activity | [`feed`] | newest first; keep `FEED_CAP` 48, wheel scrolls |
| Status foot | [`brain`, `voice_active`, `connectors`] + phone view | problems first |

### 2.2 Working on a multi-step task

```
  Now                                      (core, one satellite orbiting)       Activity
  Sort the Downloads folder                        Working                      16:57  Made 4 folders        Checked
  ✓ Listed 214 files                     Moving photos, 2 of 4 steps            16:56  Listed 214 files      Done
  ● Moving 86 photos                  Touch the mouse to take over.
  ○ Move documents
  ○ Check the result
  [ Stop ]
                                    [mic] Change the plan…          [Stop]
```

- Task title, steps: {NEW Task}. Status line: [`gate_mode` = Running] + step label.
- `[Stop]` exists while `gate_mode` is Running. Typing changes only unfinished steps.
- Physical input: state word "Paused", line "You have control. Say continue.", button Resume
  [`gate_mode` = PausedPhysical].

### 2.3 Needs approval

```
                                        Needs your OK
                 ┌──────────────────────────────────────────────────────┐
                 │ Move 86 photos to Pictures\2026                       │  [confirm.view.summary]
                 │ This changes where files are. You can undo it.        │  [confirm.view.reason] + {NEW undoable}
                 │ From  C:\Users\…\Downloads                            │  {NEW target}
                 │        ( Hold to approve )      Cancel                │  [confirm.hold, confirm.ttl]
                 │ Holding Ctrl + Enter also approves · Esc cancels · 24 s│
                 └──────────────────────────────────────────────────────┘
```

The full summary wraps and scrolls; it is never cut. Expired: "Approval expired. Nothing ran."
Irreversible actions read "This cannot be undone." and use the danger colour.

### 2.4 Offline, or quota used up

```
  Offline                                             Cloud limit reached
  Ready, offline                                      Ready, on the local model
  No internet. Apps, files and timers still work.     Cloud limit is used up until 18:00. Using the local model.
  [ Retry ]                                           [ Add another key ]
```

Line 1 state word [`mode`]; line 2 {NEW Health}. Say a quota notice once per period (NEW), then keep it only in the status foot. With no local model: "Cloud limit is used up until
18:00. Simple commands still work."

### 2.5 Hard stopped

```
                                             Stopped
                                 You pressed Esc twice. Nothing is running.
                                   [ Resume ]      or type "resume"
```

[`gate_mode` = Stopped, `halted_reason`]. Core clamps shut. Command field stays usable for typing "resume".
Activity pins one row: "Stopped everything". Approval cards are dismissed.

### 2.6 First run without a key

```
                                        Welcome to KRATOS
                         Add a free Gemini key to talk, or start with basics.
                     [ Paste your key…                                   ] [ Save ]
                     Get one at aistudio.google.com/apikey        Skip for now
                     Works without a key: open apps, volume, timers, files.
```

Detect with `info.settings.key("gemini").is_some_and(|k| !k.set)` (`SettingsSnapshot::key`, C/settings.rs:236) (`HudInfo` carries the snapshot at start; `settings` in state
is only refreshed when a panel opens) and no local model. After Skip: state "Ready", status "Basic commands only.
Add a key in Settings." Wings show the empty states below.

### 2.7 Left wing "Now" and right wing "Activity"

| State | Now | Activity |
|---|---|---|
| Nothing yet | "Nothing scheduled." / "Say “remind me at 6 to call back”." | "What KRATOS does will show here." |
| Task running | title, steps, Stop | live rows |
| Waiting for approval | step marked "Needs your OK" | pinned row "Needs your OK: {action}" |
| Locked | hidden | hidden |

Activity row: time (tabular), sentence (2 lines max), outcome word with shape: check "Checked", dot "Done",
dashed ring "Unsure", cross "Failed". Colour is never the only signal. Selecting a row shows the receipt: asked,
done, how checked, what is unsure.

**Dropped from calm** (today → where it goes): `KRATOS//SYS SID T+` bar, `EVT/SEQ` barcode, `BRN VOX SAF NET CRB`
dots, hex columns (H/detail.rs:263-400, 439) → removed; session id and uptime to full density. OSC radar and
`MIC IN / CONTACTS / PK` (H/detail.rs:492-500) → mic level on the orb; scope in full. `SYSTEM INTEGRITY` rings
(H/detail.rs:600-621) → removed (same CPU, memory, disk, network as the machine line). Pointer `TGT` readout
(H/detail.rs:694-735) → removed. Gauges, samples, PROC/UP (H/ui.rs:1657-1798) → machine line; charts in full.
`CEREBRO` counts → Settings, Memory. `CHRONOS` focus block → suggestion slot. `TIMERS` → Up next. `SAFETY` legend
(H/ui.rs:2115-2151) → Privacy and safety top line. `LINK` chain (H/ui.rs:2165) → status foot. FPS and CAPS → About.

### 2.8 Orb and live pill

| State | Trigger | Pill text | Orb |
|---|---|---|---|
| Idle | `mode` standby | none (tooltip "Ready") | still |
| Listening | `mode` listening | "Listening" | iris opens with mic level |
| Thinking | thinking | "Thinking" | light folds in |
| Working | executing | "Working · Opening Chrome" | satellite |
| Speaking | speaking | "Speaking" | waves from real audio |
| Needs you | AwaitingConfirmation | "Needs your OK" + hold ring | amber |
| Paused | PausedPhysical | "You have control. Say continue." | dim |
| Stopped | Stopped | "Stopped" | clamped, red |
| Looking | screen capture | adds eye mark "Looking at your screen" | ring |
| Offline | Health | "Offline" | grey rim |
| Locked | `sealed` | "Locked" | sealed |

Petals (H/orb/panel.rs:93-98): Talk, Open KRATOS, Settings, Colour, Hide, Quit (hold).
The pill avoids the control being used; it flips to the other side within 48 px of the target.

### 2.9 Empty states, one per settings section

| Section | Text | Action |
|---|---|---|
| General | never empty | |
| Voice | "No microphone found. Plug one in, or keep typing." | Open Windows sound settings |
| Brain | "No model is set up. Add a free key or turn on a local model." | Add a key |
| Accounts and keys | "No keys yet. KRATOS works for basic commands without one." | Paste Gemini key |
| Connectors | "Nothing connected yet. Pick one below." (today the Active column is blank) | first catalog row |
| Memory | Long-term: "Nothing learned yet. Say “remember that …”." · Session: "Nothing remembered this session." · Off: "Memory is off. Nothing is stored." · No match: "No memory matches “{query}”." | Turn memory on |
| Routines and alerts | "No routines yet. Try “every morning at 9 brief me”." | 4 example chips fill the command field |
| Phone | off: "Phone link is off." · on, none: "No phone paired yet." | Pair a phone |
| Privacy and safety | never empty | |
| Appearance | never empty | |
| About | checks not run: "Not checked yet." | Run checks |
| Memory, learned list | "Nothing learned about your apps yet." | |

---

## 3. Copy deck

**Rules.** Sentence case. Plain words. Say what happened, then what is next. No exclamation marks, no emoji, no raw
error codes, no file paths inside sentences unless the path is the subject. Internal names never show: Chronos,
Prometheus, Cerebro, telemetry, matrix, protocol, overlord, sentinel, directive, vault, DPAPI, MCP (allowed only in
Connectors), intent engine, provider chain. `KRATOS` is the one product name. Quotes are straight in code.

**Max lengths at 1280×720.** Derived from `Layout::compute` (H/ui.rs ~253-350) assuming the DESIGN type sizes are
floors and an average glyph of 0.52 em. Verify with a render before relying on them.

| Slot | Size | Max characters | Overflow |
|---|---|---|---|
| State word | 28 | 22 | never needed |
| Status line | 15 | 60 | wrap to 2 lines |
| Caption line | 15 | 80 per line, 3 lines | scroll, newest visible |
| Pill | 13 | state 14 + step 32 | end-ellipsis step |
| Wing heading | 18 | 22 | wrap |
| Wing row | 13 | 32 per line, 2 lines | end-ellipsis, full on focus |
| Toast | 13 | 90 (2 lines; widen toast to 360 px, today about 30 characters on one line) | end-ellipsis, full in Activity |
| Button | 13 | 18 | button grows |
| Setting label | 15 | 40 | wrap |
| Setting description | 13 | 64 per line | wrap |
| Rail label | 13 | 20 | wrap |
| Approval title | 18 | 56 per line | wrap, never cut |
| Cursor chip | 13 | 28 | end-ellipsis |

### 3.1 Behaviour rules (bugs, not wording)

1. The caption never shows model reasoning. Show only the final reply text of a turn; if a model returns only
   reasoning or a plan, show "I couldn't finish that. Try again." and log the rest.
2. Turn literal `\n` into real line breaks before display.
3. A tool call never shows its id, `{id} · {op}` or JSON arguments (`A/agent.rs:850-866`). Use §3.8.
4. Errors reach the UI through a plain-word mapper; the raw text goes to the log and Diagnostics
   (`A/agent.rs:1256, 1263`, `R:444, 1029, 1217`).
5. A command source never renders as `HUD`/`VOICE`/`CLI` debug text (`A/agent.rs:1094`): the title is what was asked.

### 3.2 Status line, state words, core

| Current | Where | New |
|---|---|---|
| STANDBY | C/types.rs:191-199, H/orb/panel.rs:106 | Ready |
| LISTENING / THINKING / SPEAKING | same | Listening / Thinking / Speaking |
| EXECUTING | same | Working |
| HALTED | same | Stopped |
| SEALED | H/ui.rs:2549 | Locked |
| AUTHORIZE | H/ui.rs:2545 | Needs your OK |
| Hard stop engaged | H/ui.rs:1106, 1138; H/state.rs:1104, 1227, 1376 | Stopped. Nothing is running. |
| {reason} — press RESUME to re-arm | H/ui.rs:1107 | {reason}. Press Resume to continue. |
| Authorization required — hold the core to confirm, Esc aborts | H/ui.rs:1110 | Needs your OK. Hold to approve, Esc cancels. |
| Vault sealed · {hotkey} or a click on the core wakes KRATOS | H/ui.rs:1113 | Locked. Press {hotkey} or click the core. |
| Last · {title} — {detail} | H/ui.rs:1118 | Hold {ptt} and talk, or type. |
| Awaiting your directive. / …, {honorific}. | H/ui.rs:1120-1122 | What can I do? |
| Listening · {voice_route} | H/ui.rs:1127 | Go ahead. |
| Reasoning · {brain} | H/ui.rs:1132 | Working it out |
| Executing · {title} — move the mouse to take over | H/ui.rs:1134 | {step}. Touch the mouse to take over. |
| Executing — move the mouse or press a key to take over | H/ui.rs:1135 | Touch the mouse or keyboard to take over. |
| Speaking · {voice_route} | H/ui.rs:1137 | Say or type to interrupt. |
| AUTOPILOT · {line} | H/ui.rs:1099 | Autopilot on · {line} |
| AUTOPILOT (edge badge) | H/moments.rs:1612 | Autopilot |
| SYSTEM LOCKED | H/ui.rs:2520-2526 | Locked |
| UNLOCKED. | H/ui.rs:2536 | Welcome back |
| {HOTKEY} · CLICK THE CORE | H/ui.rs:2529 | Press {hotkey} or click the core |
| Say “unlock” or press {hotkey} | H/ui.rs:2619, 2832 | Say "unlock" or press {hotkey} |
| Say “Kratos”, press {hotkey} — or just start typing. | H/ui.rs:2621 | Say "{phrase}", press {hotkey} or type. |
| YOU | H/ui.rs:2647 | You |
| SYSTEM / KRATOS (speaker) | H/ui.rs:2679 | Notice / KRATOS |
| TUE 22 DEC (uppercased date) | H/ui.rs:450 | Tuesday 22 December |

The wake-word line shows only when V2 = Wake word; otherwise "Press {hotkey} or just type."

### 3.3 Wings and callouts (calm drops most; these survive or appear in full)

| Current | Where | New |
|---|---|---|
| 01 SYSTEM · LIVE / ACQUIRING… | H/ui.rs:1657-1666 | This PC (no status word; unknown values show —) |
| MEM / DISK / LOAD / NET | H/ui.rs:1677-1719 | Memory / Disk / CPU / Network |
| {n} SAMPLES | H/ui.rs:1712 | removed |
| PROC / UP / BAT | H/ui.rs:1743-1750 | Processes / Up / Battery |
| {n} CORES | H/ui.rs:1801 | {n} cores (full only) |
| CPU · {n}C / MEMORY · {p}% / NET · ↑ | H/ui.rs:2445-2462 | CPU / Memory {p}% / Network |
| PROCESSES / UPTIME / CEREBRO / BATTERY · CHARGING | H/ui.rs:2467-2484 | Processes / Up / Memories / Charging |
| 02 CEREBRO · {n} TURNS / MEMORIES / PLUGINS | H/ui.rs:1853-1876 | removed (Settings, Memory) |
| 03 CHRONOS · FOCUS STREAK / OVERDRIVE | H/ui.rs:1888-1924 | Focus {m} min / Performance mode |
| AWAITING CHRONOS | H/ui.rs:1934 | removed (empty slot hides) |
| LINK | H/ui.rs:1952 | Online / Offline |
| 04 EXECUTION FEED · {n} EVENTS / IDLE | H/ui.rs:2001-2002 | Activity (no count) |
| Directives, tool runs and results stream here live. | H/ui.rs:2009 | What KRATOS does will show here. |
| 05 TIMERS · REMINDERS / TIMERS | H/ui.rs:2085-2088 | Up next |
| 06 SAFETY · HARD STOP / ARMED / RUNNING / PAUSED · YOU / AWAITING AUTH | H/ui.rs:2115-2125 | shown as the state word only |
| KILL ESC ESC · {n} MS | H/ui.rs:2139 | Press Esc twice to stop |
| TAKEOVER MOUSE > {n} PX / OFF | H/ui.rs:2141-2144 | Touch the mouse to take over / Takeover off |
| WAKE {HOTKEY} | H/ui.rs:2150 | Summon: {hotkey} |
| AUTH HOLD 1 S · PHYSICAL INPUT | H/ui.rs:2151 | Approve by holding |
| 07 LINK · brain chain + voice route | H/ui.rs:2165 | Voice ready · Brain ready · Phone off |
| BRAIN ollama · llama3.2 / VOICE gemini_live · Charon / CAPS 52 / FPS | H/ui.rs:1608-1620 | removed; names appear in Settings, About |

### 3.4 Command bar and approval

| Current | Where | New |
|---|---|---|
| Type a directive · Enter to send | H/ui.rs:2834 | Ask KRATOS… |
| Drop to insert the path | H/ui.rs:2830 | Drop to add the file |
| VOICE | H/ui.rs:2891 | mic icon, tooltip "Talk" |
| BRIEF | H/ui.rs:2895 | Briefing (in ⋯ menu) |
| RESUME / STOP | H/ui.rs:2898, 2908 | Resume / Stop |
| AUTHORIZATION REQUIRED · {n} S | H/ui.rs:3094 | Needs your OK · {n} s |
| AUTHORIZING / AUTHORIZED / EXPIRED | H/ui.rs:3088-3092 | Approving / Approved / Expired |
| HOLD THE CORE OR CTRL+ENTER · ESC ABORTS | H/ui.rs:3120 | Hold to approve, or hold Ctrl + Enter · Esc cancels |
| ABORT | H/ui.rs:3129 | Cancel |
| Hold to confirm / Hold: {body} | H/orb/confirm.rs:224-231 | Hold to approve / Hold: {body} |
| Clipboard unavailable | H/mod.rs:633 | Couldn't reach the clipboard. |
| Confirmation needs a physical press | H/mod.rs:1023 | Approve with your own mouse or keyboard. |

### 3.5 Orb petals and cursor chip

| Current | Where | New |
|---|---|---|
| LISTEN / HUD / SETTINGS / COLOUR / HIDE / HOLD · QUIT | H/orb/panel.rs:93-98 | Talk / Open / Settings / Colour / Hide / Hold to quit |
| {MODE}  ·  {clock} arc | H/orb/paint.rs ~383 | {State} · {time} |
| go X / move here | C/agent_pointer.rs:108-136 | Go to {X} / Move here |
| click X / double-click X / right-click X | same | Click {X} / Double-click {X} / Right-click {X} |
| type '…' / type / press combo | same | Type "{text}" / Typing / Press {keys} |
| scroll up/down / drag / drop | same | Scroll up, Scroll down / Drag {X} / Drop on {X} |

Never put typed passwords in the chip: password fields show "Typing".

### 3.6 Settings and sheets

Section 1 labels and descriptions replace today's row text. These are the remaining strings.

| Current | Where | New |
|---|---|---|
| SETTINGS / Keys go to your Windows vault (DPAPI) — never into kratos.toml. | H/settings_view.rs:325-327 | Settings / (moves to Accounts and keys header) |
| CONNECTORS › | H/settings_view.rs:335 | rail: Connectors |
| 01 KEYS / Paste with Ctrl+V · saved keys show set ✓ | H/settings_view.rs:359, 372 | Accounts and keys / (removed) |
| 02 VOICE / LISTENING / PUSH TO TALK, AUTO, WAKE WORD | H/settings_view.rs:376-378 | Voice / How you talk to KRATOS / Hold a key, Open mic, Wake word |
| Speak replies to typed directives | H/settings_view.rs:382 | Speak typed replies |
| GEMINI LIVE VOICE / WINDOWS VOICE (NO KEY) | H/settings_view.rs:384, 398 | Live voice / Offline voice |
| RATE / PITCH | H/settings_view.rs:402-403 | Speaking speed / Pitch |
| HOLD-TO-TALK KEYS / TEST VOICE / Click, then press the combo · hold to talk in any mode | H/settings_view.rs:409-415 | Hold-to-talk keys / Test voice / Works in every listening mode. |
| VOICE LOCK · OWNER ONLY / STRICT, NORMAL, RELAXED / RE-ENROLL, ENROLL / RESET / Push-to-talk too | H/settings_view.rs:417-440 | Only my voice / Strict, Normal, Relaxed / Record again, Record / Delete voiceprint / Check hold-to-talk too |
| On · free · checked on this PC before any audio is sent | H/settings.rs:292 | On. Checked on this PC before open mic or wake phrase audio is sent. (With "Check hold-to-talk too": before any audio is sent.) |
| Voiceprint enrolled · switch on to use it | H/settings.rs:293 | Your voice is recorded. Turn this on to use it. |
| Only your voice reaches the model · free · offline | H/settings.rs:294 | Only your voice gets through. Works offline. |
| 03 BRAIN / REPLY STYLE / CAVEMAN, BRIEF, NORMAL | H/settings_view.rs:448-449 | Brain / Reply length / Tiny, Short, Full |
| ≤12 words. Facts first. / Two short sentences. / Calm J.A.R.V.I.S. register. | H/settings_view.rs:454-456 | Up to 12 words, facts first. / Two short sentences. / Full, courteous sentences. |
| PROVIDER CHAIN / OLLAMA URL / Local brain · ollama.com / VOICE ROUTE | H/settings_view.rs:459-473 | Answers come from / Ollama address / Usually http://127.0.0.1:11434/v1. / Voice goes through |
| PATIENCE · PAUSE BEFORE REPLY / Longer = waits while you think mid-sentence | H/settings_view.rs:480-485 | Pause before replying / Longer waits while you think mid-sentence. |
| FULL ACCESS · ADMIN / Control every window / Runs as admin · one UAC prompt · payment / delete asks stay | H/settings_view.rs:487-492 | Full access / Lets KRATOS control administrator windows. Windows asks once. / Payments and deletes still ask. |
| 04 APPEARANCE / ORB COLOUR / Applies live to HUD, orb and cursor | H/settings_view.rs:496-536 | Appearance / Colour / (removed) |
| Ghost cursor shows KRATOS clicks / KRATOS draws on screen to show | H/settings_view.rs:539-542 | KRATOS cursor / Draw on screen to explain |
| MOMENT EFFECTS / Moment effects | H/settings_view.rs:550, H/moments_view.rs:33 | Screen effects |
| LISTEN, THINK, ACTION, DONE, ERROR, APPROVAL, INK, HARD STOP, AUTOPILOT, WATCH | C/moments.rs:77-86 | Listening, Thinking, Working, Done, Problem, Approval, Drawing, Hard stop, Autopilot, Watching |
| SAVING… / SAVE / WAKE · STARTUP › / MEMORY · LTM, STM, OFF | H/settings_view.rs:557-562 | Saving / Save / rail: Voice, General / rail: Memory |
| Enter save · Tab next field · Esc close | H/settings_view.rs:566 | removed |
| set ✓ / not set | H/settings.rs:362, H/connectors.rs:239-244 | Saved / Not added |
| press the keys… | H/settings.rs:630 | Press the keys |
| Saved ✓ | H/settings.rs:304, H/wake.rs:111 | Saved |
| Saving… | H/settings.rs:487, H/wake.rs:196, H/learned.rs:167, H/instructions.rs:134 | Saving |
| Voice lock reset · voiceprint deleted | H/settings.rs:613 | Voiceprint deleted. |
| Auto · system voice / Auto · {voice} | H/settings.rs `tts_voice_name` | System default / System default ({voice}) |
| Ollama URL must start with http:// or https:// | C/settings.rs validation | Start the address with http:// or https://. |
| keys contain no spaces / too short for an API key / longer than 512 characters | C/settings.rs validation | A key has no spaces. / That key looks too short. / That key is over 512 characters. |
| patience must be 600..2000 ms / rate must be 0.5..3.0 and pitch 0.0..2.0 | C/settings.rs validation | Pick a pause from 0.6 to 2 seconds. / Speed is 0.5 to 3, pitch 0 to 2. |
| CONNECTORS / Sign-ins and tokens live in your Windows vault (DPAPI). Anything that sends or changes data asks on the HUD first. | H/connectors_view.rs:257-260 | Connectors / Anything that sends or changes data asks you first. |
| {name} · {n} tools / needs: {x} | H/connectors_view.rs:179-188 | {name}, {n} tools / Needs {x} |
| ACTIVE / CUSTOM · BUILT FROM SITES / LEARNED APPS · UI CONNECTORS | H/connectors_view.rs:294-326 | Connected / Added by you / Apps KRATOS learned |
| +{n} more in kratos.toml / +{n} more learned apps (say “list learned apps”) | H/connectors_view.rs:323, 337 | removed (list scrolls) |
| CATALOG · ONE CLICK / Every catalog server is configured. | H/connectors_view.rs:343-346 | Available / Everything here is connected. |
| KEYS & CUSTOM / free: console.cloud.google.com → Credentials → OAuth client → Desktop app | H/connectors_view.rs:358-365 | Add your own / (moves to A7 description) |
| SAVE KEYS TO VAULT / ADD CUSTOM MCP SERVER / ADD & CONNECT | H/connectors_view.rs:373-384 | Save / Add a server / Add and connect |
| Tab next field · Enter save or add · Esc close · type “connectors” to reopen | H/connectors_view.rs:390 | removed |
| connected ✓ / connecting… / needs sign-in / needs setup / error / off / available | C/connectors.rs:271-277 | Connected / Connecting / Sign in needed / Setup needed / Not working / Off / Available |
| CONNECT, SIGN IN, DISCONNECT, RETRY, SET UP, TURN ON, TURN OFF, … | H/connectors.rs:116-123 | Connect, Sign in, Disconnect, Try again, Set up, Turn on, Turn off, Working |
| Working… (a sign-in finishes in your browser) | H/connectors.rs:220 | Working. Finish signing in in your browser. |
| Type or paste a credential first. | H/connectors.rs:295 | Paste a key first. |
| OAuth sign-in · your free Google OAuth client | kratos-connectors/src/catalog.rs:39 | a free Google client ID and secret |
| token GITHUB_TOKEN | same :49, :69 | a GitHub token |
| OAuth sign-in · Spotify app client ID | same :59 | a Spotify client ID |
| OAuth sign-in / OAuth sign-in (optional) | same :79-109 | you to sign in / sign-in is optional |
| Node.js (npx) | same :119-139 | Node.js installed |
| your workspace's MCP URL or server command / a command (stdio) or an https:// URL | same :149, :159 | your workspace's server address / a command or an https:// address |
| WAKE · STARTUP / Wake word, speech to text and what happens when Windows starts. | H/wake_view.rs:265-267 | split across Voice and General; heading removed |
| WAKE WORD / PHRASE (YOURS: SAY IT AS YOU LIKE) / SENSITIVITY | H/wake_view.rs:296-308 | Wake word / Wake phrase / Sensitivity |
| Wake word: {PHRASE} | H/wake.rs:146 | Wake phrase: {phrase} |
| Listening on this PC only · nothing is sent until it hears you | H/wake.rs:152 | Listens on this PC. Nothing is sent until it hears you. |
| Free · offline · say it 4 times to enroll / Enrolled · switch on to use it | H/wake.rs:153-154 | Say it four times to record it. / Recorded. Choose Wake word to use it. |
| DELETE | H/wake_view.rs:316 | Delete recording |
| Wake word on ✓ / Wake word deleted | H/wake.rs:129, 255 | Wake phrase is on / Wake phrase deleted |
| Enroll first: press ENROLL and say it 4 times. | H/wake.rs:240 | Record it first: say your phrase four times. |
| SPEECH TO TEXT / GEMINI LIVE, WINDOWS, WHISPER SERVER | H/wake_view.rs:323, C/wakeprefs.rs:15 | Speech to text / Gemini, Windows, Own server |
| Online, best · needs the free Gemini key / Built into Windows · no key · turn on online speech recognition / Advanced · your own Whisper-compatible server URL | C/wakeprefs.rs:17-21 | Best quality. Needs a free Gemini key. / Built in, no key. Turn on online speech recognition in Windows. / Uses a Whisper server you run. |
| WHISPER SERVER URL (ADVANCED) / Gemini is used when its key is set; the doctor shows the route in use. | H/wake_view.rs:354-358 | Server address / Gemini is used when its key is added. |
| STARTUP / Registered with Windows ✓ · starts quietly, wakes, briefs | H/wake_view.rs:362, 371 | General / Starts quietly when you sign in. |
| Registers on SAVE (no admin) · Task Manager can still turn it off / Off · KRATOS starts when you open it | H/wake_view.rs:373-375 | Task Manager can still turn it off. / Starts when you open it. |
| Foreground app + window title once a minute, … Off deletes it. | H/wake_view.rs:384 | Front app and window title once a minute, kept 7 days on this PC. Used for your briefing. Off deletes it. |
| enroll the wake word first (ENROLL) | kratos-app/src/startup.rs ~150 | Record your wake phrase first. |
| Saved. / Saved. {notes} / Not saved: {e} | kratos-app/src/startup.rs ~165 | Saved. / Saved. {notes} / Couldn't save. {plain reason} |
| Start with Windows is disabled in Task Manager › Startup apps; enable it there too. | kratos-app/src/startup.rs ~160 | Windows has this turned off. Enable it in Task Manager, Startup apps. |
| MEMORY / Cerebro · what KRATOS knows about you, on this PC only | H/memory_view.rs:122-124 | Memory / What KRATOS knows about you. Stays on this PC. |
| LONG-TERM, SHORT-TERM, NO MEMORY | C/memview.rs:23 | Long-term, This session, Off |
| Remembers this session only, in RAM. Nothing is written to disk; gone when KRATOS exits. | C/memview.rs:26 | Remembers until you quit. Nothing is written to disk. |
| Reminders, macros, clipboard history and timers always stay on disk. | C/memview.rs:30 | Reminders, timers, routines and clipboard history are always saved. |
| MEMORIES / PINNED / TURNS / ON DISK / REMINDERS | H/memory_view.rs:178-182 | one sentence, M2 |
| Search memories · Enter | H/memory_view.rs:216 | Search memories |
| Memory is off. Nothing is stored or recalled. / No memory matches that search. / Nothing learned this session yet. | H/memory_view.rs:256-258 | per §2.9 |
| DELETE? / FORGET | H/memory_view.rs:307 | Forget this? / Forget |
| KEEP HOLDING… / HOLD · FORGET EVERYTHING / Working… | H/memory_view.rs:335-341 | Keep holding / Hold to forget everything / Working |
| Forget everything wipes {scope}; reminders stay. Pin = always in KRATOS's prompt. | H/memory_view.rs:344 | Reminders stay. Pinned memories are always used. |
| ROUTINES & ALERTS › / Proactive KRATOS · stored on this PC in every memory mode | H/routines_view.rs:59, 108 | rail: Routines and alerts / Saved on this PC. |
| ALERTS / Proactive alerts armed / Speak alerts (else silent toasts) | H/routines_view.rs:127-130 | Alerts / Alerts on / Say alerts aloud |
| Quiet hours {q} · heartbeat {b} · kratos.toml [proactive] | H/routines_view.rs:145 | rows R4 and R9 |
| ROUTINES · {n} / No routines yet. Say or type: | H/routines_view.rs:157-161 | Routines / No routines yet. Say or type one: |
| [next {n}] / RUN, PAUSE, RESUME, DELETE | H/routines_view.rs:196-218 | Next {time} / Run now, Pause, Resume, Delete |
| +{n} more · say "list my routines" / Create by voice or text · destructive steps always ask to hold-confirm · Esc close | H/routines_view.rs:227-234 | removed / Risky steps still ask you. |
| Battery low / critical, CPU / GPU temperature, Network lost / restored, Heartbeat check-ins | C/proactive.rs:55-63 | Battery low or critical, CPU or GPU temperature, Network lost or back, Check-ins |
| INSTRUCTIONS › / INSTRUCTIONS · {n} › / What KRATOS should always do · text and voice · stored in kratos.toml | H/instructions_view.rs:61, 91 | Your instructions / What KRATOS should always do, typed or spoken. |
| KRATOS always follows these, … do not put passwords here. | H/instructions_view.rs:107 | KRATOS follows these in every reply. They never switch off approvals, Stop or voice lock. Don't put passwords here. |
| Examples: "Always answer in Hindi." · … | H/instructions_view.rs:141 | For example: Always answer in Hindi. |
| ^ {n} more line(s) above | H/instructions_view.rs:161 | removed (scrollbar) |
| SAVE, SAVING… / REVERT / CLEAR | H/instructions_view.rs:192-196 | Save, Saving / Undo changes / Clear |
| Unsaved changes · Ctrl+Enter save · Esc close / Enter new line · Ctrl+V paste · … | H/instructions_view.rs:199-200 | Not saved yet. Ctrl + Enter saves. / removed |
| Saved ✓ · applies to the next turn and voice session | H/instructions.rs:82 | Saved. Used from your next message. |
| Cleared · SAVE to apply | H/instructions.rs:170 | Cleared. Save to keep it that way. |
| LEARNED › / What KRATOS taught itself · app paths and how to talk to people · local only | H/learned_view.rs:69, 99 | Things KRATOS learned / How to do things in your apps. Stays on this PC. |
| Memory is off, so nothing is learned. Turn it on in MEMORY to let KRATOS keep lessons. | H/learned_view.rs:118 | Memory is off, so nothing is learned. |
| Nothing learned yet. As KRATOS works it keeps how it reached things… | H/learned_view.rs:120 | Nothing learned about your apps yet. |
| used {uses} · {source} | H/learned_view.rs:148 | Used {n} times · from you / from KRATOS |
| EDIT LESSON / Select a lesson above to edit it | H/learned_view.rs:172, 194 | Edit / Choose an item to edit it |
| SAVE / DELETE / CLEAR ALL / SURE? CLEAR | H/learned_view.rs:209-213 | Save / Delete / Hold to clear all |
| Memory is off: nothing is saved or offered to tasks | H/learned_view.rs:216 | Memory is off. |
| A lesson cannot be empty; use DELETE to remove it | H/learned.rs:164 | Add some text, or use Delete. |
| Press CLEAR ALL again to forget every lesson | H/learned.rs:185 | Hold to clear all |
| Opening the microphone… | H/voicelock.rs:49, 57 | Opening your microphone |
| TRY AGAIN, RECORD, STOP, TRAINING…, DONE, CLOSE | H/voicelock.rs:86-91 | Try again, Record, Stop, Learning your voice, Done, Close |
| LOCKED · NOT OWNER | H/voicelock_view.rs:95 | That voice isn't recognised |
| WAKE WORD / VOICE LOCK / Enrollment · your voice never leaves this PC · free | H/voicelock_view.rs:130-132 | Wake phrase / Only my voice / Your voice never leaves this PC. |
| PRESS RECORD AND SAY: / SAY: | H/voicelock_view.rs:186-187 | Press Record, then say / Say |
| BUILDING YOUR WAKE WORD… / Templates are built on this PC… | H/voicelock_view.rs:189 | Learning your wake phrase / Done on this PC. Recordings are deleted after. |
| WAKE WORD ON ✓ / Say it any time. Nothing is sent anywhere until KRATOS hears it. | H/voicelock_view.rs:191 | Wake phrase is on / Nothing is sent until KRATOS hears it. |
| TRAINING YOUR VOICEPRINT… / VOICE LOCK ON ✓ / Only your voice is sent on. Push-to-talk stays the bulletproof option. / ENROLLMENT STOPPED | H/voicelock_view.rs:192-194 | Learning your voice / Only my voice is on / Hold-to-talk always works. (With "Check hold-to-talk too": Hold-to-talk is checked too.) / Recording stopped |
| MIC / REC / CANCEL / Pause for a second to stop · Esc cancels / Enter or Space records · Esc cancels | H/voicelock_view.rs:238-298 | Mic / Recording / Cancel / Pause to finish. Esc cancels. / Space records. Esc cancels. |

### 3.7 Toasts, feed notices, spoken lines, voice status

Toast and feed title are the same sentence; the feed adds the detail line. Swept: every `bus.toast`, `bus.feed`,
`announce` and `report_error` literal in all crates. Model-facing tool results and `doctor` lines are not listed.

| Current | Where | New |
|---|---|---|
| Saved. Voice: {route}. / Settings saved "voice {route} · brain {chain}" | R:439-440 | Saved. (no feed row) |
| Not saved: {e} | R:444, kratos-app/src/voicelock.rs:199, 220 | Couldn't save. {plain reason} |
| disabled · [voice] enabled = false / off · text only / text only for this session / voice input is off in kratos.toml | R:64, 270-275, 510, 779 | Voice is off |
| Finish (or cancel) voice lock enrollment first. | R:549 | Finish or cancel the voice recording first. |
| Voice is off for this session. / Voice is unavailable — type your directive instead. / Voice off. Enable in kratos.toml. | R:558-560, 989 | Voice is off. Type instead, or turn it on in Settings. |
| HARD STOP "{reason}. Every action is blocked until you resume locally." | R:629, A/agent.rs:1101 | Stopped everything. / Press Resume to continue. |
| RESUMED "Controls released from the local HUD." | R:649, A/agent.rs:1110 | Resumed |
| Back online. / Nothing to resume. All live. | R:650, 653 | Ready again. / Nothing was stopped. |
| Cancelled "The pending action was dismissed; nothing ran." | R:663-664 | Cancelled. Nothing ran. |
| Confirmation unavailable / Confirmation expired "Nothing ran…" | R:675, 1116-1123 | Approval expired. Nothing ran. |
| CONFIRMED + summary | R:682 | Approved: {action} |
| KRATOS ONLINE "v{} · {} capabilities · brain {} · voice {} · {} plugins · {} memories" | R:789 | KRATOS is ready |
| Cerebro maintenance "Pruned {n} low-value memories to stay under {max}." | R:800 | Tidied memory: removed {n} old items. |
| Recovered from a crash / The previous session ended unexpectedly; the crash report is at {path}. | R:807, 846 | KRATOS closed unexpectedly last time. / Report: About, Diagnostics. |
| Boot briefing / Briefing / Morning briefing | R:827, 1051; kratos-app/src/startup.rs:118 | Your briefing |
| Hard stop. Say resume. | R:895 | Stopped. Say resume. |
| STOP pressed in the HUD / STOP "{source:?}: turn and pending actions cancelled." | R:939, A/agent.rs:539 | Stopped. |
| Queued | R:915 | Next up: {text} |
| Spoken replies on / off / Typed directives are answered aloud only when this is on. | R:944, 1098-1100 | Replies are spoken / Replies are silent |
| Instructions saved. / Instructions not saved: {e} | R:971-982 | Instructions saved. / Couldn't save your instructions. |
| Full access: {e} | R:1029 | Couldn't get full access. {plain reason} |
| Sealed "No activity for {d}; say \"unlock\" or press {hk} to wake KRATOS." | R:1100-1114 | Locked after {d} idle. |
| Vitals "CPU has been above {p}% for {s} seconds…" | R:1128, 1825-1836 | CPU is high. {p}% for {s} seconds. Ask "what's using it". |
| Memory pressure: {p}% in use for {s} seconds. Closing a heavy app or a working-set trim will help. | R:1825-1836 | Memory is nearly full ({p}%). Closing a large app will help. |
| Relay reply failed / Telegram relay "{e} — retrying every {n} s" | R:1165-1175 | Couldn't reply on Telegram. / Telegram is unreachable. Retrying. |
| Push-to-talk off: {e} | R:1217 | Hold-to-talk isn't working. Choose different keys. |
| Kill switch: every action halted. Press RESUME to release. | R:1251 | Stopped everything. Press Resume to continue. |
| Physical takeover / Paused — you took the controls. | R:1269, 1274 | You have control. Say continue. |
| Feedback, not a command / Feedback noted | R:1638, A/agent.rs:556 | Noted. |
| Connecting… finish any sign-in in your browser. | kratos-app/src/connectors_ui.rs:18 | Connecting. Finish signing in in your browser. |
| Memory mode / Memory wiped | kratos-app/src/memory.rs:135, 160 | Memory is {Long-term, This session, Off} / Forgot everything |
| Learned notes: {e} | kratos-app/src/memory.rs:107 | Couldn't open what KRATOS learned. |
| Voice lock not set up. / Voice lock on. Only your voice is sent on. / Voice lock reset failed: {e} | kratos-app/src/voicelock.rs:173-216 | Record your voice first. / Only my voice is on. / Couldn't delete the voiceprint. |
| Wake word not set up. / Wake word on. Say "{phrase}". Nothing is sent until then. / Wake word deleted. Push-to-talk is back. / No wake word was stored. / Wake word reset failed: {e} | kratos-app/src/wakeword.rs:183-236 | Record your wake phrase first. / Say "{phrase}" any time. / Wake phrase deleted. Hold-to-talk is on. / There was no recording. / Couldn't delete the recording. |
| Confirmation required "MCP · {summary} — {reason}" / MCP · {summary} / Requested by an MCP client. Resume locally in the HUD. | kratos-app/src/bridge.rs:200-296 | Needs your OK: {action} (asked by a connected app) / Stopped by a connected app. |
| Confirmation required "{summary} — {reason}" / Needs your confirmation: {summary} | A/engine/mod.rs:490-498 | Needs your OK: {action} |
| Autopilot "Went ahead without the hold: {x}" / Autopilot still asks | A/engine/mod.rs:459-464 | Autopilot did this: {action} / Still needs your OK |
| Autopilot ON / Autopilot off / Holds skipped for your own tasks; … / Every risky step asks again. | A/engine/settings.rs:390-397 | Autopilot is on / Autopilot is off |
| Blocked repeat launch / Launch not verified | A/engine/mod.rs:525, 610 | Didn't open it again. / {app} may not have opened. |
| Timer complete / Reminder | A/engine/mod.rs:743, 758 | Timer done: {label} / Reminder: {text} |
| CAPTCHA on screen — over to you. / Paused: I don't solve CAPTCHAs. … | A/engine/mod.rs:844-845 | There's a CAPTCHA. Solve it, then say continue. |
| {name} needs setup / failed / hit a backend fault / failed on the file system | A/engine/mod.rs:557-581 | Couldn't {base} {target}. {plain reason} (§3.8) |
| RUNAWAY HALTED / Runaway loop halted. Press RESUME to continue. | A/agent.rs:737-738 | Stopped a task that kept repeating. |
| Question | A/agent.rs:914 | KRATOS asked: {question} |
| Brain + raw error / My reasoning core is unavailable… / My reasoning core dropped out before I could finish | A/agent.rs:1256-1263 | I couldn't reach a model. {what still works} |
| Done, {address}. / That didn't go through… / {last} — {n} steps done | A/agent.rs:1190-1203 | keep honorific in speech (D7); drop "The feed shows what failed" for "Check Activity for details." |
| {label} is rate limited (HTTP 429)… | A/brain.rs:237-240 | Cloud limit reached. Trying again shortly. |
| {provider} unreachable at {url} / Gemini unreachable | A/brain.rs:518, 995 | Couldn't reach {provider}. |
| offline · intent engine / ollama · llama3.2 / gemini · gemini-flash-latest | A/brain.rs:99, 1182 | Basic commands / Local model / Gemini |
| limit is used up | A/brain.rs (NEW) | Cloud limit is used up until {time}. |
| the local model server is not running at {url} / the local model {m} is not installed in Ollama (KRATOS never downloads it) | A/brain.rs (NEW) | Ollama isn't running. / {m} isn't installed in Ollama. |
| Heavy workload ended — back to the balanced plan. / Chronos (title) | A/engine/autonomy.rs:218-239 | Back to balanced power. / Performance |
| Sentry alert / Sentry disarmed. / Background watchdog | A/engine/security.rs:337-347, 595 | Camera saw movement / Camera watch off / Busy background apps |
| Learned {app}: {n} views, {m} actions | A/uiconn.rs:315 | Learned how to use {app}. |
| Long task "{goal}" {line} | A/plans/hub.rs:275 | {goal}: {line} |
| Battery {p}%. Plug in now. / Battery {p}%. Plug in. | A/sentinel.rs:154-157 | keep |
| Controls released locally. / All actions blocked until a local resume. | A/agent.rs:1101-1110 | Resumed / Press Resume to continue. |
| stopped / standby · no speech heard / standby | kratos-voice/src/engine.rs:2221-2296, 2750 | Voice off / Ready. I didn't hear anything. / Ready |
| microphone silent / Microphone silent "the microphone stopped delivering audio" | kratos-voice/src/engine.rs:2289-2290 | Your microphone is sending no sound. |
| hard stop / Voice link cut "Hard stop: microphone closed, …" | kratos-voice/src/engine.rs:2185-2190 | Stopped. Microphone closed. |
| typed into the voice link | :2447 | Sent |
| Microphone lost / microphone lost / Microphone unavailable | :2503-2504, 2688 | Microphone disconnected. / Can't use the microphone. |
| hearing you / listening / transcribing / thinking | :2638-2940 | Listening / Listening / Catching that / Thinking |
| speech recognition unavailable | :2945 | Speech to text isn't available. |
| voice link offline / voice offline / connecting voice link / live · {model} | :3118-3432 | Voice is offline. Typing still works. / same / Connecting voice / Live voice on |
| executing {name} / {name} done / {name} failed | :3247-3252 | §3.8 patterns |
| {err} — check that a microphone is connected and allowed under Settings › … | :1263 | No microphone access. Allow it in Windows privacy settings. |
| Expired confirm spoken: Confirm expired. Ask again. | R:676 | That approval expired. Ask me again. |
| You moved the mouse or keyboard; the autonomous run paused. | R:1267 | You have control. Say continue. |
| Voice lock reset. Voiceprint deleted. / Voice lock off. No voiceprint was stored. | kratos-app/src/voicelock.rs:212 | Voiceprint deleted. / There was no voiceprint. |
| New tool forged: {name} | A/engine/autonomy.rs:56 | Made a new tool: {name} |
| Meeting scribe "Recording {n} seconds from the microphone." | A/engine/knowledge.rs:710 | Recording {n} seconds for your notes. |
| Gesture scan "Watching camera {n} for {s}s …" | A/engine/security.rs:233 | Watching the camera for {s} seconds. Swipe or wave. |
| Speaker lost / Speaker unavailable / Speaker stalled | kratos-voice/src/engine.rs:2308, 2319, 3078, 3092 | Speaker disconnected. / Can't use the speaker. / Speaker stopped. Reconnecting. |
| No reply "the voice model did not answer in time" | kratos-voice/src/engine.rs:2363 | No answer in time. Try again. |
| Speech synthesis stalled / unavailable / failed | kratos-voice/src/engine.rs:2372, 2996, 3035 | Couldn't speak that reply. It's on screen. |
| Fast path failed / Voice turn failed / Transcription unavailable / Transcription failed | kratos-voice/src/engine.rs:2278, 2461, 2832, 2856, 2970 | Couldn't catch that. Try again. |
| Voice input blocked "the hard stop is latched; press RESUME in the HUD first" / Voice input unavailable | kratos-voice/src/engine.rs:2669-2674 | Stopped. Press Resume first. / Voice isn't available right now. |
| Windows speech is unavailable — {detail} | kratos-voice/src/engine.rs:2885 | Windows speech isn't available. |
| Voice link unavailable "GEMINI_API_KEY is not set" | kratos-voice/src/engine.rs:3117 | Add a Gemini key to use live voice. |
| Voice link failed / dropped / unstable / Live model fallback | kratos-voice/src/engine.rs:3139, 3182, 3377-3400 | Live voice disconnected. Reconnecting. |
| Wake word paused | kratos-voice/src/engine_wake.rs:116 | Wake phrase paused. Hold-to-talk still works. |

`{Action}` summaries (C/types.rs:226-262) used in approvals: Move the pointer / Click at {x}, {y} → "Click {target}" when
known / Scroll / Type {n} characters / Press {keys} / Switch to {window} / Open {app} / Run this command: {command} /
Copy {n} characters / Delete {name} for good / Move {name} to the Recycle Bin / {media verb} / {capability base + target}.

### 3.8 Activity patterns, all 53 capabilities

Running (pill, step) = "Doing". Success (Activity) = "Done". Failure = "Couldn't {base}. {plain reason}".
Approval = "{Base}?". `{t}` is the target taken from the arguments (app, file name, place, query), at most 40
characters, never a secret, never raw JSON. With no target use the text in brackets.

| Capability id | Base | Doing | Done |
|---|---|---|---|
| self_evolution | run the tool {t} | Running {t} | Ran {t} |
| chronos_predictive | change performance mode | Adjusting performance | Performance mode on (or off) |
| gesture_control | read your gesture | Watching the camera | Did your {t} gesture |
| cerebro_memory | update memory | Remembering · Looking that up (recall) | Remembered {t} · Found {n} memories · Forgot {t} |
| iot_overlord | control {t} | Setting {t} | Set {t} |
| voice_matrix | change the voice | Changing the voice | Voice set to {t} |
| screen_processor | read the screen | Looking at your screen | Read the screen |
| desktop_control: click | click {t} | Clicking {t} | Clicked {t} |
| desktop_control: type, hotkey | type in {t} | Typing | Typed in {t} · Pressed {keys} |
| desktop_control: focus, window ops | switch to {t} | Switching to {t} | Switched to {t} · Closed {t} |
| desktop_control: draw | point at {t} | Pointing at {t} | Showed you {t} |
| clipboard_control | use the clipboard | Copying | Copied {t} · Read the clipboard |
| file_controller: list, search | find {t} | Looking for {t} | Found {n} files |
| file_controller: organize, move, copy, mkdir | move {t} | Moving {t} | Moved {n} files · Made folder {t} |
| file_controller: trash, restore | delete {t} | Deleting {t} | Moved {t} to the Recycle Bin · Restored {t} |
| file_controller: open, reveal | open {t} | Opening {t} | Opened {t} |
| file_processor | check {t} | Checking {t} | Checked {t} · Found {n} duplicates |
| open_app | open {t} | Opening {t} | Opened {t} · Closed {t} |
| process_manager | end {t} | Checking running apps | Ended {t} · Listed busy apps |
| system_monitor | check this PC | Checking this PC | Checked CPU, memory and disk |
| system_command | run that command | Running a command | Ran {t} |
| power_controls | {t} the PC (lock, sleep, restart, shut down) | Changing power | Locked the PC · Power plan set to {t} |
| audio_matrix | change the volume | Changing volume | Volume {n}% · Muted · Unmuted |
| media_controller | control playback | Controlling playback | Paused · Playing {t} · Skipped |
| weather_report | get the weather | Checking the weather | {t}: {temp}, {sky} |
| web_search | search for {t} | Searching for {t} | Searched for {t} |
| web_autopilot | use the page {t} | Using {t} | Finished on {t} |
| browser_control | open {t} | Opening {t} | Opened {t} |
| youtube_video | play {t} | Finding {t} on YouTube | Playing {t} |
| video_player | play {t} | Opening {t} | Playing {t} |
| meeting_scribe | take notes | Taking meeting notes | Saved notes for {t} |
| code_helper | check the project | Reading {t} | Checked {t} |
| dev_agent | {test, build, lint} {t} | Running {tests} | Tests passed · Build failed in {t} |
| git_sentinel | read the repository | Checking {t} | Checked {t} |
| workspace_recall | find your last work | Looking for your last work | Found {t} |
| workspace_matrix | set up {t} | Setting up {t} | {t} is ready |
| war_room | arrange your windows | Arranging windows | Arranged {n} windows |
| macro_protocol | run {t} | Running {t} | Ran {t} · Saved routine {t} |
| quick_timer | set the timer | Setting a timer | Timer set for {t} · Cancelled the timer |
| reminder | save the reminder | Saving a reminder | Reminder set for {when} · Marked done |
| proactive | prepare your briefing | Preparing your briefing | Briefed you · Turned {t} alerts on |
| network_auditor | check {t} | Checking {t} | {t} is reachable · Listed open ports |
| network_scanner | scan your network | Scanning your network | Found {n} devices |
| airspace_sentinel | scan for Wi-Fi | Looking for Wi-Fi | Found {n} networks |
| sentry_protocol | start the camera watch | Watching the camera | Camera watch on (or off) |
| biometric_sentinel | check who's there | Looking through the camera | Camera check done |
| background_monitor | check background apps | Checking background apps | Found {n} busy apps |
| send_message | send your message | Sending to {t} | Sent to {t} |
| connectors | use {service} | Asking {service} | {service}: {verb result} (writes: "Sent", "Created {t}", "Updated {t}") |
| omni_telepathy | reach Telegram | Checking Telegram | Telegram commands on (or off) |
| cloud_watchtower | check {t} | Checking {t} | {t} is up ({ms} ms) · {t} is down |
| flight_finder | find trips | Building travel searches | Opened searches for {t} |
| drone_swarm | run these checks | Running {n} checks | Finished {n} checks |
| phone_link | use your phone | Using your phone | Sent to your phone: {t} |
| android_bridge | use your Android phone | Using your phone | Done on your phone: {t} |
| game_updater | find game updates | Looking for games | Opened updates for {t} |
| purge_protocol | clean temporary files | Finding old files | Freed {size} |
| system_utility | read system info | Reading system info | Got system info |
| computer_settings | change {t} | Changing {t} | {t} set to {v} |

Also: `kratos_help` → "Looked up how to help"; `self_learn` → "Learned how to {t}"; the `settings` tool →
"Changed {setting} to {value}"; a `server__tool` connector call → "{Server}: {tool words}"
(underscores to spaces).

---

## 4. Stress list

Feed these as test-only fixtures. The product and `kratos snapshot` never show them.

| Slot | Worst case | Required behaviour |
|---|---|---|
| Honorific, user name | empty; 40 characters | empty removes the comma; wrap |
| Wake phrase | 2 letters; 24 letters in 3 words | field and status wrap; wake hint uses the phrase |
| Summon and talk keys | Ctrl + Shift + Alt + Page Down | keycaps wrap to 2 lines, never cut |
| Device name | "Microphone Array (Intel Smart Sound Technology for Digital Microphones)" ×2 identical | wrap 2 lines; suffix (2) |
| Model names | `qwen3.5:4b-instruct-q4_K_M-long-context` | wrap at `:` and `-` |
| Keys | 512 characters pasted; pasted with a trailing newline | mask shows 18 bullets; trim; inline error |
| Ollama / Whisper / Home Assistant address | 512-character URL | middle-ellipsis when unfocused; horizontal scroll when focused |
| File path (approval, activity, drop) | `C:\Users\<user>\OneDrive - Contoso Holdings\Projects\2026\Q4\…\final report (3).xlsx`, 260+ characters | middle-ellipsis keeping drive and file name; full path on focus; approval shows it in full, wrapped |
| Command in approval | 600 characters (`display_for_confirmation`) | wrap and scroll inside the card; buttons stay on screen |
| Task goal | 200 characters; 1 step; 40 steps | heading wraps 2 lines; list scrolls and keeps "doing" visible |
| Step label | "Datenschutzeinstellungen für Benachrichtigungen öffnen" | wrap; pill end-ellipsis |
| Activity feed | 0; 1; 48 (cap) in 2 seconds | empty text; batch identical rows as "Opened Chrome (12 times)"; no jumping while the user has scrolled |
| Feed detail | 220 characters, one unbroken token | break anywhere |
| Captions | 4000-character reply; code block; Hindi in Devanagari | 3 lines plus scroll; fall back to romanised text if shaping fails, never boxes |
| Toasts | 4 at once (`TOAST_CAP`); 5th arrives | stack; oldest leaves; a Critical one is never evicted by Info |
| Timers and reminders | 0, 1, 999+ | "1 reminder"; "999+" in compact places, full count in the list |
| Memories | 0, 1, 25 000; one 2000-character memory | "1 memory"; virtualised scroll; clamp 3 lines, expand on select |
| Learned items | 0, 500 | scroll; no pager |
| Routines | 0, 7, 8, 200; name of 120 characters; next run next year | scroll (row 8 must be reachable); wrap; show the year |
| Connectors | 0 active; 60 custom; 300 tools on one | empty text; scroll; "300 tools" |
| Connector name | 80 characters, no spaces | break anywhere; button stays right |
| Phones | 0, 1, 5 long device names; code at 0:00 | "Code expired, make a new one" + button; names wrap |
| Instructions | 0; 4000; paste of 10 000 | counter in danger colour; reject the excess with a message, never cut silently |
| Gauges | unknown; 0%; 100%; 2.5 Gbit/s; 4 TB | — for unknown; tabular figures; no overflow |
| Battery | none (desktop PC) | hide the item |
| Retry time | tomorrow; no retry time given | "until tomorrow 05:30"; "Trying again later." |
| No network | at start; mid-task; mid-voice | §2.4; task step fails with the reason and keeps done steps; typing keeps working |
| No microphone, no camera | | rows disabled with the reason; no errors on idle |
| Colour | each of 6 swatches, and a custom dark `#101080` | text uses a lightened tint that passes 4.5:1 |
| Window | 1280×720, 1600×900, 2560×1440, 200% scale | wings collapse to tabs below 1100 px effective width; 12 px floor holds |
| Settings rail | 200% scale | rail scrolls; column never narrower than 360 px |

**Defects found in 0.2.5 that this spec closes** (check the current build first): 4 of 10 moment toggles are
clipped and unreachable (H/moments_view.rs); routines after the 7th and connector rows past
the sheet height cannot be reached; toasts cut to one line of about 30 characters; "Delete voiceprint" has no confirm
(H/settings.rs:613); model reasoning and a literal `\n` reach the caption; "Start with Windows" cannot be saved while
wake word is selected but not recorded.

## 5. Assumptions to verify

1. Character limits are derived from layout math, not measured. Render the fixtures before locking them.
2. Rows marked `live?` or `restart?` need one check each against `apply_settings` / `reload_with` (R:453-500).
3. `[hud] pace` and `[hud] density` are proposed names; no config key defines them yet (the HUD already has a `Density` type).
4. Moment effects have 10 kinds and alerts have 9 (`AlertKind::ALL`); do not hard-code either count in layout.
