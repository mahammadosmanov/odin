//! Mímir (`docs/PLAN.md` names table and M7): a second opinion from another,
//! usually stronger, model. The oracle reads a plain-text transcript, not
//! the raw history, so no other model's thinking blocks or tool schemas are
//! sent to it. It runs no tools.

use odin_llm::{Provider, Request};
use odin_protocol::{Message, Part, Role, Usage};

use crate::{Engine, Error, Thread};

const SYSTEM: &str = "You are Mímir, a senior advisor to a coding agent. You read the transcript of its session and answer the user's question with an independent second opinion: point out mistakes, risks, and better approaches. Be concise and specific; refer to files and code as path:line. You cannot run tools.";

/// Long tool results are cut to this many characters in the transcript.
const RESULT_LIMIT: usize = 2000;

impl Engine {
    /// Consults the oracle model about `thread`. Errors when none is set.
    pub async fn consult(&self, thread: &Thread, question: &str) -> Result<(String, Usage), Error> {
        let oracle: &Provider = self.oracle.as_ref().ok_or_else(|| {
            Error::Session("no oracle model; start Odin with --oracle-model".into())
        })?;
        let text = format!(
            "<transcript>\n{}</transcript>\n\nQuestion: {question}",
            transcript(&thread.messages)
        );
        let messages = [Message::user_text(text)];
        let request = Request {
            system: SYSTEM,
            messages: &messages,
            tools: &[],
        };
        let response = oracle.stream(&request, &mut |_| {}).await?;
        let answer = response.message.text();
        if answer.trim().is_empty() {
            return Err(Error::Session("the oracle returned no answer".into()));
        }
        Ok((answer, response.usage))
    }
}

/// The conversation as text: messages, tool calls, and cut tool results.
pub(crate) fn transcript(messages: &[Message]) -> String {
    let mut out = String::new();
    for message in messages {
        let who = match message.role {
            Role::User => "User",
            Role::Assistant => "Agent",
        };
        for part in &message.content {
            match part {
                Part::Text { text } => {
                    out.push_str(&format!("{who}: {}\n\n", crate::strip_preamble(text)))
                }
                Part::ToolCall { name, input, .. } => {
                    out.push_str(&format!("Agent calls {name}: {input}\n\n"))
                }
                Part::ToolResult {
                    content, is_error, ..
                } => {
                    let cut: String = content.chars().take(RESULT_LIMIT).collect();
                    let more = if cut.len() < content.len() {
                        " […]"
                    } else {
                        ""
                    };
                    let label = if *is_error {
                        "Tool error"
                    } else {
                        "Tool result"
                    };
                    out.push_str(&format!("{label}: {cut}{more}\n\n"));
                }
                Part::Image { .. } => out.push_str(&format!("{who}: [an image]\n\n")),
                Part::Reasoning { .. } | Part::Opaque(_) => {}
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn transcript_cuts_long_results_and_skips_reasoning() {
        let messages = vec![
            Message::user_text("fix it"),
            Message {
                role: Role::Assistant,
                content: vec![
                    Part::Reasoning {
                        text: "secret plan".into(),
                        replay: None,
                    },
                    Part::ToolCall {
                        id: "c1".into(),
                        name: "read".into(),
                        input: r#"{"path":"a"}"#.into(),
                    },
                ],
            },
            Message {
                role: Role::User,
                content: vec![Part::ToolResult {
                    call_id: "c1".into(),
                    content: "x".repeat(3000),
                    is_error: false,
                }],
            },
        ];
        let text = transcript(&messages);
        assert!(text.starts_with("User: fix it\n\nAgent calls read: {\"path\":\"a\"}"));
        assert!(!text.contains("secret plan"));
        assert!(text.contains(" […]") && text.len() < 2200);
    }
}
