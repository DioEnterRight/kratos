//! Natural pause: a spoken or toasted notice waits for a break.
//!
//! A break is a few seconds without typing or clicking, a switch to another
//! app, or the end of a full-screen app or presentation. Urgency decides the
//! longest wait; a critical notice never waits. Whatever is waiting leaves
//! together as one short message. Only the *time* since the last input is
//! used, never what was typed.

/// Quiet time that counts as a break.
pub const PAUSE_MS: u64 = 4_000;
/// After an app switch, the hands must have rested at least this long.
pub const SWITCH_SETTLE_MS: u64 = 700;
/// Notices held at once; past this the oldest, least urgent one is dropped.
const CAPACITY: usize = 16;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Urgency {
    Low,
    Normal,
    High,
    Critical,
}

impl Urgency {
    /// The longest a notice of this urgency waits for a break.
    pub fn max_wait_ms(self) -> u64 {
        match self {
            Self::Critical => 0,
            Self::High => 30_000,
            Self::Normal => 120_000,
            Self::Low => 600_000,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notice {
    pub text: String,
    pub urgency: Urgency,
    /// Wants to be spoken (still subject to silence rules at release).
    pub speak: bool,
}

/// What the machine is doing now.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Signals {
    /// Time since the last key or pointer input.
    pub idle_ms: u64,
    /// Changes whenever another app comes to the front.
    pub focus_seq: u64,
    /// A full-screen app, game or presentation owns the screen.
    pub screen_busy: bool,
    /// KRATOS is listening, thinking or speaking.
    pub voice_busy: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Break {
    Idle,
    Switched,
    ScreenFreed,
    Deadline,
}

#[derive(Debug, Clone)]
struct Held {
    notice: Notice,
    since: u64,
    focus_seq: u64,
    saw_busy: bool,
}

#[derive(Debug, Default)]
pub struct PauseGate {
    held: Vec<Held>,
}

impl PauseGate {
    pub fn len(&self) -> usize {
        self.held.len()
    }

    pub fn is_empty(&self) -> bool {
        self.held.is_empty()
    }

    /// Hold `notice` from `now_ms` on. The same words are never queued twice.
    pub fn push(&mut self, notice: Notice, now_ms: u64, focus_seq: u64) {
        if let Some(h) = self.held.iter_mut().find(|h| h.notice.text == notice.text) {
            h.notice.urgency = h.notice.urgency.max(notice.urgency);
            h.notice.speak |= notice.speak;
            return;
        }
        if self.held.len() >= CAPACITY {
            if let Some(i) = (0..self.held.len()).min_by_key(|&i| (self.held[i].notice.urgency, self.held[i].since)) {
                self.held.remove(i);
            }
        }
        self.held.push(Held { notice, since: now_ms, focus_seq, saw_busy: false });
    }

    /// Everything held, if now is a good moment (or someone cannot wait).
    pub fn poll(&mut self, now_ms: u64, s: Signals) -> Option<(Vec<Notice>, Break)> {
        if self.held.is_empty() {
            return None;
        }
        if s.screen_busy {
            self.held.iter_mut().for_each(|h| h.saw_busy = true);
        }
        let waited = |h: &Held| now_ms.saturating_sub(h.since);
        // Never talk over a conversation with KRATOS, unless it drags on
        // past twice the longest wait.
        let factor = if s.voice_busy { 2 } else { 1 };
        let overdue = self.held.iter().any(|h| waited(h) >= h.notice.urgency.max_wait_ms() * factor);
        let why = if overdue {
            Break::Deadline
        } else if s.screen_busy || s.voice_busy {
            return None;
        } else if self.held.iter().any(|h| h.saw_busy) {
            Break::ScreenFreed
        } else if s.idle_ms >= PAUSE_MS {
            Break::Idle
        } else if s.idle_ms >= SWITCH_SETTLE_MS && self.held.iter().any(|h| h.focus_seq != s.focus_seq) {
            Break::Switched
        } else {
            return None;
        };
        let mut out: Vec<Notice> = self.held.drain(..).map(|h| h.notice).collect();
        // most urgent first, arrival order within one urgency (stable sort)
        out.sort_by_key(|n| std::cmp::Reverse(n.urgency));
        Some((out, why))
    }

    /// Drop everything (shutdown, or the feature was switched off).
    pub fn drain(&mut self) -> Vec<Notice> {
        self.held.drain(..).map(|h| h.notice).collect()
    }
}

fn sentence(text: &str) -> String {
    let t = text.trim();
    if t.ends_with(['.', '?', '!', '।']) {
        t.to_string()
    } else {
        format!("{t}.")
    }
}

/// Several waiting notices become one short message.
pub fn merge(notices: &[Notice]) -> Option<Notice> {
    let first = notices.first()?;
    let mut text = sentence(&first.text);
    if let Some(second) = notices.get(1) {
        text.push_str(" Also: ");
        text.push_str(&sentence(&second.text));
    }
    if notices.len() > 2 {
        let more = notices.len() - 2;
        text.push_str(&format!(" {more} more in Activity."));
    }
    Some(Notice { text, urgency: notices.iter().map(|n| n.urgency).max().unwrap_or(first.urgency), speak: notices.iter().any(|n| n.speak) })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn n(text: &str, urgency: Urgency) -> Notice {
        Notice { text: text.into(), urgency, speak: true }
    }

    fn typing() -> Signals {
        Signals { idle_ms: 100, ..Signals::default() }
    }

    #[test]
    fn waits_while_typing_then_releases_on_a_break() {
        let mut g = PauseGate::default();
        g.push(n("Battery 18%. Plug in.", Urgency::Normal), 0, 0);
        assert!(g.poll(1_000, typing()).is_none());
        let (out, why) = g.poll(2_000, Signals { idle_ms: PAUSE_MS, ..typing() }).unwrap();
        assert_eq!((out.len(), why), (1, Break::Idle));
        assert!(g.is_empty());
        assert!(g.poll(3_000, Signals { idle_ms: PAUSE_MS, ..typing() }).is_none(), "delivered once");
    }

    #[test]
    fn an_app_switch_is_a_break_once_the_hands_rest() {
        let mut g = PauseGate::default();
        g.push(n("Disk nearly full", Urgency::Low), 0, 3);
        assert!(g.poll(100, Signals { idle_ms: 100, focus_seq: 4, ..Signals::default() }).is_none(), "still mid-click");
        let (_, why) = g.poll(900, Signals { idle_ms: 800, focus_seq: 4, ..Signals::default() }).unwrap();
        assert_eq!(why, Break::Switched);
    }

    #[test]
    fn full_screen_holds_until_it_ends_or_the_deadline() {
        let mut g = PauseGate::default();
        g.push(n("Meeting in 10 minutes", Urgency::High), 0, 0);
        let busy = Signals { idle_ms: 60_000, screen_busy: true, ..Signals::default() };
        assert!(g.poll(5_000, busy).is_none());
        let (_, why) = g.poll(6_000, Signals { idle_ms: 0, ..Signals::default() }).unwrap();
        assert_eq!(why, Break::ScreenFreed, "the call ended: now, even while typing");
        g.push(n("Meeting in 10 minutes", Urgency::High), 0, 0);
        assert_eq!(g.poll(30_000, busy).unwrap().1, Break::Deadline);
    }

    #[test]
    fn urgency_decides_the_longest_wait() {
        for (urgency, at) in [(Urgency::High, 30_000), (Urgency::Normal, 120_000), (Urgency::Low, 600_000)] {
            let mut g = PauseGate::default();
            g.push(n("x", urgency), 1_000, 0);
            assert!(g.poll(1_000 + at - 1, typing()).is_none(), "{urgency:?}");
            assert_eq!(g.poll(1_000 + at, typing()).unwrap().1, Break::Deadline, "{urgency:?}");
        }
        let mut g = PauseGate::default();
        g.push(n("Battery 8%", Urgency::Critical), 0, 0);
        assert!(g.poll(0, typing()).is_some(), "critical never waits");
    }

    #[test]
    fn it_never_talks_over_a_conversation_for_long() {
        let mut g = PauseGate::default();
        g.push(n("x", Urgency::High), 0, 0);
        let talking = Signals { idle_ms: 60_000, voice_busy: true, ..Signals::default() };
        assert!(g.poll(30_000, talking).is_none());
        assert!(g.poll(59_999, talking).is_none());
        assert!(g.poll(60_000, talking).is_some());
    }

    #[test]
    fn several_leave_together_as_one_short_message() {
        let mut g = PauseGate::default();
        g.push(n("Disk C: 6% free", Urgency::Low), 0, 0);
        g.push(n("Build finished.", Urgency::Normal), 1, 0);
        g.push(n("Meeting in 10 minutes", Urgency::High), 2, 0);
        g.push(n("Build finished.", Urgency::Normal), 3, 0);
        g.push(n("Headset 10%", Urgency::Low), 4, 0);
        assert_eq!(g.len(), 4, "the repeat was not queued");
        let (out, _) = g.poll(10, Signals { idle_ms: PAUSE_MS, ..Signals::default() }).unwrap();
        let one = merge(&out).unwrap();
        assert_eq!(one.text, "Meeting in 10 minutes. Also: Build finished. 2 more in Activity.");
        assert_eq!(one.urgency, Urgency::High);
        assert!(merge(&[]).is_none());
    }

    #[test]
    fn a_full_queue_drops_the_least_urgent() {
        let mut g = PauseGate::default();
        for i in 0..CAPACITY {
            g.push(n(&format!("low {i}"), Urgency::Low), i as u64, 0);
        }
        g.push(n("meeting", Urgency::High), 99, 0);
        assert_eq!(g.len(), CAPACITY);
        let all = g.drain();
        assert!(all.iter().any(|x| x.text == "meeting") && !all.iter().any(|x| x.text == "low 0"));
    }
}
