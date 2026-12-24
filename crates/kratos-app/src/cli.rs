//! Command-line surface of `kratos.exe`.
//!
//! A bare `kratos` (double-click, Start menu, sign-in entry) opens the HUD;
//! every subcommand is a console tool that prints and exits. Parsing lives in
//! its own module so the grammar is unit-tested with `try_parse_from`.

use crate::platform::ConsoleRole;
use clap::{Args, Parser, Subcommand};
use kratos_core::AssistantMode;
use std::path::PathBuf;

#[derive(Parser, Debug)]
#[command(
    name = "kratos",
    version,
    about = "KRATOS — a native J.A.R.V.I.S.-class assistant for Windows 11 with a Stark × Liquid Glass HUD",
    long_about = "Run `kratos` with no arguments (or double-click kratos.exe) to open the HUD.\nEvery subcommand below is a console tool that prints its result and exits.\nOn Windows, type `kratos` (or `kratos.com`) in a terminal: the console launcher waits for the GUI-subsystem kratos.exe and passes its exit code on.",
    propagate_version = true
)]
pub struct Cli {
    /// Path to kratos.toml (defaults to $KRATOS_CONFIG or the per-user config path)
    #[arg(long, global = true, value_name = "FILE")]
    pub config: Option<PathBuf>,
    /// Verbose logging (debug level; mirrored to stderr for console commands)
    #[arg(long, short = 'v', global = true)]
    pub verbose: bool,
    /// Launched by Windows at sign-in (Start with Windows): start quietly, then wake up and brief
    #[arg(long, global = true)]
    pub startup: bool,
    /// Started by the full-access task (administrator); set by KRATOS itself
    #[arg(long, global = true, hide = true)]
    pub elevated: bool,
    #[command(subcommand)]
    pub command: Option<Command>,
}

impl Cli {
    /// True when this invocation opens the HUD (no subcommand, or `run`).
    pub fn opens_hud(&self) -> bool {
        matches!(self.command, None | Some(Command::Run(_)))
    }

    /// True for the MCP stdio server, whose stdout is reserved for protocol frames.
    pub fn is_mcp_server(&self) -> bool {
        matches!(&self.command, Some(Command::Mcp(args)) if !args.print_config)
    }

    /// How this invocation uses the console (see `platform::prepare_console`).
    pub fn console_role(&self) -> ConsoleRole {
        if self.opens_hud() {
            ConsoleRole::Gui
        } else if self.is_mcp_server() {
            ConsoleRole::StdioServer
        } else {
            ConsoleRole::Cli
        }
    }
}

#[derive(Subcommand, Debug)]
pub enum Command {
    /// Open the native wgpu HUD (the default when no subcommand is given)
    Run(RunArgs),
    /// Check configuration, memory, brains, voice, credentials and platform readiness
    Doctor(JsonFlag),
    /// Measure memory, embedding, capability and telemetry latency
    Bench(BenchArgs),
    /// List the 53 native capabilities
    Capabilities(CapabilitiesArgs),
    /// Inspect or create the configuration file
    Config {
        #[command(subcommand)]
        action: ConfigAction,
    },
    /// Run the KRATOS MCP server on stdio
    Mcp(McpArgs),
    /// Voice utilities: devices, routing, speech and a single listening turn
    Voice {
        #[command(subcommand)]
        action: VoiceAction,
    },
    /// Send one directive to the agent and print its reply and actions
    Ask(AskArgs),
    /// Invoke one capability directly with JSON arguments
    Invoke(InvokeArgs),
    /// Compose the situation briefing (time, weather, vitals, reminders)
    Brief(BriefArgs),
    /// Prometheus WebAssembly plugins
    Plugins {
        #[command(subcommand)]
        action: PluginAction,
    },
    /// Store, read or remove a credential in the per-user DPAPI vault
    Secret {
        #[command(subcommand)]
        action: SecretAction,
    },
    /// Register or remove the Start-with-Windows entry (`kratos --startup`)
    Startup {
        #[command(subcommand)]
        action: StartupAction,
    },
    /// Render one HUD frame offscreen to a PNG
    Snapshot(SnapshotArgs),
    /// Full access: run KRATOS as administrator so admin windows never block it (on, off, status)
    FullAccess {
        /// on, off or status
        #[arg(default_value = "status")]
        action: String,
        /// The account that asked, when KRATOS elevated itself for this
        #[arg(long = "for", hide = true, value_name = "SID")]
        account: Option<String>,
    },
    /// Developer diagnostic: one short live voice session with the stored key (no microphone, no
    /// action). Each run uses up one of the day's free sessions
    #[command(hide = true)]
    LiveCheck {
        /// Only this live model (default: the usual order until one answers)
        #[arg(long)]
        model: Option<String>,
        /// Say this sentence in the PC's own voice and write down the answer
        #[arg(long)]
        say: Option<String>,
        /// A JPEG to show with the result of each tool call
        #[arg(long, requires = "say", value_name = "FILE")]
        picture: Option<PathBuf>,
        /// Then wake the model with this JPEG, as the screen watch does
        #[arg(long, requires = "say", value_name = "FILE")]
        wake: Option<PathBuf>,
        /// And show this JPEG once the model has pressed a key
        #[arg(long, requires = "wake", value_name = "FILE")]
        after: Option<PathBuf>,
    },
    /// Release a hard stop latched by double-Esc or STOP in any KRATOS process of this session
    Resume,
    /// The KRATOS cursor theme (`[orb] system_cursor`)
    Cursor {
        #[command(subcommand)]
        action: CursorAction,
    },
    /// UI Automation grounding: print what KRATOS sees in the foreground window
    Ui {
        #[command(subcommand)]
        action: UiCommand,
    },
}

#[derive(Subcommand, Debug, PartialEq, Eq)]
pub enum UiCommand {
    /// After a delay (switch to the window meanwhile), print the numbered element list of the foreground window
    Dump {
        /// Seconds to wait before reading
        #[arg(long, default_value_t = 3, value_parser = clap::value_parser!(u64).range(0..=60))]
        delay: u64,
        /// Most elements to list
        #[arg(long, default_value_t = 150, value_parser = clap::value_parser!(u64).range(10..=400))]
        max: u64,
        /// Print the snapshot as JSON
        #[arg(long)]
        json: bool,
    },
}

#[derive(Args, Debug, Default)]
pub struct RunArgs {
    /// Initial HUD mode: idle, listening, thinking, executing, speaking or halted
    #[arg(long, default_value = "idle", value_parser = parse_mode)]
    pub mode: AssistantMode,
    /// Start with the HUD minimized to the taskbar (used by the sign-in startup entry)
    #[arg(long)]
    pub minimized: bool,
}

#[derive(Args, Debug)]
pub struct JsonFlag {
    /// Print machine-readable JSON
    #[arg(long)]
    pub json: bool,
}

#[derive(Args, Debug)]
pub struct BenchArgs {
    /// Print machine-readable JSON
    #[arg(long)]
    pub json: bool,
    /// Number of synthetic memories to store before searching (50..=20000)
    #[arg(long, default_value_t = 2000)]
    pub entries: usize,
}

#[derive(Args, Debug)]
pub struct CapabilitiesArgs {
    /// Print the registry as JSON
    #[arg(long, conflicts_with = "preview_js")]
    pub json: bool,
    /// Print the CAPABILITIES block used by preview/app.js
    #[arg(long)]
    pub preview_js: bool,
}

#[derive(Args, Debug)]
pub struct McpArgs {
    /// Print a ready-to-paste MCP client configuration and exit
    #[arg(long)]
    pub print_config: bool,
}

#[derive(Subcommand, Debug)]
pub enum ConfigAction {
    /// Print the effective configuration as TOML
    Show,
    /// Print the config path that would be used
    Path,
    /// Write kratos.toml with every section and its default value
    Init {
        /// Overwrite an existing file
        #[arg(long)]
        force: bool,
    },
}

#[derive(Subcommand, Debug)]
pub enum VoiceAction {
    /// List capture and playback devices
    Devices,
    /// Show which voice route this configuration selects
    Route,
    /// Speak text through the voice engine (TTS + J.A.R.V.I.S. DSP)
    Say {
        /// Text to speak
        #[arg(required = true, num_args = 1..)]
        text: Vec<String>,
    },
    /// Open the microphone for one turn and print the conversation
    Listen {
        /// Give up after this many seconds
        #[arg(long, default_value_t = 45)]
        seconds: u64,
    },
    /// Developer diagnostic: one scripted Gemini Live session (no microphone, no real action)
    #[command(hide = true)]
    Probe(ProbeArgs),
}

#[derive(Args, Debug)]
pub struct ProbeArgs {
    /// List the models this key can use and exit
    #[arg(long)]
    pub models: bool,
    /// Live model (default: the configured one)
    #[arg(long)]
    pub model: Option<String>,
    /// A user turn (repeatable)
    #[arg(long)]
    pub say: Vec<String>,
    /// content, realtime or audio
    #[arg(long, default_value = "content")]
    pub input: String,
    /// While a call is pending: nothing, silence, end, content or realtime
    #[arg(long, default_value = "nothing")]
    pub during: String,
    /// Tool answer id: right, unknown or twice
    #[arg(long, default_value = "right")]
    pub answer: String,
    #[arg(long, default_value_t = 1500)]
    pub tool_ms: u64,
    #[arg(long)]
    pub ping: bool,
    /// Stream silence all the time, like an open microphone
    #[arg(long)]
    pub open_mic: bool,
    /// Declare the real tools (their calls are still answered with a canned result)
    #[arg(long)]
    pub real_tools: bool,
    /// Set `behavior` on every declared tool (BLOCKING or NON_BLOCKING)
    #[arg(long)]
    pub behavior: Option<String>,
    /// System prompt text, or @file
    #[arg(long)]
    pub prompt: Option<String>,
    /// JSON merged into the setup message
    #[arg(long, default_value = "{}")]
    pub patch: String,
    /// Open a second session on the first one's resumption handle and ask what was said
    #[arg(long)]
    pub resume: bool,
    #[arg(long, default_value_t = 60)]
    pub limit: u64,
}

#[derive(Args, Debug)]
pub struct AskArgs {
    /// The directive, e.g. `kratos ask open spotify and set volume to 30`
    #[arg(required = true, num_args = 1..)]
    pub text: Vec<String>,
    /// Print the reply as JSON
    #[arg(long)]
    pub json: bool,
}

impl AskArgs {
    pub fn directive(&self) -> String {
        self.text.join(" ").trim().to_string()
    }
}

#[derive(Args, Debug)]
pub struct InvokeArgs {
    /// Capability id (see `kratos capabilities`)
    pub capability: String,
    /// Arguments as a JSON object, e.g. '{"op":"set","percent":30}'
    #[arg(long, value_name = "JSON", default_value = "{}")]
    pub args: String,
    /// Allow a destructive operation: print what it will do and ask y/N first
    #[arg(long)]
    pub confirm: bool,
    /// Print the outcome as JSON
    #[arg(long)]
    pub json: bool,
}

#[derive(Args, Debug)]
pub struct BriefArgs {
    /// Speak the briefing through the voice engine
    #[arg(long)]
    pub speak: bool,
    /// Skip the weather lookup (no network)
    #[arg(long)]
    pub no_weather: bool,
}

#[derive(Subcommand, Debug)]
pub enum PluginAction {
    /// List the sandboxed plugins in the plugin directory
    List,
    /// Run a string-ABI plugin on an input string
    Run {
        /// Plugin name (file stem in the plugin directory)
        name: String,
        /// Input text (words are joined with spaces)
        #[arg(num_args = 0..)]
        input: Vec<String>,
    },
}

#[derive(Subcommand, Debug)]
pub enum SecretAction {
    /// Store a value (read from stdin without echo when it is a terminal)
    Set {
        /// Credential name, e.g. GEMINI_API_KEY
        name: String,
    },
    /// Show whether a value is stored (masked unless --reveal)
    Get {
        name: String,
        /// Print the full value
        #[arg(long)]
        reveal: bool,
    },
    /// Delete a stored value
    Remove { name: String },
}

#[derive(Subcommand, Debug, PartialEq, Eq)]
pub enum CursorAction {
    /// Put the standard Windows cursors back (after a crash or a forced kill left the KRATOS cursors on)
    Restore,
}

#[derive(Subcommand, Debug, PartialEq, Eq)]
pub enum StartupAction {
    /// Start KRATOS quietly when you sign in (`kratos --startup`)
    Enable,
    /// Remove the sign-in entry
    Disable,
}

#[derive(Args, Debug)]
pub struct SnapshotArgs {
    /// Output PNG path
    #[arg(long, value_name = "FILE")]
    pub out: PathBuf,
    #[arg(long, default_value_t = 1600, value_parser = clap::value_parser!(u32).range(64..=8192))]
    pub width: u32,
    #[arg(long, default_value_t = 900, value_parser = clap::value_parser!(u32).range(64..=8192))]
    pub height: u32,
    /// Mode to render: idle, listening, thinking, executing, speaking or halted
    #[arg(long, default_value = "executing", value_parser = parse_mode)]
    pub mode: AssistantMode,
    /// Capture with Settings open
    #[arg(long)]
    pub settings: bool,
    /// Open Settings on one section: general, voice, brain, accounts, connectors, memory, routines, phone, privacy, appearance or about
    #[arg(long, value_name = "NAME")]
    pub sheet: Option<String>,
    /// Render with a transparent window over a neutral wallpaper (shows what bleeds through)
    #[arg(long)]
    pub transparent: bool,
}

/// Parse a HUD mode name (`idle`, `listening`, `thinking`, `executing`, `speaking`, `halted`).
pub fn parse_mode(name: &str) -> Result<AssistantMode, String> {
    AssistantMode::parse(name)
        .ok_or_else(|| format!("unknown mode `{name}` (expected idle, listening, thinking, executing, speaking or halted)"))
}

/// Credential names accepted by `kratos secret`: letters, digits and `_ - . :`.
pub fn valid_secret_name(name: &str) -> bool {
    !name.is_empty() && name.len() <= 128 && name.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.' | ':'))
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::CommandFactory;

    fn parse(args: &[&str]) -> Cli {
        Cli::try_parse_from(args).unwrap_or_else(|e| panic!("{args:?} failed to parse: {e}"))
    }

    #[test]
    fn grammar_is_consistent() {
        Cli::command().debug_assert();
    }

    #[test]
    fn resume_is_a_console_command() {
        let cli = parse(&["kratos", "resume"]);
        assert!(matches!(cli.command, Some(Command::Resume)));
        assert!(!cli.opens_hud() && !cli.is_mcp_server());
    }

    #[test]
    fn bare_invocation_opens_the_hud() {
        let cli = parse(&["kratos"]);
        assert!(cli.command.is_none());
        assert!(cli.opens_hud());
        assert!(!cli.is_mcp_server());
    }

    #[test]
    fn run_accepts_mode_and_minimized() {
        let cli = parse(&["kratos", "run", "--mode", "LISTENING", "--minimized"]);
        match cli.command {
            Some(Command::Run(ref r)) => {
                assert_eq!(r.mode, AssistantMode::Listening);
                assert!(r.minimized);
            }
            ref other => panic!("unexpected {other:?}"),
        }
        assert!(cli.opens_hud());
        let default = parse(&["kratos", "run"]);
        assert!(matches!(default.command, Some(Command::Run(RunArgs { mode: AssistantMode::Idle, minimized: false }))));
        assert!(Cli::try_parse_from(["kratos", "run", "--mode", "dancing"]).is_err());
        assert!(Cli::try_parse_from(["kratos", "run", "--mode"]).is_err());
    }

    #[test]
    fn global_flags_work_before_and_after_the_subcommand() {
        let before = parse(&["kratos", "--config", "C:/k/kratos.toml", "-v", "doctor", "--json"]);
        assert_eq!(before.config.as_deref(), Some(std::path::Path::new("C:/k/kratos.toml")));
        assert!(before.verbose);
        assert!(matches!(before.command, Some(Command::Doctor(JsonFlag { json: true }))));
        let after = parse(&["kratos", "doctor", "--config", "x.toml"]);
        assert_eq!(after.config.as_deref(), Some(std::path::Path::new("x.toml")));
        assert!(!after.opens_hud());
    }

    #[test]
    fn ask_collects_words_and_accepts_json_anywhere() {
        for args in [["kratos", "ask", "--json", "status", "report"], ["kratos", "ask", "status", "report", "--json"]] {
            match parse(&args).command {
                Some(Command::Ask(a)) => {
                    assert!(a.json);
                    assert_eq!(a.directive(), "status report");
                }
                other => panic!("unexpected {other:?}"),
            }
        }
        assert!(Cli::try_parse_from(["kratos", "ask"]).is_err(), "a directive is required");
        match parse(&["kratos", "ask", "--", "-5", "degrees?"]).command {
            Some(Command::Ask(a)) => assert_eq!(a.directive(), "-5 degrees?"),
            other => panic!("unexpected {other:?}"),
        }
    }

    #[test]
    fn invoke_takes_json_args_and_confirm() {
        match parse(&["kratos", "invoke", "audio_matrix", "--args", r#"{"op":"set","percent":30}"#, "--confirm"]).command {
            Some(Command::Invoke(i)) => {
                assert_eq!(i.capability, "audio_matrix");
                assert!(i.confirm);
                assert!(!i.json);
                assert_eq!(serde_json::from_str::<serde_json::Value>(&i.args).unwrap()["percent"], 30);
            }
            other => panic!("unexpected {other:?}"),
        }
        match parse(&["kratos", "invoke", "system_monitor"]).command {
            Some(Command::Invoke(i)) => assert_eq!(i.args, "{}"),
            other => panic!("unexpected {other:?}"),
        }
    }

    #[test]
    fn capability_listing_flags_conflict() {
        assert!(matches!(
            parse(&["kratos", "capabilities", "--preview-js"]).command,
            Some(Command::Capabilities(CapabilitiesArgs { preview_js: true, json: false }))
        ));
        assert!(Cli::try_parse_from(["kratos", "capabilities", "--json", "--preview-js"]).is_err());
    }

    #[test]
    fn voice_plugins_secret_startup_and_snapshot_parse() {
        match parse(&["kratos", "voice", "say", "systems", "online"]).command {
            Some(Command::Voice { action: VoiceAction::Say { text } }) => assert_eq!(text.join(" "), "systems online"),
            other => panic!("unexpected {other:?}"),
        }
        assert!(matches!(
            parse(&["kratos", "voice", "listen"]).command,
            Some(Command::Voice { action: VoiceAction::Listen { seconds: 45 } })
        ));
        match parse(&["kratos", "plugins", "run", "rot13", "hello", "world"]).command {
            Some(Command::Plugins { action: PluginAction::Run { name, input } }) => {
                assert_eq!(name, "rot13");
                assert_eq!(input.join(" "), "hello world");
            }
            other => panic!("unexpected {other:?}"),
        }
        assert!(matches!(parse(&["kratos", "plugins", "run", "fib"]).command, Some(Command::Plugins { action: PluginAction::Run { .. } })));
        assert!(matches!(
            parse(&["kratos", "secret", "set", "GEMINI_API_KEY"]).command,
            Some(Command::Secret { action: SecretAction::Set { .. } })
        ));
        assert!(matches!(
            parse(&["kratos", "secret", "get", "X", "--reveal"]).command,
            Some(Command::Secret { action: SecretAction::Get { reveal: true, .. } })
        ));
        assert!(matches!(parse(&["kratos", "startup", "enable"]).command, Some(Command::Startup { action: StartupAction::Enable })));
        match parse(&["kratos", "snapshot", "--out", "hud.png", "--width", "800", "--height", "450", "--mode", "halted"]).command {
            Some(Command::Snapshot(s)) => {
                assert_eq!((s.width, s.height, s.mode), (800, 450, AssistantMode::Halted));
                assert_eq!(s.out, PathBuf::from("hud.png"));
            }
            other => panic!("unexpected {other:?}"),
        }
        assert!(Cli::try_parse_from(["kratos", "snapshot"]).is_err(), "--out is required");
        assert!(Cli::try_parse_from(["kratos", "snapshot", "--out", "x.png", "--width", "10"]).is_err(), "width is range checked");
    }

    #[test]
    fn mcp_server_is_detected_but_print_config_is_a_normal_command() {
        assert!(parse(&["kratos", "mcp"]).is_mcp_server());
        assert!(!parse(&["kratos", "mcp", "--print-config"]).is_mcp_server());
    }

    #[test]
    fn cursor_restore_is_a_console_command() {
        let cli = parse(&["kratos", "cursor", "restore"]);
        assert!(matches!(cli.command, Some(Command::Cursor { action: CursorAction::Restore })));
        assert_eq!(
            parse(&["kratos", "ui", "dump", "--delay", "0"])
                .command
                .map(|c| matches!(c, Command::Ui { action: UiCommand::Dump { delay: 0, max: 150, json: false } })),
            Some(true)
        );
        assert!(Cli::try_parse_from(["kratos", "ui", "dump", "--delay", "99"]).is_err(), "delay is range checked");
        assert_eq!(cli.console_role(), ConsoleRole::Cli);
        let with_globals = parse(&["kratos", "-v", "cursor", "restore", "--config", "k.toml"]);
        assert!(matches!(with_globals.command, Some(Command::Cursor { action: CursorAction::Restore })));
        assert!(with_globals.verbose);
        assert!(Cli::try_parse_from(["kratos", "cursor"]).is_err(), "an action is required");
        assert!(Cli::try_parse_from(["kratos", "cursor", "apply"]).is_err());
        assert!(Cli::try_parse_from(["kratos", "cursor", "restore", "now"]).is_err());
    }

    #[test]
    fn console_roles_follow_the_command() {
        for (args, role) in [
            (vec!["kratos"], ConsoleRole::Gui),
            (vec!["kratos", "run", "--minimized"], ConsoleRole::Gui),
            (vec!["kratos", "--startup"], ConsoleRole::Gui),
            (vec!["kratos", "--config", "k.toml", "-v"], ConsoleRole::Gui),
            (vec!["kratos", "mcp"], ConsoleRole::StdioServer),
            (vec!["kratos", "mcp", "--print-config"], ConsoleRole::Cli),
            (vec!["kratos", "doctor", "--json"], ConsoleRole::Cli),
            (vec!["kratos", "snapshot", "--out", "x.png"], ConsoleRole::Cli),
            (vec!["kratos", "resume"], ConsoleRole::Cli),
            (vec!["kratos", "cursor", "restore"], ConsoleRole::Cli),
        ] {
            assert_eq!(parse(&args).console_role(), role, "{args:?}");
        }
    }

    #[test]
    fn startup_flag_opens_the_hud() {
        let cli = parse(&["kratos", "--startup"]);
        assert!(cli.startup && cli.opens_hud());
        assert!(parse(&["kratos", "run", "--startup"]).startup);
        assert!(!parse(&["kratos"]).startup);
    }

    #[test]
    fn unknown_commands_and_modes_are_rejected() {
        assert!(Cli::try_parse_from(["kratos", "bogus"]).is_err());
        assert_eq!(parse_mode("Speaking"), Ok(AssistantMode::Speaking));
        assert!(parse_mode("dancing").unwrap_err().contains("expected idle"));
    }

    #[test]
    fn secret_names_are_restricted() {
        assert!(valid_secret_name("GEMINI_API_KEY"));
        assert!(valid_secret_name("Kratos:api-key"));
        assert!(!valid_secret_name(""));
        assert!(!valid_secret_name("bad name"));
        assert!(!valid_secret_name("../etc"));
        assert!(!valid_secret_name(&"x".repeat(200)));
    }
}
