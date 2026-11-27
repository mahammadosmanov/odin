//! Inline renderer. Finished lines go once into the terminal's own
//! scrollback (native scroll, search, and copy keep working); only the live
//! area at the bottom is redrawn. A frame is one write, wrapped in
//! synchronized output (DEC mode 2026), and it rewrites lines only from the
//! first changed line down. Design: `docs/PLAN.md` §5; the pi renderer
//! described in `docs/research_notes/.../ui_ux_patterns.md` §1.
//!
//! Lines are logical lines: the terminal soft-wraps them, so copied text has
//! no inserted line breaks. Row counts assume the terminal re-wraps
//! (reflows) lines on resize, as current terminals do (inference).

use unicode_width::UnicodeWidthChar;

/// The live area for one frame.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Frame {
    /// Styled logical lines, without line breaks.
    pub lines: Vec<String>,
    /// Caret position as (line index, display column), or hidden.
    pub cursor: Option<(usize, usize)>,
}

#[derive(Debug)]
pub struct Screen {
    width: usize,
    height: usize,
    /// The live lines on screen now.
    drawn: Vec<String>,
    /// Where the terminal cursor is, as (line index, display column) in
    /// `drawn`, and whether it is shown.
    caret: (usize, usize),
    visible: bool,
    /// Rows from the top of the live area to the terminal cursor.
    cursor_row: usize,
}

impl Screen {
    pub fn new(width: u16, height: u16) -> Self {
        Self {
            width: usize::from(width).max(1),
            height: usize::from(height).max(1),
            drawn: Vec::new(),
            caret: (0, 0),
            visible: false,
            cursor_row: 0,
        }
    }

    /// After a resize the terminal has re-wrapped the lines on screen, so
    /// the cursor row changes; the next frame redraws the whole live area.
    pub fn resize(&mut self, width: u16, height: u16) {
        self.width = usize::from(width).max(1);
        self.height = usize::from(height).max(1);
        self.cursor_row = self.row_of(&self.drawn, self.caret);
        self.drawn.clear();
    }

    fn row_of(&self, lines: &[String], (line, column): (usize, usize)) -> usize {
        lines
            .iter()
            .take(line)
            .map(|text| rows(text, self.width))
            .sum::<usize>()
            + column / self.width
    }

    /// Bytes that write `history` into scrollback above the live area, then
    /// draw `frame` as the new live area.
    pub fn draw(&mut self, history: &[String], frame: &Frame) -> Vec<u8> {
        // The live area must fit on screen, or its top could scroll away
        // where the cursor cannot reach it. Keep the bottom lines.
        let mut skip = 0;
        let mut total: usize = frame.lines.iter().map(|line| rows(line, self.width)).sum();
        while total > self.height.saturating_sub(1).max(1) && skip + 1 < frame.lines.len() {
            total -= rows(&frame.lines[skip], self.width);
            skip += 1;
        }
        let lines = &frame.lines[skip..];
        let shown = frame
            .cursor
            .and_then(|(line, column)| line.checked_sub(skip).map(|line| (line, column)));
        // Without a caret, the cursor waits at the start of the last line.
        let caret = shown.unwrap_or((lines.len().saturating_sub(1), 0));

        let first_change = if history.is_empty() {
            lines
                .iter()
                .zip(&self.drawn)
                .take_while(|(new, old)| new == old)
                .count()
        } else {
            0
        };
        let changed =
            !history.is_empty() || lines.len() != self.drawn.len() || first_change < lines.len();
        if !changed && caret == self.caret && shown.is_some() == self.visible {
            return Vec::new();
        }

        let mut out = String::from("\x1b[?2026h\x1b[?25l\r");
        up(&mut out, self.cursor_row);
        let mut row = 0;
        if changed {
            for line in history {
                out.push_str("\x1b[J");
                out.push_str(line);
                out.push_str("\x1b[0m\r\n");
            }
            row = self.row_of(lines, (first_change, 0));
            if row > 0 {
                out.push_str(&format!("\x1b[{row}B"));
            }
            out.push_str("\x1b[J");
            for (index, line) in lines.iter().enumerate().skip(first_change) {
                if index > first_change {
                    out.push_str("\r\n");
                }
                out.push_str(line);
                out.push_str("\x1b[0m");
            }
            if first_change < lines.len() {
                // On the last row of the last line.
                row = self.row_of(lines, (lines.len(), 0)) - 1;
            }
        }
        let target = self.row_of(lines, caret);
        if target < row {
            up(&mut out, row - target);
        } else if target > row {
            out.push_str(&format!("\x1b[{}B", target - row));
        }
        out.push('\r');
        if !caret.1.is_multiple_of(self.width) {
            out.push_str(&format!("\x1b[{}C", caret.1 % self.width));
        }
        if shown.is_some() {
            out.push_str("\x1b[?25h");
        }
        out.push_str("\x1b[?2026l");
        self.cursor_row = target;
        self.caret = caret;
        self.visible = shown.is_some();
        self.drawn = lines.to_vec();
        out.into_bytes()
    }

    /// Bytes that erase the live area; the cursor ends where it started.
    pub fn clear(&mut self) -> Vec<u8> {
        let mut out = String::from("\r");
        up(&mut out, self.cursor_row);
        out.push_str("\x1b[J\x1b[?25h");
        self.drawn.clear();
        self.cursor_row = 0;
        self.caret = (0, 0);
        out.into_bytes()
    }
}

/// Fullscreen renderer (alternate screen): Odin keeps the transcript and
/// redraws the whole screen each frame, inside synchronized output. The
/// transcript fills the rows above the live area; PgUp/PgDn scroll it.
/// Lines that do not fit whole at the top are left out.
#[derive(Debug)]
pub struct FullScreen {
    width: usize,
    height: usize,
    log: Vec<String>,
    /// Logical lines scrolled back from the end of the transcript.
    scroll: usize,
    last: Vec<u8>,
}

impl FullScreen {
    pub fn new(width: u16, height: u16) -> Self {
        Self {
            width: usize::from(width).max(1),
            height: usize::from(height).max(1),
            log: Vec::new(),
            scroll: 0,
            last: Vec::new(),
        }
    }

    pub fn resize(&mut self, width: u16, height: u16) {
        self.width = usize::from(width).max(1);
        self.height = usize::from(height).max(1);
        self.last.clear();
    }

    /// Scrolls the transcript by `lines` (positive: back in time).
    pub fn scroll(&mut self, lines: isize) {
        let max = self.log.len().saturating_sub(1);
        self.scroll = self.scroll.saturating_add_signed(lines).min(max);
    }

    /// Scrolls so the nearest line above the bottom one that contains
    /// `query` (any case) is the bottom line; false if none. Empty `query`:
    /// back to the end.
    pub fn search(&mut self, query: &str) -> bool {
        if query.is_empty() {
            self.scroll = 0;
            return true;
        }
        let query = query.to_lowercase();
        let bottom = self.log.len().saturating_sub(self.scroll + 1);
        let found = self.log[..bottom]
            .iter()
            .rposition(|line| strip_color(line).to_lowercase().contains(&query));
        if let Some(index) = found {
            self.scroll = self.log.len() - 1 - index;
        }
        found.is_some()
    }

    pub fn draw(&mut self, history: &[String], frame: &Frame) -> Vec<u8> {
        self.log.extend_from_slice(history);
        if !history.is_empty() && self.scroll > 0 {
            // Stay on the same lines while new ones arrive below.
            self.scroll += history.len();
        }
        let budget = self.height.saturating_sub(1).max(1);
        let mut skip = 0;
        let mut live: usize = frame.lines.iter().map(|line| rows(line, self.width)).sum();
        while live > budget && skip + 1 < frame.lines.len() {
            live -= rows(&frame.lines[skip], self.width);
            skip += 1;
        }
        let lines = &frame.lines[skip..];
        let mut avail = self.height.saturating_sub(live);
        let end = self.log.len().saturating_sub(self.scroll);
        let mut marker = None;
        if self.scroll > 0 && avail > 0 {
            avail -= 1;
            marker = Some(format!(
                "\x1b[2m── {} more lines below · PgDn ──\x1b[0m",
                self.scroll
            ));
        }
        let mut start = end;
        let mut used = 0;
        while start > 0 {
            let need = rows(&self.log[start - 1], self.width);
            if used + need > avail {
                break;
            }
            used += need;
            start -= 1;
        }
        let mut out = String::from("\x1b[?2026h\x1b[?25l\x1b[H\x1b[2J");
        out.push_str(&format!("\x1b[{};1H", avail - used + 1));
        for line in &self.log[start..end] {
            out.push_str(line);
            out.push_str("\x1b[0m\r\n");
        }
        if let Some(marker) = marker {
            out.push_str(&format!("\x1b[{};1H{marker}", avail + 1));
        }
        // One live line can be taller than the screen (a tiny window): its
        // top then starts at row 0 and the terminal clips the rest.
        let top = self.height.saturating_sub(live);
        let mut row = top;
        for line in lines {
            out.push_str(&format!("\x1b[{};1H{line}\x1b[0m", row + 1));
            row += rows(line, self.width);
        }
        let shown = frame
            .cursor
            .and_then(|(line, column)| line.checked_sub(skip).map(|line| (line, column)));
        if let Some((line, column)) = shown {
            let before: usize = lines.iter().take(line).map(|l| rows(l, self.width)).sum();
            let caret_row = top + before + column / self.width;
            out.push_str(&format!(
                "\x1b[{};{}H\x1b[?25h",
                caret_row + 1,
                column % self.width + 1
            ));
        }
        out.push_str("\x1b[?2026l");
        let bytes = out.into_bytes();
        if bytes == self.last {
            return Vec::new();
        }
        self.last.clone_from(&bytes);
        bytes
    }
}

fn up(out: &mut String, rows: usize) {
    if rows > 0 {
        out.push_str(&format!("\x1b[{rows}A"));
    }
}

/// Terminal rows a logical line takes at this width.
pub fn rows(line: &str, width: usize) -> usize {
    width_of(line).div_ceil(width.max(1)).max(1)
}

/// Display width of a line that may hold SGR escape sequences.
pub fn width_of(text: &str) -> usize {
    let mut width = 0;
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        if c == '\x1b' {
            // Skip "ESC [ parameters final-byte".
            chars.next();
            for c in chars.by_ref() {
                if ('@'..='~').contains(&c) {
                    break;
                }
            }
            continue;
        }
        width += c.width().unwrap_or(0);
    }
    width
}

/// Makes untrusted text (model output, tool output, commands) safe to print:
/// removes terminal escape sequences and control characters, which could
/// otherwise move the cursor, change the title, or write the clipboard, and
/// shows bidirectional-override characters, which can make a command look
/// different from what runs, and invisible characters (zero-width spaces,
/// word joiners, byte-order marks, Unicode tag characters) that can hide
/// text from you but not from a model. Zero-width joiners stay: emoji and
/// some scripts need them. Tabs become spaces (4-column stops).
pub fn clean(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut column = 0;
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\n' => {
                out.push('\n');
                column = 0;
            }
            '\t' => {
                let spaces = 4 - column % 4;
                out.extend(std::iter::repeat_n(' ', spaces));
                column += spaces;
            }
            '\x1b' => match chars.next() {
                // CSI: parameters, then one final byte.
                Some('[') => {
                    for c in chars.by_ref() {
                        if ('@'..='~').contains(&c) {
                            break;
                        }
                    }
                }
                // OSC: up to BEL or ST (ESC \).
                Some(']') => {
                    while let Some(c) = chars.next() {
                        if c == '\x07' || (c == '\x1b' && chars.next_if_eq(&'\\').is_some()) {
                            break;
                        }
                    }
                }
                _ => {}
            },
            c if odin_protocol::is_hidden_char(c) => {
                let shown = format!("<U+{:04X}>", u32::from(c));
                column += shown.len();
                out.push_str(&shown);
            }
            c if c.is_control() => {}
            c => {
                out.push(c);
                column += c.width().unwrap_or(0);
            }
        }
    }
    out
}

/// Cuts a styled-free line to `max` display columns, ending with `…`.
pub fn fit(text: &str, max: usize) -> String {
    if width_of(text) <= max {
        return text.to_owned();
    }
    let mut out = String::new();
    let mut width = 0;
    for c in text.chars() {
        let w = c.width().unwrap_or(0);
        if width + w + 1 > max {
            break;
        }
        out.push(c);
        width += w;
    }
    out.push('…');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(lines: &[&str], cursor: Option<(usize, usize)>) -> Frame {
        Frame {
            lines: lines.iter().map(|line| (*line).to_owned()).collect(),
            cursor,
        }
    }

    fn text(bytes: Vec<u8>) -> String {
        String::from_utf8(bytes).unwrap()
    }

    #[test]
    fn first_frame_draws_everything_and_places_the_caret() {
        let mut screen = Screen::new(20, 10);
        let out = text(screen.draw(&[], &frame(&["› hi", "footer"], Some((0, 4)))));
        assert_eq!(
            out,
            "\x1b[?2026h\x1b[?25l\r\x1b[J› hi\x1b[0m\r\nfooter\x1b[0m\x1b[1A\r\x1b[4C\x1b[?25h\x1b[?2026l"
        );
        // Only the caret moves: no erase, no text.
        let out = text(screen.draw(&[], &frame(&["› hi", "footer"], Some((0, 3)))));
        assert_eq!(out, "\x1b[?2026h\x1b[?25l\r\r\x1b[3C\x1b[?25h\x1b[?2026l");
    }

    #[test]
    fn only_changed_lines_are_rewritten() {
        let mut screen = Screen::new(20, 10);
        screen.draw(&[], &frame(&["a", "b", "spin 1"], Some((0, 1))));
        let out = text(screen.draw(&[], &frame(&["a", "b", "spin 2"], Some((0, 1)))));
        // From the caret row (0) go down two rows, erase, write one line.
        assert_eq!(
            out,
            "\x1b[?2026h\x1b[?25l\r\x1b[2B\x1b[Jspin 2\x1b[0m\x1b[2A\r\x1b[1C\x1b[?25h\x1b[?2026l"
        );
        assert!(
            screen
                .draw(&[], &frame(&["a", "b", "spin 2"], Some((0, 1))))
                .is_empty(),
            "nothing changed, nothing written"
        );
        // A shorter live area erases the rest.
        let out = text(screen.draw(&[], &frame(&["a"], Some((0, 1)))));
        assert_eq!(
            out,
            "\x1b[?2026h\x1b[?25l\r\x1b[1B\x1b[J\x1b[1A\r\x1b[1C\x1b[?25h\x1b[?2026l"
        );
    }

    #[test]
    fn history_goes_above_the_live_area() {
        let mut screen = Screen::new(20, 10);
        screen.draw(&[], &frame(&["live"], None));
        let out = text(screen.draw(&["done".into()], &frame(&["live"], None)));
        assert_eq!(
            out,
            "\x1b[?2026h\x1b[?25l\r\x1b[Jdone\x1b[0m\r\n\x1b[Jlive\x1b[0m\r\x1b[?2026l"
        );
    }

    #[test]
    fn long_lines_count_as_several_rows() {
        let mut screen = Screen::new(10, 10);
        // 25 columns → 3 rows; the caret line starts on row 3.
        screen.draw(&[], &frame(&[&"x".repeat(25), "> ab"], Some((1, 2))));
        let out = text(screen.clear());
        assert_eq!(out, "\r\x1b[3A\x1b[J\x1b[?25h");
    }

    #[test]
    fn resize_recounts_rows_after_the_terminal_rewraps() {
        let mut screen = Screen::new(10, 10);
        screen.draw(&[], &frame(&[&"x".repeat(10), "> ab"], Some((1, 2))));
        screen.resize(5, 10);
        // The 10-column line now takes 2 rows.
        assert_eq!(text(screen.clear()), "\r\x1b[2A\x1b[J\x1b[?25h");
    }

    #[test]
    fn tall_live_areas_keep_their_bottom_lines() {
        let mut screen = Screen::new(10, 4);
        let out = text(screen.draw(&[], &frame(&["1", "2", "3", "4", "5"], Some((4, 0)))));
        assert!(out.contains("3\x1b[0m\r\n4\x1b[0m\r\n5"), "{out:?}");
        assert!(!out.contains('1') && !out.contains("2\x1b"), "{out:?}");
    }

    #[test]
    fn widths_ignore_styles_and_count_wide_characters() {
        assert_eq!(width_of("\x1b[1;36mab\x1b[0m"), 2);
        assert_eq!(width_of("日本"), 4);
        assert_eq!(rows("", 10), 1);
        assert_eq!(rows(&"x".repeat(10), 10), 1);
        assert_eq!(rows(&"x".repeat(11), 10), 2);
    }

    #[test]
    fn clean_removes_escapes_and_shows_bidi_overrides() {
        assert_eq!(clean("\x1b[31mred\x1b[0m"), "red");
        assert_eq!(clean("a\x1b]52;c;ZXZpbA==\x07b"), "ab");
        assert_eq!(clean("a\x1b]0;title\x1b\\b"), "ab");
        assert_eq!(clean("x\r\ny\u{7}"), "x\ny");
        assert_eq!(clean("\tab\tc"), "    ab  c");
        assert_eq!(clean("ls \u{202e}txt.exe"), "ls <U+202E>txt.exe");
        assert_eq!(clean("a\u{200b}b\u{feff}"), "a<U+200B>b<U+FEFF>");
        assert_eq!(clean("hi\u{e0041}"), "hi<U+E0041>");
        assert_eq!(clean("👩\u{200d}💻"), "👩\u{200d}💻");
    }

    #[test]
    fn fit_cuts_with_an_ellipsis() {
        assert_eq!(fit("abcdef", 4), "abc…");
        assert_eq!(fit("abc", 4), "abc");
    }

    #[test]
    fn fullscreen_search_scrolls_to_older_matches() {
        let mut screen = FullScreen::new(20, 6);
        let history: Vec<String> = ["\x1b[1mError\x1b[0m a", "ok", "error b", "ok", "end"]
            .map(str::to_owned)
            .to_vec();
        let frame = Frame {
            lines: vec!["footer".into()],
            cursor: None,
        };
        screen.draw(&history, &frame);
        assert!(screen.search("ERROR"));
        assert_eq!(screen.scroll, 2, "error b is the bottom line");
        assert!(screen.search("error"));
        assert_eq!(screen.scroll, 4, "then the older one, through styling");
        assert!(!screen.search("error"), "nothing older");
        assert!(screen.search(""));
        assert_eq!(screen.scroll, 0);
    }

    #[test]
    fn fullscreen_shows_the_newest_lines_and_scrolls() {
        let mut screen = FullScreen::new(20, 6);
        let history: Vec<String> = (0..10).map(|n| format!("line {n}")).collect();
        let frame = Frame {
            lines: vec!["> input".into(), "footer".into()],
            cursor: Some((0, 2)),
        };
        let text = |bytes: Vec<u8>| String::from_utf8(bytes).unwrap();
        let first = text(screen.draw(&history, &frame));
        assert!(first.contains("line 6") && first.contains("line 9") && !first.contains("line 5"));
        assert!(
            first.contains("\x1b[5;1H> input") && first.ends_with("\x1b[5;3H\x1b[?25h\x1b[?2026l")
        );
        assert!(screen.draw(&[], &frame).is_empty(), "no change, no output");
        screen.scroll(3);
        let back = text(screen.draw(&[], &frame));
        assert!(back.contains("line 4") && back.contains("line 6") && !back.contains("line 7"));
        assert!(back.contains("3 more lines below"));
        screen.scroll(-10);
        assert!(text(screen.draw(&[], &frame)).contains("line 9"));
    }
}

/// Removes color from SGR sequences (ESC [ ... m) and keeps other styling,
/// for `NO_COLOR` (no-color.org: color only; bold, underline, and italic
/// stay). Other escape sequences pass unchanged.
pub fn strip_color(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find("\x1b[") {
        out.push_str(&rest[..start]);
        let after = &rest[start + 2..];
        let end = after.find(|c: char| !(c.is_ascii_digit() || c == ';'));
        match end.map(|end| (end, &after[end..end + 1])) {
            Some((end, "m")) => {
                let mut kept = Vec::new();
                let mut params = after[..end].split(';').peekable();
                while let Some(param) = params.next() {
                    match param.parse::<u16>().unwrap_or(0) {
                        // Extended color: 38/48;5;n or 38/48;2;r;g;b.
                        38 | 48 => {
                            let skip = if params.next() == Some("5") { 1 } else { 3 };
                            for _ in 0..skip {
                                params.next();
                            }
                        }
                        30..=37 | 39 | 40..=47 | 49 | 90..=97 | 100..=107 => {}
                        _ => kept.push(param),
                    }
                }
                if !kept.is_empty() || after[..end].is_empty() {
                    out.push_str(&format!("\x1b[{}m", kept.join(";")));
                }
                rest = &after[end + 1..];
            }
            _ => {
                out.push_str("\x1b[");
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod color_tests {
    #[test]
    fn strip_color_keeps_other_styling() {
        let strip = super::strip_color;
        assert_eq!(strip("\x1b[36mhi\x1b[0m"), "hi\x1b[0m");
        assert_eq!(strip("\x1b[1;36mB\x1b[2mD"), "\x1b[1mB\x1b[2mD");
        assert_eq!(strip("\x1b[38;5;200mx\x1b[48;2;1;2;3;1my"), "x\x1b[1my");
        assert_eq!(strip("\x1b[2K\x1b[m"), "\x1b[2K\x1b[m");
    }
}
