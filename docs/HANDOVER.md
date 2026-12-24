# Handover for the next developer

What you need to change KRATOS safely. The user manual is the [README](../README.md); the hard rules are in
[AGENTS.md](../AGENTS.md). Read "Safety invariants" there before touching anything that acts on the PC.

## The shape of it

One Windows process, `kratos.exe`, holds the HUD, voice, memory, the agent and the tools. `kratos.com` is a small console launcher so
that shells wait for the output. `kratos mcp` is the same program as a separate process that serves other AI clients. There is no
Electron, WebView, Python or Node in the product.

A request, typed or spoken, takes this path:

1. Safety words ("stop", "halt") are handled locally, before anything else.
2. The offline intent engine answers what it knows without a model.
3. Otherwise the agent asks the brain chain, which replies with text or tool calls.
4. Each tool call passes the guard and the engine. A destructive one stops at a ticket that only a physical press can approve.
5. The platform layer acts, the result is checked where possible, and the outcome goes to the HUD as events.

With Gemini Live the voice model calls the same tools directly and steps 4 and 5 stay the same.

## Crates

| Crate | Job | Depends on | Start reading at |
|---|---|---|---|
| `kratos-core` | Shared types, config, events, safety gate, stop fence, settings model. No OS calls | none | `safety.rs`, `config.rs`, `events.rs` |
| `kratos-memory` | Cerebro: one SQLite file with full-text and vector recall, reminders, plans, key/value | none | `lib.rs`, `router.rs`, `schema.rs` |
| `kratos-connectors` | MCP client, Google, GitHub, Spotify, OAuth, custom API connectors | core | `hub.rs`, `safety.rs` |
| `kratos-voice` | Capture, playback, speech detection, Gemini Live, wake word, voice lock | core | `engine.rs`, `realtime.rs` |
| `kratos-actions` | The 53 capabilities, intent engine, agent loop, brain chain, routines, long tasks, app pack | core, memory, voice, connectors | `registry.rs`, `engine/mod.rs`, `agent.rs` |
| `kratos-mcp` | MCP server over stdio | core, memory, actions | `server.rs`, `tools.rs` |
| `kratos-phone` | PC side of the phone link: pairing, encryption, WebSocket server | none | `lib.rs`, `server.rs` |
| `kratos-app` | The program: CLI, runtime threads, HUD, orb, Windows backend | all except console | `runtime.rs`, `link.rs`, `hud/mod.rs`, `platform/mod.rs` |
| `kratos-console` | `kratos.com` | none | `launcher.rs`, `protocol.rs` |

Seams worth keeping:

- `PlatformHooks` (`kratos-actions/src/host.rs`) is the only way the engine reaches Windows. Tests use scripted hooks.
- `link.rs` is the only contact between the HUD and the runtime. The HUD never calls the brain or the engine.
- `hud/frame.rs` mirrors the shader uniforms field for field; tests pin the sizes.
- `mobile/protocol/PROTOCOL.md` and `vectors.json` define the phone link for every side.

Common changes:

- **A capability:** add it to `registry.rs`, handle it in `engine/`, regenerate the list in `preview/app.js` with
  `kratos capabilities --preview-js`, and update the count, which tests and the smoke test compare.
- **A setting:** add it to `config.rs` and to `kratos.example.toml`, which must parse to exactly the defaults.
- **An app shortcut or link:** add it to `crates/kratos-actions/apppack/*.toml`. Tests validate every entry.

## Build fast

The toolchain is pinned in `rust-toolchain.toml`; the README lists the [requirements](../README.md#13-build-from-source).

- Check one crate at a time: `cargo check -p kratos-actions --tests`, then the single test you are working on.
- The `dev` profile keeps line tables only. CI links with `rust-lld`; to do the same locally, set
  `CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_LINKER=rust-lld`.
- Do not share one target directory between several checkouts. Cargo can reuse the wrong crate silently.
- Leave release builds to CI. They use fat LTO with one codegen unit and are slow.
- Let GitHub run the full suite: a push to `feat/**` that touches code starts **Branch check**, with formatting and clippy, three
  test groups and `cargo-deny` in parallel. A new push cancels the older run of that branch. Of the documents only `README.md` starts it,
  because a test compares its tables with the code.

Before a push: `cargo fmt --all`. Clippy runs with `-D warnings`.

To look at the HUD without opening it, use `kratos snapshot --out hud.png --mode executing`. It draws one frame offscreen with real
data. Render galleries are ignored tests, because they need a GPU or a software adapter.

## Releases

**Build Windows** (`.github/workflows/build-windows.yml`) runs on `main`, `feat/int`, pull requests and `v*` tags:

1. `version` compares the tag with `Cargo.toml` and takes the notes from `CHANGELOG.md`.
2. `checks` runs Branch check (skipped on `feat/int`, where it already runs by itself).
3. `build` makes `kratos.exe` and `kratos.com`, then tests the command line, the MCP server, the embedded resources and the size budget.
4. `installer` builds `kratos-setup.exe` and tests install, upgrade while running, and uninstall.
5. `release`, for tags only, writes `SHA256SUMS`, attests the build and publishes through `scripts/publish-release.sh`.

The same tag starts **mobile-android** and **mobile-ios** (`mobile-android.yml`, `mobile-ios.yml`). They test the phone apps and
attach an APK and an unsigned IPA to the same release; see [mobile/RELEASE.md](../mobile/RELEASE.md). The release stays a prerelease
until the Windows files are on it.

To release:

1. Set the version in `Cargo.toml` under `[workspace.package]` and update `Cargo.lock`.
2. Give `CHANGELOG.md` a section with that version.
3. Rehearse: `gh workflow run build-windows.yml --ref <branch> -f dry_run=true`. It stops before publishing.
4. Merge to `main` through a pull request with green checks.
5. Push the tag `v<version>`. A tag that does not match the version fails, and so does a version without notes.

The publish and attestation steps run only for tags, so the first tag is their first real run. Watch it.

## Test machines

There is no private test lab. The checks run on GitHub's hosted runners: `windows-2025` for builds, tests and the installer,
`ubuntu-latest` for notes, supply chain, publishing and the Android app with its emulator, `macos-15` for the iPhone app.

Those runners have no graphics card, microphone, speakers, camera, Wi-Fi or API keys. CI therefore does not prove:

- the HUD and orb on a real graphics card, or on several screens with different scaling,
- voice end to end, echo, Bluetooth devices, wake word and voice lock with real voices,
- camera, Wi-Fi scan, brightness and battery features,
- live Gemini, Google, GitHub, Spotify or Telegram accounts,
- full access and other administrator windows.

Test those by hand on a Windows 11 PC before a release. Start with `kratos doctor`, then `kratos bench`.

## Known limits

- **Not code-signed.** SmartScreen warns on first start.
- **Phone link.** Off by default; pairing is in Settings, Phone. The iPhone app is not signed, so each user signs it with their own
  Apple ID (`mobile/ios/INSTALL.md`).
- **Closing for an upgrade.** The installer asks the HUD to quit (`KRATOS.Quit`) and waits 5 seconds. What does not answer, such as an
  MCP server or a HUD that hangs, is ended.
- **Drawn but not connected.** The HUD can draw a flight plan and a solid or dashed cursor ring, but nothing feeds them yet.
- **Default audio device.** Windows has no public call to change it; KRATOS opens the Settings page instead.
- **Apps without accessibility data** (many games, some canvas apps) can only be driven from pixels, which is less certain.
- **Wake word and voice lock** use classic matching. A similar voice can pass, and a recording of your voice is not detected.
- **Automatic weather location** (`[weather] place = "auto"`) uses one HTTPS lookup at ipwho.is. By default no place is set and
  KRATOS asks for a city.
- **`chrono`** carries an "unmaintained" notice, which `deny.toml` ignores for now. A replacement is planned.
- **Pinned crates:** `sysinfo` and `windows` 0.61. The reasons are in [AGENTS.md](../AGENTS.md).

## Design documents

These describe the target. Where they and the code differ, the code is what ships.

| File | Contents |
|---|---|
| [DESIGN.md](DESIGN.md) | Design principles, type, colour, motion, wording |
| [UI-SPEC.md](UI-SPEC.md) | Every settings row, screen, string and stress case |
| [PHONE-SHARED.md](PHONE-SHARED.md) | What both phone apps share |
| [PILOT.md](PILOT.md) | How any model can drive a PC well, without training |
| [SKYDIVE-PARITY.md](SKYDIVE-PARITY.md) | Comparison with OpenAI's Skydive |
| [ROADMAP.md](ROADMAP.md) | Ideas and their status |
