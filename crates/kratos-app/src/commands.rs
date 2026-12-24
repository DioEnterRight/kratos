//! Implementations of the `kratos` subcommands (and the bare HUD launch).

/// `println!` that never panics: a closed pipe (`kratos capabilities | head`)
/// ends the process quietly instead of aborting with a crash report.
macro_rules! out {
    () => {
        $crate::commands::emit("\n")
    };
    ($($arg:tt)*) => {
        $crate::commands::emit(&format!("{}\n", format_args!($($arg)*)))
    };
}

use crate::bridge::RuntimeBridge;
use crate::cli::{
    AskArgs, BenchArgs, BriefArgs, CapabilitiesArgs, Cli, Command, ConfigAction, CursorAction, InvokeArgs, McpArgs, PluginAction, RunArgs,
    SecretAction, SnapshotArgs, StartupAction, VoiceAction,
};
use crate::fullaccess::Start;
use crate::link::HudLink;
use crate::runtime::{KratosRuntime, StartOptions};
use crate::{bench, doctor, hud, logging, platform};
use anyhow::{anyhow, bail, Context, Result};
use kratos_actions::prometheus::Prometheus;
use kratos_actions::{registry, PlatformHooks, Source, CAPABILITIES};
use kratos_core::{
    AssistantMode, CapabilityOutcome, ConfirmView, EventBus, FeedKind, KratosConfig, KratosEvent, Secrets, Speaker, ToastLevel,
};
use kratos_voice::engine::{VoiceCommand, VoiceSettings, VoiceStatus};
use kratos_voice::realtime::VoiceRoute;
use serde_json::{json, Value};
use std::io::{self, BufRead, IsTerminal, Read, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::atomic::Ordering;
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError};
use std::time::{Duration, Instant};

/// Exit status for "held for confirmation and not approved".
const EXIT_NOT_CONFIRMED: u8 = 3;

/// Write to stdout; a closed pipe ends the process quietly (exit 0).
pub fn emit(text: &str) {
    let mut stdout = io::stdout().lock();
    if let Err(e) = stdout.write_all(text.as_bytes()).and_then(|_| stdout.flush()) {
        if e.kind() == io::ErrorKind::BrokenPipe {
            std::process::exit(0);
        }
        tracing::warn!("stdout write failed: {e}");
    }
}

/// The config path this invocation uses, without parsing the file (so a
/// broken kratos.toml can still be located and re-initialised).
pub fn resolve_config_path(explicit: Option<&Path>) -> PathBuf {
    explicit
        .map(Path::to_path_buf)
        .or_else(|| std::env::var_os("KRATOS_CONFIG").map(PathBuf::from))
        .unwrap_or_else(kratos_core::config::default_config_path)
}

/// Environment variables plus the `.env` file next to kratos.toml. The
/// runtime fills the rest from the DPAPI vault with its own hooks.
pub fn env_secrets(config_path: &Path) -> Secrets {
    Secrets::from_env().with_env_file(&KratosConfig::config_dir_for(config_path).join(".env"))
}

/// Environment, `.env`, then the vault (`kratos secret set NAME`).
pub fn load_secrets(cfg: &KratosConfig, config_path: &Path, hooks: &dyn PlatformHooks) -> Secrets {
    crate::runtime::with_vault(env_secrets(config_path), cfg, hooks)
}

fn load_config(path: &Path) -> Result<KratosConfig> {
    KratosConfig::load(Some(path)).map(|(cfg, _)| cfg).map_err(|e| anyhow!("{e} (in {})", path.display()))
}

/// Run one invocation of `kratos`.
pub fn execute(cli: Cli) -> Result<ExitCode> {
    let config_path = resolve_config_path(cli.config.as_deref());
    // Commands that must work even when kratos.toml does not parse.
    match &cli.command {
        Some(Command::Config { action: ConfigAction::Path }) => {
            out!("{}", config_path.display());
            return Ok(ExitCode::SUCCESS);
        }
        Some(Command::Config { action: ConfigAction::Init { force } }) => return config_init(&config_path, *force),
        Some(Command::Capabilities(args)) => return capabilities(args),
        Some(Command::Bench(args)) => return bench_cmd(args),
        Some(Command::Startup { action }) => return startup(action),
        Some(Command::Snapshot(args)) => return snapshot(args, cli.config.as_deref()),
        Some(Command::Resume) => return resume_global(),
        Some(Command::FullAccess { action, account }) => {
            return match crate::fullaccess::command(action, account.as_deref()) {
                Ok(text) => {
                    out!("{text}");
                    Ok(ExitCode::SUCCESS)
                }
                Err(e) => {
                    // the KRATOS that asked for this reads the exit code; the log keeps the reason
                    report_fatal(&anyhow!("full access: {}", e.text), false);
                    Ok(ExitCode::from(e.code))
                }
            };
        }
        Some(Command::Cursor { action: CursorAction::Restore }) => return cursor_restore(),
        Some(Command::Ui { action }) => return crate::uia_cli::run(action),
        Some(Command::Mcp(McpArgs { print_config: true })) => return mcp_print_config(),
        _ => {}
    }
    if matches!(cli.command, None | Some(Command::Run(_))) {
        if let Err(e) = crate::firsthour::settle_config(&config_path) {
            tracing::warn!("kratos.toml left as it is: {e}");
        }
    }
    let cfg = load_config(&config_path)?;
    match cli.command {
        None => run_hud(cfg, config_path, RunArgs::default(), cli.startup, cli.elevated),
        Some(Command::Run(args)) => run_hud(cfg, config_path, args, cli.startup, cli.elevated),
        Some(Command::Doctor(flags)) => doctor_cmd(&cfg, &config_path, flags.json),
        Some(Command::Config { action: ConfigAction::Show }) => {
            emit(&toml::to_string_pretty(&cfg)?);
            Ok(ExitCode::SUCCESS)
        }
        Some(Command::Mcp(_)) => mcp_serve(cfg, config_path),
        Some(Command::Voice { action }) => voice(cfg, config_path, action),
        Some(Command::LiveCheck { model, say, picture, wake, after }) => crate::liveprobe::check(
            &cfg,
            &load_secrets(&cfg, &config_path, &platform::NativeHooks::new()),
            model.as_deref(),
            say.as_deref(),
            picture.as_deref(),
            wake.as_deref(),
            after.as_deref(),
        ),
        Some(Command::Ask(args)) => ask(cfg, config_path, args),
        Some(Command::Invoke(args)) => invoke(cfg, config_path, args),
        Some(Command::Brief(args)) => brief(cfg, config_path, args),
        Some(Command::Plugins { action }) => plugins(&cfg, &config_path, action),
        Some(Command::Secret { action }) => secret(&config_path, action),
        // Handled before the config was parsed.
        Some(
            Command::Config { .. }
            | Command::Capabilities(_)
            | Command::Bench(_)
            | Command::Startup { .. }
            | Command::Snapshot(_)
            | Command::Resume
            | Command::FullAccess { .. }
            | Command::Cursor { .. }
            | Command::Ui { .. },
        ) => Ok(ExitCode::SUCCESS),
    }
}

/// Explain a fatal error: a native message box when the HUD was launched
/// without a console (double-click), stderr otherwise. Always logged.
pub fn report_fatal(err: &anyhow::Error, interactive_gui: bool) {
    tracing::error!("fatal: {err:#}");
    if interactive_gui {
        platform::message_box("KRATOS", &format!("{err:#}\n\nLogs: {}", logging::log_dir().display()), true);
    } else {
        eprintln!("kratos: {err:#}");
    }
}

// ---------------------------------------------------------------------------
// HUD
// ---------------------------------------------------------------------------

fn run_hud(cfg: KratosConfig, config_path: PathBuf, args: RunArgs, startup_launch: bool, elevated: bool) -> Result<ExitCode> {
    if elevated && crate::fullaccess::is_elevated() && !crate::fullaccess::copy::is_this_process() {
        crate::fullaccess::retire();
        return Ok(ExitCode::SUCCESS);
    }
    let halted = args.mode == AssistantMode::Halted;
    // Full access: a normal launch hands over to the elevated task (no prompt) and exits.
    // The task takes no arguments, so a halted start stays here.
    let mut notice = None;
    if !halted && !elevated && !crate::fullaccess::is_elevated() && !platform::activate_existing_hud() {
        match crate::fullaccess::start(startup_launch) {
            Start::HandedOver => {
                tracing::info!("full access: handed over to the elevated launcher");
                return Ok(ExitCode::SUCCESS);
            }
            Start::Here(why) => notice = why,
        }
    }
    let startup_launch = if elevated { crate::fullaccess::take_handoff() } else { startup_launch };
    let recovered = crate::crash::take_recovered_mark();
    if recovered && halted {
        // the stop was shared by every KRATOS process before the crash: share it again, now,
        // so it also outlives a second crash on the way up
        platform::set_global_stop(true);
    }
    // the instance that handed over (or switched full access on, or crashed) may still be closing
    let tries = if elevated || recovered { 40 } else { 1 };
    let mut claimed = false;
    for i in 0..tries {
        if platform::claim_hud_instance() {
            claimed = true;
            break;
        }
        if i + 1 < tries {
            std::thread::sleep(std::time::Duration::from_millis(250));
        }
    }
    if !claimed {
        let raised = platform::activate_existing_hud();
        tracing::info!(raised, "a KRATOS HUD is already running");
        if platform::has_console() {
            eprintln!("KRATOS is already running{}.", if raised { "; brought it to the front" } else { "" });
        }
        return Ok(ExitCode::SUCCESS);
    }
    let (bus, events) = EventBus::channel();
    let secrets = env_secrets(&config_path);
    let runtime = KratosRuntime::build(cfg, config_path, secrets, bus.clone(), true)?;
    let (commands, command_rx) = channel();
    // a sign-in launch (`--startup`) starts quietly: orb only, no boot briefing
    // (the morning briefing follows once sign-in settles)
    let minimized = args.minimized || startup_launch;
    let greet = runtime.config.general.greet_on_start && !startup_launch && !recovered;
    if startup_launch {
        runtime.engine.proactive.note_sign_in();
    }
    runtime.start(command_rx, StartOptions { minimized, initial_mode: args.mode, greet });
    if let Some(notice) = notice {
        tracing::warn!("{notice}");
        bus.feed(FeedKind::Error, "Full access", notice.clone(), Some(false), None);
        bus.toast(ToastLevel::Warning, notice);
    }
    // keeps the Run entry current, runs the activity log and the wake-up sequence
    let _activity = crate::startup::begin(&runtime, startup_launch);
    let link = HudLink {
        events,
        bus,
        gate: runtime.gate.clone(),
        commands,
        config: runtime.config.clone(),
        info: runtime.hud_info(),
        initial_mode: args.mode,
        minimized,
        speak_replies: runtime.speak_replies(),
    };
    let result = hud::run(link);
    if runtime.config.orb.system_cursor {
        // Backstop for the HUD's own teardown: never leave the KRATOS cursor
        // theme behind, whatever path the HUD took out.
        platform::restore_system_cursors();
    }
    runtime.shutdown();
    runtime.join(Duration::from_millis(800));
    // Windows may be waiting for this before it signs out
    platform::session_end_handled();
    result.map_err(|e| {
        anyhow!("the HUD could not start: {e:#}. KRATOS needs a DirectX 12, Vulkan or OpenGL capable GPU and an interactive desktop session; run `kratos doctor` for details")
    })?;
    Ok(ExitCode::SUCCESS)
}

// ---------------------------------------------------------------------------
// Diagnostics
// ---------------------------------------------------------------------------

fn doctor_cmd(cfg: &KratosConfig, config_path: &Path, json: bool) -> Result<ExitCode> {
    let hooks = platform::NativeHooks::new();
    let secrets = load_secrets(cfg, config_path, &hooks);
    let mut report = doctor::run(cfg, config_path, &hooks, &secrets);
    // One line per connector: reachable, tool count, auth state (servers are probed once).
    let vault = kratos_actions::engine::connector_host(secrets.clone(), std::sync::Arc::new(platform::NativeHooks::new()));
    report.checks.push(crate::fullaccess::doctor_check());
    report.checks.push(platform::stop_check());
    doctor::add_connector_checks(&mut report, kratos_connectors::Hub::new(vault, &cfg.connectors).doctor_lines(true));
    if json {
        out!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        emit(&doctor::render_text(&report));
    }
    Ok(if report.ok { ExitCode::SUCCESS } else { ExitCode::FAILURE })
}

fn bench_cmd(args: &BenchArgs) -> Result<ExitCode> {
    let report = bench::run(args.entries);
    if args.json {
        out!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        emit(&bench::render_text(&report));
    }
    Ok(ExitCode::SUCCESS)
}

fn capabilities(args: &CapabilitiesArgs) -> Result<ExitCode> {
    if args.preview_js {
        emit(&registry::preview_js());
    } else if args.json {
        out!("{}", serde_json::to_string_pretty(CAPABILITIES)?);
    } else {
        emit(&render_capabilities());
    }
    Ok(ExitCode::SUCCESS)
}

/// The grouped, human-readable capability table.
pub fn render_capabilities() -> String {
    let mut out = String::new();
    let mut current = None;
    for cap in CAPABILITIES {
        if current != Some(cap.group) {
            current = Some(cap.group);
            out.push_str(&format!("\n{}\n", cap.group.label().to_uppercase()));
        }
        out.push_str(&format!("  {:<20} {:<24} [{}] {}\n", cap.id, cap.name, cap.setup.label(), cap.summary));
        out.push_str(&format!("  {:<20} ops: {}\n", "", cap.usage));
    }
    out.push_str(&format!("\n{} capabilities\n", CAPABILITIES.len()));
    out.push_str(&format!("{}\n", kratos_actions::apppack::summary()));
    out
}

fn config_init(path: &Path, force: bool) -> Result<ExitCode> {
    if path.exists() && !force {
        bail!("{} already exists (use --force to overwrite)", path.display());
    }
    kratos_core::configstore::write_atomic(path, default_config_text()?.as_bytes()).map_err(|e| anyhow!(e))?;
    out!("wrote {}", path.display());
    Ok(ExitCode::SUCCESS)
}

/// kratos.toml with every key at its default value.
pub fn default_config_text() -> Result<String> {
    Ok(format!(
        "# KRATOS configuration — every key with its default value.\n\
         # Secrets are never stored here: set them in the environment, in a .env file next to\n\
         # this one, or in the DPAPI vault with `kratos secret set NAME`.\n\n{}",
        toml::to_string_pretty(&KratosConfig::default())?
    ))
}

// ---------------------------------------------------------------------------
// MCP
// ---------------------------------------------------------------------------

/// MCP clients get the GUI-subsystem kratos.exe: it speaks JSON-RPC over the
/// pipes the client hands it and never opens a console window, even when the
/// question came through kratos.com.
fn mcp_print_config() -> Result<ExitCode> {
    let exe = platform::launcher_protocol::mcp_server_binary(&crate::fullaccess::home_exe()).display().to_string();
    out!("{}", serde_json::to_string_pretty(&kratos_mcp::client_config(&exe))?);
    Ok(ExitCode::SUCCESS)
}

fn mcp_serve(cfg: KratosConfig, config_path: PathBuf) -> Result<ExitCode> {
    // stdout carries protocol frames only: everything else goes to the log
    // file or stderr.
    let secrets = env_secrets(&config_path);
    let runtime = KratosRuntime::build(cfg, config_path, secrets, EventBus::sink(), false)?;
    runtime.start_safety_listener(false);
    // No HUD shares this process's gate: confirmations are refused with
    // instructions rather than parked where nobody can answer them.
    let bridge = RuntimeBridge::headless(&runtime);
    eprintln!(
        "[kratos] MCP server ready on stdio — {} capabilities · brain {} · safety {:?}",
        CAPABILITIES.len(),
        runtime.brain_chain(),
        runtime.gate.mode()
    );
    let stdin = io::stdin();
    let stdout = io::stdout();
    let served = kratos_mcp::serve(&bridge, stdin.lock(), stdout.lock()).context("MCP stdio loop failed");
    runtime.shutdown();
    served?;
    Ok(ExitCode::SUCCESS)
}

// ---------------------------------------------------------------------------
// Agent and capabilities from the console
// ---------------------------------------------------------------------------

fn console_runtime(cfg: KratosConfig, config_path: PathBuf, bus: EventBus, with_voice: bool) -> Result<std::sync::Arc<KratosRuntime>> {
    let secrets = env_secrets(&config_path);
    let runtime = KratosRuntime::build(cfg, config_path, secrets, bus, with_voice)?;
    if runtime.sync_global_stop() {
        eprintln!("kratos: a hard stop is on (Esc twice or Stop); nothing runs until `kratos resume` or Resume in the HUD.");
    }
    Ok(runtime)
}

fn ask(cfg: KratosConfig, config_path: PathBuf, args: AskArgs) -> Result<ExitCode> {
    let runtime = console_runtime(cfg, config_path, EventBus::sink(), false)?;
    let reply = runtime.agent.handle(&args.directive(), Source::Cli);
    if args.json {
        out!(
            "{}",
            serde_json::to_string_pretty(&json!({
                "text": reply.text,
                "provider": reply.provider,
                "actions": reply.actions,
                "pending_confirmation": reply.pending,
                "halted": reply.halted,
                "elapsed_ms": reply.elapsed_ms,
            }))?
        );
        return Ok(if reply.pending.is_some() { ExitCode::from(EXIT_NOT_CONFIRMED) } else { ExitCode::SUCCESS });
    }
    out!("{}", reply.text);
    for action in &reply.actions {
        out!("{}", render_action(action));
    }
    eprintln!("({} · {:.0} ms)", reply.provider, reply.elapsed_ms);
    if let Some(view) = reply.pending {
        let interactive = io::stdin().is_terminal();
        return confirm_from_console(&runtime, &view, interactive, "Not confirmed (no interactive console); nothing ran. Ask again from an interactive console or the HUD, or use `kratos invoke <capability> --args … --confirm`.");
    }
    Ok(ExitCode::SUCCESS)
}

/// One line per executed action: `  [OK]   open_app — Opening Spotify.`
pub fn render_action(action: &Value) -> String {
    let ok = action.get("ok").and_then(Value::as_bool).unwrap_or(false);
    format!(
        "  [{}] {} — {}",
        if ok { "OK  " } else { "FAIL" },
        action.get("id").and_then(Value::as_str).unwrap_or("?"),
        action.get("summary").and_then(Value::as_str).unwrap_or("")
    )
}

/// Ask y/N on the console and run the confirmed ticket. The console is a
/// local surface, so this is a legitimate hardware-gated confirmation. When
/// `allowed` is false the prompt is cancelled and `hint` says how to approve.
fn confirm_from_console(runtime: &KratosRuntime, view: &ConfirmView, allowed: bool, hint: &str) -> Result<ExitCode> {
    out!("Needs your confirmation: {}\nWhy: {}", view.summary, view.reason);
    if !allowed {
        out!("{hint}");
        runtime.cancel(Some(&view.id));
        return Ok(ExitCode::from(EXIT_NOT_CONFIRMED));
    }
    // Piped stdin (`echo y | kratos invoke … --confirm`) answers the prompt too.
    if !prompt_yes_no("Proceed? [y/N] ")? {
        runtime.cancel(Some(&view.id));
        out!("Cancelled; nothing ran.");
        return Ok(ExitCode::from(EXIT_NOT_CONFIRMED));
    }
    match runtime.confirm(&view.id) {
        Some(outcome) => {
            print_outcome(&outcome, false)?;
            Ok(if outcome.ok { ExitCode::SUCCESS } else { ExitCode::FAILURE })
        }
        None => {
            out!("The confirmation expired before you answered; nothing ran.");
            Ok(ExitCode::from(EXIT_NOT_CONFIRMED))
        }
    }
}

fn invoke(cfg: KratosConfig, config_path: PathBuf, args: InvokeArgs) -> Result<ExitCode> {
    let value = parse_invoke_args(&args.args)?;
    if registry::find(&args.capability).is_none() {
        bail!("unknown capability `{}` — run `kratos capabilities` for the 53 ids", args.capability);
    }
    let runtime = console_runtime(cfg, config_path, EventBus::sink(), false)?;
    let outcome = runtime.engine.invoke(&args.capability, &value);
    if outcome.needs_confirmation {
        let view: ConfirmView = serde_json::from_value(outcome.data.clone()).context("malformed confirmation from the engine")?;
        if args.json && !args.confirm {
            print_outcome(&outcome, true)?;
            runtime.cancel(Some(&view.id));
            return Ok(ExitCode::from(EXIT_NOT_CONFIRMED));
        }
        return confirm_from_console(&runtime, &view, args.confirm, "Re-run with --confirm to approve it from this console.");
    }
    print_outcome(&outcome, args.json)?;
    Ok(if outcome.ok { ExitCode::SUCCESS } else { ExitCode::FAILURE })
}

/// `--args` must be a JSON object (an empty string means `{}`).
pub fn parse_invoke_args(raw: &str) -> Result<Value> {
    if raw.trim().is_empty() {
        return Ok(json!({}));
    }
    let value: Value = serde_json::from_str(raw).with_context(|| format!("--args is not valid JSON: {raw}"))?;
    if !value.is_object() {
        bail!("--args must be a JSON object like '{{\"op\":\"status\"}}'");
    }
    Ok(value)
}

fn print_outcome(outcome: &CapabilityOutcome, json: bool) -> Result<()> {
    if json {
        out!("{}", serde_json::to_string_pretty(outcome)?);
        return Ok(());
    }
    out!("{}", outcome.summary);
    if !outcome.data.is_null() && outcome.data != json!({}) && outcome.data != json!([]) {
        let shown = serde_json::to_string_pretty(&outcome.data)?;
        if shown.len() <= 4000 {
            out!("{shown}");
        } else {
            out!("{}…", &shown[..shown.char_indices().nth(4000).map(|(i, _)| i).unwrap_or(shown.len())]);
        }
    }
    Ok(())
}

fn brief(cfg: KratosConfig, config_path: PathBuf, args: BriefArgs) -> Result<ExitCode> {
    let (bus, events) = EventBus::channel();
    let runtime = console_runtime(cfg, config_path, bus, args.speak)?;
    let text = runtime.engine.briefing(!args.no_weather);
    out!("{text}");
    if args.speak {
        let voice = runtime.voice().ok_or_else(|| anyhow!("voice is disabled ([voice] enabled = false)"))?;
        voice.speak(&text);
        let waited = wait_for_speech(&events, &voice.status(), speech_budget(&text));
        runtime.shutdown();
        waited.map_err(|e| anyhow!("speech failed: {e}"))?;
    }
    Ok(ExitCode::SUCCESS)
}

fn plugins(cfg: &KratosConfig, config_path: &Path, action: PluginAction) -> Result<ExitCode> {
    if !cfg.prometheus.enabled {
        bail!("Prometheus is disabled; set [prometheus] enabled = true in {}", config_path.display());
    }
    let dir = cfg.resolved_plugin_dir(config_path);
    let prometheus = Prometheus::new(dir.clone(), cfg.prometheus.fuel, cfg.prometheus.max_memory_mb);
    if let Err(e) = prometheus.seed_examples() {
        tracing::warn!("could not seed example plugins: {e}");
    }
    match action {
        PluginAction::List => {
            let list = prometheus.list();
            out!("{} plugin(s) in {}", list.len(), dir.display());
            for p in list {
                let abi = if p.string_abi { "text".to_string() } else { p.functions.join(", ") };
                out!("  {:<18} {:<5} {:>7} B  {}", p.name, p.format, p.bytes, abi);
            }
        }
        PluginAction::Run { name, input } => {
            let run = prometheus.run(&name, &input.join(" ")).map_err(|e| anyhow!("{e}"))?;
            match &run.output {
                Value::String(s) => out!("{s}"),
                other => out!("{}", serde_json::to_string_pretty(other)?),
            }
            for line in &run.logs {
                eprintln!("  log: {line}");
            }
            eprintln!("({} · {} fuel · {:.2} ms)", run.plugin, run.fuel_used, run.elapsed_ms);
        }
    }
    Ok(ExitCode::SUCCESS)
}

// ---------------------------------------------------------------------------
// Secrets, startup, snapshot
// ---------------------------------------------------------------------------

fn secret(config_path: &Path, action: SecretAction) -> Result<ExitCode> {
    let hooks = platform::NativeHooks::new();
    let name = match &action {
        SecretAction::Set { name } | SecretAction::Get { name, .. } | SecretAction::Remove { name } => name.clone(),
    };
    if !crate::cli::valid_secret_name(&name) {
        bail!("`{name}` is not a valid credential name (letters, digits, _ - . : up to 128 characters)");
    }
    let vault = |op: &str, arg: Value| {
        hooks.system_control(op, &arg).map_err(|e| {
            anyhow!(
                "{e}. Without the Windows vault, set {name} in the environment or in {}",
                KratosConfig::config_dir_for(config_path).join(".env").display()
            )
        })
    };
    match action {
        SecretAction::Set { .. } => {
            let value = read_secret_value(&name)?;
            if value.is_empty() {
                bail!("no value given; nothing stored");
            }
            vault("secret_store", json!({ "name": name, "value": value }))?;
            out!("Stored {name} in your per-user DPAPI vault ({} characters).", value.chars().count());
        }
        SecretAction::Get { reveal, .. } => {
            let stored = vault("secret_load", json!({ "name": name }))?;
            let value = stored.get("value").and_then(Value::as_str).unwrap_or("");
            if value.is_empty() {
                out!("{name} is not stored.");
                return Ok(ExitCode::FAILURE);
            }
            if reveal {
                out!("{value}");
            } else {
                out!("{name} = {} ({} characters; --reveal prints it)", mask_secret(value), value.chars().count());
            }
        }
        SecretAction::Remove { .. } => {
            vault("secret_remove", json!({ "name": name }))?;
            out!("Removed {name}.");
        }
    }
    Ok(ExitCode::SUCCESS)
}

/// `sk-…9f` — enough to recognise a key, never enough to use it.
pub fn mask_secret(value: &str) -> String {
    let chars: Vec<char> = value.chars().collect();
    if chars.len() <= 8 {
        "•".repeat(chars.len().max(3))
    } else {
        let head: String = chars[..3].iter().collect();
        let tail: String = chars[chars.len() - 2..].iter().collect();
        format!("{head}…{tail}")
    }
}

fn read_secret_value(name: &str) -> Result<String> {
    if io::stdin().is_terminal() {
        eprint!("Value for {name} (input hidden): ");
        io::stderr().flush().ok();
        let line = read_hidden_line()?;
        eprintln!();
        Ok(line.trim().to_string())
    } else {
        let mut text = String::new();
        io::stdin().read_to_string(&mut text)?;
        Ok(text.trim().to_string())
    }
}

#[cfg(windows)]
fn read_hidden_line() -> io::Result<String> {
    use windows_sys::Win32::System::Console::{GetConsoleMode, GetStdHandle, SetConsoleMode, ENABLE_ECHO_INPUT, STD_INPUT_HANDLE};
    // SAFETY: GetStdHandle has no preconditions; the result is checked by GetConsoleMode.
    let handle = unsafe { GetStdHandle(STD_INPUT_HANDLE) };
    let mut mode = 0;
    // SAFETY: `handle` is this process's stdin handle and `mode` is a valid out pointer.
    let console = unsafe { GetConsoleMode(handle, &mut mode) } != 0;
    if console {
        // SAFETY: same console handle; only the echo flag changes.
        unsafe { SetConsoleMode(handle, mode & !ENABLE_ECHO_INPUT) };
    }
    let mut line = String::new();
    let read = io::stdin().lock().read_line(&mut line);
    if console {
        // SAFETY: restores the mode captured above on the same handle.
        unsafe { SetConsoleMode(handle, mode) };
    }
    read.map(|_| line)
}

#[cfg(not(windows))]
fn read_hidden_line() -> io::Result<String> {
    use std::process::{Command as Process, Stdio};
    let echo_off = Process::new("stty").arg("-echo").stdin(Stdio::inherit()).status().map(|s| s.success()).unwrap_or(false);
    let mut line = String::new();
    let read = io::stdin().lock().read_line(&mut line);
    if echo_off {
        let _ = Process::new("stty").arg("echo").stdin(Stdio::inherit()).status();
    }
    read.map(|_| line)
}

fn prompt_yes_no(prompt: &str) -> Result<bool> {
    eprint!("{prompt}");
    io::stderr().flush().ok();
    let mut answer = String::new();
    io::stdin().lock().read_line(&mut answer)?;
    Ok(is_yes(&answer))
}

pub fn is_yes(answer: &str) -> bool {
    matches!(answer.trim().to_ascii_lowercase().as_str(), "y" | "yes")
}

/// `kratos resume`: the console is a local surface, so it may clear the
/// session-wide stop latch (every KRATOS process sees the release).
fn resume_global() -> Result<ExitCode> {
    if !cfg!(target_os = "windows") {
        out!("No session-wide stop latch on this platform; nothing to resume.");
        return Ok(ExitCode::SUCCESS);
    }
    let was_active = platform::global_stop_active();
    platform::set_global_stop(false);
    if was_active {
        out!("Hard stop released. An open KRATOS window stays stopped until you press Resume there.");
    } else {
        out!("No hard stop is latched; all systems are live.");
    }
    Ok(ExitCode::SUCCESS)
}

/// `kratos cursor restore`: put the standard cursors back after a crash or a
/// forced kill left the KRATOS cursor theme on (works with a broken config).
fn cursor_restore() -> Result<ExitCode> {
    platform::restore_system_cursors();
    if cfg!(target_os = "windows") {
        out!("Standard cursors restored (reloaded from your Windows pointer scheme).");
    } else {
        out!("The KRATOS cursor theme is applied on Windows only; nothing to restore here.");
    }
    Ok(ExitCode::SUCCESS)
}

fn startup(action: &StartupAction) -> Result<ExitCode> {
    let enabled = *action == StartupAction::Enable;
    let message = platform::set_startup(enabled).map_err(|e| anyhow!("{e}"))?;
    out!("{message}");
    Ok(ExitCode::SUCCESS)
}

/// `kratos snapshot`: one offscreen HUD frame drawn from live data
/// (`live::collect` reads Cerebro, telemetry, the brain chain and the voice
/// route), so it needs a parsed configuration; a missing file means defaults.
fn snapshot(args: &SnapshotArgs, config: Option<&Path>) -> Result<ExitCode> {
    let (cfg, config_path) = KratosConfig::load(config).map_err(|e| anyhow!("{e} (in {})", resolve_config_path(config).display()))?;
    if let Some(parent) = args.out.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent).with_context(|| format!("creating {}", parent.display()))?;
    }
    let style = hud::SnapshotStyle {
        settings: args.settings,
        sheet: args.sheet.clone(),
        transparent_preview: args.transparent,
        ..hud::SnapshotStyle::default()
    };
    hud::snapshot_with(&args.out, args.width, args.height, args.mode, &cfg, &config_path, &style)
        .with_context(|| format!("rendering the HUD snapshot to {}", args.out.display()))?;
    out!("wrote {} ({}×{}, {})", args.out.display(), args.width, args.height, args.mode.label());
    Ok(ExitCode::SUCCESS)
}

// ---------------------------------------------------------------------------
// Voice
// ---------------------------------------------------------------------------

fn voice(cfg: KratosConfig, config_path: PathBuf, action: VoiceAction) -> Result<ExitCode> {
    match action {
        VoiceAction::Probe(args) => crate::liveprobe::run(&cfg, &load_secrets(&cfg, &config_path, &platform::NativeHooks::new()), args),
        VoiceAction::Devices => {
            print_devices("INPUT", kratos_voice::audio::list_input_devices());
            print_devices("OUTPUT", kratos_voice::audio::list_output_devices());
            Ok(ExitCode::SUCCESS)
        }
        VoiceAction::Route => {
            let settings = VoiceSettings::from_config(&cfg, &load_secrets(&cfg, &config_path, &platform::NativeHooks::new()));
            out!("route  {}", describe_route(&settings.route));
            out!("tts    {} · fx {} ({:.2})", settings.tts_provider, if settings.jarvis_fx { "on" } else { "off" }, settings.fx_amount);
            out!("mode   {}", if settings.continuous { "continuous" } else { "push-to-talk" });
            Ok(ExitCode::SUCCESS)
        }
        VoiceAction::Say { text } => {
            let text = text.join(" ");
            let (bus, events) = EventBus::channel();
            let runtime = console_runtime(cfg, config_path, bus, true)?;
            let voice = runtime.voice().ok_or_else(|| anyhow!("voice is disabled ([voice] enabled = false)"))?;
            eprintln!("[kratos] {}", voice.route_label());
            voice.speak(&text);
            let waited = wait_for_speech(&events, &voice.status(), speech_budget(&text));
            runtime.shutdown();
            waited.map_err(|e| anyhow!("speech failed: {e}"))?;
            Ok(ExitCode::SUCCESS)
        }
        VoiceAction::Listen { seconds } => {
            let (bus, events) = EventBus::channel();
            let runtime = console_runtime(cfg, config_path, bus, true)?;
            let voice = runtime.voice().ok_or_else(|| anyhow!("voice is disabled ([voice] enabled = false)"))?;
            eprintln!("[kratos] {} — listening (up to {seconds} s)…", voice.route_label());
            voice.send(VoiceCommand::Listen);
            let status = voice.status();
            let outcome = listen_turn(&events, &status, Duration::from_secs(seconds.max(3)));
            voice.send(VoiceCommand::StopListening);
            runtime.shutdown();
            match outcome {
                TurnOutcome::Replied => Ok(ExitCode::SUCCESS),
                TurnOutcome::Silent => {
                    eprintln!("(nothing heard)");
                    Ok(ExitCode::FAILURE)
                }
                TurnOutcome::Failed(reason) => Err(anyhow!("voice turn failed: {reason}")),
            }
        }
    }
}

fn print_devices(title: &str, devices: std::result::Result<Vec<kratos_voice::audio::AudioDeviceInfo>, String>) {
    out!("{title}");
    match devices {
        Ok(list) if list.is_empty() => out!("  (none detected)"),
        Ok(list) => {
            for d in list {
                out!("  {}{}  {} Hz · {} ch", if d.is_default { "* " } else { "  " }, d.name, d.sample_rate, d.channels);
            }
        }
        Err(err) => out!("  error: {err}"),
    }
}

pub fn describe_route(route: &VoiceRoute) -> String {
    match route {
        VoiceRoute::GeminiLive { model, voice } => format!("gemini_live · model {model} · voice {voice}"),
        VoiceRoute::LocalStt { url } => format!("local_stt · {url} + native TTS"),
        VoiceRoute::SystemStt { engine } => format!("{engine} · built-in Windows speech recognition + native TTS"),
        VoiceRoute::Unavailable { reason } => format!("unavailable · {reason}"),
    }
}

/// Upper bound for a spoken line: synthesis start-up plus ~0.6 s per word.
pub fn speech_budget(text: &str) -> Duration {
    Duration::from_secs(20) + Duration::from_millis(600) * text.split_whitespace().count() as u32
}

/// Progress of a speech request, fed with bus events and the status flags.
#[derive(Debug, Default)]
pub struct SpeechWatch {
    started: bool,
    finished: bool,
    error: Option<String>,
    quiet_since: Option<Instant>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Watch {
    Pending,
    Done,
    Failed(String),
}

impl SpeechWatch {
    /// How long speech must stay silent before it counts as finished
    /// (bridges the gap between sentence chunks).
    const SETTLE: Duration = Duration::from_millis(700);

    pub fn on_event(&mut self, event: &KratosEvent) {
        match event {
            KratosEvent::Mode { mode: AssistantMode::Speaking } => self.started = true,
            KratosEvent::Mode { .. } if self.started => self.finished = true,
            KratosEvent::Feed { entry } if entry.kind == FeedKind::Voice && entry.ok == Some(false) && !self.started => {
                self.error = Some(entry.detail.clone())
            }
            _ => {}
        }
    }

    pub fn on_status(&mut self, speaking: bool, now: Instant) {
        if speaking {
            self.started = true;
            self.quiet_since = None;
        } else if self.started && self.quiet_since.is_none() {
            self.quiet_since = Some(now);
        }
    }

    pub fn state(&self, now: Instant) -> Watch {
        if let Some(e) = &self.error {
            return Watch::Failed(e.clone());
        }
        if self.finished || self.quiet_since.is_some_and(|t| now.duration_since(t) >= Self::SETTLE) {
            return Watch::Done;
        }
        Watch::Pending
    }
}

/// Block until the voice engine finished speaking (or failed / timed out).
pub fn wait_for_speech(events: &Receiver<KratosEvent>, status: &VoiceStatus, budget: Duration) -> std::result::Result<(), String> {
    let began = Instant::now();
    let mut watch = SpeechWatch::default();
    loop {
        match events.recv_timeout(Duration::from_millis(100)) {
            Ok(event) => watch.on_event(&event),
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return Ok(()),
        }
        let now = Instant::now();
        watch.on_status(status.speaking.load(Ordering::SeqCst), now);
        match watch.state(now) {
            Watch::Done => return Ok(()),
            Watch::Failed(e) => return Err(e),
            Watch::Pending => {}
        }
        if now.duration_since(began) >= budget {
            let last = status.last_error.lock().map(|e| e.clone()).unwrap_or_default();
            return Err(if last.is_empty() { "timed out waiting for speech".into() } else { last });
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum TurnOutcome {
    Replied,
    Silent,
    Failed(String),
}

/// Print one listening turn (final captions) until KRATOS has answered and
/// finished speaking, nothing was heard, or the time runs out.
fn listen_turn(events: &Receiver<KratosEvent>, status: &VoiceStatus, limit: Duration) -> TurnOutcome {
    let began = Instant::now();
    let mut heard = false;
    let mut replied_at: Option<Instant> = None;
    let mut speech = SpeechWatch::default();
    loop {
        match events.recv_timeout(Duration::from_millis(100)) {
            Ok(KratosEvent::Caption { who: Speaker::User, text, partial: false }) => {
                heard = true;
                out!("you    › {text}");
            }
            Ok(KratosEvent::Caption { who: Speaker::Kratos, text, partial: false }) => {
                replied_at.get_or_insert_with(Instant::now);
                out!("kratos › {text}");
            }
            Ok(KratosEvent::Feed { entry }) if entry.kind == FeedKind::Voice && entry.ok == Some(false) => {
                if !heard {
                    return TurnOutcome::Failed(entry.detail);
                }
                eprintln!("  voice: {}", entry.detail);
            }
            Ok(event) => speech.on_event(&event),
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return if replied_at.is_some() { TurnOutcome::Replied } else { TurnOutcome::Silent },
        }
        let now = Instant::now();
        speech.on_status(status.speaking.load(Ordering::SeqCst), now);
        if let Some(at) = replied_at {
            let spoken = speech.state(now) == Watch::Done;
            // Text-only replies (no TTS) settle after a short grace period.
            if spoken || (!status.speaking.load(Ordering::SeqCst) && now.duration_since(at) > Duration::from_secs(4)) {
                return TurnOutcome::Replied;
            }
        }
        if now.duration_since(began) >= limit {
            return if replied_at.is_some() { TurnOutcome::Replied } else { TurnOutcome::Silent };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kratos_core::{FeedEntry, ToastLevel};

    fn feed(kind: FeedKind, ok: Option<bool>, detail: &str) -> KratosEvent {
        KratosEvent::Feed { entry: FeedEntry { kind, title: "t".into(), detail: detail.into(), ok, elapsed_ms: None, at_unix_ms: 0 } }
    }

    #[test]
    fn config_path_resolution_prefers_the_flag() {
        let explicit = Path::new("/tmp/custom/kratos.toml");
        assert_eq!(resolve_config_path(Some(explicit)), explicit);
        let default = resolve_config_path(None);
        assert!(default.ends_with("kratos.toml"), "{}", default.display());
    }

    #[test]
    fn default_config_text_round_trips() {
        let text = default_config_text().unwrap();
        assert!(text.starts_with("# KRATOS configuration"));
        let parsed = KratosConfig::from_toml(&text).unwrap();
        assert_eq!(parsed.voice.gemini_voice, KratosConfig::default().voice.gemini_voice);
        assert!(!text.contains("api_key ="), "no secret values in the template");
    }

    #[test]
    fn config_init_refuses_to_overwrite_without_force() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("nested").join("kratos.toml");
        config_init(&path, false).unwrap();
        assert!(path.exists());
        assert!(config_init(&path, false).is_err());
        std::fs::write(&path, "not = [valid").unwrap();
        config_init(&path, true).unwrap();
        assert!(KratosConfig::from_toml(&std::fs::read_to_string(&path).unwrap()).is_ok());
    }

    #[test]
    fn invoke_args_must_be_an_object() {
        assert_eq!(parse_invoke_args("").unwrap(), json!({}));
        assert_eq!(parse_invoke_args(r#"{"op":"set","percent":30}"#).unwrap()["percent"], 30);
        assert!(parse_invoke_args("[1,2]").is_err());
        assert!(parse_invoke_args("{oops").is_err());
    }

    #[test]
    fn capability_table_lists_every_capability_with_its_ops() {
        let text = render_capabilities();
        assert!(text.contains(&format!("{} capabilities", kratos_actions::CAPABILITIES.len())));
        for cap in CAPABILITIES {
            assert!(text.contains(cap.id), "{} missing", cap.id);
        }
        assert!(text.contains("ops: "));
    }

    #[test]
    fn secrets_are_masked() {
        assert_eq!(mask_secret("sk-1234567890abcdef"), "sk-…ef");
        assert_eq!(mask_secret("short"), "•••••");
        assert_eq!(mask_secret(""), "•••");
        assert!(!mask_secret("AIzaSyD-very-secret-value").contains("secret"));
    }

    #[test]
    fn yes_answers() {
        for yes in ["y", "Y", "yes", " YES \n"] {
            assert!(is_yes(yes), "{yes:?}");
        }
        for no in ["", "n", "no", "yep", "sure"] {
            assert!(!is_yes(no), "{no:?}");
        }
    }

    #[test]
    fn actions_render_with_status_tags() {
        assert_eq!(
            render_action(&json!({"id": "open_app", "ok": true, "summary": "Opening Spotify."})),
            "  [OK  ] open_app — Opening Spotify."
        );
        assert!(render_action(&json!({"id": "audio_matrix", "ok": false, "summary": "no device"})).contains("[FAIL]"));
    }

    #[test]
    fn routes_are_described() {
        assert!(describe_route(&VoiceRoute::GeminiLive { model: "m".into(), voice: "Charon".into() }).contains("Charon"));
        assert!(describe_route(&VoiceRoute::Unavailable { reason: "no key".into() }).starts_with("unavailable"));
        assert!(speech_budget("one two three") > speech_budget("one"));
    }

    #[test]
    fn speech_watch_tracks_start_settle_and_errors() {
        let t0 = Instant::now();
        let mut w = SpeechWatch::default();
        w.on_status(false, t0);
        assert_eq!(w.state(t0 + Duration::from_secs(5)), Watch::Pending, "not started yet");
        w.on_status(true, t0 + Duration::from_millis(100));
        w.on_status(false, t0 + Duration::from_millis(900));
        assert_eq!(w.state(t0 + Duration::from_millis(1000)), Watch::Pending, "sentence gaps are bridged");
        w.on_status(true, t0 + Duration::from_millis(1100));
        w.on_status(false, t0 + Duration::from_millis(2000));
        assert_eq!(w.state(t0 + Duration::from_millis(2800)), Watch::Done);

        let mut by_mode = SpeechWatch::default();
        by_mode.on_event(&KratosEvent::Mode { mode: AssistantMode::Speaking });
        by_mode.on_event(&KratosEvent::Toast { text: "x".into(), level: ToastLevel::Info });
        assert_eq!(by_mode.state(t0), Watch::Pending);
        by_mode.on_event(&KratosEvent::Mode { mode: AssistantMode::Idle });
        assert_eq!(by_mode.state(t0), Watch::Done);

        let mut failed = SpeechWatch::default();
        failed.on_event(&feed(FeedKind::Voice, Some(false), "no output device"));
        assert_eq!(failed.state(t0), Watch::Failed("no output device".into()));
        let mut ignored = SpeechWatch::default();
        ignored.on_event(&feed(FeedKind::Info, Some(false), "unrelated"));
        assert_eq!(ignored.state(t0), Watch::Pending);
    }

    #[test]
    fn wait_for_speech_finishes_on_mode_events_and_reports_timeouts() {
        let (bus, events) = EventBus::channel();
        let status = VoiceStatus::default();
        bus.mode(AssistantMode::Speaking);
        bus.mode(AssistantMode::Idle);
        assert!(wait_for_speech(&events, &status, Duration::from_secs(3)).is_ok());
        let (_bus2, quiet) = EventBus::channel();
        if let Ok(mut e) = status.last_error.lock() {
            *e = "SAPI unavailable".into();
        }
        assert_eq!(wait_for_speech(&quiet, &status, Duration::from_millis(300)), Err("SAPI unavailable".into()));
    }

    #[test]
    fn listen_turn_prints_until_the_reply_is_spoken() {
        let (bus, events) = EventBus::channel();
        let status = VoiceStatus::default();
        bus.caption(Speaker::User, "what time is it", false);
        bus.caption(Speaker::Kratos, "It's 21:30, sir.", false);
        bus.mode(AssistantMode::Speaking);
        bus.mode(AssistantMode::Idle);
        assert_eq!(listen_turn(&events, &status, Duration::from_secs(5)), TurnOutcome::Replied);
        let (_quiet_bus, quiet) = EventBus::channel();
        assert_eq!(listen_turn(&quiet, &status, Duration::from_millis(300)), TurnOutcome::Silent);
        let (fail_bus, failing) = EventBus::channel();
        fail_bus.emit(feed(FeedKind::Voice, Some(false), "microphone unavailable"));
        assert_eq!(listen_turn(&failing, &status, Duration::from_secs(2)), TurnOutcome::Failed("microphone unavailable".into()));
    }
}
