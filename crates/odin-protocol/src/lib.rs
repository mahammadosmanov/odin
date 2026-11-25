//! Odin's shared types.
//!
//! Two groups live here:
//! - the provider-neutral conversation model ([`Message`], [`Part`]) that the
//!   engine stores in the append-only session log and sends to providers;
//! - the [`Event`]s the engine sends to every client (TUI, `exec`, servers)
//!   and the [`Op`]s clients send back.
//!
//! Serde only: no I/O and no logic, so every crate can depend on it.

#![warn(missing_docs)]

use serde::{Deserialize, Serialize};

/// Who wrote a message.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    /// The person, and tool results (providers take them as user content).
    User,
    /// The model.
    Assistant,
}

/// One message in a thread. Messages are append-only: a message is never
/// edited after it has been sent to a provider (prompt caching and Anthropic's
/// history check both depend on byte-identical history).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Message {
    /// Who wrote it.
    pub role: Role,
    /// The parts, in order.
    pub content: Vec<Part>,
}

impl Message {
    /// A user message with one text part.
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
    /// The call id; its result carries the same id.
    pub id: &'a str,
    /// The tool name.
    pub name: &'a str,
    /// Raw JSON input, as the model wrote it.
    pub input: &'a str,
}

/// A piece of message content.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Part {
    /// Plain text.
    Text {
        /// The text.
        text: String,
    },
    /// Model reasoning. `text` is the readable summary (may be empty).
    /// `replay` holds the provider's exact block; it is sent back only to the
    /// provider that produced it.
    Reasoning {
        /// Readable summary (may be empty).
        text: String,
        /// The provider's exact block, for replay to that provider.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        replay: Option<Opaque>,
    },
    /// A tool call. `input` is the raw JSON text exactly as the model produced
    /// it, so history replays byte for byte.
    ToolCall {
        /// The call id; its result carries the same id.
        id: String,
        /// The tool name.
        name: String,
        /// Raw JSON input, as the model wrote it.
        input: String,
    },
    /// The result of a tool call.
    ToolResult {
        /// The id of the call it answers.
        call_id: String,
        /// The result text.
        content: String,
        /// The call failed or was refused.
        #[serde(default, skip_serializing_if = "is_false")]
        is_error: bool,
    },
    /// An image the user attached: base64 data of a JPEG, PNG, GIF, or WebP.
    Image {
        /// `image/jpeg`, `image/png`, `image/gif`, or `image/webp`.
        media_type: String,
        /// Base64 of the image bytes.
        data: String,
    },
    /// A provider block Odin does not interpret (for example a redacted
    /// reasoning block). Replayed verbatim to the same provider, hidden from users.
    Opaque(Opaque),
}

/// Exact provider JSON for a block, tagged with the provider that produced it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Opaque {
    /// The provider family that produced it.
    pub provider: String,
    /// The block's JSON, byte for byte.
    pub json: String,
}

fn is_false(value: &bool) -> bool {
    !value
}

/// A tool definition as the model sees it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolSpec {
    /// The name the model calls it by.
    pub name: String,
    /// What it does, for the model.
    pub description: String,
    /// JSON Schema of its input.
    pub input_schema: serde_json::Value,
}

/// Token counts for one model call or a sum of calls.
/// `input_tokens` excludes cached input; cache reads and writes are separate.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct Usage {
    /// Input tokens not read from or written to the cache.
    pub input_tokens: u64,
    /// Output tokens, reasoning included.
    pub output_tokens: u64,
    /// Input tokens read from the prompt cache.
    pub cache_read_tokens: u64,
    /// Input tokens written to the prompt cache.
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
    /// Text the user sent.
    UserMessage {
        /// The text.
        text: String,
    },
    /// The model's answer text.
    AgentMessage {
        /// The text.
        text: String,
    },
    /// The model's readable reasoning summary.
    Reasoning {
        /// The text.
        text: String,
    },
    /// A tool call and, once finished, its result.
    ToolCall {
        /// The tool name.
        name: String,
        /// The command, path, or pattern the call acts on (may be empty).
        subject: String,
        /// Raw JSON input of the call.
        input: String,
        /// The result text, once the call finished.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        output: Option<String>,
        /// The call failed or was refused.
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
        /// The session id; its log is `sessions/<id>.jsonl` in the data folder.
        thread_id: String,
        /// The conversation so far (empty for a new thread).
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        items: Vec<Item>,
    },
    /// A turn began.
    TurnStarted {
        /// The turn's id.
        turn_id: String,
    },
    /// A new item: text, reasoning, or a tool call.
    ItemStarted {
        /// The id that later deltas and the completion use.
        item_id: String,
        /// The item as far as it is known.
        item: Item,
    },
    /// More text for an agent message or reasoning item, or output of a
    /// running tool call (shown live; the final output comes with
    /// `item_completed`).
    ItemDelta {
        /// The item it belongs to.
        item_id: String,
        /// The new text.
        delta: String,
    },
    /// An item in its final form.
    ItemCompleted {
        /// The item's id.
        item_id: String,
        /// The final item.
        item: Item,
    },
    /// A turn ended.
    TurnCompleted {
        /// The turn's id.
        turn_id: String,
        /// Why it ended.
        stop: StopReason,
        /// Tokens of all the turn's model calls.
        usage: Usage,
    },
    /// Token counts of one model call, for context and cache displays.
    Usage {
        /// The call's token counts.
        usage: Usage,
    },
    /// Tokens a helper agent (raven) used: they count toward cost, not
    /// toward this thread's context.
    SubagentUsage {
        /// The helper's token counts.
        usage: Usage,
    },
    /// Text taken back by [`Op::Unqueue`]; it will not reach the model.
    Unqueued {
        /// The text taken back.
        text: String,
    },
    /// The approval mode now in force: sent after each thread start and
    /// after every mode change, so clients that attach later know it.
    ModeChanged {
        /// read-only, ask, accept-edits, or full.
        mode: String,
    },
    /// Information for the user, not part of a turn.
    Notice {
        /// The text to show.
        message: String,
    },
    /// The turn waits for an [`Op::Approve`] with this call id.
    ApprovalRequested {
        /// What needs approval.
        request: ApprovalRequest,
    },
    /// The model asks the user a question (the `question` tool). The turn
    /// waits for an [`Op::Answer`] with this call id, with no time limit.
    Question {
        /// The `question` tool call that waits.
        call_id: String,
        /// The question text.
        question: String,
        /// Suggested answers; the user may also answer in their own words.
        options: Vec<String>,
    },
    /// Something failed; the turn (if any) ends with stop `error`.
    Error {
        /// The text to show.
        message: String,
    },
}

/// A permission question for the user.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct ApprovalRequest {
    /// The tool call that waits; answer with [`Op::Approve`] and this id.
    pub call_id: String,
    /// The tool name.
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
    /// Run this call only.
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
    Send {
        /// The message text.
        text: String,
    },
    /// Runs the text as its own turn after the current turn.
    Queue {
        /// The message text.
        text: String,
    },
    /// Stops the current turn. Finished tool results are kept.
    Interrupt,
    /// Answers an [`Event::ApprovalRequested`].
    Approve {
        /// The `call_id` of the request.
        call_id: String,
        /// The decision.
        answer: Answer,
    },
    /// Answers an [`Event::Question`]; `None` means no one can answer.
    Answer {
        /// The `call_id` of the question.
        call_id: String,
        /// The answer text.
        text: Option<String>,
    },
    /// Changes the approval mode: read-only, ask, accept-edits, or full.
    SetMode {
        /// The new mode.
        mode: String,
    },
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
    Shell {
        /// The command line, run by `bash -c`.
        command: String,
    },
    /// Asks the oracle model (Mímir) for a second opinion on the thread
    /// (only between turns). Its answer arrives as a notice and is told to
    /// the agent with the next message.
    Consult {
        /// The question for the oracle.
        question: String,
    },
    /// A side question (`/btw`): the model answers from the session so far;
    /// nothing is added to the conversation (only between turns).
    Aside {
        /// The side question.
        question: String,
    },
    /// Report what the next request holds, by part (a notice).
    Context,
    /// Take back the newest text sent or queued during the running turn
    /// that the engine has not used yet; answered by [`Event::Unqueued`].
    Unqueue,
    /// Write the conversation as plain text to `path` (relative paths are
    /// in the thread's directory; an existing file is not replaced).
    Export {
        /// Where to write the text.
        path: String,
    },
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

    /// Every event and op, serialized: the exact wire format clients rely
    /// on. A renamed field or tag fails here; a new variant fails to compile
    /// in `covered` until it gets a line.
    #[test]
    fn wire_format_of_every_event_and_op() {
        fn covered(event: &Event) {
            match event {
                Event::ThreadStarted { .. }
                | Event::TurnStarted { .. }
                | Event::ItemStarted { .. }
                | Event::ItemDelta { .. }
                | Event::ItemCompleted { .. }
                | Event::TurnCompleted { .. }
                | Event::Usage { .. }
                | Event::SubagentUsage { .. }
                | Event::Unqueued { .. }
                | Event::ModeChanged { .. }
                | Event::Notice { .. }
                | Event::ApprovalRequested { .. }
                | Event::Question { .. }
                | Event::Error { .. } => {}
            }
        }
        fn op_covered(op: &Op) {
            match op {
                Op::Send { .. }
                | Op::Queue { .. }
                | Op::Interrupt
                | Op::Approve { .. }
                | Op::Answer { .. }
                | Op::SetMode { .. }
                | Op::NewThread
                | Op::Compact
                | Op::Undo
                | Op::Shell { .. }
                | Op::Consult { .. }
                | Op::Aside { .. }
                | Op::Context
                | Op::Unqueue
                | Op::Export { .. }
                | Op::Rewind => {}
            }
        }
        let usage = Usage {
            input_tokens: 1,
            output_tokens: 2,
            cache_read_tokens: 3,
            cache_write_tokens: 4,
        };
        let call = Item::ToolCall {
            name: "bash".into(),
            subject: "ls".into(),
            input: "{}".into(),
            output: Some("a".into()),
            is_error: true,
        };
        let events = [
            Event::ThreadStarted {
                thread_id: "t".into(),
                items: vec![Item::UserMessage { text: "hi".into() }],
            },
            Event::TurnStarted {
                turn_id: "1".into(),
            },
            Event::ItemStarted {
                item_id: "i".into(),
                item: Item::Reasoning { text: "r".into() },
            },
            Event::ItemDelta {
                item_id: "i".into(),
                delta: "d".into(),
            },
            Event::ItemCompleted {
                item_id: "i".into(),
                item: call,
            },
            Event::TurnCompleted {
                turn_id: "1".into(),
                stop: StopReason::EndTurn,
                usage,
            },
            Event::Usage { usage },
            Event::SubagentUsage { usage },
            Event::Unqueued { text: "u".into() },
            Event::ModeChanged { mode: "ask".into() },
            Event::Notice {
                message: "n".into(),
            },
            Event::ApprovalRequested {
                request: ApprovalRequest {
                    call_id: "c".into(),
                    tool: "bash".into(),
                    subject: "ls".into(),
                    input: "{}".into(),
                    reason: "why".into(),
                },
            },
            Event::Question {
                call_id: "q".into(),
                question: "?".into(),
                options: vec!["a".into()],
            },
            Event::Error {
                message: "e".into(),
            },
        ];
        let ops = [
            Op::Send { text: "s".into() },
            Op::Queue { text: "q".into() },
            Op::Interrupt,
            Op::Approve {
                call_id: "c".into(),
                answer: Answer::AllowSession,
            },
            Op::Answer {
                call_id: "q".into(),
                text: None,
            },
            Op::SetMode {
                mode: "full".into(),
            },
            Op::NewThread,
            Op::Compact,
            Op::Undo,
            Op::Shell {
                command: "ls".into(),
            },
            Op::Consult {
                question: "?".into(),
            },
            Op::Aside {
                question: "?".into(),
            },
            Op::Context,
            Op::Unqueue,
            Op::Export {
                path: "x.txt".into(),
            },
            Op::Rewind,
        ];
        events.iter().for_each(covered);
        ops.iter().for_each(op_covered);
        let lines: Vec<String> = events
            .iter()
            .map(|event| serde_json::to_string(event).unwrap())
            .chain(ops.iter().map(|op| serde_json::to_string(op).unwrap()))
            .collect();
        let actual = lines.join("\n") + "\n";
        // `ODIN_BLESS=1 cargo test -p odin-protocol` rewrites the file after
        // a deliberate protocol change; review its diff.
        if std::env::var_os("ODIN_BLESS").is_some() {
            let path = concat!(env!("CARGO_MANIFEST_DIR"), "/src/wire_format.jsonl");
            std::fs::write(path, &actual).unwrap();
        }
        let expected = include_str!("wire_format.jsonl");
        assert_eq!(
            lines.join("\n") + "\n",
            expected,
            "wire format changed: update clients, then wire_format.jsonl"
        );
    }
}
