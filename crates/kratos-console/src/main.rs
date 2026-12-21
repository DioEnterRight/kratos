//! `kratos.com` — the console launcher for the GUI-subsystem `kratos.exe`.
//! See the crate documentation (`src/lib.rs`) for the whole model.

fn main() {
    std::process::exit(kratos_console::launcher::run());
}
