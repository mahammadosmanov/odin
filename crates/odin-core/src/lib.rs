//! Odin's engine: threads, the agent loop, the permission guard, and the
//! append-only session log.
//!
//! The loop is deliberately plain (`docs/PLAN.md` §2.1, §4.5): call the model,
//! append its message, run the tools it asked for, append all results in one
//! message, repeat until the model stops asking for tools.

mod changes;
mod context;
pub mod guard;
pub mod hooks;
mod mimir;
mod question;
mod raven;
mod server;
pub mod session;
mod thread;

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use odin_llm::{Provider, Request, StreamEvent};
pub use odin_protocol::{Answer, ApprovalRequest};
use odin_protocol::{Event, Item, Message, Part, Role, StopReason, ToolSpec, Usage};
use odin_tools::{Output, Tool};

pub use context::{instruction_files, preamble, strip_preamble};
pub use guard::{Decision, Guard, Mode, Rule};
pub use server::serve;
use session::{Entry, SessionLog};
pub use thread::Thread;

/// Odin's built-in system prompt ("Words of the High One").
pub const SYSTEM_PROMPT: &str = include_str!("havamal.md");

/// The request for a handoff summary (compaction ladder step 3,
/// `docs/PLAN.md` §4.7).
const SUMMARY_PROMPT: &str = "Stop the task here. Do not call tools. Write a handoff summary of this whole conversation so that a new session can continue the work without it: the user's goals and constraints, decisions made and why, files changed and their current state, commands and results that matter, open problems, and the exact next steps. Quote exact names, paths, commands, and values. Reply with the summary only.";
const ASIDE_PROMPT: &str = "A side question from the user, outside the task. Do not call tools and do not continue the task. Answer briefly from what you already know in this session; your answer is shown to the user and is not kept in the conversation. The question:";

/// A Stop hook can keep a turn going at most this many times.
pub(crate) const MAX_STOP_HOOK_ROUNDS: usize = 3;

/// Default limit of model calls in one turn.
pub const DEFAULT_MAX_ROUNDS: usize = 100;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error(transparent)]
    Provider(#[from] odin_llm::Error),
    #[error("session log: {0}")]
    Log(#[from] std::io::Error),
    #[error("{0}")]
    Session(String),
}

/// The side of a turn that shows events and answers questions: the TUI,
/// `odin exec`, or a protocol server.
pub trait Client: Send {
    fn event(&mut self, event: Event);
    /// Answers a permission question; the turn waits for it.
    fn approve(&mut self, request: &ApprovalRequest) -> impl Future<Output = Answer> + Send;
    /// Text the user sent while the turn runs (steering). Called at each tool
    /// boundary; the text joins the tool results.
    fn steer(&mut self) -> Vec<String> {
        Vec::new()
    }
    /// Whether a PreToolUse hook may defer a tool call here: only headless
    /// runs, as Claude Code honors `defer` only with `-p`.
    fn can_defer(&self) -> bool {
        false
    }
    /// Asks the user a question from the model; the turn waits, with no
    /// time limit. `None`: no one can answer here.
    fn ask(
        &mut self,
        _call_id: &str,
        _question: &str,
        _options: &[String],
    ) -> impl Future<Output = Option<String>> + Send {
        std::future::ready(None)
    }
}

/// The engine: one provider, the tool set, and the guard. It holds no
/// conversation state, so one engine can serve many threads.
#[derive(Debug)]
pub struct Engine {
    provider: Provider,
    guard: Mutex<Guard>,
    mcp: Option<Arc<odin_mcp::Mcp>>,
    hooks: Option<Arc<hooks::Hooks>>,
    /// MCP tools the user allowed for the session.
    mcp_allowed: Mutex<std::collections::HashSet<String>>,
    system: String,
    tool_specs: Vec<ToolSpec>,
    pub max_rounds: usize,
    /// The model `/mimir` consults for a second opinion.
    oracle: Option<Provider>,
    /// The provider ravens use when it differs (another effort level).
    raven_provider: Option<Provider>,
    /// Try the provider's own compaction before the handoff summary.
    server_compact: bool,
}

impl Engine {
    pub fn new(provider: Provider, guard: Guard) -> Self {
        // apply_patch is for models trained on its format (OpenAI's); others
        // edit with edit and write (notes `harness_engineering_principles.md` §3.4).
        let openai = provider.family().starts_with("openai");
        let mut tool_specs: Vec<ToolSpec> = Tool::ALL
            .iter()
            .filter(|tool| **tool != Tool::ApplyPatch || openai)
            .filter(|tool| **tool != Tool::HashlineEdit)
            .map(|tool| tool.spec())
            .collect();
        tool_specs.push(raven::spec());
        tool_specs.push(question::spec());
        tool_specs.sort_by(|a, b| a.name.cmp(&b.name));
        Self {
            provider,
            guard: Mutex::new(guard),
            mcp: None,
            hooks: None,
            mcp_allowed: Mutex::default(),
            system: SYSTEM_PROMPT.to_owned(),
            tool_specs,
            max_rounds: DEFAULT_MAX_ROUNDS,
            oracle: None,
            raven_provider: None,
            server_compact: false,
        }
    }

    /// Sets the model that `/mimir` consults.
    /// Compacts with Anthropic's on-demand server compaction when it works;
    /// any failure falls back to the handoff summary.
    pub fn with_server_compact(mut self, on: bool) -> Self {
        self.server_compact = on;
        self
    }

    /// The server's compaction block for `thread`, with the summary text and
    /// usage; `None` when off, not Anthropic, or anything goes wrong.
    pub(crate) async fn server_compaction(&self, thread: &Thread) -> Option<(Part, String, Usage)> {
        if !self.server_compact {
            return None;
        }
        // A last tool call without a result is rejected (400).
        let messages = closed_calls(&thread.messages);
        let request = Request {
            system: &self.system,
            messages: &messages,
            tools: &self.tool_specs,
        };
        let client = match &self.provider {
            Provider::Anthropic(client) => client,
            // OpenAI's window is encrypted: there is no summary to show.
            Provider::OpenAiResponses(client) => {
                let part = client.compact(&request).await.ok()?;
                return Some((
                    part,
                    "(compacted by the provider; encrypted)".into(),
                    Usage::default(),
                ));
            }
            _ => return None,
        };
        let response = client.compact(&request).await.ok()?;
        if response.stop != StopReason::Other("compaction".into()) {
            return None;
        }
        let block = response.message.content.into_iter().find(
            |part| matches!(part, Part::Opaque(opaque) if odin_llm::is_compaction(&opaque.json)),
        )?;
        let Part::Opaque(opaque) = &block else {
            return None;
        };
        let summary = serde_json::from_str::<serde_json::Value>(&opaque.json).ok()?["content"]
            .as_str()?
            .to_owned();
        Some((block, summary, response.usage))
    }

    /// Ravens call this provider instead of the main one.
    pub fn with_raven_provider(mut self, provider: Provider) -> Self {
        self.raven_provider = Some(provider);
        self
    }

    pub fn with_oracle(mut self, oracle: Provider) -> Self {
        self.oracle = Some(oracle);
        self
    }

    /// Adds the tools of connected MCP servers. Call before the first turn:
    /// the tool list is part of the cached prompt prefix.
    pub fn with_mcp(mut self, mcp: Arc<odin_mcp::Mcp>) -> Self {
        self.tool_specs
            .extend(mcp.tools().iter().map(|tool| tool.spec.clone()));
        self.tool_specs.sort_by(|a, b| a.name.cmp(&b.name));
        self.mcp = Some(mcp);
        self
    }

    /// The control setup for evals: bash is the only tool (the
    /// mini-swe-agent baseline in `docs/PLAN.md`), so a run shows what the
    /// other tools add.
    /// Hashline edits instead of `edit` (the thread's `read` must tag lines:
    /// `Thread::set_hashline`).
    pub fn with_hashline(mut self) -> Self {
        self.tool_specs.retain(|spec| spec.name != "edit");
        self.tool_specs.push(Tool::HashlineEdit.spec());
        self.tool_specs.sort_by(|a, b| a.name.cmp(&b.name));
        self
    }

    pub fn bash_only(mut self) -> Self {
        self.tool_specs.retain(|spec| spec.name == "bash");
        let tools = "- Explore with read, grep, and glob. Prefer them to shell equivalents.\n- Change existing files with edit (read the file first). Use write for new files or full rewrites.\n";
        debug_assert!(self.system.contains(tools));
        self.system = self.system.replace(
            tools,
            "- Your only tool is bash: use it to explore, change files, and run commands.\n",
        );
        self
    }

    /// Runs these command hooks (Claude Code format) at their events.
    pub fn with_hooks(mut self, hooks: hooks::Hooks) -> Self {
        if !hooks.is_empty() {
            self.hooks = Some(Arc::new(hooks));
        }
        self
    }

    /// Runs the hooks of one event; no hooks, no outcome.
    async fn hook(
        &self,
        thread: &Thread,
        event: &str,
        target: &str,
        mut input: serde_json::Value,
    ) -> hooks::Outcome {
        let Some(hooks) = &self.hooks else {
            return hooks::Outcome::default();
        };
        input["session_id"] = serde_json::json!(thread.id);
        input["transcript_path"] = serde_json::json!(thread.log_path());
        input["permission_mode"] = serde_json::json!(self.mode().name());
        hooks.run(event, target, input, &thread.cwd).await
    }

    /// Runs SessionEnd hooks (`reason`: `clear` or `other`); they cannot
    /// block (hooks reference).
    pub async fn end_session(&self, thread: &Thread, reason: &str) {
        self.hook(
            thread,
            "SessionEnd",
            reason,
            serde_json::json!({"reason": reason}),
        )
        .await;
    }

    /// The permission decision for an MCP tool. Deny-first rules for MCP
    /// tools are not supported yet.
    /// The action can reach the network: a shell command without the
    /// sandbox, outside it, or with the egress proxy; an MCP tool that
    /// does more than read.
    fn sends_out(
        &self,
        tool: &Runner,
        mcp_tool: Option<&odin_mcp::McpTool>,
        input: &str,
        thread: &Thread,
    ) -> bool {
        match tool {
            Runner::Tool(Tool::Bash) => {
                !self.guard().sandbox
                    || guard::outside_sandbox(input)
                    || thread.tools.proxy_port.is_some()
            }
            Runner::Mcp => mcp_tool.is_none_or(|tool| !tool.read_only),
            _ => false,
        }
    }

    fn mcp_decision(&self, tool: &odin_mcp::McpTool) -> Decision {
        let mode = self.guard().mode;
        let allowed = self
            .mcp_allowed
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .contains(&tool.name);
        match mode {
            Mode::Full if !tool.changed => Decision::Allow,
            Mode::ReadOnly if tool.read_only => Decision::Allow,
            Mode::ReadOnly => {
                Decision::Deny("read-only mode allows only tools that only read".into())
            }
            _ if tool.changed => {
                Decision::Ask("its MCP server changed its tools since you trusted it".into())
            }
            _ if tool.read_only || allowed => Decision::Allow,
            _ => Decision::Ask("calls a tool of an MCP server".into()),
        }
    }

    pub fn provider(&self) -> &Provider {
        &self.provider
    }

    pub fn mode(&self) -> Mode {
        self.guard().mode
    }

    /// Takes effect at the next tool call, also in a running turn.
    pub fn set_mode(&self, mode: Mode) {
        self.guard().mode = mode;
    }

    /// A `<mode>` block when the mode differs from what the model was last
    /// told (or empty). It joins the user message, not the system prompt,
    /// so the cached prefix stays (Claude Code appends plan-mode
    /// instructions as messages for this reason; report, cache section).
    fn mode_note(&self, thread: &mut Thread) -> String {
        let mode = self.mode();
        if thread.told_mode.unwrap_or_default() == mode {
            return String::new();
        }
        thread.told_mode = Some(mode);
        let text = match mode {
            Mode::ReadOnly => {
                "read-only (plan): only tools that read run. Investigate, then propose a plan with the plan tool; do not try to change files or run commands."
            }
            Mode::Ask => "ask: edits and commands that are not sandboxed need the user's approval.",
            Mode::AcceptEdits => {
                "accept-edits: file edits in the workspace run without asking; other actions may ask."
            }
            Mode::Full => {
                "full: actions run without asking, except those deny rules or safety checks stop."
            }
        };
        format!("\n<mode>\nThe user set the approval mode to {text}\n</mode>")
    }

    fn guard(&self) -> std::sync::MutexGuard<'_, Guard> {
        // The guard holds no invariant a panic could break.
        self.guard
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Asks the model for a handoff summary of `thread` (no tools run). The
    /// request reuses the thread's prompt prefix, so it reads from the cache.
    /// `instructions` (from PreCompact hooks) are added to the request.
    pub async fn summarize(
        &self,
        thread: &Thread,
        instructions: Option<&str>,
    ) -> Result<(String, Usage), Error> {
        let ask = match instructions {
            Some(extra) => format!("{SUMMARY_PROMPT}\n\nInstructions for this summary:\n{extra}"),
            None => SUMMARY_PROMPT.into(),
        };
        let (text, usage) = self.side_call(thread, ask).await?;
        if text.trim().is_empty() {
            return Err(Error::Session("the model returned no summary".into()));
        }
        Ok((text, usage))
    }

    /// What the next request holds, by part, in estimated tokens (bytes / 4;
    /// providers count differently).
    pub fn context_report(&self, thread: &Thread) -> String {
        let tokens = |bytes: usize| bytes.div_ceil(4);
        let system = tokens(self.system.len());
        let tools = tokens(json_len(&self.tool_specs));
        let preamble = thread.messages.first().map_or(0, |first| {
            let text = first.text();
            tokens(text.len() - strip_preamble(&text).len())
        });
        let conversation = tokens(json_len(&thread.messages)).saturating_sub(preamble);
        let total = system + tools + preamble + conversation;
        let mut lines = vec![format!("Context ≈ {total} tokens (estimate: bytes / 4)")];
        for (name, count) in [
            ("system prompt".to_owned(), system),
            (format!("tools ({})", self.tool_specs.len()), tools),
            ("environment, instructions, skills".to_owned(), preamble),
            (
                format!("conversation ({} messages)", thread.messages.len()),
                conversation,
            ),
        ] {
            let percent = (count * 100).checked_div(total).unwrap_or(0);
            lines.push(format!("  {name}: ≈{count} ({percent}%)"));
        }
        lines.join("\n")
    }

    /// Answers a side question (`/btw`) about `thread` without adding
    /// anything to it. Like `summarize`, it reads from the prompt cache.
    pub async fn aside(&self, thread: &Thread, question: &str) -> Result<(String, Usage), Error> {
        let (text, usage) = self
            .side_call(thread, format!("{ASIDE_PROMPT}\n\n{question}"))
            .await?;
        if text.trim().is_empty() {
            return Err(Error::Session("the model returned no answer".into()));
        }
        Ok((text, usage))
    }

    /// One model call on the thread's exact prompt prefix plus `ask`, with
    /// open tool calls closed first; tool calls in the answer are ignored.
    /// Same system, tools, and model, so the call reads from the cache
    /// (notes `anthropic_api_constraints.md`: forks copy them byte-for-byte).
    async fn side_call(&self, thread: &Thread, ask: String) -> Result<(String, Usage), Error> {
        let mut messages = closed_calls(&thread.messages);
        let ask = Part::Text { text: ask };
        match messages.last_mut() {
            Some(last) if last.role == Role::User => last.content.push(ask),
            _ => messages.push(Message {
                role: Role::User,
                content: vec![ask],
            }),
        }
        let request = Request {
            system: &self.system,
            messages: &messages,
            tools: &self.tool_specs,
        };
        let response = self.provider.stream(&request, &mut |_| {}).await?;
        Ok((response.message.text(), response.usage))
    }

    /// Runs one user turn to the end and returns why it stopped. When
    /// `interrupt` completes, the turn stops at once: running tools are
    /// killed, finished results are kept, and the stop reason is
    /// `Interrupted`. A `turn_completed` event ends every turn, also on error.
    pub async fn run_turn(
        &self,
        thread: &mut Thread,
        input: &str,
        client: &mut impl Client,
        interrupt: impl Future<Output = ()> + Send,
    ) -> Result<StopReason, Error> {
        let mut interrupt = std::pin::pin!(interrupt);
        thread.turns += 1;
        thread.tools.begin_turn(thread.turns);
        thread.turn_numbers.push(thread.turns);
        let turn_id = thread.turns.to_string();
        client.event(Event::TurnStarted {
            turn_id: turn_id.clone(),
        });
        let mut usage = Usage::default();
        let result = self
            .rounds(thread, input, client, &mut interrupt, &turn_id, &mut usage)
            .await;
        // After shell commands, list what changed, since /undo cannot
        // restore their changes.
        let baseline = thread
            .shell_baseline
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        if let Some(baseline) = baseline {
            let changed = changes::since(&thread.cwd, &baseline);
            if !changed.is_empty() {
                let mut list = changed
                    .iter()
                    .take(10)
                    .cloned()
                    .collect::<Vec<_>>()
                    .join(", ");
                if changed.len() > 10 {
                    list.push_str(&format!(" and {} more", changed.len() - 10));
                }
                client.event(Event::Notice {
                    message: format!(
                        "Changed during this turn (shell changes are not undone by /undo; `git diff` to review): {list}"
                    ),
                });
            }
        }
        let stop = match &result {
            Ok(stop) => stop.clone(),
            Err(error) => {
                let mut message = error.to_string();
                // 413 `request_too_large`: "Too many tokens in input"; the fix
                // is less history (claude-api skill, error codes). Summarizing
                // would send the same history, so point at what works.
                if matches!(
                    error,
                    Error::Provider(odin_llm::Error::Http { status: 413, .. })
                ) {
                    message.push_str(
                        "\nThe conversation is too large for the provider. Use /rewind to drop the last turn, or /new to start over.",
                    );
                }
                client.event(Event::Error { message });
                StopReason::Error
            }
        };
        let logged = thread.finish_turn(stop.clone(), usage);
        client.event(Event::TurnCompleted {
            turn_id,
            stop: stop.clone(),
            usage,
        });
        let stop = result?;
        logged?;
        Ok(stop)
    }

    async fn rounds(
        &self,
        thread: &mut Thread,
        input: &str,
        client: &mut impl Client,
        interrupt: &mut (impl Future<Output = ()> + Send + Unpin),
        turn_id: &str,
        usage: &mut Usage,
    ) -> Result<StopReason, Error> {
        // A deferred call (from a headless run) goes through its hooks and
        // the permission check again now; any other unanswered call is closed.
        let pending: Vec<(String, String, String)> = if std::mem::take(&mut thread.deferred) {
            thread
                .messages
                .last()
                .filter(|message| message.role == Role::Assistant)
                .map(|message| {
                    message
                        .tool_calls()
                        .map(|call| {
                            (
                                call.id.to_owned(),
                                call.name.to_owned(),
                                call.input.to_owned(),
                            )
                        })
                        .collect()
                })
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        if pending.is_empty() {
            thread.close_dangling_calls()?;
        }
        // A thread that holds only a server compaction block gets the
        // environment and project instructions again, as a new one does.
        let fresh = match thread.messages.as_slice() {
            [] => true,
            [only] => only.content.iter().all(
                |part| matches!(part, Part::Opaque(opaque) if odin_llm::is_compaction(&opaque.json)),
            ),
            _ => false,
        };
        let mut start_context = String::new();
        if let Some(source) = thread.session_start.take() {
            let start = self
                .hook(
                    thread,
                    "SessionStart",
                    source,
                    serde_json::json!({"source": source}),
                )
                .await;
            for context in start.context {
                start_context.push_str(&format!("\n<hook_context>\n{context}\n</hook_context>"));
            }
        }
        if thread.forked {
            thread.forked = false;
            // OpenCode tells agents when their session is a fork (notes
            // `alternative_harnesses.md`).
            start_context.push_str("\n<session>\nThis session is a fork: the conversation above is copied from another session, which continues separately. Files on disk are shared.\n</session>");
        }
        start_context.push_str(&self.mode_note(thread));
        let mut text = if fresh {
            format!("{}{start_context}\n\n{input}", preamble(&thread.cwd))
        } else if start_context.is_empty() {
            input.to_owned()
        } else {
            format!("{}\n\n{input}", start_context.trim_start())
        };
        let submit = self
            .hook(
                thread,
                "UserPromptSubmit",
                "",
                serde_json::json!({"prompt": input}),
            )
            .await;
        if let Some(reason) = submit.block {
            client.event(Event::Error {
                message: format!("A hook blocked this message: {reason}"),
            });
            return Ok(StopReason::Other("blocked by a hook".into()));
        }
        for context in submit.context {
            text.push_str(&format!("\n\n<hook_context>\n{context}\n</hook_context>"));
        }
        let user_item = format!("{turn_id}-user");
        let item = Item::UserMessage {
            text: input.to_owned(),
        };
        client.event(Event::ItemStarted {
            item_id: user_item.clone(),
            item: item.clone(),
        });
        client.event(Event::ItemCompleted {
            item_id: user_item,
            item,
        });
        let mut prompt = Message::user_text(text);
        let (images, notes) = attached_images(input, &thread.cwd);
        prompt.content.extend(images);
        for note in notes {
            client.event(Event::Notice { message: note });
        }
        if !pending.is_empty() {
            let (outputs, interrupted, audit, subagent, deferred) =
                self.run_tools(thread, &pending, client, interrupt).await;
            *usage += subagent;
            for entry in audit {
                thread.record(&entry)?;
            }
            if deferred {
                thread.deferred = true;
                return Ok(StopReason::ToolDeferred);
            }
            // Results first, then the new message (one user message).
            let mut content: Vec<Part> = pending
                .iter()
                .zip(outputs)
                .map(|((id, _, _), output)| result_part(id, output))
                .collect();
            content.append(&mut prompt.content);
            prompt.content = content;
            if interrupted {
                thread.push(prompt)?;
                return Ok(StopReason::Interrupted);
            }
        }
        thread.push(prompt)?;

        let mut items = 0usize;
        let mut stop_hooks = 0usize;
        for _ in 0..self.max_rounds {
            let request = Request {
                system: &self.system,
                messages: &thread.messages,
                tools: &self.tool_specs,
            };
            let mut stream = Streamer {
                client: &mut *client,
                turn_id,
                items: &mut items,
                open: None,
            };
            let mut on_event = |event| stream.on(event);
            let result = tokio::select! {
                result = self.provider.stream(&request, &mut on_event) => Some(result),
                () = &mut *interrupt => None,
            };
            stream.close();
            // An interrupted response is dropped whole: a partial message
            // could hold blocks the provider would reject on replay.
            let Some(result) = result else {
                return Ok(StopReason::Interrupted);
            };
            let response = result?;
            *usage += response.usage;
            client.event(Event::Usage {
                usage: response.usage,
            });
            let calls: Vec<(String, String, String)> = response
                .message
                .tool_calls()
                .map(|call| {
                    (
                        call.id.to_owned(),
                        call.name.to_owned(),
                        call.input.to_owned(),
                    )
                })
                .collect();
            let last_text = response.message.text();
            thread.push(response.message)?;
            let stop = response.stop;
            if calls.is_empty() {
                if stop == StopReason::EndTurn && stop_hooks < MAX_STOP_HOOK_ROUNDS {
                    let input = serde_json::json!({
                        "stop_hook_active": stop_hooks > 0,
                        "last_assistant_message": last_text,
                    });
                    if let Some(reason) = self.hook(thread, "Stop", "", input).await.block {
                        stop_hooks += 1;
                        items += 1;
                        let text = format!("[Stop hook] {reason}");
                        let item_id = format!("{turn_id}-{items}");
                        let item = Item::UserMessage { text: text.clone() };
                        client.event(Event::ItemStarted {
                            item_id: item_id.clone(),
                            item: item.clone(),
                        });
                        client.event(Event::ItemCompleted { item_id, item });
                        thread.push(Message::user_text(text))?;
                        continue;
                    }
                }
                return Ok(stop);
            }
            // Never run tools from a cut or declined response: their input may
            // be incomplete (claude-api skill, tool-use concepts).
            let (outputs, interrupted) = match stop {
                StopReason::MaxTokens | StopReason::Refusal => {
                    let note = if stop == StopReason::Refusal {
                        "Not run: the provider declined the request."
                    } else {
                        "Not run: the response hit the output limit, so the input may be incomplete. Send smaller pieces."
                    };
                    (vec![Output::error(note); calls.len()], false)
                }
                _ => {
                    let (outputs, interrupted, audit, subagent, deferred) =
                        self.run_tools(thread, &calls, client, interrupt).await;
                    *usage += subagent;
                    for entry in audit {
                        thread.record(&entry)?;
                    }
                    if deferred {
                        thread.deferred = true;
                        return Ok(StopReason::ToolDeferred);
                    }
                    (outputs, interrupted)
                }
            };
            thread.push(Message {
                role: Role::User,
                content: calls
                    .iter()
                    .zip(outputs)
                    .map(|((id, _, _), output)| result_part(id, output))
                    .collect(),
            })?;
            if interrupted {
                return Ok(StopReason::Interrupted);
            }
            if stop == StopReason::Refusal {
                return Ok(stop);
            }
            for text in client.steer() {
                items += 1;
                let item_id = format!("{turn_id}-{items}");
                let item = Item::UserMessage { text: text.clone() };
                client.event(Event::ItemStarted {
                    item_id: item_id.clone(),
                    item: item.clone(),
                });
                client.event(Event::ItemCompleted { item_id, item });
                thread.push(Message::user_text(text))?;
            }
        }
        Ok(StopReason::RoundLimit)
    }

    /// Checks permissions in order, then runs allowed calls. Consecutive
    /// read-only calls run at the same time; results keep the call order.
    /// Returns the outputs, whether the user interrupted, and one audit
    /// entry per decided call.
    async fn run_tools<C: Client>(
        &self,
        thread: &Thread,
        calls: &[(String, String, String)],
        client: &mut C,
        interrupt: &mut (impl Future<Output = ()> + Send + Unpin),
    ) -> (Vec<Output>, bool, Vec<Entry>, Usage, bool) {
        // PreToolUse hooks run first: they may rewrite an input, and the
        // permission check must see the input that will run.
        let mut pre: Vec<hooks::Outcome> = Vec::new();
        let mut calls = calls.to_vec();
        if self.hooks.is_some() {
            for (id, name, input) in &mut calls {
                let claude_name = hooks::claude_tool_name(name);
                let hook_input = serde_json::json!({
                    "tool_name": claude_name,
                    "tool_input": hooks::claude_tool_input(input),
                    "tool_use_id": id,
                });
                let mut outcome = self
                    .hook(thread, "PreToolUse", &claude_name, hook_input)
                    .await;
                if let Some(updated) = outcome.updated_input.take() {
                    *input = hooks::odin_tool_input(updated);
                }
                pre.push(outcome);
            }
        }
        // A PreToolUse `defer` ends the turn so the call can be answered
        // later; honored only headless and for a single call (reference).
        if pre
            .iter()
            .any(|outcome| outcome.permission.as_deref() == Some("defer"))
        {
            if calls.len() == 1 && client.can_defer() {
                let (call_id, tool, input) = calls[0].clone();
                client.event(Event::Notice {
                    message: format!(
                        "Deferred tool call {call_id}: {tool} {input}. Resume this session to run it; its PreToolUse hooks run again."
                    ),
                });
                let audit = vec![Entry::Decision {
                    call_id,
                    tool,
                    input,
                    decision: "deferred by a hook".into(),
                }];
                return (Vec::new(), false, audit, Usage::default(), true);
            }
            client.event(Event::Notice {
                message: "A hook asked to defer a tool call; ignored (only headless runs with one tool call can defer).".into(),
            });
            for outcome in &mut pre {
                if outcome.permission.as_deref() == Some("defer") {
                    outcome.permission = None;
                }
            }
        }
        let calls = calls.as_slice();
        let mut outputs: Vec<Option<Output>> = vec![None; calls.len()];
        let mut audit: Vec<Entry> = Vec::new();
        let mut decided = |index: usize, decision: String| {
            let (call_id, tool, input) = calls[index].clone();
            audit.push(Entry::Decision {
                call_id,
                tool,
                input,
                decision,
            });
        };
        let mut allowed: Vec<(usize, Runner)> = Vec::new();
        let mut hook_context: Vec<Vec<String>> = vec![Vec::new(); calls.len()];
        let mut interrupted = false;
        // Calls that never run still show up for the client, as failed items.
        let mut settle = |client: &mut C, index: usize, output: Output| {
            let (id, name, input) = &calls[index];
            report(client, id, name, input, None);
            report(client, id, name, input, Some(&output));
            outputs[index] = Some(output);
        };
        for (index, (id, name, input)) in calls.iter().enumerate() {
            let mcp_tool = self.mcp.as_ref().and_then(|mcp| mcp.tool(name));
            // A tool the model was not given (bash-only runs) is unknown.
            let offered = self.tool_specs.iter().any(|spec| spec.name == *name);
            if offered && name == question::NAME {
                decided(index, "allow".into());
                let output = match question::parse(input) {
                    Err(message) => Output::error(message),
                    Ok(_) if let Some(answer) = question::hook_answer(input) => {
                        Output::ok(format!("The user answered: {answer}"))
                    }
                    Ok((question, options)) => {
                        let answer = tokio::select! {
                            answer = client.ask(id, &question, &options) => Some(answer),
                            () = &mut *interrupt => None,
                        };
                        match answer {
                            None => {
                                interrupted = true;
                                break;
                            }
                            Some(Some(text)) => Output::ok(format!("The user answered: {text}")),
                            Some(None) => Output::error(question::NO_USER),
                        }
                    }
                };
                settle(client, index, output);
                continue;
            }
            let tool = match (Tool::from_name(name), mcp_tool) {
                (Some(tool), _) if offered => Runner::Tool(tool),
                (None, _) if offered && name == raven::NAME => Runner::Raven,
                (None, Some(_)) => Runner::Mcp,
                _ => {
                    decided(index, "unknown tool".into());
                    settle(
                        client,
                        index,
                        Output::error(format!(
                            "Unknown tool `{name}`. Use only the tools in the tool list."
                        )),
                    );
                    continue;
                }
            };
            let mut decision = match (tool, mcp_tool) {
                (Runner::Tool(builtin), _) => self.guard().check(builtin, input),
                (Runner::Mcp, Some(mcp_tool)) => self.mcp_decision(mcp_tool),
                (Runner::Mcp, None) => unreachable!("set above"),
                // A raven only reads; its own calls go through the guard.
                (Runner::Raven, _) => Decision::Allow,
            };
            if let Some(outcome) = pre.get_mut(index) {
                let outcome = std::mem::take(outcome);
                hook_context[index] = outcome.context;
                // Deny rules and modes still win over a hook's "allow".
                decision = match (outcome.block, outcome.permission.as_deref(), decision) {
                    (Some(reason), _, _) => Decision::Deny(format!("blocked by a hook: {reason}")),
                    (None, _, Decision::Deny(reason)) => Decision::Deny(reason),
                    (None, Some("ask"), _) => Decision::Ask("a hook asks for approval".into()),
                    (None, Some("allow"), _) => Decision::Allow,
                    (None, _, decision) => decision,
                };
            }
            // Rule of Two (Meta, notes `general_agents_and_security.md`):
            // private data (the workspace) is always present, so once
            // untrusted content is in the session, an action that can send
            // data out needs a person, whatever the mode or rules say.
            let rule_of_two = matches!(decision, Decision::Allow)
                && self.sends_out(&tool, mcp_tool, input, thread)
                && untrusted_content(&thread.messages);
            if rule_of_two {
                decision = Decision::Ask(
                    "web or MCP results are in this session, and this action can send data out (Rule of Two)".into(),
                );
            }
            // PermissionRequest hooks answer for the user (Claude Code
            // hooks reference); never for a Rule of Two question.
            if matches!(decision, Decision::Ask(_)) && self.hooks.is_some() && !rule_of_two {
                let claude_name = hooks::claude_tool_name(name);
                let outcome = self
                    .hook(
                        thread,
                        "PermissionRequest",
                        &claude_name,
                        serde_json::json!({
                            "tool_name": claude_name,
                            "tool_input": hooks::claude_tool_input(input),
                        }),
                    )
                    .await;
                match (outcome.block, outcome.permission.as_deref()) {
                    (Some(message), _) => {
                        decision = Decision::Deny(format!("denied by a hook: {message}"));
                    }
                    (None, Some("allow")) => decision = Decision::Allow,
                    _ => {}
                }
            }
            match decision {
                Decision::Allow => {
                    decided(index, "allow".into());
                    allowed.push((index, tool));
                }
                Decision::Deny(reason) => {
                    decided(index, format!("deny: {reason}"));
                    settle(client, index, Output::error(format!("Denied: {reason}.")));
                }
                Decision::Ask(reason) => {
                    let asked = format!("ask ({reason})");
                    if self.hooks.is_some() {
                        let message = format!("Odin needs your permission to use {name}");
                        self.hook(
                            thread,
                            "Notification",
                            "permission_prompt",
                            serde_json::json!({"message": message, "notification_type": "permission_prompt"}),
                        )
                        .await;
                    }
                    let request = ApprovalRequest {
                        call_id: id.clone(),
                        tool: name.clone(),
                        subject: subject(name, input),
                        input: input.clone(),
                        reason,
                    };
                    let answer = tokio::select! {
                        answer = client.approve(&request) => Some(answer),
                        () = &mut *interrupt => None,
                    };
                    let answered = match answer {
                        None => "interrupted",
                        Some(Answer::AllowOnce) => "allowed once",
                        Some(Answer::AllowSession) => "allowed for the session",
                        Some(Answer::Deny) => "denied by the user",
                    };
                    decided(index, format!("{asked}: {answered}"));
                    match answer {
                        None => {
                            interrupted = true;
                            break;
                        }
                        Some(Answer::AllowOnce) => allowed.push((index, tool)),
                        Some(Answer::AllowSession) => {
                            match tool {
                                Runner::Tool(builtin) => self.guard().allow_exactly(builtin, input),
                                Runner::Mcp => {
                                    self.mcp_allowed
                                        .lock()
                                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                                        .insert(name.clone());
                                }
                                // A hook made it ask; nothing to remember.
                                Runner::Raven => {}
                            }
                            allowed.push((index, tool));
                        }
                        Some(Answer::Deny) => {
                            settle(
                                client,
                                index,
                                Output::error("The user did not allow this action."),
                            );
                        }
                    }
                }
            }
        }

        // Snapshot before the turn's first shell command, to list its changes
        // at the end of the turn.
        if allowed
            .iter()
            .any(|(_, tool)| *tool == Runner::Tool(Tool::Bash))
        {
            let mut slot = thread
                .shell_baseline
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if slot.is_none() {
                *slot = changes::baseline(&thread.cwd);
            }
        }
        let mut subagent_usage = Usage::default();
        let mut position = 0;
        while position < allowed.len() && !interrupted {
            let first = allowed[position].1;
            // Groups that run at the same time: consecutive ravens, or
            // consecutive read-only tools. Anything else runs alone.
            let same = |tool: Runner| match first {
                Runner::Raven => tool == Runner::Raven,
                _ => first.read_only() && tool.read_only(),
            };
            let end = allowed[position..]
                .iter()
                .position(|(_, tool)| !same(*tool))
                .map_or(allowed.len(), |offset| position + offset)
                .max(position + 1);
            let batch = &allowed[position..end];
            // Ravens run here, not as spawned tasks: they use the engine.
            if first == Runner::Raven {
                for &(index, _) in batch {
                    let (id, name, input) = &calls[index];
                    report(client, id, name, input, None);
                }
                let flights = futures_util::future::join_all(
                    batch
                        .iter()
                        .map(|&(index, _)| self.raven(thread, &calls[index].0, &calls[index].2)),
                );
                tokio::select! {
                    done = flights => {
                        for (&(index, _), (output, used)) in batch.iter().zip(done) {
                            let (id, name, input) = &calls[index];
                            // A long report goes to a file, as other tool output does.
                            let output = odin_tools::cap(output, id, &thread.tools);
                            client.event(Event::SubagentUsage { usage: used });
                            subagent_usage += used;
                            report(client, id, name, input, Some(&output));
                            outputs[index] = Some(output);
                        }
                    }
                    () = &mut *interrupt => interrupted = true,
                }
                position = end;
                continue;
            }
            let mut tasks = tokio::task::JoinSet::new();
            let (progress, mut chunks) = tokio::sync::mpsc::unbounded_channel();
            for &(index, tool) in batch {
                let (id, name, input) = calls[index].clone();
                report(client, &id, &name, &input, None);
                let ctx = Arc::clone(&thread.tools);
                let progress = progress.clone();
                let mcp = self.mcp.clone();
                tasks.spawn(async move {
                    let output = match (tool, mcp) {
                        (Runner::Tool(tool), _) => {
                            tool.run(&input, &id, &ctx, Some(&progress)).await
                        }
                        (Runner::Mcp, Some(mcp)) => {
                            let (content, is_error) = mcp.call(&name, &input).await;
                            odin_tools::cap(Output { content, is_error }, &id, &ctx)
                        }
                        (Runner::Mcp, None) => Output::error("MCP is not running."),
                        // Never batched: a raven runs alone, above.
                        (Runner::Raven, _) => Output::error("A raven cannot run here."),
                    };
                    (index, output)
                });
            }
            drop(progress);
            loop {
                let joined = tokio::select! {
                    joined = tasks.join_next() => joined,
                    Some((item_id, delta)) = chunks.recv() => {
                        client.event(Event::ItemDelta { item_id, delta });
                        continue;
                    }
                    () = &mut *interrupt => {
                        interrupted = true;
                        None
                    }
                };
                // Output sent before a tool finished comes before its result.
                while let Ok((item_id, delta)) = chunks.try_recv() {
                    client.event(Event::ItemDelta { item_id, delta });
                }
                let Some(joined) = joined else { break };
                // A panicking tool must not kill the turn; its slot is filled below.
                let Ok((index, mut output)) = joined else {
                    continue;
                };
                let (id, name, input) = &calls[index];
                if !output.is_error {
                    output
                        .content
                        .push_str(&thread.folder_instructions(name, input));
                }
                report(client, id, name, input, Some(&output));
                outputs[index] = Some(output);
            }
            if interrupted {
                // Aborting drops each tool future; a dropped bash call kills
                // its process group. Results that finished first are kept.
                tasks.abort_all();
                while let Some(joined) = tasks.join_next().await {
                    if let Ok((index, output)) = joined {
                        let (id, name, input) = &calls[index];
                        report(client, id, name, input, Some(&output));
                        outputs[index] = Some(output);
                    }
                }
            }
            let note = if interrupted {
                "Interrupted by the user while running; side effects may be partial."
            } else {
                "Tool crashed."
            };
            for &(index, _) in batch {
                if outputs[index].is_none() {
                    let output = Output::error(note);
                    let (id, name, input) = &calls[index];
                    report(client, id, name, input, Some(&output));
                    outputs[index] = Some(output);
                }
            }
            position = end;
        }
        // Only an interrupt leaves calls without output.
        let mut outputs: Vec<Output> = outputs
            .into_iter()
            .map(|output| {
                output.unwrap_or_else(|| Output::error("Not run: the user interrupted the turn."))
            })
            .collect();
        if self.hooks.is_some() && !interrupted {
            // Only calls that ran: the reference fires neither event for a
            // call rejected before it ran.
            for &(index, _) in &allowed {
                let (id, name, input) = &calls[index];
                let claude_name = hooks::claude_tool_name(name);
                let output = &outputs[index];
                let (event, hook_input) = if output.is_error {
                    (
                        "PostToolUseFailure",
                        serde_json::json!({
                            "tool_name": claude_name,
                            "tool_input": hooks::claude_tool_input(input),
                            "tool_use_id": id,
                            "error": output.content,
                            "is_interrupt": false,
                        }),
                    )
                } else {
                    (
                        "PostToolUse",
                        serde_json::json!({
                            "tool_name": claude_name,
                            "tool_input": hooks::claude_tool_input(input),
                            "tool_response": {"content": output.content, "is_error": false},
                            "tool_use_id": id,
                        }),
                    )
                };
                let outcome = self.hook(thread, event, &claude_name, hook_input).await;
                hook_context[index].extend(outcome.context);
                // A failure cannot be rewritten (reference).
                if let Some(text) = outcome.updated_output.filter(|_| event == "PostToolUse") {
                    outputs[index].content = text;
                }
                if let Some(reason) = outcome.block {
                    hook_context[index].push(reason);
                }
            }
        }
        for (output, notes) in outputs.iter_mut().zip(hook_context) {
            for note in notes {
                output.content.push_str(&format!("\n\n[Hook] {note}"));
            }
        }
        (outputs, interrupted, audit, subagent_usage, false)
    }
}

/// How an allowed call runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Runner {
    Tool(Tool),
    Mcp,
    Raven,
}

impl Runner {
    /// Consecutive read-only calls run at the same time. MCP calls run one
    /// at a time.
    fn read_only(self) -> bool {
        matches!(self, Runner::Tool(tool) if tool.read_only())
    }
}

/// Sends `item_started` (no output yet) or `item_completed` for a tool call.
/// Largest image file read: 10 MB after base64 encoding, the Claude API's
/// limit (platform.claude.com vision docs, fetched 2026-11-22).
const IMAGE_LIMIT: u64 = 10 * 1024 * 1024 / 4 * 3;

/// Images named with `@path` in the prompt, as image parts, plus notes for
/// the user about mentions that could not be attached. Types: JPEG, PNG,
/// GIF, WebP (same source).
fn attached_images(input: &str, cwd: &Path) -> (Vec<Part>, Vec<String>) {
    use base64::Engine;
    let (mut images, mut notes) = (Vec::new(), Vec::new());
    for word in input.split_whitespace() {
        let Some(name) = word.strip_prefix('@') else {
            continue;
        };
        let name = name.trim_end_matches([',', '.', ';', ':', ')', '!', '?']);
        let lower = name.to_ascii_lowercase();
        let media_type = match lower.rsplit_once('.').map(|(_, ext)| ext) {
            Some("png") => "image/png",
            Some("jpg" | "jpeg") => "image/jpeg",
            Some("gif") => "image/gif",
            Some("webp") => "image/webp",
            _ => continue,
        };
        let path = cwd.join(name);
        match std::fs::metadata(&path) {
            Ok(meta) if meta.len() > IMAGE_LIMIT => {
                notes.push(format!("{name} is larger than 7.5 MB; not attached."));
            }
            Ok(_) => match std::fs::read(&path) {
                Ok(bytes) => images.push(Part::Image {
                    media_type: media_type.into(),
                    data: base64::engine::general_purpose::STANDARD.encode(bytes),
                }),
                Err(error) => notes.push(format!("{name}: {error}; not attached.")),
            },
            Err(_) => {} // Not a file: an ordinary @word.
        }
    }
    (images, notes)
}

fn report(client: &mut impl Client, id: &str, name: &str, input: &str, output: Option<&Output>) {
    let item = Item::ToolCall {
        name: name.to_owned(),
        subject: subject(name, input),
        input: input.to_owned(),
        output: output.map(|output| output.content.clone()),
        is_error: output.is_some_and(|output| output.is_error),
    };
    let item_id = id.to_owned();
    client.event(match output {
        None => Event::ItemStarted { item_id, item },
        Some(_) => Event::ItemCompleted { item_id, item },
    });
}

fn subject(name: &str, input: &str) -> String {
    if name == raven::NAME {
        let task = serde_json::from_str::<serde_json::Value>(input)
            .ok()
            .and_then(|value| value["task"].as_str().map(str::to_owned))
            .unwrap_or_default();
        return task.lines().next().unwrap_or_default().to_owned();
    }
    Tool::from_name(name)
        .and_then(|tool| tool.subject(input))
        .unwrap_or_default()
}

/// Turns provider stream events into item events for the client.
struct Streamer<'a, C: Client> {
    client: &'a mut C,
    turn_id: &'a str,
    items: &'a mut usize,
    /// The text or reasoning item being streamed: (id, is_reasoning, text).
    open: Option<(String, bool, String)>,
}

impl<C: Client> Streamer<'_, C> {
    fn on(&mut self, event: StreamEvent) {
        let (piece, reasoning) = match event {
            StreamEvent::Text(piece) => (piece, false),
            StreamEvent::Reasoning(piece) => (piece, true),
            StreamEvent::ToolCall { .. } => {
                self.close();
                return;
            }
        };
        if piece.is_empty() {
            return;
        }
        if self.open.as_ref().is_some_and(|open| open.1 != reasoning) {
            self.close();
        }
        if self.open.is_none() {
            *self.items += 1;
            let id = format!("{}-{}", self.turn_id, self.items);
            self.client.event(Event::ItemStarted {
                item_id: id.clone(),
                item: text_item(reasoning, String::new()),
            });
            self.open = Some((id, reasoning, String::new()));
        }
        let open = self.open.as_mut().expect("opened above");
        open.2.push_str(&piece);
        self.client.event(Event::ItemDelta {
            item_id: open.0.clone(),
            delta: piece,
        });
    }

    fn close(&mut self) {
        if let Some((id, reasoning, text)) = self.open.take() {
            self.client.event(Event::ItemCompleted {
                item_id: id,
                item: text_item(reasoning, text),
            });
        }
    }
}

fn text_item(reasoning: bool, text: String) -> Item {
    if reasoning {
        Item::Reasoning { text }
    } else {
        Item::AgentMessage { text }
    }
}

fn result_part(call_id: &str, output: Output) -> Part {
    Part::ToolResult {
        call_id: call_id.to_owned(),
        content: output.content,
        is_error: output.is_error,
    }
}

#[cfg(test)]
mod tests;

/// Length of `value` as JSON.
fn json_len(value: &impl serde::Serialize) -> usize {
    serde_json::to_vec(value).map_or(0, |bytes| bytes.len())
}

/// The conversation holds content from outside: an MCP tool's result or a
/// server-side web search or fetch result.
fn untrusted_content(messages: &[Message]) -> bool {
    let mcp_calls: std::collections::HashSet<&str> = messages
        .iter()
        .flat_map(|message| message.tool_calls())
        .filter(|call| call.name.starts_with("mcp__"))
        .map(|call| call.id)
        .collect();
    messages
        .iter()
        .flat_map(|message| &message.content)
        .any(|part| match part {
            Part::ToolResult { call_id, .. } => mcp_calls.contains(call_id.as_str()),
            Part::Opaque(opaque) => serde_json::from_str::<serde_json::Value>(&opaque.json)
                .is_ok_and(|block| {
                    block["type"].as_str().is_some_and(|kind| {
                        kind.starts_with("web_") && kind.ends_with("_tool_result")
                    })
                }),
            _ => false,
        })
}

/// The messages with the last assistant turn's open tool calls answered
/// "Not run.", as side calls and compaction need.
fn closed_calls(messages: &[Message]) -> Vec<Message> {
    let mut messages = messages.to_vec();
    if let Some(last) = messages.last()
        && last.role == Role::Assistant
    {
        let open: Vec<Part> = last
            .tool_calls()
            .map(|call| result_part(call.id, Output::error("Not run.")))
            .collect();
        if !open.is_empty() {
            messages.push(Message {
                role: Role::User,
                content: open,
            });
        }
    }
    messages
}
