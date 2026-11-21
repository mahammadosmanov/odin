//! Odin's shared types.
//!
//! Two groups live here:
//! - the provider-neutral conversation model ([`Message`], [`Part`]) that the
//!   engine stores in the append-only session log and sends to providers;
//! - the [`Event`]s the engine sends to every client (TUI, `exec`, servers).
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
    /// Any other provider value, kept as text.
    Other(String),
}

/// One unit of a turn, as clients display it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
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
#[serde(tag = "event", rename_all = "snake_case")]
pub enum Event {
    TurnStarted {
        turn_id: String,
    },
    ItemStarted {
        item_id: String,
        item: Item,
    },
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
    Error {
        message: String,
    },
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
