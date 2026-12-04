//! [`Thread`]: one conversation, its tool state, and its log.

use super::*;

/// One conversation: its messages, tool state, and log.
#[derive(Debug)]
pub struct Thread {
    /// The session id (also its log's file name).
    pub id: String,
    /// The working directory; tools and the guard use it.
    pub cwd: PathBuf,
    /// The conversation, oldest first.
    pub messages: Vec<Message>,
    /// Tokens of all model calls so far.
    pub usage: Usage,
    /// Turns finished so far.
    pub turns: u64,
    pub(crate) tools: Arc<odin_tools::Context>,
    pub(crate) log: Option<SessionLog>,
    /// Numbers of the turns run in this process that are not rewound
    /// (their file changes are in the undo journal).
    pub(crate) turn_numbers: Vec<u64>,
    /// The working tree before this turn's first shell command.
    pub(crate) shell_baseline: std::sync::Mutex<Option<crate::changes::Baseline>>,
    /// Folders below `cwd` already checked for instruction files.
    pub(crate) checked_folders: std::sync::Mutex<std::collections::HashSet<PathBuf>>,
    /// The approval mode the model was last told about (`None`: the
    /// default, `ask`, which needs no note).
    pub(crate) told_mode: Option<crate::guard::Mode>,
    /// Why the thread started (`startup`, `resume`, `compact`): its next
    /// turn runs SessionStart hooks with this source, then clears it
    /// (Claude Code hooks reference: SessionStart matchers).
    pub(crate) session_start: Option<&'static str>,
    /// Resumed from a forked log; the next message says so.
    pub(crate) forked: bool,
    /// The last turn ended with a hook deferring its one tool call; the
    /// next turn runs that call (through hooks and permissions) first.
    pub(crate) deferred: bool,
}

impl Thread {
    /// A thread resumed from a forked log: its SessionStart source is `fork`.
    pub fn mark_forked(&mut self) {
        self.session_start = Some("fork");
        self.forked = true;
    }

    /// Instruction files of the folders a file tool touched below `cwd`,
    /// each folder once per thread, for the end of the tool result. Hermes
    /// does this so the system prompt stays the same; Claude Code also loads
    /// subdirectory files on demand (notes `general_agents_and_security.md`).
    pub(crate) fn folder_instructions(&self, tool: &str, input: &str) -> String {
        if !matches!(
            tool,
            "read" | "write" | "edit" | "hashline_edit" | "grep" | "glob"
        ) {
            return String::new();
        }
        let Some(path) = serde_json::from_str::<serde_json::Value>(input)
            .ok()
            .and_then(|value| value["path"].as_str().map(PathBuf::from))
        else {
            return String::new();
        };
        let mut checked = self
            .checked_folders
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        crate::context::folder_instructions(&self.cwd, &self.cwd.join(path), &mut checked)
    }

    /// A new thread. With `data_dir`, the thread is logged to
    /// `data_dir/sessions/<id>.jsonl` and long tool output goes to
    /// `data_dir/spill/<id>/`.
    pub fn new(cwd: PathBuf, model: &str, data_dir: Option<&Path>) -> Result<Self, Error> {
        Self::child(cwd, model, data_dir, None)
    }

    /// A new thread whose log names `parent` as where it came from.
    pub(crate) fn child(
        cwd: PathBuf,
        model: &str,
        data_dir: Option<&Path>,
        parent: Option<&str>,
    ) -> Result<Self, Error> {
        let id = session::new_thread_id();
        let log = match data_dir {
            Some(dir) => Some(SessionLog::create(
                dir.join("sessions").join(format!("{id}.jsonl")),
                &Entry::Header {
                    version: session::FORMAT_VERSION,
                    thread: id.clone(),
                    cwd: cwd.clone(),
                    model: model.to_owned(),
                    created: session::unix_now(),
                    parent: parent.map(str::to_owned),
                },
            )?),
            None => None,
        };
        let spill = spill_dir(data_dir, &id);
        Ok(Self {
            tools: Arc::new(tool_context(cwd.clone(), spill)),
            id,
            cwd,
            messages: Vec::new(),
            usage: Usage::default(),
            turns: 0,
            log,
            turn_numbers: Vec::new(),
            shell_baseline: std::sync::Mutex::new(None),
            checked_folders: std::sync::Mutex::default(),
            told_mode: None,
            session_start: Some("startup"),
            forked: false,
            deferred: false,
        })
    }

    /// Reopens a logged thread to continue it.
    pub fn resume(path: PathBuf, data_dir: Option<&Path>) -> Result<Self, Error> {
        let (log, entries) = SessionLog::open(path)?;
        let mut entries = entries.into_iter();
        let Some(Entry::Header {
            version,
            thread: id,
            cwd,
            ..
        }) = entries.next()
        else {
            return Err(Error::Session("the log has no header".into()));
        };
        if version > session::FORMAT_VERSION {
            return Err(Error::Session(format!(
                "log format {version} is newer than this Odin ({})",
                session::FORMAT_VERSION
            )));
        }
        // Tools would fail one by one with "No such file"; say it once.
        if !cwd.is_dir() {
            return Err(Error::Session(format!(
                "the session's folder {} no longer exists",
                cwd.display()
            )));
        }
        let mut thread = Self {
            tools: Arc::new(tool_context(cwd.clone(), spill_dir(data_dir, &id))),
            id,
            cwd,
            messages: Vec::new(),
            usage: Usage::default(),
            turns: 0,
            log: None,
            turn_numbers: Vec::new(),
            shell_baseline: std::sync::Mutex::new(None),
            checked_folders: std::sync::Mutex::default(),
            told_mode: None,
            session_start: Some("resume"),
            forked: false,
            deferred: false,
        };
        for entry in entries {
            match entry {
                Entry::Message { message } => thread.push(message)?,
                Entry::Turn { turn, usage, stop } => {
                    thread.turns = turn;
                    thread.usage += usage;
                    thread.deferred = stop == StopReason::ToolDeferred;
                }
                Entry::Header { .. } => {
                    return Err(Error::Session("second header in the log".into()));
                }
                Entry::Decision { .. } => {}
                Entry::Rewind { messages } => {
                    thread.messages.truncate(messages);
                    thread.deferred = false;
                }
            }
        }
        thread.log = Some(log);
        thread.recheck_folders();
        Ok(thread)
    }

    /// Marks as checked exactly the folders whose instructions are in the
    /// conversation (after resume or rewind).
    fn recheck_folders(&mut self) {
        let marker = "<folder_instructions file=\"";
        let cwd = self.cwd.canonicalize().unwrap_or_else(|_| self.cwd.clone());
        let mut checked = std::collections::HashSet::new();
        for part in self.messages.iter().flat_map(|message| &message.content) {
            let Part::ToolResult { content, .. } = part else {
                continue;
            };
            for rest in content.split(marker).skip(1) {
                let Some((file, _)) = rest.split_once('"') else {
                    continue;
                };
                let mut dir = cwd.join(file);
                dir.pop();
                if let Ok(dir) = dir.canonicalize() {
                    // Its parents below cwd were checked first.
                    for ancestor in dir.ancestors() {
                        if !ancestor.starts_with(&cwd) || ancestor == cwd {
                            break;
                        }
                        checked.insert(ancestor.to_owned());
                    }
                }
            }
        }
        *self
            .checked_folders
            .get_mut()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = checked;
    }

    /// A new thread that continues from a summary of an earlier one: its
    /// first message is the preamble plus the summary.
    pub fn handoff(
        cwd: PathBuf,
        model: &str,
        data_dir: Option<&Path>,
        from: &str,
        summary: &str,
    ) -> Result<Self, Error> {
        let mut thread = Self::child(cwd, model, data_dir, Some(from))?;
        let text = format!(
            "{}\n\n<handoff from=\"{from}\">\nThis session continues an earlier one. Summary of it:\n\n{summary}\n</handoff>",
            preamble(&thread.cwd)
        );
        thread.push(Message::user_text(text))?;
        Ok(thread)
    }

    /// Restores files changed by write and edit in the latest turn that
    /// changed any; returns their paths.
    pub fn undo(&self) -> std::io::Result<Vec<PathBuf>> {
        self.tools.undo()
    }

    /// Files the last undo or rewind left alone.
    pub fn kept_by_last_undo(&self) -> Vec<PathBuf> {
        self.tools.kept_by_last_undo()
    }

    /// Runs the user's own shell command in the thread's directory, outside
    /// the sandbox (the user typed it), with secrets scrubbed as for tools.
    pub async fn shell(&self, command: &str, call_id: &str) -> Output {
        let input = serde_json::json!({ "command": command, "outside_sandbox": true }).to_string();
        Tool::Bash.run(&input, call_id, &self.tools, None).await
    }

    /// Removes the last turn: the conversation goes back to just before its
    /// prompt, and files that write and edit changed in it are restored
    /// (only for turns run in this process). `None`: nothing to rewind.
    pub fn rewind(&mut self) -> Result<Option<Vec<PathBuf>>, Error> {
        // A turn starts with a user message that holds no tool results.
        let Some(start) = self.messages.iter().rposition(|message| {
            message.role == Role::User
                && !message
                    .content
                    .iter()
                    .any(|part| matches!(part, Part::ToolResult { .. }))
        }) else {
            return Ok(None);
        };
        let restored = match self.turn_numbers.pop() {
            Some(turn) => self.tools.undo_since(turn)?,
            None => Vec::new(),
        };
        self.messages.truncate(start);
        self.deferred = false;
        self.recheck_folders();
        self.record(&Entry::Rewind { messages: start })?;
        Ok(Some(restored))
    }

    /// `read` tags lines for `hashline_edit`.
    pub fn set_hashline(&mut self, on: bool) {
        if let Some(tools) = Arc::get_mut(&mut self.tools) {
            tools.hashline = on;
        }
    }

    /// Runs shell commands in the OS sandbox (see `odin_tools::Context`).
    pub fn set_sandbox(&mut self, on: bool) {
        if let Some(tools) = Arc::get_mut(&mut self.tools) {
            tools.sandbox = on;
        }
    }

    /// Lets sandboxed commands use the egress proxy on this port.
    pub fn set_proxy(&mut self, port: Option<u16>) {
        if let Some(tools) = Arc::get_mut(&mut self.tools) {
            tools.proxy_port = port;
        }
    }

    /// Removes these environment variables from tool processes.
    pub fn scrub_env(&mut self, names: Vec<String>) {
        if let Some(tools) = Arc::get_mut(&mut self.tools) {
            tools.scrub_env = names;
        }
    }

    /// The session log, unless logging is off.
    pub fn log_path(&self) -> Option<&Path> {
        self.log.as_ref().map(SessionLog::path)
    }

    /// The conversation so far as display items, for a client that opens
    /// an existing thread. Tool calls carry their results.
    pub fn items(&self) -> Vec<Item> {
        let results: std::collections::HashMap<&str, (&str, bool)> = self
            .messages
            .iter()
            .flat_map(|message| &message.content)
            .filter_map(|part| match part {
                Part::ToolResult {
                    call_id,
                    content,
                    is_error,
                } => Some((call_id.as_str(), (content.as_str(), *is_error))),
                _ => None,
            })
            .collect();
        let mut items = Vec::new();
        for (index, message) in self.messages.iter().enumerate() {
            for part in &message.content {
                items.push(match (message.role, part) {
                    (Role::User, Part::Text { text }) if index == 0 => {
                        let own = strip_preamble(text);
                        if own.is_empty() {
                            continue;
                        }
                        Item::UserMessage {
                            text: own.to_owned(),
                        }
                    }
                    (Role::User, Part::Text { text }) => Item::UserMessage { text: text.clone() },
                    (Role::Assistant, Part::Text { text }) => {
                        Item::AgentMessage { text: text.clone() }
                    }
                    (Role::Assistant, Part::Reasoning { text, .. }) if !text.is_empty() => {
                        Item::Reasoning { text: text.clone() }
                    }
                    (Role::Assistant, Part::ToolCall { id, name, input }) => {
                        let result = results.get(id.as_str());
                        Item::ToolCall {
                            name: name.clone(),
                            subject: subject(name, input),
                            input: input.clone(),
                            output: result.map(|(content, _)| (*content).to_owned()),
                            is_error: result.is_some_and(|(_, is_error)| *is_error),
                        }
                    }
                    _ => continue,
                });
            }
        }
        items
    }

    /// Appends a message. A user message right after another user message
    /// (possible only after a failed model call) joins it, because providers
    /// expect turns to alternate.
    pub(crate) fn push(&mut self, message: Message) -> Result<(), Error> {
        if let Some(log) = &mut self.log {
            log.append(&Entry::Message {
                message: message.clone(),
            })?;
        }
        match self.messages.last_mut() {
            Some(last) if last.role == Role::User && message.role == Role::User => {
                last.content.extend(message.content);
            }
            _ => self.messages.push(message),
        }
        Ok(())
    }

    pub(crate) fn record(&mut self, entry: &Entry) -> Result<(), Error> {
        if let Some(log) = &mut self.log {
            log.append(entry)?;
        }
        Ok(())
    }

    pub(crate) fn finish_turn(&mut self, stop: StopReason, usage: Usage) -> Result<(), Error> {
        self.usage += usage;
        if let Some(log) = &mut self.log {
            log.append(&Entry::Turn {
                turn: self.turns,
                stop,
                usage,
            })?;
        }
        Ok(())
    }

    /// After a crash or interrupt, the last assistant message may hold tool
    /// calls without results. Providers reject that, so answer each one.
    pub(crate) fn close_dangling_calls(&mut self) -> Result<(), Error> {
        let Some(last) = self.messages.last() else {
            return Ok(());
        };
        if last.role != Role::Assistant {
            return Ok(());
        }
        let results: Vec<Part> = last
            .tool_calls()
            .map(|call| {
                result_part(
                    call.id,
                    Output::error("Not run: the previous turn was interrupted."),
                )
            })
            .collect();
        if results.is_empty() {
            return Ok(());
        }
        self.push(Message {
            role: Role::User,
            content: results,
        })
    }
}

pub(crate) fn tool_context(cwd: PathBuf, spill: PathBuf) -> odin_tools::Context {
    let home = context::home();
    let mut ctx = odin_tools::Context::new(cwd.clone(), spill);
    ctx.skill_roots = odin_tools::skill_roots(&cwd, home.as_deref());
    ctx
}

pub(crate) fn spill_dir(data_dir: Option<&Path>, id: &str) -> PathBuf {
    data_dir.map_or_else(
        // Directly in the temp folder: in a shared /tmp, the sticky bit
        // stops other users from replacing it (a shared parent would not).
        || std::env::temp_dir().join(format!("odin-spill-{id}")),
        |dir| dir.join("spill").join(id),
    )
}
