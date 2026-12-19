//! `kratos-console` — the console launcher shipped as `kratos.com`.
//!
//! `kratos.exe` is linked for the Windows GUI subsystem: a double-click never
//! flashes a console on any Windows version. Shells do not wait for GUI
//! programs, so `kratos doctor` typed in PowerShell would return to the prompt
//! before the report is printed. `kratos.com` is the console face of the same
//! program: a shell resolves `kratos` to it (`PATHEXT` lists `.COM` before
//! `.EXE`), it starts `kratos.exe` beside it with the same arguments and
//! inherited standard handles, ignores Ctrl+C itself (the child receives it),
//! waits, and exits with the child's exit code. Invocations that open the HUD
//! release it early through a hand-off event, so `kratos` in a terminal opens
//! the HUD and gives the prompt back.
//!
//! [`protocol`] holds the pure, unit-tested rules shared with `kratos.exe`;
//! [`launcher`] does the OS work.

pub mod launcher;
pub mod protocol;
