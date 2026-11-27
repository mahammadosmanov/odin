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
    /// The model id, for the header and footer.
    pub model: String,
    /// The approval mode at start; empty when not known yet.
    pub mode: String,
    /// The working directory as shown (`~/` for home).
    pub cwd: String,
    /// Context window of the model in tokens, when known.
    pub context_window: Option<u64>,
    /// The working directory, for `@` file mentions.
    pub root: std::path::PathBuf,
    /// Shell commands run in the OS sandbox; `None` when not known (an
    /// attached UI), so the header makes no claim.
    pub sandbox: Option<bool>,
    /// Dollars per million tokens: input, output, cache read. Cache writes
    /// cost 1.25 × input.
    pub price: Option<[f64; 3]>,
    /// Prompts are kept here across runs (one JSON string per line).
    pub history_file: Option<std::path::PathBuf>,
    /// Use the alternate screen with a scrollable transcript.
    pub fullscreen: bool,
    /// Status line command (gets session JSON on stdin) and its left padding.
    pub status_command: Option<String>,
    /// Spaces before each status line row.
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
/// A longer prompt (a pasted log, say) is sent but not saved to the history
/// file, which nothing trims.
const HISTORY_MAX_PROMPT: usize = 16 * 1024;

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
    /// The model's open question: call id and options. Enter answers it.
    question: Option<(String, Vec<String>)>,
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
    /// Ctrl+G asked to edit the input in `$VISUAL` / `$EDITOR`.
    pub external_edit: bool,
    /// `/transcript` asked to open the transcript in `$VISUAL` / `$EDITOR`.
    pub open_transcript: bool,
    /// Ctrl+X was the last key (Ctrl+X Ctrl+E opens the editor).
    ctrl_x: bool,
    /// Long pasted texts, shown as `[Pasted text #N]` chips until sent.
    pastes: Vec<String>,
    /// The prompt that started the last turn, for Esc Esc.
    last_prompt: Option<String>,
    /// When Esc was pressed on an empty input; a second press rewinds.
    last_esc: Option<Instant>,
}

impl App {
    pub fn new(config: Config, width: usize, height: usize) -> Self {
        let sandbox = match config.sandbox {
            Some(true) => " · sandbox on",
            Some(false) => " · no sandbox",
            None => "",
        };
        // An attached UI learns the mode from the server (`mode_changed`),
        // so its header names none.
        let mode = if config.mode.is_empty() {
            String::new()
        } else {
            format!(" · {}", config.mode)
        };
        let header = format!(
            "{BOLD}Odin{RESET}{DIM} · {}{mode}{sandbox} · {}{RESET}",
            config.model, config.cwd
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
            question: None,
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
            external_edit: false,
            open_transcript: false,
            ctrl_x: false,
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

    /// A warning in the transcript (for the run loop).
    pub fn warn(&mut self, text: &str) {
        self.note(WARN, text);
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
            Event::Question {
                call_id,
                question,
                options,
            } => {
                if !self.focused {
                    self.notify = Some("Odin has a question".into());
                }
                self.note(BOLD, &format!("? {question}"));
                for (number, option) in options.iter().enumerate() {
                    self.note(DIM, &format!("  {}. {option}", number + 1));
                }
                self.question = Some((call_id, options));
            }
            Event::ApprovalRequested { request } => {
                if !self.focused {
                    self.notify = Some(format!("Odin asks: allow {}?", clean(&request.tool)));
                }
                self.approval = Some(request);
            }
            Event::TurnCompleted { stop, .. } => {
                self.question = None;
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
        let after_ctrl_x = std::mem::take(&mut self.ctrl_x);
        if after_ctrl_x && key.code == KeyCode::Char('e') && ctrl {
            self.external_edit = true;
            return;
        }
        match key.code {
            KeyCode::Char('c') if ctrl => {
                if self.running() {
                    self.ops.push(Op::Interrupt);
                } else if !self.editor.is_empty() {
                    // Up brings it back, as in Claude Code (notes
                    // `ui_ux_patterns.md`); kept in memory only.
                    self.editor.take();
                } else {
                    self.quit = true;
                }
            }
            KeyCode::Char('d') if ctrl && self.editor.is_empty() => self.quit = !self.running(),
            // Claude Code's Ctrl+G, or Ctrl+X Ctrl+E (notes `ui_ux_patterns.md`).
            KeyCode::Char('g') if ctrl => self.external_edit = true,
            KeyCode::Char('x') if ctrl => self.ctrl_x = true,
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
            // Claude Code's Esc Esc on typed text: clear it, keep it for Up.
            KeyCode::Esc => {
                if self
                    .last_esc
                    .take()
                    .is_some_and(|at| at.elapsed() < DOUBLE_ESC)
                {
                    self.editor.take();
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
        if let Some((call_id, options)) = self.question.take() {
            // A number picks a suggested answer.
            let text = text
                .trim()
                .parse::<usize>()
                .ok()
                .and_then(|number| options.get(number.wrapping_sub(1)).cloned())
                .unwrap_or(text);
            self.note(DIM, &format!("→ {}", first_line(&clean(&text))));
            self.ops.push(Op::Answer {
                call_id,
                text: Some(text),
            });
            return;
        }
        let text = self.skill_prompt(&text).unwrap_or(text);
        if let Some(path) = &self.config.history_file
            && text.len() <= HISTORY_MAX_PROMPT
        {
            use std::io::Write;
            let line = serde_json::to_string(&text).expect("serializes");
            // History is a convenience: a write error is not worth a message.
            let mut options = std::fs::OpenOptions::new();
            options.create(true).append(true);
            // Prompts can hold pasted secrets: only you may read the file.
            #[cfg(unix)]
            std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
            let _ = options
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
            let placeholder = if self.question.is_some() {
                "answer the question (a number picks a suggestion)"
            } else if self.running() {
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

mod commands;
mod lines;
use lines::*;
#[cfg(test)]
mod tests;
