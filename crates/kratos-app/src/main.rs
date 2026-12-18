//! `kratos` — native desktop AI assistant (Windows 11 first, portable core).
//!
//! Subcommands: run (HUD), doctor, bench, capabilities, config, mcp, voice.

mod bench;
mod bridge;
mod doctor;
mod hud;
mod platform;

use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use kratos_actions::PlatformHooks;
use kratos_core::{KratosConfig, SafetyGate, Secrets};
use kratos_memory::Cerebro;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

#[derive(Parser, Debug)]
#[command(name = "kratos", version, about = "Kratos — native desktop AI assistant with a Liquid Glass HUD", long_about = None)]
struct Cli {
    /// Path to kratos.toml (defaults to $KRATOS_CONFIG or the per-user config path)
    #[arg(long, global = true, value_name = "FILE")]
    config: Option<PathBuf>,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand, Debug)]
enum Command {
    /// Launch the native wgpu HUD
    Run(RunArgs),
    /// Check configuration, memory, credentials and platform readiness
    Doctor(JsonFlag),
    /// Measure memory, embedding and telemetry latency
    Bench(BenchArgs),
    /// List the 51 native capabilities
    Capabilities(JsonFlag),
    /// Inspect or create the configuration file
    Config {
        #[command(subcommand)]
        action: ConfigAction,
    },
    /// Run the Kratos MCP server on stdio
    Mcp(McpArgs),
    /// Voice utilities: devices and routing
    Voice {
        #[command(subcommand)]
        action: VoiceAction,
    },
}

#[derive(clap::Args, Debug)]
struct RunArgs {
    /// Initial HUD mode: idle, listening, thinking, executing or halted
    #[arg(long, default_value = "idle")]
    mode: String,
    /// Start with the HUD window minimized to the taskbar (used by the sign-in startup entry)
    #[arg(long)]
    minimized: bool,
}

#[derive(clap::Args, Debug)]
struct JsonFlag {
    /// Print machine-readable JSON
    #[arg(long)]
    json: bool,
}

#[derive(clap::Args, Debug)]
struct BenchArgs {
    /// Print machine-readable JSON
    #[arg(long)]
    json: bool,
    /// Number of synthetic memories to store before searching (50..=20000)
    #[arg(long, default_value_t = 2000)]
    entries: usize,
}

#[derive(clap::Args, Debug)]
struct McpArgs {
    /// Print a ready-to-paste MCP client configuration and exit
    #[arg(long)]
    print_config: bool,
}

#[derive(Subcommand, Debug)]
enum ConfigAction {
    /// Print the effective configuration as TOML
    Show,
    /// Print the config path that would be used
    Path,
    /// Write an example kratos.toml with every section and default value
    Init {
        /// Overwrite an existing file
        #[arg(long)]
        force: bool,
    },
}

#[derive(Subcommand, Debug)]
enum VoiceAction {
    /// List capture and playback devices
    Devices,
    /// Show which voice route would be chosen for this configuration
    Route,
}

fn load(config: Option<&Path>) -> Result<(KratosConfig, PathBuf)> {
    KratosConfig::load(config).map_err(|e| anyhow::anyhow!(e))
}

fn open_memory(cfg: &KratosConfig, config_path: &Path) -> Result<Arc<Cerebro>> {
    let db_path = cfg.resolved_memory_db(config_path);
    if let Some(parent) = db_path.parent() {
        std::fs::create_dir_all(parent).with_context(|| format!("creating {}", parent.display()))?;
    }
    let memory = Cerebro::open(&db_path).with_context(|| format!("opening Cerebro at {}", db_path.display()))?;
    Ok(Arc::new(memory))
}

fn make_bridge(cfg: &KratosConfig, config_path: &Path) -> Result<Arc<bridge::RuntimeBridge>> {
    let hooks: Arc<dyn PlatformHooks> = Arc::new(platform::NativeHooks::new());
    let gate = SafetyGate::new(cfg.safety.deadband_px, Duration::from_millis(cfg.safety.double_esc_ms), Duration::from_secs(cfg.safety.confirm_ttl_secs));
    let memory = open_memory(cfg, config_path)?;
    let engine = if cfg.brain.provider.eq_ignore_ascii_case("auto") { "auto".to_string() } else { cfg.brain.provider.clone() };
    Ok(Arc::new(bridge::RuntimeBridge::new(hooks, gate, memory, engine, cfg.brain.model.clone())))
}

fn main() {
    if let Err(err) = real_main() {
        eprintln!("kratos: {err:#}");
        std::process::exit(1);
    }
}

fn real_main() -> Result<()> {
    let cli = Cli::parse();
    let (cfg, config_path) = load(cli.config.as_deref())?;

    match cli.command {
        Command::Run(args) => {
            let code = hud::mode_code(&args.mode);
            // A bad --mode should not silently fall back to idle.
            if code == 0.0 && !args.mode.eq_ignore_ascii_case("idle") {
                anyhow::bail!("unknown mode `{}` (expected idle, listening, thinking, executing or halted)", args.mode);
            }
            hud::run(code, args.minimized).map_err(|e| anyhow::anyhow!("HUD could not start ({e}); a GPU-backed desktop session is required"))?;
        }
        Command::Doctor(flags) => {
            let secrets = Secrets::from_env().with_env_file(&KratosConfig::config_dir_for(&config_path).join(".env"));
            let hooks = platform::NativeHooks::new();
            let report = doctor::run(&cfg, &config_path, &hooks, &secrets);
            if flags.json {
                println!("{}", serde_json::to_string_pretty(&report)?);
            } else {
                print!("{}", doctor::render_text(&report));
            }
            if !report.ok {
                std::process::exit(1);
            }
        }
        Command::Bench(args) => {
            let report = bench::run(args.entries);
            if args.json {
                println!("{}", serde_json::to_string_pretty(&report)?);
            } else {
                print!("{}", bench::render_text(&report));
            }
        }
        Command::Capabilities(flags) => {
            let caps = kratos_actions::CAPABILITIES;
            if flags.json {
                println!("{}", serde_json::to_string_pretty(&caps)?);
            } else {
                let mut current = None;
                for cap in caps {
                    if current != Some(cap.group) {
                        current = Some(cap.group);
                        println!("\n{}", cap.group.label().to_uppercase());
                    }
                    println!("  {:<22} {:<26} [{}] {}", cap.id, cap.name, setup_label(cap.setup), cap.summary);
                }
                println!("\n{} capabilities", caps.len());
            }
        }
        Command::Config { action } => match action {
            ConfigAction::Show => print!("{}", toml::to_string_pretty(&cfg)?),
            ConfigAction::Path => println!("{}", config_path.display()),
            ConfigAction::Init { force } => {
                if config_path.exists() && !force {
                    anyhow::bail!("{} already exists (use --force to overwrite)", config_path.display());
                }
                if let Some(parent) = config_path.parent() {
                    std::fs::create_dir_all(parent).with_context(|| format!("creating {}", parent.display()))?;
                }
                let body = format!("# Kratos configuration — every key with its default value.\n# Secrets are never stored here; set them in the environment or a sibling .env file.\n\n{}", toml::to_string_pretty(&KratosConfig::default())?);
                std::fs::write(&config_path, body).with_context(|| format!("writing {}", config_path.display()))?;
                println!("wrote {}", config_path.display());
            }
        },
        Command::Mcp(args) => {
            if args.print_config {
                let exe = std::env::current_exe().map(|p| p.display().to_string()).unwrap_or_else(|_| "kratos".to_string());
                println!("{}", serde_json::to_string_pretty(&kratos_mcp::client_config(&exe))?);
                return Ok(());
            }
            let bridge = make_bridge(&cfg, &config_path)?;
            eprintln!("[kratos] MCP server ready on stdio ({} capabilities, safety mode {:?})", kratos_actions::CAPABILITIES.len(), bridge.gate().mode());
            let stdin = io::stdin();
            let stdout = io::stdout();
            kratos_mcp::serve(bridge.as_ref(), stdin.lock(), stdout.lock()).context("MCP stdio loop failed")?;
        }
        Command::Voice { action } => match action {
            VoiceAction::Devices => {
                println!("INPUT");
                match kratos_voice::audio::list_input_devices() {
                    Ok(list) if list.is_empty() => println!("  (none detected)"),
                    Ok(list) => {
                        for d in list {
                            println!("  {}{}  {} Hz · {} ch", if d.is_default { "* " } else { "  " }, d.name, d.sample_rate, d.channels);
                        }
                    }
                    Err(err) => println!("  error: {err}"),
                }
                println!("OUTPUT");
                match kratos_voice::audio::list_output_devices() {
                    Ok(list) if list.is_empty() => println!("  (none detected)"),
                    Ok(list) => {
                        for d in list {
                            println!("  {}{}  {} Hz · {} ch", if d.is_default { "* " } else { "  " }, d.name, d.sample_rate, d.channels);
                        }
                    }
                    Err(err) => println!("  error: {err}"),
                }
                let _ = io::stdout().flush();
            }
            VoiceAction::Route => {
                let secrets = Secrets::from_env().with_env_file(&KratosConfig::config_dir_for(&config_path).join(".env"));
                let key = secrets.get(&cfg.voice.gemini_key_env);
                let local = if cfg.voice.whisper_url.trim().is_empty() { None } else { Some(cfg.voice.whisper_url.as_str()) };
                let route = kratos_voice::choose_route(key, &cfg.voice.gemini_model, &cfg.voice.edge_tts_voice, local, cfg.voice.enabled);
                println!("{}", match route {
                    kratos_voice::VoiceRoute::GeminiLive { model, voice } => format!("gemini_live · model {model} · voice {voice}"),
                    kratos_voice::VoiceRoute::LocalStt { url } => format!("local_stt · {url} + native TTS"),
                    kratos_voice::VoiceRoute::Unavailable { reason } => format!("unavailable · {reason}"),
                });
            }
        },
    }
    Ok(())
}

fn setup_label(state: kratos_actions::SetupState) -> &'static str {
    match state {
        kratos_actions::SetupState::Local => "local",
        kratos_actions::SetupState::NeedsSetup => "needs setup",
        kratos_actions::SetupState::Hardware => "hardware",
    }
}
