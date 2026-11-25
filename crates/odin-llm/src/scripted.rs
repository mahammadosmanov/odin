//! A provider that replays scripted responses and records each request.
//! Used by tests (no network) and offline demos.

use std::collections::VecDeque;
use std::sync::Mutex;

use odin_protocol::{Message, Part, Role, StopReason, Usage};

use crate::{Error, Request, Response, StreamEvent};

/// A provider that returns fixed responses in order and records each
/// request's messages (tests, `--replay`).
#[derive(Debug, Default)]
pub struct Scripted {
    responses: Mutex<VecDeque<Response>>,
    requests: Mutex<Vec<Vec<Message>>>,
}

impl Scripted {
    /// A provider that answers with `responses`, one per call.
    pub fn new(responses: impl IntoIterator<Item = Response>) -> Self {
        Self {
            responses: Mutex::new(responses.into_iter().collect()),
            requests: Mutex::default(),
        }
    }

    /// The message history of every request received so far.
    pub fn requests(&self) -> Vec<Vec<Message>> {
        self.requests.lock().expect("lock").clone()
    }

    pub(crate) fn stream(
        &self,
        request: &Request<'_>,
        on_event: &mut (dyn FnMut(StreamEvent) + Send),
    ) -> Result<Response, Error> {
        self.requests
            .lock()
            .expect("lock")
            .push(request.messages.to_vec());
        let response = self
            .responses
            .lock()
            .expect("lock")
            .pop_front()
            .ok_or_else(|| Error::Config("scripted provider has no more responses".into()))?;
        for part in &response.message.content {
            match part {
                Part::Text { text } => on_event(StreamEvent::Text(text.clone())),
                Part::Reasoning { text, .. } => on_event(StreamEvent::Reasoning(text.clone())),
                Part::ToolCall { id, name, .. } => on_event(StreamEvent::ToolCall {
                    id: id.clone(),
                    name: name.clone(),
                }),
                Part::ToolResult { .. } | Part::Opaque(_) | Part::Image { .. } => {}
            }
        }
        Ok(response)
    }
}

impl Response {
    /// A final text answer.
    pub fn text(text: &str) -> Self {
        Self {
            message: Message {
                role: Role::Assistant,
                content: vec![Part::Text { text: text.into() }],
            },
            stop: StopReason::EndTurn,
            usage: Usage::default(),
        }
    }

    /// An answer that calls tools: `(id, name, raw JSON input)` triples.
    pub fn tool_calls(calls: &[(&str, &str, &str)]) -> Self {
        Self {
            message: Message {
                role: Role::Assistant,
                content: calls
                    .iter()
                    .map(|(id, name, input)| Part::ToolCall {
                        id: (*id).into(),
                        name: (*name).into(),
                        input: (*input).into(),
                    })
                    .collect(),
            },
            stop: StopReason::ToolUse,
            usage: Usage::default(),
        }
    }
}
