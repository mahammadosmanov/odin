//! Odin's shared types.
//!
//! Two groups live here:
//! - the provider-neutral conversation model ([`Message`], [`Part`]) that the
//!   engine stores in the append-only session log and sends to providers;
//! - the [`Event`]s the engine sends to every client (TUI, `exec`, servers)
//!   and the [`Op`]s clients send back.
//!
//! Serde only: no I/O and no logic, so every crate can depend on it.

use serde::{Deserialize, Serialize};

/// Who wrote a message.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    User,
    Assistant,
}

/// One message in a thread. Messages are append-only: a message is never
/// edited after it has been sent to a provider (prompt caching and Anthropic's
/// history check both depend on byte-identical history).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Message {
    pub role: Role,
    pub content: Vec<Part>,
}

impl Message {
    pub fn user_text(text: impl Into<String>) -> Self {
        Self {
            role: Role::User,
            content: vec![Part::Text { text: text.into() }],
        }
    }

    /// Concatenated text parts (reasoning and tool parts excluded).
    pub fn text(&self) -> String {
        self.content
            .iter()
            .filter_map(|part| match part {
                Part::Text { text } => Some(text.as_str()),
                _ => None,
            })
            .collect()
    }

    /// Tool calls in this message, in order.
    pub fn tool_calls(&self) -> impl Iterator<Item = ToolCall<'_>> {
        self.content.iter().filter_map(|part| match part {
            Part::ToolCall { id, name, input } => Some(ToolCall { id, name, input }),
            _ => None,
        })
    }
}

/// Borrowed view of a [`Part::ToolCall`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ToolCall<'a> {
    pub id: &'a str,
    pub name: &'a str,
    pub input: &'a str,
}

/// A piece of message content.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Part {
    Text {
        text: String,
    },
    /// Model reasoning. `text` is the readable summary (may be empty).
    /// `replay` holds the provider's exact block; it is sent back only to the
    /// provider that produced it.
    Reasoning {
        text: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        replay: Option<Opaque>,
    },
    /// A tool call. `input` is the raw JSON text exactly as the model produced
    /// it, so history replays byte for byte.
    ToolCall {
        id: String,
        name: String,
        input: String,
    },
    ToolResult {
        call_id: String,
        content: String,
        #[serde(default, skip_serializing_if = "is_false")]
        is_error: bool,
    },
    /// An image the user attached: base64 data of a JPEG, PNG, GIF, or WebP.
    Image {
        media_type: String,
        data: String,
    },
    /// A provider block Odin does not interpret (for example a redacted
    /// reasoning block). Replayed verbatim to the same provider, hidden from users.
    Opaque(Opaque),
}

/// Exact provider JSON for a block, tagged with the provider that produced it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Opaque {
    pub provider: String,
    pub json: String,
}

fn is_false(value: &bool) -> bool {
    !value
}

/// A tool definition as the model sees it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolSpec {
    pub name: String,
    pub description: String,
    pub input_schema: serde_json::Value,
}

/// Token counts for one model call or a sum of calls.
/// `input_tokens` excludes cached input; cache reads and writes are separate.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct Usage {
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cache_read_tokens: u64,
    pub cache_write_tokens: u64,
}

impl std::ops::AddAssign for Usage {
    fn add_assign(&mut self, other: Self) {
        self.input_tokens += other.input_tokens;
        self.output_tokens += other.output_tokens;
        self.cache_read_tokens += other.cache_read_tokens;
        self.cache_write_tokens += other.cache_write_tokens;
    }
}

/// Why a model call or a turn ended.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum StopReason {
    /// The model finished its answer.
    EndTurn,
    /// The model wants tools to run.
    ToolUse,
    /// The output limit cut the answer.
    MaxTokens,
    /// The provider declined the request.
    Refusal,
    /// The user interrupted the turn.
    Interrupted,
    /// The turn hit Odin's tool-round limit.
    RoundLimit,
    /// A PreToolUse hook deferred the turn's one tool call (headless runs
    /// only); resuming the session runs the call's hooks again.
    ToolDeferred,
    /// The turn failed; an `error` event says why.
    Error,
    /// Any other provider value, kept as text.
    Other(String),
}

/// One unit of a turn, as clients display it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Item {
    UserMessage {
        text: String,
    },
    AgentMessage {
        text: String,
    },
    Reasoning {
        text: String,
    },
    ToolCall {
        name: String,
        /// The command, path, or pattern the call acts on (may be empty).
        subject: String,
        input: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        output: Option<String>,
        #[serde(default, skip_serializing_if = "is_false")]
        is_error: bool,
    },
}

/// Events the engine sends to clients, in order. Items follow
/// `item_started` → `item_delta`* → `item_completed`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum Event {
    /// A thread is active: at the start and after [`Op::NewThread`].
    /// `items` is the conversation so far when the thread is resumed.
    ThreadStarted {
        thread_id: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        items: Vec<Item>,
    },
    TurnStarted {
        turn_id: String,
    },
    ItemStarted {
        item_id: String,
        item: Item,
    },
    /// More text for an agent message or reasoning item, or output of a
    /// running tool call (shown live; the final output comes with
    /// `item_completed`).
    ItemDelta {
        item_id: String,
        delta: String,
    },
    ItemCompleted {
        item_id: String,
        item: Item,
    },
    TurnCompleted {
        turn_id: String,
        stop: StopReason,
        usage: Usage,
    },
    /// Token counts of one model call, for context and cache displays.
    Usage {
        usage: Usage,
    },
    /// Tokens a helper agent (raven) used: they count toward cost, not
    /// toward this thread's context.
    SubagentUsage {
        usage: Usage,
    },
    /// Text taken back by [`Op::Unqueue`]; it will not reach the model.
    Unqueued {
        text: String,
    },
    /// The approval mode now in force: sent after each thread start and
    /// after every mode change, so clients that attach later know it.
    ModeChanged {
        mode: String,
    },
    /// Information for the user, not part of a turn.
    Notice {
        message: String,
    },
    /// The turn waits for an [`Op::Approve`] with this call id.
    ApprovalRequested {
        request: ApprovalRequest,
    },
    /// The model asks the user a question (the `question` tool). The turn
    /// waits for an [`Op::Answer`] with this call id, with no time limit.
    Question {
        call_id: String,
        question: String,
        /// Suggested answers; the user may also answer in their own words.
        options: Vec<String>,
    },
    Error {
        message: String,
    },
}

/// A permission question for the user.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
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

/// The user's answer to an [`ApprovalRequest`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum Answer {
    AllowOnce,
    /// Allow, and allow this exact action again without asking for the rest
    /// of the session.
    AllowSession,
    /// Do not run it; the model gets an error result.
    Deny,
}

/// Requests from a client to the engine.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Op {
    /// Starts a turn. While a turn runs, the text joins the conversation at
    /// the next tool boundary (steering), or starts the next turn if the
    /// model stops first.
    Send { text: String },
    /// Runs the text as its own turn after the current turn.
    Queue { text: String },
    /// Stops the current turn. Finished tool results are kept.
    Interrupt,
    /// Answers an [`Event::ApprovalRequested`].
    Approve { call_id: String, answer: Answer },
    /// Answers an [`Event::Question`]; `None` means no one can answer.
    Answer {
        call_id: String,
        text: Option<String>,
    },
    /// Changes the approval mode: read-only, ask, accept-edits, or full.
    SetMode { mode: String },
    /// Starts a new thread (only between turns).
    NewThread,
    /// Summarizes the thread and continues in a new thread that starts with
    /// the summary (only between turns).
    Compact,
    /// Restores files that write and edit changed in the latest turn that
    /// changed any (only between turns). Shell commands are not undone.
    Undo,
    /// Runs the user's own shell command (outside the sandbox, without
    /// approval: the user typed it) between turns. Its output shows as a
    /// tool item and is told to the agent with the next message.
    Shell { command: String },
    /// Asks the oracle model (Mímir) for a second opinion on the thread
    /// (only between turns). Its answer arrives as a notice and is told to
    /// the agent with the next message.
    Consult { question: String },
    /// A side question (`/btw`): the model answers from the session so far;
    /// nothing is added to the conversation (only between turns).
    Aside { question: String },
    /// Report what the next request holds, by part (a notice).
    Context,
    /// Take back the newest text sent or queued during the running turn
    /// that the engine has not used yet; answered by [`Event::Unqueued`].
    Unqueue,
    /// Write the conversation as plain text to `path` (relative paths are
    /// in the thread's directory; an existing file is not replaced).
    Export { path: String },
    /// Removes the last turn from the conversation and restores the files
    /// it changed with write and edit (only between turns).
    Rewind,
}

/// Characters that hide or reorder text for a person but not for a model:
/// bidi controls, zero-width space, word joiners and invisible operators,
/// byte-order marks, and Unicode tag characters. Zero-width joiners are not
/// included: emoji and some scripts need them.
pub fn is_hidden_char(c: char) -> bool {
    matches!(c,
        '\u{202a}'..='\u{202e}'
        | '\u{2066}'..='\u{2069}'
        | '\u{200e}'
        | '\u{200f}'
        | '\u{200b}'
        | '\u{2060}'..='\u{2064}'
        | '\u{feff}'
        | '\u{e0000}'..='\u{e007f}')
}

/// `text` with each hidden character shown as `<U+XXXX>`.
pub fn show_hidden(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        if is_hidden_char(c) {
            out.push_str(&format!("<U+{:04X}>", u32::from(c)));
        } else {
            out.push(c);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn message_json_shape_is_stable() {
        let message = Message {
            role: Role::Assistant,
            content: vec![
                Part::Reasoning {
                    text: "plan".into(),
                    replay: None,
                },
                Part::ToolCall {
                    id: "t1".into(),
                    name: "read".into(),
                    input: r#"{"path":"a"}"#.into(),
                },
            ],
        };
        let json = serde_json::to_string(&message).unwrap();
        assert_eq!(
            json,
            r#"{"role":"assistant","content":[{"type":"reasoning","text":"plan"},{"type":"tool_call","id":"t1","name":"read","input":"{\"path\":\"a\"}"}]}"#
        );
        assert_eq!(serde_json::from_str::<Message>(&json).unwrap(), message);
    }

    #[test]
    fn every_event_round_trips_through_json() {
        let events = [
            Event::TurnStarted {
                turn_id: "1".into(),
            },
            Event::ItemStarted {
                item_id: "t1".into(),
                item: Item::ToolCall {
                    name: "bash".into(),
                    subject: "ls".into(),
                    input: "{}".into(),
                    output: None,
                    is_error: false,
                },
            },
            Event::ItemDelta {
                item_id: "1-0".into(),
                delta: "hi".into(),
            },
            Event::TurnCompleted {
                turn_id: "1".into(),
                stop: StopReason::Other("pause_turn".into()),
                usage: Usage::default(),
            },
            Event::Error {
                message: "boom".into(),
            },
            Event::Question {
                call_id: "q1".into(),
                question: "Which?".into(),
                options: vec!["a".into()],
            },
            Event::ApprovalRequested {
                request: ApprovalRequest {
                    call_id: "t1".into(),
                    tool: "bash".into(),
                    subject: "ls".into(),
                    input: "{}".into(),
                    reason: "runs a shell command".into(),
                },
            },
        ];
        for event in events {
            let json = serde_json::to_string(&event).unwrap();
            assert_eq!(
                serde_json::from_str::<Event>(&json).unwrap(),
                event,
                "{json}"
            );
        }
    }

    #[test]
    fn ops_round_trip_through_json() {
        let ops = [
            Op::Send { text: "hi".into() },
            Op::Interrupt,
            Op::Answer {
                call_id: "q1".into(),
                text: None,
            },
            Op::Approve {
                call_id: "t1".into(),
                answer: Answer::AllowSession,
            },
            Op::SetMode { mode: "ask".into() },
        ];
        for op in ops {
            let json = serde_json::to_string(&op).unwrap();
            assert_eq!(serde_json::from_str::<Op>(&json).unwrap(), op, "{json}");
        }
        assert_eq!(
            serde_json::to_string(&Op::Interrupt).unwrap(),
            r#"{"op":"interrupt"}"#
        );
    }

    #[test]
    fn message_helpers() {
        let message = Message {
            role: Role::Assistant,
            content: vec![
                Part::Text { text: "a".into() },
                Part::ToolCall {
                    id: "1".into(),
                    name: "x".into(),
                    input: "{}".into(),
                },
                Part::Text { text: "b".into() },
            ],
        };
        assert_eq!(message.text(), "ab");
        assert_eq!(message.tool_calls().count(), 1);
    }
}
