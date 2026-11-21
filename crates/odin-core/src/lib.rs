//! Odin's engine: threads, the agent loop, the permission guard, and the
//! append-only session log.
//!
//! The loop is deliberately plain (`docs/PLAN.md` §2.1, §4.5): call the model,
//! append its message, run the tools it asked for, append all results in one
//! message, repeat until the model stops asking for tools.

mod context;
pub mod guard;
pub mod session;

use std::path::{Path, PathBuf};
use std::sync::Arc;

use odin_llm::{Provider, Request, StreamEvent};
use odin_protocol::{Event, Item, Message, Part, Role, StopReason, ToolSpec, Usage};
use odin_tools::{Output, Tool};

pub use context::{instruction_files, preamble};
pub use guard::{Decision, Guard, Mode, Rule};
use session::{Entry, SessionLog};

/// Odin's built-in system prompt ("Words of the High One").
pub const SYSTEM_PROMPT: &str = include_str!("havamal.md");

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

/// A permission question for the user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApprovalRequest {
    pub call_id: String,
    pub tool: String,
    /// The command or path the call acts on.
    pub subject: String,
    /// Raw JSON input of the call.
    pub input: String,
    /// Why the guard asks.
    pub reason: String,
}

/// The side of a turn that shows events and answers questions: the TUI,
/// `odin exec`, or a protocol server.
pub trait Client: Send {
    fn event(&mut self, event: Event);
    /// Returns `true` to allow the action.
    fn approve(&mut self, request: &ApprovalRequest) -> impl Future<Output = bool> + Send;
}

/// The engine: one provider, the tool set, and the guard. It holds no
/// conversation state, so one engine can serve many threads.
#[derive(Debug)]
pub struct Engine {
    provider: Provider,
    guard: Guard,
    system: String,
    tool_specs: Vec<ToolSpec>,
    pub max_rounds: usize,
}

impl Engine {
    pub fn new(provider: Provider, guard: Guard) -> Self {
        let mut tool_specs: Vec<ToolSpec> = Tool::ALL.iter().map(|tool| tool.spec()).collect();
        tool_specs.sort_by(|a, b| a.name.cmp(&b.name));
        Self {
            provider,
            guard,
            system: SYSTEM_PROMPT.to_owned(),
            tool_specs,
            max_rounds: DEFAULT_MAX_ROUNDS,
        }
    }

    pub fn provider(&self) -> &Provider {
        &self.provider
    }

    pub fn guard(&self) -> &Guard {
        &self.guard
    }

    /// Runs one user turn to the end and returns why it stopped.
    pub async fn run_turn(
        &self,
        thread: &mut Thread,
        input: &str,
        client: &mut impl Client,
    ) -> Result<StopReason, Error> {
        thread.turns += 1;
        let turn_id = thread.turns.to_string();
        client.event(Event::TurnStarted {
            turn_id: turn_id.clone(),
        });
        thread.close_dangling_calls()?;

        let text = if thread.messages.is_empty() {
            format!("{}\n\n{input}", preamble(&thread.cwd))
        } else {
            input.to_owned()
        };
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
        thread.push(Message::user_text(text))?;

        let mut usage = Usage::default();
        let mut items = 0usize;
        let mut stop = StopReason::RoundLimit;
        for _ in 0..self.max_rounds {
            let request = Request {
                system: &self.system,
                messages: &thread.messages,
                tools: &self.tool_specs,
            };
            let mut stream = Streamer {
                client: &mut *client,
                turn_id: &turn_id,
                items: &mut items,
                open: None,
            };
            let result = self
                .provider
                .stream(&request, &mut |event| stream.on(event))
                .await;
            stream.close();
            let response = match result {
                Ok(response) => response,
                Err(error) => {
                    client.event(Event::Error {
                        message: error.to_string(),
                    });
                    thread.finish_turn(StopReason::Other("error".into()), usage)?;
                    return Err(error.into());
                }
            };
            usage += response.usage;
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
            thread.push(response.message)?;
            stop = response.stop;
            if calls.is_empty() {
                break;
            }
            // Never run tools from a cut or declined response: their input may
            // be incomplete (claude-api skill, tool-use concepts).
            if matches!(stop, StopReason::MaxTokens | StopReason::Refusal) {
                let note = if stop == StopReason::Refusal {
                    "Not run: the provider declined the request."
                } else {
                    "Not run: the response hit the output limit, so the input may be incomplete. Send smaller pieces."
                };
                let results = calls
                    .iter()
                    .map(|(id, _, _)| result_part(id, Output::error(note)))
                    .collect();
                thread.push(Message {
                    role: Role::User,
                    content: results,
                })?;
                if stop == StopReason::Refusal {
                    break;
                }
                continue;
            }
            let outputs = self.run_tools(thread, &calls, client).await;
            thread.push(Message {
                role: Role::User,
                content: calls
                    .iter()
                    .zip(outputs)
                    .map(|((id, _, _), output)| result_part(id, output))
                    .collect(),
            })?;
            stop = StopReason::RoundLimit;
        }
        thread.finish_turn(stop.clone(), usage)?;
        client.event(Event::TurnCompleted {
            turn_id,
            stop: stop.clone(),
            usage,
        });
        Ok(stop)
    }

    /// Checks permissions in order, then runs allowed calls. Consecutive
    /// read-only calls run at the same time; results keep the call order.
    async fn run_tools(
        &self,
        thread: &Thread,
        calls: &[(String, String, String)],
        client: &mut impl Client,
    ) -> Vec<Output> {
        let mut outputs: Vec<Option<Output>> = vec![None; calls.len()];
        let mut allowed: Vec<(usize, Tool)> = Vec::new();
        for (index, (id, name, input)) in calls.iter().enumerate() {
            let Some(tool) = Tool::from_name(name) else {
                outputs[index] = Some(Output::error(format!(
                    "Unknown tool `{name}`. Available tools: read, write, edit, bash, grep, glob."
                )));
                continue;
            };
            match self.guard.check(tool, input) {
                Decision::Allow => allowed.push((index, tool)),
                Decision::Deny(reason) => {
                    outputs[index] = Some(Output::error(format!("Denied: {reason}.")));
                }
                Decision::Ask(reason) => {
                    let request = ApprovalRequest {
                        call_id: id.clone(),
                        tool: name.clone(),
                        subject: tool.subject(input).unwrap_or_default(),
                        input: input.clone(),
                        reason,
                    };
                    if client.approve(&request).await {
                        allowed.push((index, tool));
                    } else {
                        outputs[index] = Some(Output::error("The user did not allow this action."));
                    }
                }
            }
        }

        let mut position = 0;
        while position < allowed.len() {
            let read_only = allowed[position].1.read_only();
            let end = if read_only {
                allowed[position..]
                    .iter()
                    .position(|(_, tool)| !tool.read_only())
                    .map_or(allowed.len(), |offset| position + offset)
            } else {
                position + 1
            };
            let batch = &allowed[position..end];
            for &(index, tool) in batch {
                let (id, _, input) = &calls[index];
                client.event(Event::ItemStarted {
                    item_id: id.clone(),
                    item: tool_item(tool.name(), input, None),
                });
            }
            let mut tasks = tokio::task::JoinSet::new();
            for &(index, tool) in batch {
                let (id, _, input) = calls[index].clone();
                let ctx = Arc::clone(&thread.tools);
                tasks.spawn(async move { (index, tool.run(&input, &id, &ctx).await) });
            }
            while let Some(joined) = tasks.join_next().await {
                let (index, output) = joined.unwrap_or_else(|error| {
                    // A panicking tool must not kill the turn; report it instead.
                    (usize::MAX, Output::error(format!("Tool crashed: {error}")))
                });
                if index == usize::MAX {
                    continue;
                }
                let (id, name, input) = &calls[index];
                client.event(Event::ItemCompleted {
                    item_id: id.clone(),
                    item: tool_item(name, input, Some(&output)),
                });
                outputs[index] = Some(output);
            }
            position = end;
        }
        outputs
            .into_iter()
            .map(|output| output.unwrap_or_else(|| Output::error("Tool crashed.")))
            .collect()
    }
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

fn tool_item(name: &str, input: &str, output: Option<&Output>) -> Item {
    Item::ToolCall {
        name: name.to_owned(),
        input: input.to_owned(),
        output: output.map(|output| output.content.clone()),
        is_error: output.is_some_and(|output| output.is_error),
    }
}

fn result_part(call_id: &str, output: Output) -> Part {
    Part::ToolResult {
        call_id: call_id.to_owned(),
        content: output.content,
        is_error: output.is_error,
    }
}

/// One conversation: its messages, tool state, and log.
#[derive(Debug)]
pub struct Thread {
    pub id: String,
    pub cwd: PathBuf,
    pub messages: Vec<Message>,
    pub usage: Usage,
    pub turns: u64,
    tools: Arc<odin_tools::Context>,
    log: Option<SessionLog>,
}

impl Thread {
    /// A new thread. With `data_dir`, the thread is logged to
    /// `data_dir/sessions/<id>.jsonl` and long tool output goes to
    /// `data_dir/spill/<id>/`.
    pub fn new(cwd: PathBuf, model: &str, data_dir: Option<&Path>) -> Result<Self, Error> {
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
                },
            )?),
            None => None,
        };
        let spill = spill_dir(data_dir, &id);
        Ok(Self {
            tools: Arc::new(odin_tools::Context::new(cwd.clone(), spill)),
            id,
            cwd,
            messages: Vec::new(),
            usage: Usage::default(),
            turns: 0,
            log,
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
        let mut thread = Self {
            tools: Arc::new(odin_tools::Context::new(
                cwd.clone(),
                spill_dir(data_dir, &id),
            )),
            id,
            cwd,
            messages: Vec::new(),
            usage: Usage::default(),
            turns: 0,
            log: None,
        };
        for entry in entries {
            match entry {
                Entry::Message { message } => thread.push(message)?,
                Entry::Turn { turn, usage, .. } => {
                    thread.turns = turn;
                    thread.usage += usage;
                }
                Entry::Header { .. } => {
                    return Err(Error::Session("second header in the log".into()));
                }
            }
        }
        thread.log = Some(log);
        Ok(thread)
    }

    /// Removes these environment variables from tool processes.
    pub fn scrub_env(&mut self, names: Vec<String>) {
        if let Some(tools) = Arc::get_mut(&mut self.tools) {
            tools.scrub_env = names;
        }
    }

    pub fn log_path(&self) -> Option<&Path> {
        self.log.as_ref().map(SessionLog::path)
    }

    /// Appends a message. A user message right after another user message
    /// (possible only after a failed model call) joins it, because providers
    /// expect turns to alternate.
    fn push(&mut self, message: Message) -> Result<(), Error> {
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

    fn finish_turn(&mut self, stop: StopReason, usage: Usage) -> Result<(), Error> {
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
    fn close_dangling_calls(&mut self) -> Result<(), Error> {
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

fn spill_dir(data_dir: Option<&Path>, id: &str) -> PathBuf {
    data_dir.map_or_else(
        || std::env::temp_dir().join("odin-spill").join(id),
        |dir| dir.join("spill").join(id),
    )
}

#[cfg(test)]
mod tests;
