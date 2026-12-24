//! What the live pill beside the desktop orb says (UI-SPEC 2.8). The HUD
//! fills a [`PillInfo`] from real state and hands it to
//! [`super::OrbOverlay::set_pill`]; the overlay words, places and draws it.

#![allow(dead_code)] // contract: the wings layer fills these in

/// The assistant's state as the pill names it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PillState {
    /// Standby: no pill (tooltip "Ready").
    #[default]
    Idle,
    Listening,
    Thinking,
    /// Carrying out a step; [`PillInfo::step`] names it.
    Working,
    Speaking,
    /// Waiting for approval; [`PillInfo::step`] says what will happen.
    NeedsYou,
    /// The owner took the mouse or keyboard back.
    Paused,
    /// Hard stop.
    Stopped,
    Offline,
    Locked,
    /// A task just finished.
    Done,
}

/// Everything the pill needs. Unchanged values cost nothing.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PillInfo {
    pub state: PillState,
    /// Working: the current step ("Opening Chrome"). Needs you: the action's
    /// one-line summary. Never invented: `None` when there is none.
    pub step: Option<String>,
    /// A screen capture is in progress: the pill adds an eye mark.
    pub looking: bool,
    /// Screen rectangle (physical px, `[left, top, right, bottom]`) of the
    /// control being used: the pill moves to the other side within 48 px of it.
    pub avoid: Option<[i32; 4]>,
}

impl PillInfo {
    /// The pill's headline; `None` hides the pill.
    pub fn text(&self) -> Option<String> {
        let word = match self.state {
            PillState::Idle => return self.looking.then(|| "Looking at your screen".to_string()),
            PillState::Listening => "Listening",
            PillState::Thinking => "Thinking",
            PillState::Working => {
                return Some(match self.step.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                    Some(step) => format!("Working · {step}"),
                    None => "Working".to_string(),
                })
            }
            PillState::Speaking => "Speaking",
            PillState::NeedsYou => "Needs your OK",
            PillState::Paused => "You have control. Say continue.",
            PillState::Stopped => "Stopped",
            PillState::Offline => "Offline",
            PillState::Locked => "Locked",
            PillState::Done => "Done",
        };
        Some(word.to_string())
    }

    /// The second, smaller line: what an approval will do.
    pub fn detail(&self) -> Option<&str> {
        let wanted = self.state == PillState::NeedsYou;
        self.step.as_deref().map(str::trim).filter(|s| wanted && !s.is_empty())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_pill_words_follow_the_spec() {
        let mut p = PillInfo::default();
        assert_eq!(p.text(), None, "idle shows no pill");
        p.state = PillState::Working;
        assert_eq!(p.text().as_deref(), Some("Working"));
        p.step = Some("Opening Chrome".into());
        assert_eq!(p.text().as_deref(), Some("Working · Opening Chrome"));
        assert_eq!(p.detail(), None);
        p.state = PillState::NeedsYou;
        assert_eq!((p.text().as_deref(), p.detail()), (Some("Needs your OK"), Some("Opening Chrome")));
        p = PillInfo { looking: true, ..PillInfo::default() };
        assert_eq!(p.text().as_deref(), Some("Looking at your screen"));
    }
}
