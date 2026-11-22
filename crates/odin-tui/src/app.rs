//! The terminal UI state: engine events become lines, keys become ops.
//! No I/O here, so every behaviour is testable without a terminal.

use std::collections::VecDeque;
use std::time::Instant;

use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use odin_protocol::{Answer, ApprovalRequest, Event, Item, Op, StopReason, Usage};

use crate::editor::Editor;
use crate::render::{Frame, clean, fit, rows, width_of};
use crate::style::{ACCENT, BOLD, CODE, DIM, ERROR, ITALIC, OK, RESET, WARN};

/// What the UI shows before the first turn.
#[derive(Debug, Clone)]
pub struct Config {
    pub model: String,
    pub mode: String,
    pub cwd: String,
    /// Context window of the model in tokens, when known.
    pub context_window: Option<u64>,
    /// The working directory, for `@` file mentions.
    pub root: std::path::PathBuf,
    /// Shell commands run in the OS sandbox.
    pub sandbox: bool,
    /// Dollars per million tokens: input, output, cache read. Cache writes
    /// cost 1.25 × input.
    pub price: Option<[f64; 3]>,
    /// Prompts are kept here across runs (one JSON string per line).
    pub history_file: Option<std::path::PathBuf>,
    /// Use the alternate screen with a scrollable transcript.
    pub fullscreen: bool,
    /// Status line command (gets session JSON on stdin) and its left padding.
    pub status_command: Option<String>,
    pub status_padding: usize,
    /// Re-run the status line command this often, besides on changes.
    pub status_refresh: Option<std::time::Duration>,
    /// Where session logs are, for the status line's `transcript_path`.
    pub sessions_dir: Option<std::path::PathBuf>,
    /// Installed skill names: `/name` runs one.
    pub skills: Vec<String>,
}

/// At most this many saved prompts are loaded.
const HISTORY_LIMIT: usize = 1000;

fn load_history(path: Option<&std::path::Path>) -> Vec<String> {
    let Some(text) = path.and_then(|path| std::fs::read_to_string(path).ok()) else {
        return Vec::new();
    };
    let mut prompts: Vec<String> = text
        .lines()
        .filter_map(|line| serde_json::from_str(line).ok())
        .collect();
    let extra = prompts.len().saturating_sub(HISTORY_LIMIT);
    prompts.drain(..extra);
    prompts
}

const MODES: &[&str] = &["ask", "accept-edits", "read-only"];
const SPINNER: &[char] = &['⠋', '⠙', '⠹', '⠸', '⠼', '⠴', '⠦', '⠧', '⠇', '⠏'];
const PREVIEW_LINES: usize = 12;
/// Slash commands, for completion while typing `/name`.
const COMMANDS: &[&str] = &[
    "help",
    "mode",
    "new",
    "undo",
    "rewind",
    "context",
    "export",
    "fullscreen",
    "btw",
    "mimir",
    "compact",
    "quit",
];
/// Pastes longer than this (characters or lines) collapse to a chip.
const PASTE_CHARS: usize = 800;
const PASTE_LINES: usize = 3;
/// Two Esc presses this close together rewind the last turn.
const DOUBLE_ESC: std::time::Duration = std::time::Duration::from_millis(800);
/// File suggestions shown for an `@mention`, and files listed at most.
const MENTION_ROWS: usize = 5;
const MAX_FILES: usize = 20_000;

/// Files under `root`, honoring `.gitignore`, as relative paths.
fn list_files(root: &std::path::Path) -> Vec<String> {
    ignore::WalkBuilder::new(root)
        .build()
        .filter_map(Result::ok)
        .filter(|entry| entry.file_type().is_some_and(|kind| kind.is_file()))
        .filter_map(|entry| {
            entry
                .path()
                .strip_prefix(root)
                .ok()
                .map(|path| path.to_string_lossy().into_owned())
        })
        .take(MAX_FILES)
        .collect()
}

/// Items of a resumed conversation shown at start.
const RESUME_ITEMS: usize = 30;
/// Live output kept per running tool, and lines of it shown.
const TAIL_BYTES: usize = 4096;
const TAIL_LINES: usize = 3;

const HELP: &[&str] = &[
    "enter send (steers a running turn) · tab queue for after the turn",
    "ctrl+j or shift+enter newline · up/down history · ctrl+r search history for the typed text · esc stop the turn",
    "shift+tab cycle mode (ask → accept-edits → read-only) · ctrl+c clear, then quit",
    "!command runs your own shell command; the agent sees its output with your next message",
    "approvals: y allow once · a allow this exact action for the session · n deny",
    "/mode [name] · /new (new session) · /undo (restore files from the last change) · /rewind (drop the last turn and its file changes) · /context (what fills the context) · /export [file] (conversation as text) · /fullscreen (switch inline ↔ fullscreen) · /btw <question> (side question; the answer is not kept) · /mimir <question> (second opinion from --oracle-model) · /compact (continue from a summary) · /help · /quit",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Block {
    Start,
    User,
    Text,
    Tool,
    Note,
}

/// A tool call that has not finished.
#[derive(Debug)]
struct Running {
    id: String,
    label: String,
    /// The end of its output so far (raw; cleaned when shown).
    tail: String,
}

impl Running {
    /// Appends output. A carriage return restarts the line, as a terminal
    /// shows progress bars.
    fn push(&mut self, text: &str) {
        for (index, part) in text.split('\r').enumerate() {
            if index > 0 && !part.starts_with('\n') {
                let start = self.tail.rfind('\n').map_or(0, |at| at + 1);
                self.tail.truncate(start);
            }
            self.tail.push_str(part);
        }
        if self.tail.len() > TAIL_BYTES {
            let mut cut = self.tail.len() - TAIL_BYTES;
            while !self.tail.is_char_boundary(cut) {
                cut += 1;
            }
            self.tail.drain(..cut);
        }
    }
}

#[derive(Debug)]
struct Stream {
    id: String,
    reasoning: bool,
    /// Text after the last line break; shown live, committed at the next one.
    partial: String,
    /// Inside a fenced code block.
    code: bool,
}

#[derive(Debug)]
pub struct App {
    config: Config,
    mode: String,
    pub editor: Editor,
    pub width: usize,
    pub height: usize,
    /// Lines for scrollback at the next frame.
    history: Vec<String>,
    last: Block,
    running: Option<Instant>,
    approval: Option<ApprovalRequest>,
    /// Text sent while a turn runs, until the engine takes it.
    pending: VecDeque<String>,
    stream: Option<Stream>,
    tools: Vec<Running>,
    total: Usage,
    /// Tokens in the last model call: about the current context size.
    context: u64,
    pub thread_id: String,
    /// Ops for the engine, sent by the event loop.
    pub ops: Vec<Op>,
    pub quit: bool,
    pub tick: usize,
    /// Files under `root`, listed on the first `@`.
    files: Option<Vec<String>>,
    /// The terminal has focus (only known where it reports focus changes).
    pub focused: bool,
    /// A desktop notification for the event loop to send.
    pub notify: Option<String>,
    /// Files suggested for the `@mention` being typed.
    suggestions: Vec<String>,
    /// Rows from the status line command.
    pub status: Vec<String>,
    /// Something the status line shows changed.
    pub status_due: bool,
    /// The running turn called the plan tool.
    planned: bool,
    /// `/fullscreen` asked to switch between inline and fullscreen.
    pub toggle_screen: bool,
    /// Long pasted texts, shown as `[Pasted text #N]` chips until sent.
    pastes: Vec<String>,
    /// The prompt that started the last turn, for Esc Esc.
    last_prompt: Option<String>,
    /// When Esc was pressed on an empty input; a second press rewinds.
    last_esc: Option<Instant>,
}

impl App {
    pub fn new(config: Config, width: usize, height: usize) -> Self {
        let header = format!(
            "{BOLD}Odin{RESET}{DIM} · {} · {} · {} · {}{RESET}",
            config.model,
            config.mode,
            if config.sandbox {
                "sandbox on"
            } else {
                "no sandbox"
            },
            config.cwd
        );
        Self {
            mode: config.mode.clone(),
            editor: Editor::with_history(load_history(config.history_file.as_deref())),
            config,
            width,
            height,
            history: vec![header, format!("{DIM}/help for keys and commands{RESET}")],
            last: Block::Start,
            running: None,
            approval: None,
            pending: VecDeque::new(),
            stream: None,
            tools: Vec::new(),
            total: Usage::default(),
            context: 0,
            thread_id: String::new(),
            ops: Vec::new(),
            quit: false,
            tick: 0,
            files: None,
            focused: true,
            notify: None,
            suggestions: Vec::new(),
            status: Vec::new(),
            status_due: true,
            pastes: Vec::new(),
            toggle_screen: false,
            planned: false,
            last_prompt: None,
            last_esc: None,
        }
    }

    pub fn status_refresh(&self) -> Option<std::time::Duration> {
        self.config
            .status_refresh
            .filter(|_| self.config.status_command.is_some())
    }

    pub fn status_command(&self) -> Option<&str> {
        self.config.status_command.as_deref()
    }

    pub fn running(&self) -> bool {
        self.running.is_some()
    }

    /// Lines to write into scrollback now.
    pub fn take_history(&mut self) -> Vec<String> {
        std::mem::take(&mut self.history)
    }

    /// Adds a blank line between blocks of different kinds.
    fn block(&mut self, kind: Block) {
        let same = kind == self.last && matches!(kind, Block::Tool | Block::Note);
        if !same {
            self.history.push(String::new());
        }
        self.last = kind;
    }

    fn note(&mut self, style: &str, text: &str) {
        self.block(Block::Note);
        for line in clean(text).lines() {
            self.history.push(format!("{style}{line}{RESET}"));
        }
    }

    pub fn on_event(&mut self, event: Event) {
        match event {
            Event::ThreadStarted { thread_id, items } => {
                self.thread_id = thread_id;
                self.status_due = true;
                self.replay(items);
            }
            Event::TurnStarted { .. } => self.running = Some(Instant::now()),
            Event::ItemStarted {
                item: Item::UserMessage { text },
                ..
            } => {
                if self.pending.front() == Some(&text) {
                    self.pending.pop_front();
                }
                self.block(Block::User);
                let text = clean(&text);
                let mut lines = text.split('\n');
                let first = lines.next().unwrap_or_default();
                self.history.push(format!("{ACCENT}›{RESET} {first}"));
                self.history.extend(lines.map(|line| format!("  {line}")));
            }
            Event::ItemStarted {
                item_id,
                item: item @ (Item::AgentMessage { .. } | Item::Reasoning { .. }),
            } => {
                self.finish_stream();
                self.block(Block::Text);
                self.stream = Some(Stream {
                    id: item_id,
                    reasoning: matches!(item, Item::Reasoning { .. }),
                    partial: String::new(),
                    code: false,
                });
            }
            Event::ItemDelta { item_id, delta } => {
                if let Some(tool) = self.tools.iter_mut().find(|tool| tool.id == item_id) {
                    tool.push(&delta);
                } else if let Some(stream) = &mut self.stream
                    && stream.id == item_id
                {
                    stream.partial.push_str(&delta);
                    while let Some(at) = stream.partial.find('\n') {
                        let line: String = stream.partial.drain(..=at).collect();
                        self.history.push(style_line(
                            &line[..at],
                            &mut stream.code,
                            stream.reasoning,
                        ));
                    }
                }
            }
            Event::ItemCompleted {
                item_id,
                item: Item::AgentMessage { .. } | Item::Reasoning { .. },
            } => {
                if self
                    .stream
                    .as_ref()
                    .is_some_and(|stream| stream.id == item_id)
                {
                    self.finish_stream();
                }
            }
            Event::ItemStarted {
                item_id,
                item: Item::ToolCall { name, subject, .. },
            } => {
                self.planned |= name == "plan";
                let label = format!("{name} {}", first_line(&clean(&subject)));
                self.tools.push(Running {
                    id: item_id,
                    label,
                    tail: String::new(),
                });
            }
            Event::ItemCompleted {
                item_id,
                item:
                    Item::ToolCall {
                        name,
                        subject,
                        input,
                        output,
                        is_error,
                    },
            } => {
                self.tools.retain(|tool| tool.id != item_id);
                self.block(Block::Tool);
                let lines = tool_lines(
                    &name,
                    &subject,
                    &input,
                    output.as_deref().unwrap_or_default(),
                    is_error,
                    self.width,
                );
                self.history.extend(lines);
            }
            Event::ItemCompleted {
                item: Item::UserMessage { .. },
                ..
            } => {}
            Event::Usage { usage } => {
                self.status_due = true;
                self.total += usage;
                self.context = usage.input_tokens
                    + usage.cache_read_tokens
                    + usage.cache_write_tokens
                    + usage.output_tokens;
            }
            Event::SubagentUsage { usage } => self.total += usage,
            Event::ApprovalRequested { request } => {
                if !self.focused {
                    self.notify = Some(format!("Odin asks: allow {}?", request.tool));
                }
                self.approval = Some(request);
            }
            Event::TurnCompleted { stop, .. } => {
                if !self.focused {
                    self.notify = Some("Odin finished the turn".into());
                }
                self.finish_stream();
                self.running = None;
                self.tools.clear();
                self.approval = None;
                match stop {
                    StopReason::Interrupted => {
                        self.note(DIM, "■ interrupted");
                        // The engine dropped what was sent meanwhile; give it back.
                        let mut text: Vec<String> = self.pending.drain(..).collect();
                        if !text.is_empty() {
                            if !self.editor.is_empty() {
                                text.push(self.editor.text().to_owned());
                            }
                            self.editor.set(text.join("\n"));
                        }
                    }
                    StopReason::MaxTokens => {
                        self.note(WARN, "The answer hit the output limit. Ask to continue.");
                    }
                    StopReason::Refusal => self.note(WARN, "The provider declined this request."),
                    StopReason::RoundLimit => {
                        self.note(WARN, "Stopped: too many tool rounds in one turn.");
                    }
                    // A plan made in read-only mode: say how to go on
                    // (Claude Code ends plan mode with a choice).
                    StopReason::EndTurn if self.planned && self.mode == "read-only" => {
                        self.note(
                            ACCENT,
                            "Plan ready. Shift+Tab or /mode ask to start the work; or keep planning.",
                        );
                    }
                    _ => {}
                }
                self.planned = false;
            }
            Event::Error { message } => self.note(ERROR, &format!("✗ {message}")),
            Event::Unqueued { text } => {
                if let Some(index) = self.pending.iter().rposition(|pending| *pending == text) {
                    self.pending.remove(index);
                }
                let text = if self.editor.is_empty() {
                    text
                } else {
                    format!("{text}\n{}", self.editor.text())
                };
                self.editor.set(text);
            }
            Event::ModeChanged { mode } => {
                self.mode = mode;
                self.status_due = true;
            }
            Event::Notice { message } => self.note(DIM, &message),
        }
    }

    /// Shows the end of a resumed conversation, through the same paths as
    /// live events. Reasoning is left out to keep scrollback short.
    fn replay(&mut self, items: Vec<Item>) {
        let skip = items.len().saturating_sub(RESUME_ITEMS);
        if skip > 0 {
            self.note(DIM, &format!("… {skip} earlier items"));
        }
        for (index, item) in items.into_iter().enumerate().skip(skip) {
            let item_id = format!("resumed-{index}");
            match item {
                Item::AgentMessage { ref text } => {
                    let text = text.clone();
                    self.on_event(Event::ItemStarted {
                        item_id: item_id.clone(),
                        item: item.clone(),
                    });
                    self.on_event(Event::ItemDelta {
                        item_id: item_id.clone(),
                        delta: text,
                    });
                    self.on_event(Event::ItemCompleted { item_id, item });
                }
                Item::UserMessage { .. } => self.on_event(Event::ItemStarted { item_id, item }),
                Item::ToolCall { .. } => self.on_event(Event::ItemCompleted { item_id, item }),
                Item::Reasoning { .. } => {}
            }
        }
        if skip > 0 || self.last != Block::Start {
            self.note(DIM, "── resumed ──");
        }
    }

    fn finish_stream(&mut self) {
        if let Some(mut stream) = self.stream.take()
            && !stream.partial.is_empty()
        {
            self.history.push(style_line(
                &stream.partial,
                &mut stream.code,
                stream.reasoning,
            ));
        }
    }

    /// Pasted invisible characters (zero-width spaces, word joiners, BOMs,
    /// Unicode tag characters) are dropped: they can hide instructions you
    /// did not mean to send (Claude Code removes them too; notes
    /// `ui_ux_patterns.md`). Bidi overrides stay visible as `<U+…>`.
    pub fn on_paste(&mut self, text: &str) {
        if self.approval.is_none() {
            let visible: String = text
                .chars()
                .filter(|c| {
                    !matches!(c, '\u{200b}' | '\u{2060}'..='\u{2064}' | '\u{feff}' | '\u{e0000}'..='\u{e007f}')
                })
                .collect();
            let text = clean(&visible);
            // Long pastes collapse to a chip, expanded when sent (Claude
            // Code: over 800 characters or three lines).
            let lines = text.lines().count();
            if text.chars().count() > PASTE_CHARS || lines > PASTE_LINES {
                self.pastes.push(text);
                let chip = format!("[Pasted text #{} +{lines} lines]", self.pastes.len());
                self.editor.insert(&chip);
            } else {
                self.editor.insert(&text);
            }
        }
    }

    /// Replaces paste chips with their text.
    fn expand_pastes(&self, text: &str) -> String {
        let mut text = text.to_owned();
        for (index, paste) in self.pastes.iter().enumerate() {
            let lines = paste.lines().count();
            let chip = format!("[Pasted text #{} +{lines} lines]", index + 1);
            text = text.replace(&chip, &format!("<pasted_text>\n{paste}\n</pasted_text>"));
        }
        text
    }

    pub fn on_key(&mut self, key: KeyEvent) {
        if key.kind == KeyEventKind::Release {
            return;
        }
        self.key(key);
        self.suggestions = self.matches();
    }

    /// Commands that start with the `/name` being typed (no argument yet).
    /// `/name args` for an installed skill (not a built-in command) becomes
    /// a request to load and follow it (skills absorb slash commands).
    fn skill_prompt(&self, text: &str) -> Option<String> {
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
    fn commands(&self) -> Vec<&str> {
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

    fn key(&mut self, key: KeyEvent) {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        if let Some(request) = &self.approval {
            let answer = match key.code {
                KeyCode::Char('y') => Some(Answer::AllowOnce),
                KeyCode::Char('a') => Some(Answer::AllowSession),
                KeyCode::Char('n') => Some(Answer::Deny),
                KeyCode::Esc => {
                    self.ops.push(Op::Interrupt);
                    None
                }
                KeyCode::Char('c') if ctrl => {
                    self.ops.push(Op::Interrupt);
                    None
                }
                _ => None,
            };
            if let Some(answer) = answer {
                self.ops.push(Op::Approve {
                    call_id: request.call_id.clone(),
                    answer,
                });
                self.approval = None;
            }
            return;
        }
        match key.code {
            KeyCode::Char('c') if ctrl => {
                if self.running() {
                    self.ops.push(Op::Interrupt);
                } else if !self.editor.is_empty() {
                    self.editor.set(String::new());
                } else {
                    self.quit = true;
                }
            }
            KeyCode::Char('d') if ctrl && self.editor.is_empty() => self.quit = !self.running(),
            KeyCode::Esc if self.running() => self.ops.push(Op::Interrupt),
            // Take back the newest queued or steering text (Codex users
            // asked for this; notes `ui_ux_patterns.md`).
            KeyCode::Up if self.running() && self.editor.is_empty() && !self.pending.is_empty() => {
                self.ops.push(Op::Unqueue);
            }
            // Codex-style Esc Esc: drop the last turn and edit its prompt.
            KeyCode::Esc if self.editor.is_empty() => {
                if self
                    .last_esc
                    .take()
                    .is_some_and(|at| at.elapsed() < DOUBLE_ESC)
                {
                    self.ops.push(Op::Rewind);
                    if let Some(text) = self.last_prompt.take() {
                        self.editor.set(text);
                    }
                } else {
                    self.last_esc = Some(Instant::now());
                }
            }
            KeyCode::BackTab => {
                let next = MODES
                    .iter()
                    .position(|mode| *mode == self.mode)
                    .map_or(MODES[0], |index| MODES[(index + 1) % MODES.len()]);
                self.set_mode(next);
            }
            KeyCode::Enter if key.modifiers.is_empty() => self.submit(false),
            KeyCode::Tab if !self.commands().is_empty() => {
                let name = self.commands()[0].to_owned();
                self.editor.set(format!("/{name} "));
            }
            KeyCode::Tab if self.editor.mention().is_some() => {
                if let Some(path) = self.matches().into_iter().next() {
                    self.editor.complete_mention(&path);
                }
            }
            KeyCode::Tab => self.submit(true),
            _ => {
                self.editor.key(key);
            }
        }
    }

    /// Files that match the `@mention` at the cursor, best first: every
    /// typed character in order, shorter paths first.
    fn matches(&mut self) -> Vec<String> {
        let Some(query) = self.editor.mention().map(str::to_lowercase) else {
            return Vec::new();
        };
        let root = self.config.root.clone();
        let files = self.files.get_or_insert_with(|| list_files(&root));
        let mut found: Vec<&String> = files
            .iter()
            .filter(|path| {
                let mut chars = path.chars().flat_map(char::to_lowercase);
                query.chars().all(|wanted| chars.any(|c| c == wanted))
            })
            .collect();
        found.sort_by_key(|path| (!path.to_lowercase().contains(&query), path.len()));
        found.into_iter().take(MENTION_ROWS).cloned().collect()
    }

    fn set_mode(&mut self, mode: &str) {
        self.mode = mode.to_owned();
        self.status_due = true;
        self.ops.push(Op::SetMode {
            mode: mode.to_owned(),
        });
    }

    fn submit(&mut self, queue: bool) {
        if self.editor.text().trim().is_empty() {
            return;
        }
        let text = self.editor.take();
        let text = self.expand_pastes(&text);
        let text = self.skill_prompt(&text).unwrap_or(text);
        if let Some(path) = &self.config.history_file {
            use std::io::Write;
            let line = serde_json::to_string(&text).expect("serializes");
            // History is a convenience: a write error is not worth a message.
            let _ = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(path)
                .and_then(|mut file| writeln!(file, "{line}"));
        }
        if self.command(&text) {
            return;
        }
        if let Some(command) = text
            .strip_prefix('!')
            .map(str::trim)
            .filter(|c| !c.is_empty())
        {
            if self.running() {
                self.note(WARN, "A turn is running. Press esc first.");
            } else {
                self.ops.push(Op::Shell {
                    command: command.to_owned(),
                });
            }
            return;
        }
        if self.running() {
            self.pending.push_back(text.clone());
            self.ops.push(if queue {
                Op::Queue { text }
            } else {
                Op::Send { text }
            });
        } else {
            self.last_prompt = Some(text.clone());
            self.ops.push(Op::Send { text });
        }
    }

    /// Runs a slash command. Unknown `/words` are sent as normal text, so a
    /// message may start with a path.
    fn command(&mut self, text: &str) -> bool {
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

    /// The live area: streaming text, running tools, queued input, an
    /// approval question, the input box, and the footer.
    pub fn frame(&self) -> Frame {
        let width = self.width.max(10);
        let mut lines = Vec::new();
        if let Some(stream) = &self.stream
            && !stream.partial.is_empty()
        {
            // Show the tail of a very long unfinished line; the whole line
            // goes to scrollback when it ends.
            let max = width * 3;
            let text = clean(&stream.partial);
            let text = if width_of(&text) > max {
                let skip = text.chars().count().saturating_sub(max - 1);
                format!("…{}", text.chars().skip(skip).collect::<String>())
            } else {
                text
            };
            lines.push(style_line(
                &text,
                &mut stream.code.clone(),
                stream.reasoning,
            ));
        }
        let spin = SPINNER[self.tick % SPINNER.len()];
        for tool in &self.tools {
            lines.push(format!(
                "{ACCENT}{spin}{RESET} {}",
                fit(&tool.label, width - 3)
            ));
            let tail = clean(&tool.tail);
            let shown: Vec<&str> = tail
                .lines()
                .filter(|line| !line.trim().is_empty())
                .collect();
            for line in &shown[shown.len().saturating_sub(TAIL_LINES)..] {
                lines.push(format!("  {DIM}│ {}{RESET}", fit(line, width - 5)));
            }
        }
        for text in &self.pending {
            let line = format!("↳ {}", first_line(&clean(text)));
            lines.push(format!("{DIM}{}{RESET}", fit(&line, width - 1)));
        }
        let cursor;
        if let Some(request) = &self.approval {
            lines.extend(approval_lines(request, width, self.height));
            cursor = None;
        } else {
            for (index, path) in self.suggestions.iter().enumerate() {
                let mark = if index == 0 { "tab" } else { "   " };
                lines.push(format!("{DIM}{mark}{RESET} @{}", fit(path, width - 6)));
            }
            let commands = self.commands();
            if !commands.is_empty() {
                let list = format!("/{}", commands.join("  /"));
                lines.push(format!("{DIM}tab{RESET} {}", fit(&list, width - 5)));
            }
            lines.push(format!("{DIM}{}{RESET}", "─".repeat(width - 1)));
            let placeholder = if self.running() {
                "steer: type to add to the running turn"
            } else {
                "Ask Odin"
            };
            let (rows, (row, column)) = self.editor.render(width, placeholder);
            cursor = Some((lines.len() + row, column));
            lines.extend(rows);
        }
        let pad = " ".repeat(self.config.status_padding);
        for row in &self.status {
            lines.push(fit(&format!("{pad}{row}"), width - 1));
        }
        lines.push(self.footer(width));
        Frame { lines, cursor }
    }

    /// Context use in tenths of a percent, when the window is known.
    fn context_tenths(&self) -> Option<u64> {
        let window = self.config.context_window.filter(|window| *window > 0)?;
        Some(self.context * 1000 / window)
    }

    /// Session cost in dollars, when the price is known.
    fn cost(&self) -> Option<f64> {
        let [input, output, cache_read] = self.config.price?;
        let usage = &self.total;
        Some(
            (usage.input_tokens as f64 * input
                + usage.cache_write_tokens as f64 * input * 1.25
                + usage.cache_read_tokens as f64 * cache_read
                + usage.output_tokens as f64 * output)
                / 1_000_000.0,
        )
    }

    /// Session JSON for the status line, in Claude Code's field names (a
    /// subset), so existing scripts work.
    pub fn status_input(&self) -> String {
        let window = self.config.context_window;
        let used = self.context_tenths().map(|tenths| tenths / 10);
        serde_json::json!({
            "cwd": self.config.root,
            "session_id": self.thread_id,
            "transcript_path": self.config.sessions_dir.as_ref()
                .filter(|_| !self.thread_id.is_empty())
                .map(|dir| dir.join(format!("{}.jsonl", self.thread_id))),
            "model": {"id": self.config.model, "display_name": self.config.model},
            "workspace": {"current_dir": self.config.root, "project_dir": self.config.root},
            "version": env!("CARGO_PKG_VERSION"),
            "cost": {"total_cost_usd": self.cost()},
            "context_window": {
                "total_input_tokens": self.total.input_tokens + self.total.cache_read_tokens + self.total.cache_write_tokens,
                "total_output_tokens": self.total.output_tokens,
                "context_window_size": window,
                "used_percentage": used,
                "remaining_percentage": used.map(|used| 100u64.saturating_sub(used)),
            },
            "odin": {"mode": self.mode},
        })
        .to_string()
            + "\n"
    }

    /// Status on the left, model and context on the right. Hints go
    /// first when the line is too narrow, then the right side.
    fn footer(&self, width: usize) -> String {
        let (left, hint) = match self.running {
            Some(start) => (
                format!(
                    "{ACCENT}{}{RESET} working {}s",
                    SPINNER[self.tick % SPINNER.len()],
                    start.elapsed().as_secs()
                ),
                " · esc stop · enter steer · tab queue",
            ),
            None => (mode_label(&self.mode), " · shift+tab mode · /help"),
        };
        let mut right = self.config.model.clone();
        if let Some(tenths) = self.context_tenths() {
            let percent = if tenths < 100 {
                format!("{}.{}", tenths / 10, tenths % 10)
            } else {
                (tenths / 10).to_string()
            };
            right.push_str(&format!(" · {percent}% context"));
        }
        let input =
            self.total.input_tokens + self.total.cache_read_tokens + self.total.cache_write_tokens;
        if let Some(hit) = (self.total.cache_read_tokens * 100).checked_div(input) {
            right.push_str(&format!(" · cache {hit}%"));
        }
        if let Some(cost) = self.cost() {
            right.push_str(&format!(" · ${cost:.2}"));
        }
        let full = format!("{left}{DIM}{hint}{RESET}");
        for (left, right) in [
            (&full, right.as_str()),
            (&left, &right),
            (&full, ""),
            (&left, ""),
        ] {
            let used = width_of(left) + width_of(right);
            if used + 2 <= width || right.is_empty() && used < width {
                let gap = " ".repeat(width - 1 - used);
                return format!("{left}{gap}{DIM}{right}{RESET}");
            }
        }
        left
    }
}

fn mode_label(mode: &str) -> String {
    let color = match mode {
        "full" => ERROR,
        "accept-edits" => OK,
        "read-only" => ACCENT,
        _ => "",
    };
    format!("{color}{mode}{RESET}")
}

fn first_line(text: &str) -> &str {
    text.lines().next().unwrap_or_default()
}

/// Styles one line of Markdown and keeps every character, so copied text
/// is exactly what the model wrote.
fn style_line(line: &str, code: &mut bool, reasoning: bool) -> String {
    let text = clean(line);
    if reasoning {
        return format!("{DIM}{ITALIC}{text}");
    }
    let trimmed = text.trim_start();
    if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
        *code = !*code;
        return format!("{DIM}{text}");
    }
    if *code {
        return format!("{CODE}{text}");
    }
    if trimmed.starts_with('#') && trimmed.trim_start_matches('#').starts_with(' ') {
        return format!("{BOLD}{ACCENT}{text}");
    }
    let mut out = String::with_capacity(text.len());
    let (mut bold, mut span) = (false, false);
    let style = |bold: bool, span: bool| {
        format!(
            "{RESET}{}{}",
            if bold { BOLD } else { "" },
            if span { CODE } else { "" }
        )
    };
    let mut rest = text.as_str();
    while let Some(c) = rest.chars().next() {
        if c == '`' {
            span = !span;
            if span {
                out.push_str(&style(bold, span));
                out.push('`');
            } else {
                out.push('`');
                out.push_str(&style(bold, span));
            }
            rest = &rest[1..];
        } else if !span && rest.starts_with("**") {
            bold = !bold;
            if bold {
                out.push_str(&style(bold, span));
                out.push_str("**");
            } else {
                out.push_str("**");
                out.push_str(&style(bold, span));
            }
            rest = &rest[2..];
        } else {
            out.push(c);
            rest = &rest[c.len_utf8()..];
        }
    }
    out
}

/// A finished tool call: a status line and a short preview.
fn tool_lines(
    name: &str,
    subject: &str,
    input: &str,
    output: &str,
    is_error: bool,
    width: usize,
) -> Vec<String> {
    let mark = if is_error {
        format!("{ERROR}✗{RESET}")
    } else {
        format!("{OK}✓{RESET}")
    };
    let subject = clean(subject);
    let mut lines = vec![format!(
        "{mark} {BOLD}{name}{RESET} {}",
        fit(first_line(&subject), width.saturating_sub(name.len() + 4))
    )];
    let input: serde_json::Value = serde_json::from_str(input).unwrap_or_default();
    let output = clean(output);
    let body: Vec<String> = if is_error {
        head(&output, 6)
            .into_iter()
            .map(|line| format!("{ERROR}{line}"))
            .collect()
    } else {
        match name {
            "edit" => diff(
                input["old_string"].as_str().unwrap_or_default(),
                input["new_string"].as_str().unwrap_or_default(),
            ),
            "plan" => input["steps"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|step| {
                    let mark = match step["status"].as_str() {
                        Some("completed") => format!("{OK}✓{RESET}"),
                        Some("in_progress") => format!("{ACCENT}▶{RESET}"),
                        _ => format!("{DIM}○{RESET}"),
                    };
                    let text = clean(step["step"].as_str().unwrap_or_default());
                    format!("{mark} {}", fit(first_line(&text), width.saturating_sub(4)))
                })
                .collect(),
            "write" => {
                let content = input["content"].as_str().unwrap_or_default();
                vec![format!("{DIM}{} lines", content.lines().count())]
            }
            "bash" => {
                let all: Vec<&str> = output.lines().collect();
                let tail = &all[all.len().saturating_sub(5)..];
                let mut lines: Vec<String> = Vec::new();
                if all.len() > tail.len() {
                    lines.push(format!("{DIM}… {} lines above", all.len() - tail.len()));
                }
                lines.extend(tail.iter().map(|line| format!("{DIM}{line}")));
                lines
            }
            _ if output.lines().count() <= 1 => vec![format!("{DIM}{output}")],
            _ => vec![format!("{DIM}{} lines", output.lines().count())],
        }
    };
    let room = width.saturating_sub(5);
    lines.extend(
        body.into_iter()
            .map(|line| format!("  {DIM}│{RESET} {}", fit_styled(&line, room))),
    );
    lines
}

/// The changed lines of an edit: common leading and trailing lines dropped.
fn diff(old: &str, new: &str) -> Vec<String> {
    let old: Vec<&str> = old.lines().collect();
    let new: Vec<&str> = new.lines().collect();
    let prefix = old.iter().zip(&new).take_while(|(a, b)| a == b).count();
    let suffix = old[prefix..]
        .iter()
        .rev()
        .zip(new[prefix..].iter().rev())
        .take_while(|(a, b)| a == b)
        .count();
    let removed = &old[prefix..old.len() - suffix];
    let added = &new[prefix..new.len() - suffix];
    let mut lines: Vec<String> = removed
        .iter()
        .map(|line| format!("{ERROR}- {}", clean(line)))
        .chain(added.iter().map(|line| format!("{OK}+ {}", clean(line))))
        .collect();
    if lines.len() > PREVIEW_LINES {
        let more = lines.len() - PREVIEW_LINES;
        lines.truncate(PREVIEW_LINES);
        lines.push(format!("{DIM}… {more} more lines"));
    }
    lines
}

fn head(text: &str, count: usize) -> Vec<String> {
    let all: Vec<&str> = text.lines().collect();
    let mut lines: Vec<String> = all
        .iter()
        .take(count)
        .map(|line| (*line).to_owned())
        .collect();
    if all.len() > count {
        lines.push(format!("… {} more lines", all.len() - count));
    }
    lines
}

/// `fit` for a line that starts with one style code.
fn fit_styled(line: &str, max: usize) -> String {
    match line.strip_prefix('\x1b').and_then(|rest| rest.find('m')) {
        Some(end) => {
            let (style, text) = line.split_at(end + 2);
            format!("{style}{}{RESET}", fit(text, max))
        }
        None => fit(line, max),
    }
}

/// The question for an approval, with the full command or change.
fn approval_lines(request: &ApprovalRequest, width: usize, height: usize) -> Vec<String> {
    let mut lines = vec![format!(
        "{WARN}{BOLD}Allow {}?{RESET} {DIM}{}{RESET}",
        request.tool,
        clean(&request.reason)
    )];
    let input: serde_json::Value = serde_json::from_str(&request.input).unwrap_or_default();
    let mut body: Vec<String> = clean(&request.subject).lines().map(str::to_owned).collect();
    match request.tool.as_str() {
        "edit" => body.extend(diff(
            input["old_string"].as_str().unwrap_or_default(),
            input["new_string"].as_str().unwrap_or_default(),
        )),
        "write" => body.extend(
            clean(input["content"].as_str().unwrap_or_default())
                .lines()
                .map(|line| format!("{OK}+ {line}")),
        ),
        _ => {}
    }
    // Budget terminal rows (long lines wrap), leaving room for the footer.
    let inner = width.saturating_sub(2).max(1);
    let budget = height.saturating_sub(6).max(3);
    let total = body.len();
    let mut used = 0;
    for (index, line) in body.into_iter().enumerate() {
        let need = rows(&line, inner);
        if used + need > budget {
            if index == 0 {
                // One huge line: show its start.
                let cut = fit_styled(&line, (budget - 1) * inner);
                lines.push(format!("{WARN}│{RESET} {cut}{RESET}"));
            }
            lines.push(format!(
                "{WARN}│ … more not shown ({total} lines in all){RESET}"
            ));
            break;
        }
        used += need;
        lines.push(format!("{WARN}│{RESET} {line}{RESET}"));
    }
    lines.push(format!(
        "{WARN}╰{RESET} {BOLD}y{RESET} allow once · {BOLD}a{RESET} allow for this session · {BOLD}n{RESET} deny · {BOLD}esc{RESET} stop"
    ));
    lines
}

#[cfg(test)]
mod tests;
