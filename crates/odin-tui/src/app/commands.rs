//! Slash commands: parsing, completion, and skills as commands.

use super::*;

/// Slash commands, for completion while typing `/name`.
pub(super) const COMMANDS: &[&str] = &[
    "help",
    "mode",
    "new",
    "undo",
    "rewind",
    "context",
    "export",
    "transcript",
    "fullscreen",
    "btw",
    "mimir",
    "compact",
    "quit",
];

pub(super) const HELP: &[&str] = &[
    "enter send (steers a running turn) · tab queue for after the turn",
    "ctrl+j or shift+enter newline · up/down history · ctrl+r search history for the typed text · esc stop the turn",
    "shift+tab cycle mode (ask → accept-edits → read-only) · ctrl+c clear (up brings it back), then quit · ctrl+d quit on an empty input",
    "esc esc clear the typed text (up brings it back); on an empty input, drop the last turn and edit its prompt",
    "ctrl+g or ctrl+x ctrl+e edit the input in $EDITOR · ctrl+s stash/restore the input · ctrl+z undo · ctrl+y paste back deleted text (alt+y older) · ctrl+a/e/b/f/w/u/k as in a shell",
    "@path mentions a file (tab completes) · fullscreen: pgup/pgdn scroll, ctrl+o find the input text in the transcript",
    "when the model asks a question, enter answers it (a number picks a suggestion)",
    "!command runs your own shell command; the agent sees its output with your next message",
    "approvals: y allow once · a allow this exact action for the session · n deny",
    "/mode [name] · /new (new session) · /undo (restore files from the last change) · /rewind (drop the last turn and its file changes) · /context (what fills the context) · /export [file] (conversation as text) · /transcript (open the transcript in $EDITOR) · /fullscreen (switch inline ↔ fullscreen) · /btw <question> (side question; the answer is not kept) · /mimir <question> (second opinion from --oracle-model) · /compact (continue from a summary) · /help · /quit",
];

impl App {
    /// `/name args` for an installed skill (not a built-in command) becomes
    /// a request to load and follow it (skills absorb slash commands).
    pub(super) fn skill_prompt(&self, text: &str) -> Option<String> {
        let rest = text.strip_prefix('/')?;
        let (name, argument) = rest.split_once(char::is_whitespace).unwrap_or((rest, ""));
        if COMMANDS.contains(&name) || !self.config.skills.iter().any(|skill| skill == name) {
            return None;
        }
        let mut prompt = format!("Load the skill `{name}` with the skill tool and follow it.");
        if !argument.trim().is_empty() {
            prompt.push_str(&format!("\n\n{}", argument.trim()));
        }
        Some(prompt)
    }

    /// Built-in commands first, then skills.
    pub(super) fn commands(&self) -> Vec<&str> {
        let Some(typed) = self.editor.text().strip_prefix('/') else {
            return Vec::new();
        };
        if typed.contains(char::is_whitespace) {
            return Vec::new();
        }
        COMMANDS
            .iter()
            .copied()
            .chain(self.config.skills.iter().map(String::as_str))
            .filter(|name| name.starts_with(typed) && *name != typed)
            .collect()
    }

    /// Runs a slash command. Unknown `/words` are sent as normal text, so a
    /// message may start with a path.
    pub(super) fn command(&mut self, text: &str) -> bool {
        let Some(rest) = text.strip_prefix('/') else {
            return false;
        };
        let (name, argument) = rest.split_once(' ').unwrap_or((rest, ""));
        let argument = argument.trim();
        match name {
            "help" => {
                self.block(Block::Note);
                for line in HELP {
                    self.history.push(format!("{DIM}{line}{RESET}"));
                }
            }
            "mode" if argument.is_empty() => {
                let text = format!("mode: {} (modes: {}, full)", self.mode, MODES.join(", "));
                self.note(DIM, &text);
            }
            "mode" => {
                if MODES.contains(&argument) || argument == "full" {
                    self.set_mode(argument);
                } else {
                    self.note(ERROR, &format!("unknown mode `{argument}`"));
                }
            }
            "new" if self.running() => self.note(WARN, "A turn is running. Press esc first."),
            "new" => {
                self.ops.push(Op::NewThread);
                self.total = Usage::default();
                self.context = 0;
                self.note(DIM, "── new session ──");
            }
            "compact" if self.running() => {
                self.note(WARN, "A turn is running. Press esc first.");
            }
            "compact" => {
                self.note(DIM, "Summarizing the session…");
                self.ops.push(Op::Compact);
            }
            "undo" if self.running() => self.note(WARN, "A turn is running. Press esc first."),
            "undo" => self.ops.push(Op::Undo),
            "rewind" => self.ops.push(Op::Rewind),
            "mimir" if argument.is_empty() => self.note(WARN, "Usage: /mimir <question>"),
            "mimir" if self.running() => self.note(WARN, "A turn is running. Press esc first."),
            "mimir" => {
                self.note(DIM, "Asking Mímir…");
                self.ops.push(Op::Consult {
                    question: argument.to_owned(),
                });
            }
            "context" => self.ops.push(Op::Context),
            "fullscreen" => self.toggle_screen = true,
            "transcript" => self.open_transcript = true,
            "export" => {
                let path = if argument.is_empty() {
                    format!("odin-{}.txt", self.thread_id)
                } else {
                    argument.to_owned()
                };
                self.ops.push(Op::Export { path });
            }
            "btw" if argument.is_empty() => self.note(WARN, "Usage: /btw <question>"),
            "btw" if self.running() => self.note(WARN, "A turn is running. Press esc first."),
            "btw" => {
                self.note(DIM, "Asking aside…");
                self.ops.push(Op::Aside {
                    question: argument.to_owned(),
                });
            }
            "quit" | "exit" => self.quit = true,
            _ => return false,
        }
        true
    }
}
