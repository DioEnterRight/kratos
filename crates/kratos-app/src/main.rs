// A double-click must never show a console on any Windows version, so
// kratos.exe is a GUI-subsystem program. Test harnesses keep the console.
#![cfg_attr(all(windows, not(test)), windows_subsystem = "windows")]
//! `kratos` — KRATOS, a native J.A.R.V.I.S.-class desktop assistant for
//! Windows 11 (portable core, Linux/macOS for development).
//!
//! One program, two faces:
//! * no subcommand (double-click, Start menu, sign-in entry) or `run` opens the
//!   native wgpu HUD with voice, brain, memory and the safety brakes live;
//! * every subcommand is a console tool (`doctor`, `bench`, `ask`, `invoke`,
//!   `mcp`, …) that prints and exits.
//!
//! Console model on Windows (`platform::prepare_console`): `kratos.exe` is
//! linked for the GUI subsystem, so Windows never opens a console for it.
//! Shells run `kratos.com` instead — the console launcher beside it, picked
//! first because `PATHEXT` lists `.COM` before `.EXE` — which starts
//! `kratos.exe` with the same arguments, waits and passes the exit code on.
//! Console tools attach to the launcher's (or the parent shell's) console,
//! open their own console only when Explorer started them with arguments, and
//! never replace redirected handles, so `kratos mcp` speaks JSON-RPC over the
//! pipes it was given. The HUD never touches a console and tells a waiting
//! `kratos.com` to return to the prompt.

mod bench;
mod bridge;
mod cli;
mod commands;
mod connectors_ui;
mod crash;
mod doctor;
mod firsthour;
mod fullaccess;
mod hud;
mod link;
#[allow(dead_code)] // called by hud::snapshot once the Mark II HUD lands
mod live;
mod liveprobe;
mod logging;
mod look;
mod memory;
mod phone;
mod platform;
mod proactive;
mod runtime;
mod sense;
mod speculate;
mod uia_cli;
mod voicelock;
// m5-wake: wake word, Start with Windows, morning briefing, activity log
mod activity;
mod morning;
mod startup;
mod wakeword;

use clap::Parser;
use platform::ConsoleRole;
use std::process::ExitCode;

fn main() -> ExitCode {
    // helpers an elevated KRATOS starts to give programs normal rights; they do nothing else
    if let Some(code) = kratos_connectors::rights::run_if_asked().or_else(platform::open_if_asked) {
        std::process::exit(code);
    }
    fullaccess::harden();
    let cli = match cli::Cli::try_parse() {
        Ok(cli) => cli,
        Err(err) => return usage(&err),
    };
    let role = cli.console_role();
    let session = platform::prepare_console(role);
    let gui = role == ConsoleRole::Gui;
    // A windowed run with nowhere to print explains fatal errors in a dialog.
    let interactive_gui = gui && !session.visible_output;
    crash::install_panic_hook(interactive_gui);
    // Console tools stay quiet unless --verbose; the HUD mirrors its log only
    // into a redirected stderr (the log file always has everything).
    let _log = logging::init(cli.verbose, session.visible_output && (gui || cli.verbose));
    tracing::info!(
        version = env!("CARGO_PKG_VERSION"),
        target = platform::target_label(),
        ?role,
        via_launcher = session.via_launcher,
        own_console = session.allocated,
        "kratos starting"
    );
    let code = match commands::execute(cli) {
        Ok(code) => code,
        Err(err) => {
            commands::report_fatal(&err, interactive_gui);
            ExitCode::FAILURE
        }
    };
    platform::finish_console(&session);
    code
}

/// `--help`, `--version` and usage errors are console output: print them
/// where a console tool would, with clap's exit status (0 or 2).
fn usage(err: &clap::Error) -> ExitCode {
    let session = platform::prepare_console(ConsoleRole::Cli);
    let _ = err.print();
    platform::finish_console(&session);
    ExitCode::from(u8::try_from(err.exit_code()).unwrap_or(2))
}
