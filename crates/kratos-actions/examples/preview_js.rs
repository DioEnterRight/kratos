//! Print the capability array mirrored in `preview/app.js`.
//!
//! `cargo run -p kratos-actions --example preview_js` (or
//! `kratos capabilities --preview-js`) and paste the output over the
//! `const CAPABILITIES = [...]` block.

fn main() {
    print!("{}", kratos_actions::registry::preview_js());
}
