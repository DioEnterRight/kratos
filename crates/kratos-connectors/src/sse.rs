//! Incremental `text/event-stream` parser (the Streamable HTTP transport's
//! response stream).

/// One server-sent event.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SseEvent {
    /// `event:` field (empty = "message").
    pub event: String,
    pub data: String,
    pub id: Option<String>,
}

/// Feed bytes as they arrive; complete events come out.
#[derive(Default)]
pub struct SseParser {
    buf: Vec<u8>,
    event: String,
    data: Vec<String>,
    /// Bytes of `buf` that hold no line end.
    scanned: usize,
    /// Bytes in `data`.
    held: usize,
    overflowed: bool,
    id: Option<String>,
}

/// Largest event accepted, finished or not (a runaway stream cannot grow
/// memory without bound).
const MAX_EVENT: usize = 8 * 1024 * 1024;

impl SseParser {
    pub fn new() -> Self {
        Self::default()
    }

    /// True once an event was larger than this parser accepts. The stream
    /// is of no use from there on: nothing more comes out of it.
    pub fn overflowed(&self) -> bool {
        self.overflowed
    }

    fn overflow(&mut self) {
        *self = Self { overflowed: true, ..Self::default() };
    }

    pub fn feed(&mut self, bytes: &[u8]) -> Vec<SseEvent> {
        let mut out = Vec::new();
        if self.overflowed {
            return out;
        }
        self.buf.extend_from_slice(bytes);
        while let Some(pos) = self.buf[self.scanned..].iter().position(|b| *b == b'\n').map(|p| p + self.scanned) {
            let mut line: Vec<u8> = self.buf.drain(..=pos).collect();
            self.scanned = 0;
            line.pop();
            if line.last() == Some(&b'\r') {
                line.pop();
            }
            let line = String::from_utf8_lossy(&line).into_owned();
            if let Some(ev) = self.line(&line) {
                out.push(ev);
            }
            if self.held > MAX_EVENT {
                self.overflow();
                return out;
            }
        }
        self.scanned = self.buf.len();
        if self.buf.len() + self.held > MAX_EVENT {
            self.overflow();
        }
        out
    }

    /// Flush at end of stream (a final event without a blank line).
    pub fn finish(&mut self) -> Option<SseEvent> {
        if !self.buf.is_empty() {
            self.scanned = 0;
            let line = String::from_utf8_lossy(&std::mem::take(&mut self.buf)).trim_end_matches('\r').to_string();
            if let Some(ev) = self.line(&line) {
                return Some(ev);
            }
        }
        self.dispatch()
    }

    fn dispatch(&mut self) -> Option<SseEvent> {
        self.held = 0;
        if self.data.is_empty() {
            self.event.clear();
            return None;
        }
        let ev = SseEvent { event: std::mem::take(&mut self.event), data: self.data.join("\n"), id: self.id.clone() };
        self.data.clear();
        Some(ev)
    }

    fn line(&mut self, line: &str) -> Option<SseEvent> {
        if line.is_empty() {
            return self.dispatch();
        }
        if line.starts_with(':') {
            return None; // comment / keep-alive
        }
        let (field, value) = match line.split_once(':') {
            Some((f, v)) => (f, v.strip_prefix(' ').unwrap_or(v)),
            None => (line, ""),
        };
        match field {
            "event" => self.event = value.to_string(),
            "data" => {
                self.held += value.len() + 1;
                self.data.push(value.to_string());
            }
            "id" => self.id = Some(value.to_string()),
            _ => {}
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_split_chunks_comments_and_multiline_data() {
        let mut p = SseParser::new();
        assert!(p.feed(b": keep-alive\r\nevent: mes").is_empty());
        let evs = p.feed(b"sage\r\nid: 42\r\ndata: {\"a\":\r\ndata: 1}\r\n\r\ndata: second\n\n");
        assert_eq!(evs.len(), 2);
        assert_eq!(evs[0].event, "message");
        assert_eq!(evs[0].data, "{\"a\":\n1}");
        assert_eq!(evs[0].id.as_deref(), Some("42"));
        assert_eq!(evs[1].data, "second");
        assert_eq!(evs[1].event, "");
        assert!(p.feed(b"data: tail").is_empty());
        assert_eq!(p.finish().unwrap().data, "tail");
        assert!(p.finish().is_none());
    }

    #[test]
    fn an_oversized_event_is_reported_not_cut() {
        let chunk = vec![b'x'; 1024 * 1024];
        // One endless line.
        let mut p = SseParser::new();
        assert_eq!(p.feed(b"data: first\n\ndata: ").len(), 1);
        for _ in 0..8 {
            assert!(p.feed(&chunk).is_empty());
        }
        assert!(p.overflowed());
        assert!(p.feed(b"\n\ndata: rest\n\n").is_empty() && p.finish().is_none(), "the rest is not taken for a new event");
        // Endless `data:` lines without a blank line.
        let mut p = SseParser::new();
        for _ in 0..9 {
            p.feed(b"data: ");
            p.feed(&chunk);
            p.feed(b"\n");
        }
        assert!(p.overflowed());
        // Many events that are fine one by one.
        let mut p = SseParser::new();
        for _ in 0..9 {
            p.feed(b"data: ");
            p.feed(&chunk);
            assert_eq!(p.feed(b"\n\n").len(), 1);
        }
        assert!(!p.overflowed());
    }
}
