//! Real ETAs: how long this took on this PC before, or nothing at all.

/// Comparable runs needed before anything is said.
pub const MIN_RUNS: usize = 3;
/// Runs remembered per kind of task (the newest).
pub const KEEP: usize = 12;
/// Shorter tasks finish before an estimate would help.
pub const LONG_MS: u64 = 8_000;
/// The widest slowest-to-fastest ratio still worth quoting.
const SPREAD: f64 = 2.0;

pub fn record(history: &mut Vec<u64>, ms: u64) {
    history.push(ms);
    let excess = history.len().saturating_sub(KEEP);
    history.drain(..excess);
}

/// The typical duration, only when there are enough runs that agree and the
/// task is long. With five or more runs the fastest and slowest are set aside.
pub fn typical_ms(history: &[u64]) -> Option<u64> {
    if history.len() < MIN_RUNS {
        return None;
    }
    let mut sorted = history.to_vec();
    sorted.sort_unstable();
    let core = if sorted.len() >= 5 { &sorted[1..sorted.len() - 1] } else { &sorted[..] };
    let (fast, slow) = (*core.first()?, *core.last()?);
    let median = sorted[sorted.len() / 2];
    (median >= LONG_MS && fast > 0 && slow as f64 / fast as f64 <= SPREAD).then_some(median)
}

/// "about 40 s, usually": rounded so it never sounds more exact than it is.
pub fn phrase(ms: u64) -> String {
    let secs = (ms + 500) / 1000;
    match secs {
        0..=57 => format!("about {} s, usually", ((secs + 2) / 5 * 5).max(5)),
        58..=89 => "about a minute, usually".to_string(),
        _ => format!("about {} min, usually", (secs + 30) / 60),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn needs_three_agreeing_long_runs() {
        assert_eq!(typical_ms(&[40_000, 41_000]), None, "two runs are not a habit");
        assert_eq!(typical_ms(&[40_000, 41_000, 38_000]), Some(40_000));
        assert_eq!(typical_ms(&[10_000, 40_000, 90_000]), None, "all over the place");
        assert_eq!(typical_ms(&[900, 950, 1_000]), None, "too short to mention");
        assert_eq!(typical_ms(&[0, 0, 0]), None);
    }

    #[test]
    fn one_outlier_is_set_aside_once_there_are_five() {
        assert_eq!(typical_ms(&[40_000, 41_000, 39_000, 300_000, 42_000]), Some(41_000));
        assert_eq!(typical_ms(&[40_000, 41_000, 39_000, 300_000]), None, "not yet with four");
    }

    #[test]
    fn history_keeps_the_newest() {
        let mut h = Vec::new();
        for i in 0..40 {
            record(&mut h, i);
        }
        assert_eq!((h.len(), h[0], h[KEEP - 1]), (KEEP, 28, 39));
    }

    #[test]
    fn phrases_are_round() {
        assert_eq!(phrase(8_200), "about 10 s, usually");
        assert_eq!(phrase(41_000), "about 40 s, usually");
        assert_eq!(phrase(70_000), "about a minute, usually");
        assert_eq!(phrase(200_000), "about 3 min, usually");
    }
}
