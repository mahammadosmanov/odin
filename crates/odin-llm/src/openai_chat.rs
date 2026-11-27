//! OpenAI-compatible Chat Completions client (OpenAI, Ollama, OpenRouter,
//! vLLM, LM Studio, and others that implement `/v1/chat/completions`).
//!
//! Wire facts: `docs/research_notes/Odin agent harness design/openai_and_ollama_api.md`.
//! Reasoning blocks from other providers are not sent: this API has no
//! standard field for them.

use std::collections::BTreeMap;

use odin_protocol::{Message, Part, Role, StopReason, Usage};
use serde::Serialize;
use serde_json::Value;

use crate::sse::SseEvent;
use crate::{Error, Request, Response, StreamEvent, http};

pub(crate) const FAMILY: &str = "openai-chat";

/// A client for OpenAI Chat Completions and compatible APIs (streaming).
#[derive(Debug, Clone)]
pub struct OpenAiChat {
    http: reqwest::Client,
    base_url: String,
    api_key: Option<String>,
    model: String,
    max_tokens: Option<u32>,
}

impl OpenAiChat {
    /// `base_url` ends before `/chat/completions`, for example
    /// `https://api.openai.com/v1` or `http://localhost:11434/v1`.
    pub fn new(base_url: &str, api_key: Option<String>, model: impl Into<String>) -> Self {
        Self {
            http: crate::http::client(),
            base_url: base_url.trim_end_matches('/').to_owned(),
            api_key,
            model: model.into(),
            max_tokens: None,
        }
    }

    /// Sets `max_tokens`; with `None` the field is not sent.
    pub fn with_max_tokens(mut self, max_tokens: Option<u32>) -> Self {
        self.max_tokens = max_tokens;
        self
    }

    /// The model id.
    pub fn model(&self) -> &str {
        &self.model
    }

    pub(crate) async fn stream(
        &self,
        request: &Request<'_>,
        on_event: &mut (dyn FnMut(StreamEvent) + Send),
    ) -> Result<Response, Error> {
        let body = self.body(request)?;
        let url = format!("{}/chat/completions", self.base_url);
        let authorization = self.api_key.as_ref().map(|key| format!("Bearer {key}"));
        let headers: Vec<(&str, &str)> = authorization
            .as_deref()
            .map(|value| ("authorization", value))
            .into_iter()
            .collect();
        let mut decoder = Decoder::default();
        http::post_sse(&self.http, &url, &headers, body, |event| {
            decoder.on_event(&event, on_event)
        })
        .await?;
        decoder.finish()
    }

    pub(crate) fn body(&self, request: &Request<'_>) -> Result<String, Error> {
        let mut tools: Vec<ToolDef<'_>> = request
            .tools
            .iter()
            .map(|tool| ToolDef {
                kind: "function",
                function: Function {
                    name: &tool.name,
                    description: &tool.description,
                    parameters: &tool.input_schema,
                },
            })
            .collect();
        tools.sort_by(|a, b| a.function.name.cmp(b.function.name));

        let mut messages = vec![Msg::System {
            role: "system",
            content: request.system,
        }];
        for message in request.messages {
            push_message(&mut messages, message);
        }
        let body = Body {
            model: &self.model,
            stream: true,
            stream_options: StreamOptions {
                include_usage: true,
            },
            max_tokens: self.max_tokens,
            messages,
            tools,
        };
        serde_json::to_string(&body).map_err(|error| Error::Decode(error.to_string()))
    }
}

/// Maps one Odin message to Chat Completions messages. Tool results become
/// `tool` messages, placed before any user text from the same message.
fn push_message<'a>(out: &mut Vec<Msg<'a>>, message: &'a Message) {
    match message.role {
        Role::User => {
            for part in &message.content {
                if let Part::ToolResult {
                    call_id, content, ..
                } = part
                {
                    out.push(Msg::Tool {
                        role: "tool",
                        tool_call_id: call_id,
                        content,
                    });
                }
            }
            let mut text = message.text();
            // ponytail: images go to Anthropic and OpenAI Responses only; here the
            // model is told (Chat tool messages take text only, API reference).
            if message
                .content
                .iter()
                .any(|part| matches!(part, Part::Image { .. }))
            {
                text.push_str("\n[The user attached an image, but Odin sends images only to Anthropic models and the openai-responses provider.]");
            }
            if !text.is_empty() {
                out.push(Msg::User {
                    role: "user",
                    content: text,
                });
            }
        }
        Role::Assistant => {
            let text = message.text();
            let tool_calls: Vec<ToolCallOut<'_>> = message
                .tool_calls()
                .map(|call| ToolCallOut {
                    id: call.id,
                    kind: "function",
                    function: CallFunction {
                        name: call.name,
                        arguments: call.input,
                    },
                })
                .collect();
            out.push(Msg::Assistant {
                role: "assistant",
                content: (!text.is_empty()).then_some(text),
                tool_calls,
            });
        }
    }
}

#[derive(Serialize)]
struct Body<'a> {
    model: &'a str,
    stream: bool,
    stream_options: StreamOptions,
    #[serde(skip_serializing_if = "Option::is_none")]
    max_tokens: Option<u32>,
    messages: Vec<Msg<'a>>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    tools: Vec<ToolDef<'a>>,
}

#[derive(Serialize)]
struct StreamOptions {
    include_usage: bool,
}

#[derive(Serialize)]
#[serde(untagged)]
enum Msg<'a> {
    System {
        role: &'static str,
        content: &'a str,
    },
    User {
        role: &'static str,
        content: String,
    },
    Assistant {
        role: &'static str,
        content: Option<String>,
        #[serde(skip_serializing_if = "Vec::is_empty")]
        tool_calls: Vec<ToolCallOut<'a>>,
    },
    Tool {
        role: &'static str,
        tool_call_id: &'a str,
        content: &'a str,
    },
}

#[derive(Serialize)]
struct ToolCallOut<'a> {
    id: &'a str,
    #[serde(rename = "type")]
    kind: &'static str,
    function: CallFunction<'a>,
}

#[derive(Serialize)]
struct CallFunction<'a> {
    name: &'a str,
    /// The raw JSON text the model produced, sent back unchanged.
    arguments: &'a str,
}

#[derive(Serialize)]
struct ToolDef<'a> {
    #[serde(rename = "type")]
    kind: &'static str,
    function: Function<'a>,
}

#[derive(Serialize)]
struct Function<'a> {
    name: &'a str,
    description: &'a str,
    parameters: &'a Value,
}

#[derive(Default)]
struct Decoder {
    text: String,
    calls: BTreeMap<u64, Call>,
    stop: Option<StopReason>,
    usage: Usage,
    done: bool,
}

#[derive(Default)]
struct Call {
    id: String,
    name: String,
    arguments: String,
    announced: bool,
}

impl Decoder {
    fn on_event(
        &mut self,
        event: &SseEvent,
        emit: &mut (dyn FnMut(StreamEvent) + Send),
    ) -> Result<bool, Error> {
        if event.data.trim() == "[DONE]" {
            self.done = true;
            return Ok(true);
        }
        let chunk: Value = serde_json::from_str(&event.data)
            .map_err(|error| Error::Decode(format!("{error}: {}", event.data)))?;
        if let Some(error) = chunk.get("error") {
            return Err(Error::Api {
                kind: error["type"]
                    .as_str()
                    .or_else(|| error["code"].as_str())
                    .unwrap_or("error")
                    .into(),
                message: error["message"].as_str().unwrap_or_default().into(),
            });
        }
        if let Some(choice) = chunk["choices"].get(0) {
            let delta = &choice["delta"];
            if let Some(piece) = delta["content"].as_str().filter(|piece| !piece.is_empty()) {
                self.text.push_str(piece);
                emit(StreamEvent::Text(piece.to_owned()));
            }
            for call in delta["tool_calls"].as_array().into_iter().flatten() {
                self.read_call(call, emit);
            }
            if let Some(reason) = choice["finish_reason"].as_str() {
                self.stop = Some(stop_reason(reason));
            }
        }
        let usage = &chunk["usage"];
        if usage.is_object() {
            let cached = usage["prompt_tokens_details"]["cached_tokens"]
                .as_u64()
                .unwrap_or(0);
            self.usage = Usage {
                // Prompt tokens include cached ones; Odin counts them apart.
                input_tokens: usage["prompt_tokens"]
                    .as_u64()
                    .unwrap_or(0)
                    .saturating_sub(cached),
                output_tokens: usage["completion_tokens"].as_u64().unwrap_or(0),
                cache_read_tokens: cached,
                cache_write_tokens: 0,
            };
        }
        Ok(false)
    }

    fn read_call(&mut self, delta: &Value, emit: &mut (dyn FnMut(StreamEvent) + Send)) {
        let id = delta["id"].as_str().filter(|id| !id.is_empty());
        // Some compatible servers omit `index`: a delta with a new id starts a
        // call, any other delta continues the latest one.
        let index = delta["index"].as_u64().unwrap_or_else(|| {
            let last = self.calls.keys().next_back().copied();
            match (id, last) {
                (Some(id), Some(last)) if self.calls[&last].id == id => last,
                (Some(_), Some(last)) => last + 1,
                (_, last) => last.unwrap_or(0),
            }
        });
        let call = self.calls.entry(index).or_default();
        if let Some(id) = id {
            id.clone_into(&mut call.id);
        }
        if let Some(name) = delta["function"]["name"].as_str() {
            call.name.push_str(name);
        }
        if let Some(arguments) = delta["function"]["arguments"].as_str() {
            call.arguments.push_str(arguments);
        }
        if !call.announced && !call.id.is_empty() && !call.name.is_empty() {
            call.announced = true;
            emit(StreamEvent::ToolCall {
                id: call.id.clone(),
                name: call.name.clone(),
            });
        }
    }

    fn finish(self) -> Result<Response, Error> {
        if !self.done && self.stop.is_none() {
            return Err(Error::Decode("stream ended before a finish reason".into()));
        }
        let mut content = Vec::new();
        if !self.text.is_empty() {
            content.push(Part::Text { text: self.text });
        }
        for (index, call) in self.calls {
            content.push(Part::ToolCall {
                id: if call.id.is_empty() {
                    format!("call_{index}")
                } else {
                    call.id
                },
                name: call.name,
                input: if call.arguments.trim().is_empty() {
                    "{}".into()
                } else {
                    call.arguments
                },
            });
        }
        Ok(Response {
            message: Message {
                role: Role::Assistant,
                content,
            },
            stop: self
                .stop
                .unwrap_or_else(|| StopReason::Other("missing".into())),
            usage: self.usage,
        })
    }
}

fn stop_reason(reason: &str) -> StopReason {
    match reason {
        "stop" => StopReason::EndTurn,
        "tool_calls" | "function_call" => StopReason::ToolUse,
        "length" => StopReason::MaxTokens,
        "content_filter" => StopReason::Refusal,
        other => StopReason::Other(other.to_owned()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sse::SseParser;
    use odin_protocol::ToolSpec;

    fn decode(stream: &str) -> (Result<Response, Error>, Vec<StreamEvent>) {
        let mut events = Vec::new();
        let mut decoder = Decoder::default();
        let mut emit = |event| events.push(event);
        let mut result = Ok(());
        for event in SseParser::new().feed(stream.as_bytes()) {
            match decoder.on_event(&event, &mut emit) {
                Ok(true) => break,
                Ok(false) => {}
                Err(error) => {
                    result = Err(error);
                    break;
                }
            }
        }
        (result.and_then(|()| decoder.finish()), events)
    }

    const STREAM: &str = concat!(
        "data: {\"id\":\"c1\",\"object\":\"chat.completion.chunk\",\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\",\"content\":\"Let me \"},\"finish_reason\":null}]}\n\n",
        "data: {\"id\":\"c1\",\"object\":\"chat.completion.chunk\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"look.\"},\"finish_reason\":null}]}\n\n",
        "data: {\"id\":\"c1\",\"object\":\"chat.completion.chunk\",\"choices\":[{\"index\":0,\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call_a\",\"type\":\"function\",\"function\":{\"name\":\"read\",\"arguments\":\"\"}}]},\"finish_reason\":null}]}\n\n",
        "data: {\"id\":\"c1\",\"object\":\"chat.completion.chunk\",\"choices\":[{\"index\":0,\"delta\":{\"tool_calls\":[{\"index\":0,\"function\":{\"arguments\":\"{\\\"path\\\":\"}}]},\"finish_reason\":null}]}\n\n",
        "data: {\"id\":\"c1\",\"object\":\"chat.completion.chunk\",\"choices\":[{\"index\":0,\"delta\":{\"tool_calls\":[{\"index\":0,\"function\":{\"arguments\":\"\\\"a.rs\\\"}\"}}]},\"finish_reason\":null}]}\n\n",
        "data: {\"id\":\"c1\",\"object\":\"chat.completion.chunk\",\"choices\":[{\"index\":0,\"delta\":{\"tool_calls\":[{\"index\":1,\"id\":\"call_b\",\"type\":\"function\",\"function\":{\"name\":\"bash\",\"arguments\":\"{}\"}}]},\"finish_reason\":null}]}\n\n",
        "data: {\"id\":\"c1\",\"object\":\"chat.completion.chunk\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"tool_calls\"}]}\n\n",
        "data: {\"id\":\"c1\",\"object\":\"chat.completion.chunk\",\"choices\":[],\"usage\":{\"prompt_tokens\":100,\"completion_tokens\":20,\"total_tokens\":120,\"prompt_tokens_details\":{\"cached_tokens\":64}}}\n\n",
        "data: [DONE]\n\n",
    );

    #[test]
    fn damaged_streams_never_panic() {
        for stream in crate::sse::mutations(STREAM, 0xc4a7, 3000) {
            let _ = decode(&stream);
        }
    }

    #[test]
    fn decodes_text_parallel_tool_calls_and_usage() {
        let (response, events) = decode(STREAM);
        let response = response.unwrap();
        assert_eq!(
            response.message.content,
            vec![
                Part::Text {
                    text: "Let me look.".into()
                },
                Part::ToolCall {
                    id: "call_a".into(),
                    name: "read".into(),
                    input: r#"{"path":"a.rs"}"#.into(),
                },
                Part::ToolCall {
                    id: "call_b".into(),
                    name: "bash".into(),
                    input: "{}".into(),
                },
            ]
        );
        assert_eq!(response.stop, StopReason::ToolUse);
        assert_eq!(
            response.usage,
            Usage {
                input_tokens: 36,
                output_tokens: 20,
                cache_read_tokens: 64,
                cache_write_tokens: 0,
            }
        );
        assert_eq!(events.len(), 4, "{events:?}");
    }

    #[test]
    fn tolerates_missing_tool_call_index() {
        let stream = concat!(
            "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"id\":\"x1\",\"function\":{\"name\":\"read\",\"arguments\":\"{\\\"p\\\"\"}}]}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"function\":{\"arguments\":\":1}\"}}]}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"id\":\"x2\",\"function\":{\"name\":\"bash\",\"arguments\":\"{}\"}}]}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"tool_calls\"}]}\n\n",
        );
        let message = decode(stream).0.unwrap().message;
        let calls: Vec<_> = message
            .tool_calls()
            .map(|call| (call.id.to_owned(), call.input.to_owned()))
            .collect();
        assert_eq!(
            calls,
            vec![
                ("x1".to_owned(), r#"{"p":1}"#.to_owned()),
                ("x2".to_owned(), "{}".to_owned()),
            ]
        );
    }

    #[test]
    fn stream_errors_and_early_end_fail() {
        let (result, _) = decode(
            "data: {\"error\":{\"message\":\"bad model\",\"type\":\"invalid_request_error\"}}\n\n",
        );
        assert!(matches!(result, Err(Error::Api { kind, .. }) if kind == "invalid_request_error"));
        let early = "data: {\"choices\":[{\"delta\":{\"content\":\"hi\"}}]}\n\n";
        assert!(matches!(decode(early).0, Err(Error::Decode(_))));
    }

    #[test]
    fn body_maps_tool_results_before_user_text() {
        let messages = vec![
            Message::user_text("go"),
            Message {
                role: Role::Assistant,
                content: vec![
                    Part::Reasoning {
                        text: "hidden".into(),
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
                content: vec![
                    Part::ToolResult {
                        call_id: "c1".into(),
                        content: "data".into(),
                        is_error: false,
                    },
                    Part::Text {
                        text: "also check b".into(),
                    },
                ],
            },
        ];
        let tools = vec![ToolSpec {
            name: "read".into(),
            description: "Read".into(),
            input_schema: serde_json::json!({"type": "object"}),
        }];
        let client = OpenAiChat::new("http://localhost:11434/v1/", None, "qwen3");
        let body = client
            .body(&Request {
                system: "sys",
                messages: &messages,
                tools: &tools,
            })
            .unwrap();
        assert_eq!(
            body,
            concat!(
                r#"{"model":"qwen3","stream":true,"stream_options":{"include_usage":true},"messages":["#,
                r#"{"role":"system","content":"sys"},{"role":"user","content":"go"},"#,
                r#"{"role":"assistant","content":null,"tool_calls":[{"id":"c1","type":"function","function":{"name":"read","arguments":"{\"path\":\"a\"}"}}]},"#,
                r#"{"role":"tool","tool_call_id":"c1","content":"data"},{"role":"user","content":"also check b"}],"#,
                r#""tools":[{"type":"function","function":{"name":"read","description":"Read","parameters":{"type":"object"}}}]}"#,
            )
        );
    }
}
