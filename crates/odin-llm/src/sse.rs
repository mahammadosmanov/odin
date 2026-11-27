//! Incremental Server-Sent Events (SSE) parser.
//!
//! Implements the WHATWG HTML rules in "Interpreting an event stream"
//! (<https://html.spec.whatwg.org/multipage/server-sent-events.html#event-stream-interpretation>):
//!
//! - lines end with CRLF, LF, or CR (also when the pair is split across chunks);
//! - one leading UTF-8 byte order mark is removed;
//! - lines that start with `:` are comments;
//! - one optional space after the field colon is removed;
//! - `data` lines are joined with LF; a blank line dispatches the event;
//! - an event with an empty data buffer is not dispatched;
//! - an unterminated final event is discarded at end of stream.
//!
//! The parser does no I/O and never reconnects: model streams must not be
//! replayed silently, so `retry` fields are ignored.

/// One dispatched server-sent event.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SseEvent {
    /// Event type. `"message"` when the stream did not set one.
    pub event: String,
    /// Data lines joined with `\n` (no trailing newline).
    pub data: String,
    /// Last event ID seen on the stream so far. Persists across events.
    pub id: Option<String>,
}

/// Push-based parser: feed it raw bytes as they arrive from the network.
#[derive(Debug, Default)]
pub struct SseParser {
    line: Vec<u8>,
    after_cr: bool,
    seen_first_line: bool,
    event_type: String,
    data: String,
    last_id: Option<String>,
}

const BOM: &[u8] = b"\xEF\xBB\xBF";

/// Most bytes kept for one line or one event's data. A server that never
/// sends a newline cannot fill memory; the cut text fails to decode, which
/// ends the call with an error.
const MAX_BYTES: usize = 64 * 1024 * 1024;

impl SseParser {
    /// A parser with no buffered input.
    pub fn new() -> Self {
        Self::default()
    }

    /// Feeds raw bytes and returns every event that this chunk completed.
    pub fn feed(&mut self, chunk: &[u8]) -> Vec<SseEvent> {
        let mut events = Vec::new();
        for &byte in chunk {
            if std::mem::take(&mut self.after_cr) && byte == b'\n' {
                continue; // LF of a CRLF pair: the CR already ended the line.
            }
            match byte {
                b'\r' => {
                    self.end_line(&mut events);
                    self.after_cr = true;
                }
                b'\n' => self.end_line(&mut events),
                _ if self.line.len() < MAX_BYTES => self.line.push(byte),
                _ => {}
            }
        }
        events
    }

    /// Ends the stream. Per the spec, a pending unterminated event is discarded.
    pub fn finish(&mut self) {
        *self = Self {
            last_id: self.last_id.take(),
            ..Self::default()
        };
    }

    fn end_line(&mut self, events: &mut Vec<SseEvent>) {
        let mut bytes = std::mem::take(&mut self.line);
        if !std::mem::replace(&mut self.seen_first_line, true) && bytes.starts_with(BOM) {
            bytes.drain(..BOM.len());
        }
        let line = String::from_utf8_lossy(&bytes);
        if line.is_empty() {
            self.dispatch(events);
            return;
        }
        if line.starts_with(':') {
            return; // Comment.
        }
        let (field, value) = match line.split_once(':') {
            Some((field, value)) => (field, value.strip_prefix(' ').unwrap_or(value)),
            None => (line.as_ref(), ""),
        };
        match field {
            "event" => value.clone_into(&mut self.event_type),
            "data" if self.data.len() < MAX_BYTES => {
                self.data.push_str(value);
                self.data.push('\n');
            }
            "id" if !value.contains('\0') => self.last_id = Some(value.to_owned()),
            _ => {} // `retry` and unknown fields are ignored.
        }
    }

    fn dispatch(&mut self, events: &mut Vec<SseEvent>) {
        let event_type = std::mem::take(&mut self.event_type);
        let mut data = std::mem::take(&mut self.data);
        if data.is_empty() {
            return;
        }
        if data.ends_with('\n') {
            data.pop();
        }
        events.push(SseEvent {
            event: if event_type.is_empty() {
                "message".to_owned()
            } else {
                event_type
            },
            data,
            id: self.last_id.clone(),
        });
    }
}

/// Test helper: `count` seeded random damages of a valid stream (cut, dropped
/// or swapped characters, odd JSON tokens), for no-panic tests of decoders.
#[cfg(test)]
pub(crate) fn mutations(valid: &str, seed: u64, count: usize) -> Vec<String> {
    const ODD: &[&str] = &[
        "null",
        "[]",
        "{}",
        "\"",
        "\\",
        "-1",
        "99999999999",
        "1e999",
        "é",
        "\u{0}",
        "\n\n",
    ];
    let mut state = seed | 1;
    let mut next = move |bound: usize| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        (state % bound as u64) as usize
    };
    (0..count)
        .map(|_| {
            let mut chars: Vec<char> = valid.chars().collect();
            for _ in 0..=next(4) {
                let at = next(chars.len());
                match next(4) {
                    0 => chars.truncate(at),
                    1 => {
                        chars.remove(at);
                    }
                    2 => {
                        let odd: Vec<char> = ODD[next(ODD.len())].chars().collect();
                        chars.splice(at..at, odd);
                    }
                    _ => {
                        let other = next(chars.len());
                        chars.swap(at, other);
                    }
                }
                if chars.is_empty() {
                    break;
                }
            }
            chars.into_iter().collect()
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(input: &[u8]) -> Vec<SseEvent> {
        SseParser::new().feed(input)
    }

    fn ev(event: &str, data: &str) -> SseEvent {
        SseEvent {
            event: event.into(),
            data: data.into(),
            id: None,
        }
    }

    #[test]
    fn named_event_with_data() {
        assert_eq!(
            parse(b"event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n"),
            vec![ev("message_stop", "{\"type\":\"message_stop\"}")]
        );
    }

    #[test]
    fn data_lines_join_with_lf() {
        assert_eq!(parse(b"data: a\ndata: b\n\n"), vec![ev("message", "a\nb")]);
    }

    #[test]
    fn all_three_line_endings() {
        assert_eq!(parse(b"data: x\r\n\r\n"), vec![ev("message", "x")]);
        assert_eq!(parse(b"data: y\r\r"), vec![ev("message", "y")]);
        assert_eq!(parse(b"data: z\n\n"), vec![ev("message", "z")]);
    }

    #[test]
    fn crlf_split_across_chunks_is_one_line_end() {
        let mut p = SseParser::new();
        assert!(p.feed(b"data: x\r").is_empty());
        assert_eq!(p.feed(b"\n\r\n"), vec![ev("message", "x")]);
    }

    #[test]
    fn comments_are_ignored() {
        assert_eq!(
            parse(b": keep-alive\ndata: z\n\n"),
            vec![ev("message", "z")]
        );
    }

    #[test]
    fn only_one_leading_space_is_removed() {
        assert_eq!(parse(b"data:test\n\n"), parse(b"data: test\n\n"));
        assert_eq!(parse(b"data:  two\n\n"), vec![ev("message", " two")]);
    }

    #[test]
    fn empty_data_buffer_dispatches_nothing_and_resets_type() {
        assert_eq!(
            parse(b"event: ping\n\ndata: x\n\n"),
            vec![ev("message", "x")]
        );
    }

    #[test]
    fn spec_example_blocks() {
        // From the spec: the first block fires data "", the second fires "\n",
        // and the unterminated last block is discarded.
        let mut p = SseParser::new();
        let events = p.feed(b"data\n\ndata\ndata\n\ndata:");
        p.finish();
        assert_eq!(events, vec![ev("message", ""), ev("message", "\n")]);
    }

    #[test]
    fn bom_is_stripped_once_even_when_split() {
        let mut p = SseParser::new();
        assert!(p.feed(b"\xEF\xBB").is_empty());
        assert_eq!(p.feed(b"\xBFdata: a\n\n"), vec![ev("message", "a")]);
        // A BOM later in the stream is data, not a marker.
        assert_eq!(p.feed(b"data: \xEF\xBB\xBFb\n\n")[0].data, "\u{FEFF}b");
    }

    #[test]
    fn unterminated_event_is_discarded_at_finish() {
        let mut p = SseParser::new();
        assert!(p.feed(b"data: partial\n").is_empty());
        p.finish();
        assert!(p.feed(b"\n").is_empty());
    }

    #[test]
    fn id_persists_and_null_ids_are_ignored() {
        let events = parse(b"id: 7\ndata: a\n\ndata: b\n\nid: bad\0id\ndata: c\n\n");
        let ids: Vec<_> = events.iter().map(|e| e.id.as_deref()).collect();
        assert_eq!(ids, vec![Some("7"), Some("7"), Some("7")]);
    }

    #[test]
    fn multibyte_utf8_split_across_chunks() {
        let bytes = "data: héllo ✓\n\n".as_bytes();
        let mut p = SseParser::new();
        let mut events = Vec::new();
        for chunk in bytes.chunks(1) {
            events.extend(p.feed(chunk));
        }
        assert_eq!(events, vec![ev("message", "héllo ✓")]);
    }

    #[test]
    fn byte_by_byte_equals_whole_feed() {
        let input: &[u8] =
            b"event: a\r\ndata: 1\r\n\r\n: c\ndata:2\ndata: 3\r\rid: x\nevent: b\ndata: 4\n\n";
        let whole = parse(input);
        let mut p = SseParser::new();
        let split: Vec<_> = input.iter().flat_map(|b| p.feed(&[*b])).collect();
        assert_eq!(whole, split);
        assert_eq!(whole.len(), 3);
    }

    /// Seeded random text from tokens that the parsers care about, plus
    /// multi-byte characters, so slicing bugs show up as panics.
    fn random_texts(seed: u64, count: usize) -> Vec<String> {
        const TOKENS: &[&str] = &[
            "*** Begin Patch\n",
            "*** End Patch",
            "*** Update File: ",
            "*** Add File: ",
            "*** Delete File: ",
            "*** Move to: ",
            "@@",
            "@@ fn x",
            "\n",
            "\r\n",
            "\r",
            "+",
            "-",
            " ",
            "---",
            "---\n",
            "name:",
            "description:",
            " |",
            "\t",
            "a",
            "é",
            "😀",
            "\u{200b}",
            "\u{e0041}",
            "(",
            ")",
            ":",
            "*",
            "**",
            "~",
            "/",
            "..",
            ".",
            "rm -rf ",
            "&&",
            ";",
            "|",
            "$HOME",
            "\"",
            "'",
            "data:",
            "event:",
            "id:",
            "{",
            "}",
            "1#abc|",
            "x",
        ];
        let mut state = seed | 1;
        let mut next = move || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state
        };
        (0..count)
            .map(|_| {
                let len = (next() % 40) as usize;
                (0..len)
                    .map(|_| TOKENS[(next() % TOKENS.len() as u64) as usize])
                    .collect()
            })
            .collect()
    }

    #[test]
    fn a_line_without_a_newline_stops_growing() {
        let mut parser = SseParser::new();
        let chunk = vec![b'x'; 1024 * 1024];
        for _ in 0..70 {
            parser.feed(&chunk);
        }
        assert_eq!(parser.line.len(), MAX_BYTES);
        // The same parser still reads the next event.
        let events = parser.feed(b"\ndata: ok\n\n");
        assert_eq!(events.last().map(|e| e.data.as_str()), Some("ok"));
    }

    #[test]
    fn random_bytes_in_random_chunks_never_panic() {
        for (index, text) in random_texts(0x55e, 2000).iter().enumerate() {
            let mut parser = SseParser::new();
            let bytes = text.as_bytes();
            let mut at = 0;
            while at < bytes.len() {
                // Chunks that split multi-byte characters.
                let end = (at + 1 + index % 5).min(bytes.len());
                let _ = parser.feed(&bytes[at..end]);
                at = end;
            }
        }
    }
}
