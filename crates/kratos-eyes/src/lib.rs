//! What KRATOS sees while it works: the platform-neutral half.
//!
//! Everything here is pure and unit tested: what counts as a change
//! ([`tiles`]), shrinking and encoding a picture ([`pixels`]) and what must
//! never be shown ([`privacy`]). The Win32 capture lives in the app; pictures
//! exist only in memory and no function here logs or stores one.

pub mod pixels;
pub mod privacy;
pub mod tiles;

pub use privacy::{look_command, screen_windows, sensitive, LookCommand, PrivacyRules, Screened, Shown, Why, WindowFacts};
pub use tiles::TileGrid;

/// A borrowed top-down 32-bit BGRA picture.
#[derive(Debug, Clone, Copy)]
pub struct Bgra<'a> {
    pub data: &'a [u8],
    pub width: u32,
    pub height: u32,
}

impl Bgra<'_> {
    /// The buffer holds at least `width * height` pixels and is not empty.
    pub fn is_valid(&self) -> bool {
        self.width > 0 && self.height > 0 && self.data.len() >= self.width as usize * self.height as usize * 4
    }
}
