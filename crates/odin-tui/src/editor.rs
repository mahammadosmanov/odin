//! The input box: a small multi-line editor with readline-style keys and
//! prompt history.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use unicode_width::UnicodeWidthChar;

use crate::style::{ACCENT, DIM, RESET};

#[derive(Debug, Default)]
pub struct Editor {
    text: String,
    /// Byte offset, always on a char boundary.
    cursor: usize,
    history: Vec<String>,
    /// Index into `history` while browsing it.
    browsing: Option<usize>,
    /// The unsent text saved when browsing starts.
    draft: String,
    /// Ctrl+R search: the query and the history index of the last match.
    search: Option<(String, usize)>,
    /// Text Ctrl+W, Ctrl+U, or Ctrl+K deleted, newest last (at most 10),
    /// for Ctrl+Y and Alt+Y.
    killed: Vec<String>,
    /// The last paste from `killed`: where it starts and which entry, so
    /// Alt+Y can replace it with an older one.
    yanked: Option<(usize, usize)>,
    /// Ctrl+S: text and cursor put aside, restored by Ctrl+S on an empty input.
    stash: Option<(String, usize)>,
    /// Ctrl+Z: earlier (text, cursor) states, newest last (at most 100).
    undo: Vec<(String, usize)>,
    /// The last change was a typed word character (they undo together).
    typing: bool,
}

impl Editor {
    /// An empty editor that remembers these earlier prompts.
    pub fn with_history(history: Vec<String>) -> Self {
        Self {
            history,
            ..Self::default()
        }
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn is_empty(&self) -> bool {
        self.text.is_empty()
    }

    /// Takes the text out to send it, and remembers it in the history.
    pub fn take(&mut self) -> String {
        self.undo.clear();
        let text = std::mem::take(&mut self.text);
        self.cursor = 0;
        self.browsing = None;
        if !text.trim().is_empty() && self.history.last() != Some(&text) {
            self.history.push(text.clone());
        }
        text
    }

    /// The `@mention` being typed at the cursor, without the `@`.
    pub fn mention(&self) -> Option<&str> {
        let start = self.word_start();
        let word = &self.text[start..self.cursor];
        word.strip_prefix('@')
    }

    /// Replaces the `@mention` at the cursor with `@path `.
    pub fn complete_mention(&mut self, path: &str) {
        let start = self.word_start();
        self.text
            .replace_range(start..self.cursor, &format!("@{path} "));
        self.cursor = start + path.len() + 2;
    }

    fn word_start(&self) -> usize {
        self.text[..self.cursor]
            .char_indices()
            .rev()
            .find(|(_, c)| c.is_whitespace())
            .map_or(0, |(index, c)| index + c.len_utf8())
    }

    /// Replaces the text; the cursor goes to the end.
    pub fn set(&mut self, text: String) {
        self.cursor = text.len();
        self.text = text;
        self.browsing = None;
    }

    /// Inserts text at the cursor. The caller cleans untrusted text first.
    pub fn insert(&mut self, text: &str) {
        self.text.insert_str(self.cursor, text);
        self.cursor += text.len();
    }

    /// Handles an editing key; returns `false` for keys it does not use.
    /// Ctrl+Z undoes the last change (Codex added composer undo in 0.171.0;
    /// the key is Odin's choice). Characters typed in a row are one step.
    pub fn key(&mut self, key: KeyEvent) -> bool {
        if key.code == KeyCode::Char('z') && key.modifiers.contains(KeyModifiers::CONTROL) {
            if let Some((text, cursor)) = self.undo.pop() {
                self.text = text;
                self.cursor = cursor;
            }
            self.typing = false;
            return true;
        }
        let before = (self.text.clone(), self.cursor);
        let used = self.edit_key(key);
        if self.text != before.0 {
            let typing = matches!(key.code, KeyCode::Char(c) if c.is_alphanumeric())
                && key.modifiers.difference(KeyModifiers::SHIFT).is_empty();
            if !(typing && self.typing) {
                if self.undo.len() == 100 {
                    self.undo.remove(0);
                }
                self.undo.push(before);
            }
            self.typing = typing;
        }
        used
    }

    fn edit_key(&mut self, key: KeyEvent) -> bool {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let alt = key.modifiers.contains(KeyModifiers::ALT);
        if key.code == KeyCode::Char('r') && ctrl {
            self.search_back();
            return true;
        }
        // Any other key ends a search and keeps the text it found.
        self.search = None;
        let yanked = self.yanked.take();
        // Claude Code's Ctrl+Y and Alt+Y (notes `ui_ux_patterns.md`).
        match key.code {
            KeyCode::Char('y') if ctrl => {
                if let Some(text) = self.killed.last().cloned() {
                    self.yanked = Some((self.cursor, self.killed.len() - 1));
                    self.insert(&text);
                }
                return true;
            }
            KeyCode::Char('y') if alt => {
                if let Some((start, index)) = yanked {
                    let older = index.checked_sub(1).unwrap_or(self.killed.len() - 1);
                    self.text
                        .replace_range(start..self.cursor, &self.killed[older]);
                    self.cursor = start + self.killed[older].len();
                    self.yanked = Some((start, older));
                }
                return true;
            }
            _ => {}
        }
        match key.code {
            KeyCode::Char('j') if ctrl => self.insert("\n"),
            KeyCode::Enter => self.insert("\n"),
            KeyCode::Char('a') if ctrl => self.cursor = self.line_start(),
            KeyCode::Char('e') if ctrl => self.cursor = self.line_end(),
            KeyCode::Char('b') if ctrl => self.cursor = self.prev(),
            KeyCode::Char('f') if ctrl => self.cursor = self.next(),
            KeyCode::Char('b') if alt => self.cursor = self.word_left(),
            KeyCode::Char('f') if alt => self.cursor = self.word_right(),
            KeyCode::Char('w') if ctrl => self.kill_to(self.word_left()),
            KeyCode::Char('u') if ctrl => self.kill_to(self.line_start()),
            KeyCode::Char('k') if ctrl => self.kill_to(self.line_end()),
            // Claude Code's Ctrl+S: stash, then restore (notes `ui_ux_patterns.md`).
            KeyCode::Char('s') if ctrl => {
                if !self.text.is_empty() {
                    // With a stash already there, swap (never lose either).
                    let old = self
                        .stash
                        .replace((std::mem::take(&mut self.text), self.cursor));
                    (self.text, self.cursor) = old.unwrap_or_default();
                } else if let Some((text, cursor)) = self.stash.take() {
                    self.text = text;
                    self.cursor = cursor;
                }
            }
            KeyCode::Char('d') if ctrl => self.delete_to(self.next()),
            KeyCode::Char('h') if ctrl => self.delete_to(self.prev()),
            KeyCode::Char(c) if !ctrl && !alt && !c.is_control() => {
                self.insert(c.encode_utf8(&mut [0; 4]));
            }
            KeyCode::Backspace if ctrl || alt => self.delete_to(self.word_left()),
            KeyCode::Backspace => self.delete_to(self.prev()),
            KeyCode::Delete => self.delete_to(self.next()),
            KeyCode::Left if ctrl || alt => self.cursor = self.word_left(),
            KeyCode::Right if ctrl || alt => self.cursor = self.word_right(),
            KeyCode::Left => self.cursor = self.prev(),
            KeyCode::Right => self.cursor = self.next(),
            KeyCode::Home => self.cursor = self.line_start(),
            KeyCode::End => self.cursor = self.line_end(),
            KeyCode::Up => self.up(),
            KeyCode::Down => self.down(),
            _ => return false,
        }
        true
    }

    /// Display rows (a `› ` prompt, then two-space indents) at most
    /// `width - 1` columns wide, and the caret as (row, column).
    pub fn render(&self, width: usize, placeholder: &str) -> (Vec<String>, (usize, usize)) {
        let avail = width.saturating_sub(3).max(1);
        let mut rows = vec![String::new()];
        let mut used = 0;
        let mut caret = None;
        for (index, c) in self.text.char_indices() {
            if c == '\n' {
                if index == self.cursor {
                    caret = Some((rows.len() - 1, used));
                }
                rows.push(String::new());
                used = 0;
                continue;
            }
            let w = c.width().unwrap_or(0);
            if used + w > avail && used > 0 {
                rows.push(String::new());
                used = 0;
            }
            if index == self.cursor {
                caret = Some((rows.len() - 1, used));
            }
            rows.last_mut().expect("one row").push(c);
            used += w;
        }
        let caret = caret.unwrap_or_else(|| {
            if used >= avail {
                rows.push(String::new());
                used = 0;
            }
            (rows.len() - 1, used)
        });
        if self.text.is_empty() {
            rows[0] = format!("{DIM}{placeholder}{RESET}");
        }
        let rows = rows
            .into_iter()
            .enumerate()
            .map(|(index, row)| {
                if index == 0 {
                    format!("{ACCENT}›{RESET} {row}")
                } else {
                    format!("  {row}")
                }
            })
            .collect();
        (rows, (caret.0, caret.1 + 2))
    }

    fn prev(&self) -> usize {
        self.text[..self.cursor]
            .char_indices()
            .next_back()
            .map_or(0, |(index, _)| index)
    }

    fn next(&self) -> usize {
        self.text[self.cursor..]
            .chars()
            .next()
            .map_or(self.cursor, |c| self.cursor + c.len_utf8())
    }

    fn word_left(&self) -> usize {
        let before = self.text[..self.cursor].trim_end();
        before
            .char_indices()
            .rev()
            .find(|(_, c)| c.is_whitespace())
            .map_or(0, |(index, c)| index + c.len_utf8())
    }

    fn word_right(&self) -> usize {
        let after = &self.text[self.cursor..];
        let start = after.len() - after.trim_start().len();
        after[start..]
            .find(char::is_whitespace)
            .map_or(self.text.len(), |index| self.cursor + start + index)
    }

    fn line_start(&self) -> usize {
        self.text[..self.cursor]
            .rfind('\n')
            .map_or(0, |index| index + 1)
    }

    fn line_end(&self) -> usize {
        self.text[self.cursor..]
            .find('\n')
            .map_or(self.text.len(), |index| self.cursor + index)
    }

    fn kill_to(&mut self, other: usize) {
        let (start, end) = (self.cursor.min(other), self.cursor.max(other));
        if start < end {
            if self.killed.len() == 10 {
                self.killed.remove(0);
            }
            self.killed.push(self.text[start..end].to_owned());
        }
        self.delete_to(other);
    }

    fn delete_to(&mut self, other: usize) {
        let (start, end) = (self.cursor.min(other), self.cursor.max(other));
        self.text.replace_range(start..end, "");
        self.cursor = start;
    }

    /// Ctrl+R: replaces the text with the newest older prompt that
    /// contains the text typed before the first Ctrl+R. Again: older still.
    fn search_back(&mut self) {
        let (query, from) = self
            .search
            .take()
            .unwrap_or_else(|| (self.text.clone(), self.history.len()));
        let found = self.history[..from]
            .iter()
            .rposition(|entry| entry.contains(&query));
        if let Some(index) = found {
            self.text = self.history[index].clone();
            self.cursor = self.text.len();
            self.browsing = None;
        }
        self.search = Some((query, found.unwrap_or(from)));
    }

    /// Up: previous line, or older history on the first line.
    fn up(&mut self) {
        let start = self.line_start();
        if start == 0 {
            let index = self.browsing.unwrap_or(self.history.len());
            if index == 0 {
                return;
            }
            if self.browsing.is_none() {
                self.draft = self.text.clone();
            }
            self.browsing = Some(index - 1);
            self.text = self.history[index - 1].clone();
            self.cursor = self.text.len();
            return;
        }
        let column = self.text[start..self.cursor].chars().count();
        let prev_start = self.text[..start - 1]
            .rfind('\n')
            .map_or(0, |index| index + 1);
        self.cursor = column_in(&self.text, prev_start, start - 1, column);
    }

    /// Down: next line, or newer history (then the draft) on the last line.
    fn down(&mut self) {
        let end = self.line_end();
        if end == self.text.len() {
            let Some(index) = self.browsing else {
                return;
            };
            if index + 1 < self.history.len() {
                self.browsing = Some(index + 1);
                self.text = self.history[index + 1].clone();
            } else {
                self.browsing = None;
                self.text = std::mem::take(&mut self.draft);
            }
            self.cursor = self.text.len();
            return;
        }
        let column = self.text[self.line_start()..self.cursor].chars().count();
        let next_end = self.text[end + 1..]
            .find('\n')
            .map_or(self.text.len(), |index| end + 1 + index);
        self.cursor = column_in(&self.text, end + 1, next_end, column);
    }
}

/// Byte offset of char `column` in `text[start..end]`, clamped to `end`.
fn column_in(text: &str, start: usize, end: usize, column: usize) -> usize {
    text[start..end]
        .char_indices()
        .nth(column)
        .map_or(end, |(index, _)| start + index)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    fn ctrl(c: char) -> KeyEvent {
        KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL)
    }

    fn typed(text: &str) -> Editor {
        let mut editor = Editor::default();
        for c in text.chars() {
            editor.key(key(KeyCode::Char(c)));
        }
        editor
    }

    #[test]
    fn ctrl_z_undoes_words_and_deletions() {
        let mut editor = typed("hello world");
        editor.key(ctrl('w'));
        assert_eq!(editor.text(), "hello ");
        editor.key(ctrl('z'));
        assert_eq!(editor.text(), "hello world");
        editor.key(ctrl('z'));
        assert_eq!(editor.text(), "hello ", "the word typed after the space");
        editor.key(ctrl('z'));
        assert_eq!(editor.text(), "hello");
        editor.key(ctrl('z'));
        assert_eq!(editor.text(), "");
        editor.key(ctrl('z'));
        assert_eq!(editor.text(), "", "nothing more to undo");
    }

    #[test]
    fn ctrl_s_stashes_then_restores() {
        let mut editor = typed("long draft");
        editor.key(ctrl('b'));
        editor.key(ctrl('s'));
        assert!(editor.is_empty());
        editor.key(ctrl('s'));
        assert_eq!((editor.text(), editor.cursor), ("long draft", 9));
        editor.key(ctrl('s'));
        for c in "quick".chars() {
            editor.key(key(KeyCode::Char(c)));
        }
        editor.key(ctrl('s'));
        assert_eq!(editor.text(), "long draft", "with a stash, Ctrl+S swaps");
        editor.key(ctrl('e'));
        editor.key(ctrl('u'));
        assert!(editor.is_empty());
        editor.key(ctrl('s'));
        assert_eq!(editor.text(), "quick");
    }

    #[test]
    fn ctrl_y_pastes_back_deleted_text() {
        let mut editor = typed("hello big world");
        editor.key(ctrl('w'));
        editor.key(ctrl('a'));
        editor.key(ctrl('y'));
        assert_eq!(editor.text(), "worldhello big ");
        editor.key(ctrl('d'));
        editor.key(ctrl('y'));
        assert_eq!(editor.text(), "worldworldello big ");
    }

    #[test]
    fn alt_y_cycles_older_deletions() {
        let mut editor = typed("one two three");
        editor.key(ctrl('w'));
        editor.key(ctrl('w'));
        assert_eq!(editor.text(), "one ");
        editor.key(ctrl('y'));
        assert_eq!(editor.text(), "one two ");
        let alt_y = KeyEvent::new(KeyCode::Char('y'), KeyModifiers::ALT);
        editor.key(alt_y);
        assert_eq!(editor.text(), "one three");
        editor.key(alt_y);
        assert_eq!(editor.text(), "one two ", "wraps to the newest");
        editor.key(key(KeyCode::Char('!')));
        editor.key(alt_y);
        assert_eq!(editor.text(), "one two !", "Alt+Y only right after a paste");
    }

    #[test]
    fn readline_keys() {
        let mut editor = typed("hello big world");
        editor.key(ctrl('w'));
        assert_eq!(editor.text(), "hello big ");
        editor.key(KeyEvent::new(KeyCode::Left, KeyModifiers::ALT));
        assert_eq!(editor.cursor, 6);
        editor.key(ctrl('k'));
        assert_eq!(editor.text(), "hello ");
        editor.key(ctrl('a'));
        editor.key(key(KeyCode::Char('>')));
        assert_eq!(editor.text(), ">hello ");
        editor.key(ctrl('e'));
        editor.key(ctrl('u'));
        assert_eq!(editor.text(), "");
        let mut wide = typed("a\u{3000}b");
        wide.key(ctrl('w'));
        assert_eq!(
            wide.text(),
            "a\u{3000}",
            "multi-byte space is a word boundary"
        );
    }

    #[test]
    fn multi_line_and_wide_characters() {
        let mut editor = typed("ab");
        editor.key(ctrl('j'));
        editor.insert("日本語");
        editor.key(key(KeyCode::Backspace));
        assert_eq!(editor.text(), "ab\n日本");
        editor.key(key(KeyCode::Up));
        assert_eq!(editor.cursor, 2, "same column on the line above");
        editor.key(key(KeyCode::Down));
        assert_eq!(editor.cursor, editor.text().len());
        let (rows, caret) = editor.render(80, "");
        assert_eq!(rows.len(), 2);
        assert_eq!(caret, (1, 2 + 4));
    }

    #[test]
    fn long_text_wraps_and_the_caret_follows() {
        let editor = typed("abcdefgh");
        // Width 8 leaves 5 columns for text.
        let (rows, caret) = editor.render(8, "");
        assert_eq!(rows.len(), 2);
        assert!(rows[1].ends_with("fgh"));
        assert_eq!(caret, (1, 2 + 3));
        let full = typed("abcde");
        let (rows, caret) = full.render(8, "");
        assert_eq!(
            (rows.len(), caret),
            (2, (1, 2)),
            "a full row moves the caret down"
        );
    }

    #[test]
    fn ctrl_r_searches_older_prompts() {
        let mut editor = Editor::default();
        for prompt in ["run cargo test", "fix the parser", "cargo build --release"] {
            editor.set(prompt.into());
            editor.take();
        }
        for c in "cargo".chars() {
            editor.key(key(KeyCode::Char(c)));
        }
        editor.key(ctrl('r'));
        assert_eq!(editor.text(), "cargo build --release");
        editor.key(ctrl('r'));
        assert_eq!(editor.text(), "run cargo test");
        editor.key(ctrl('r'));
        assert_eq!(editor.text(), "run cargo test", "no older match");
        editor.key(key(KeyCode::Char('!')));
        assert_eq!(editor.text(), "run cargo test!", "typing ends the search");
    }

    #[test]
    fn history_browsing_keeps_the_draft() {
        let mut editor = typed("first");
        editor.take();
        editor.insert("second");
        editor.take();
        editor.insert("draft");
        editor.key(key(KeyCode::Up));
        assert_eq!(editor.text(), "second");
        editor.key(key(KeyCode::Up));
        assert_eq!(editor.text(), "first");
        editor.key(key(KeyCode::Down));
        editor.key(key(KeyCode::Down));
        assert_eq!(editor.text(), "draft");
    }
}
