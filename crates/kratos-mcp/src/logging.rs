//! MCP logging (`logging/setLevel`, `notifications/message`) and the token
//! buckets that rate-limit log notifications and tool invocations.

use serde_json::Value;
use std::time::{Duration, Instant};

/// RFC 5424 severities, least to most severe.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum LogLevel {
    Debug,
    Info,
    Notice,
    Warning,
    Error,
    Critical,
    Alert,
    Emergency,
}

impl LogLevel {
    pub const ALL: [LogLevel; 8] =
        [Self::Debug, Self::Info, Self::Notice, Self::Warning, Self::Error, Self::Critical, Self::Alert, Self::Emergency];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Debug => "debug",
            Self::Info => "info",
            Self::Notice => "notice",
            Self::Warning => "warning",
            Self::Error => "error",
            Self::Critical => "critical",
            Self::Alert => "alert",
            Self::Emergency => "emergency",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        let t = text.trim().to_ascii_lowercase();
        Self::ALL.into_iter().find(|l| l.as_str() == t)
    }

    pub fn names() -> Vec<&'static str> {
        Self::ALL.iter().map(|l| l.as_str()).collect()
    }
}

/// One structured log record destined for `notifications/message`.
#[derive(Debug, Clone, PartialEq)]
pub struct LogEvent {
    pub level: LogLevel,
    pub logger: &'static str,
    pub data: Value,
}

impl LogEvent {
    pub fn new(level: LogLevel, logger: &'static str, data: Value) -> Self {
        Self { level, logger, data }
    }

    /// Mirrors the record into the process log (file/stderr — never stdout).
    pub fn trace(&self) {
        match self.level {
            LogLevel::Debug => {
                tracing::debug!(target: "kratos_mcp", logger = self.logger, data = %self.data, "mcp")
            }
            LogLevel::Info | LogLevel::Notice => {
                tracing::info!(target: "kratos_mcp", logger = self.logger, data = %self.data, "mcp")
            }
            LogLevel::Warning => {
                tracing::warn!(target: "kratos_mcp", logger = self.logger, data = %self.data, "mcp")
            }
            _ => {
                tracing::error!(target: "kratos_mcp", logger = self.logger, data = %self.data, "mcp")
            }
        }
    }
}

/// Classic token bucket; `now` is injected so tests are deterministic.
#[derive(Debug, Clone)]
pub struct TokenBucket {
    capacity: f64,
    tokens: f64,
    refill_per_sec: f64,
    last: Instant,
}

impl TokenBucket {
    pub fn new(capacity: f64, refill_per_sec: f64) -> Self {
        let capacity = capacity.max(1.0);
        Self { capacity, tokens: capacity, refill_per_sec: refill_per_sec.max(0.0), last: Instant::now() }
    }

    /// Takes one token, or reports how long until one is available
    /// (`Duration::MAX` when the bucket never refills).
    pub fn try_take(&mut self, now: Instant) -> Result<(), Duration> {
        let elapsed = now.saturating_duration_since(self.last).as_secs_f64();
        self.last = now;
        self.tokens = (self.tokens + elapsed * self.refill_per_sec).min(self.capacity);
        if self.tokens >= 1.0 {
            self.tokens -= 1.0;
            return Ok(());
        }
        if self.refill_per_sec <= 0.0 {
            return Err(Duration::MAX);
        }
        Err(Duration::from_secs_f64((1.0 - self.tokens) / self.refill_per_sec))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn levels_parse_and_order() {
        assert_eq!(LogLevel::parse("WARNING"), Some(LogLevel::Warning));
        assert_eq!(LogLevel::parse("verbose"), None);
        assert!(LogLevel::Error > LogLevel::Warning);
        assert_eq!(LogLevel::names().len(), 8);
    }

    #[test]
    fn bucket_limits_bursts_and_refills() {
        let start = Instant::now();
        let mut b = TokenBucket::new(2.0, 1.0);
        assert!(b.try_take(start).is_ok());
        assert!(b.try_take(start).is_ok());
        let wait = b.try_take(start).unwrap_err();
        assert!(wait > Duration::from_millis(900) && wait <= Duration::from_secs(1));
        assert!(b.try_take(start + Duration::from_millis(1100)).is_ok());
    }

    #[test]
    fn bucket_without_refill_reports_max() {
        let now = Instant::now();
        let mut b = TokenBucket::new(1.0, 0.0);
        assert!(b.try_take(now).is_ok());
        assert_eq!(b.try_take(now).unwrap_err(), Duration::MAX);
    }
}
