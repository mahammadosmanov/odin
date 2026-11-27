//! OpenAI Responses API client (`POST /v1/responses`, streamed, stateless:
//! `store: false`, the full history every call).
//!
//! Wire facts: `docs/research_notes/Odin agent harness design/openai_and_ollama_api.md`
//! § "Responses API wire facts" (API reference and the openai-python event
//! types, fetched 2026-11-22). Reasoning items are replayed exactly as the
//! `response.output_item.done` event gave them, with `encrypted_content`.

use std::collections::BTreeMap;

use odin_protocol::{Message, Opaque, Part, Role, StopReason, Usage};
use serde_json::{Value, json};

use crate::sse::SseEvent;
use crate::{Error, Request, Response, StreamEvent, http};

pub(crate) const FAMILY: &str = "openai-responses";
/// Odin's wrapper type for a window from `/responses/compact`.
pub(crate) const WINDOW: &str = "odin_compacted_window";

/// A client for OpenAI's Responses API (streaming, stateless).
#[derive(Debug, Clone)]
pub struct OpenAiResponses {
    http: reqwest::Client,
    base_url: String,
    api_key: Option<String>,
    model: String,
    effort: Option<String>,
}

impl OpenAiResponses {
    /// `base_url` ends before `/responses`, for example `https://api.openai.com/v1`.
    pub fn new(base_url: &str, api_key: Option<String>, model: impl Into<String>) -> Self {
        Self {
            http: crate::http::client(),
            base_url: base_url.trim_end_matches('/').to_owned(),
            api_key,
            model: model.into(),
            effort: None,
        }
    }

    /// Reasoning effort (for example `low`, `medium`, `high`).
    pub fn with_effort(mut self, effort: Option<String>) -> Self {
        self.effort = effort;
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
        let body = self.body(request);
        let url = format!("{}/responses", self.base_url);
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

    /// Stateless compaction (`POST /responses/compact`, OpenAI compaction
    /// guide, fetched 2026-11-22): sends the window, gets back the new one
    /// ("pass it into your next `/responses` call as-is"). The window is
    /// returned as one opaque part that the next request splices in.
    pub async fn compact(&self, request: &Request<'_>) -> Result<Part, Error> {
        let body: Value = serde_json::from_str(&self.body(request))
            .map_err(|error| Error::Decode(error.to_string()))?;
        let body = json!({
            "model": body["model"],
            "instructions": body["instructions"],
            "input": body["input"],
        });
        let mut call = self
            .http
            .post(format!("{}/responses/compact", self.base_url))
            .json(&body);
        if let Some(key) = &self.api_key {
            call = call.bearer_auth(key);
        }
        let response = call.send().await?;
        let status = response.status();
        let text = crate::http::body_text(response, 64 * 1024 * 1024).await;
        if !status.is_success() {
            return Err(Error::Http {
                status: status.as_u16(),
                body: text,
                retry_after: None,
            });
        }
        let reply: Value =
            serde_json::from_str(&text).map_err(|error| Error::Decode(error.to_string()))?;
        let Some(output) = reply["output"]
            .as_array()
            .filter(|output| !output.is_empty())
        else {
            return Err(Error::Decode("compaction returned no output".into()));
        };
        Ok(Part::Opaque(Opaque {
            provider: FAMILY.into(),
            json: json!({"type": WINDOW, "items": output}).to_string(),
        }))
    }

    /// The exact request body. Deterministic for a given thread state.
    pub(crate) fn body(&self, request: &Request<'_>) -> String {
        let mut tools: Vec<Value> = request
            .tools
            .iter()
            .map(|tool| {
                json!({
                    "type": "function",
                    "name": tool.name,
                    "description": tool.description,
                    "parameters": tool.input_schema,
                })
            })
            .collect();
        tools.sort_by(|a, b| a["name"].as_str().cmp(&b["name"].as_str()));
        let mut input = Vec::new();
        for message in request.messages {
            items(&mut input, message);
        }
        let mut reasoning = json!({"summary": "auto"});
        if let Some(effort) = &self.effort {
            reasoning["effort"] = json!(effort);
        }
        json!({
            "model": self.model,
            "instructions": request.system,
            "input": input,
            "tools": tools,
            "reasoning": reasoning,
            "include": ["reasoning.encrypted_content"],
            "store": false,
            "stream": true,
        })
        .to_string()
    }
}

/// One Odin message as Responses input items, in order.
fn items(out: &mut Vec<Value>, message: &Message) {
    match message.role {
        Role::User => {
            for part in &message.content {
                if let Part::ToolResult {
                    call_id, content, ..
                } = part
                {
                    out.push(json!({"type": "function_call_output", "call_id": call_id, "output": content}));
                }
            }
            let text = message.text();
            // Attached images go as `input_image` data URLs (Responses API
            // reference: user `content` is "string or
            // ResponseInputMessageContentList"; `image_url` takes "base64
            // encoded image in a data URL"). Text-only stays a string, so
            // earlier requests keep their exact bytes.
            let images: Vec<Value> = message
                .content
                .iter()
                .filter_map(|part| match part {
                    Part::Image { media_type, data } => Some(json!({
                        "type": "input_image",
                        "image_url": format!("data:{media_type};base64,{data}"),
                    })),
                    _ => None,
                })
                .collect();
            if !images.is_empty() {
                let mut content = Vec::new();
                if !text.is_empty() {
                    content.push(json!({"type": "input_text", "text": text}));
                }
                content.extend(images);
                out.push(json!({"role": "user", "content": content}));
            } else if !text.is_empty() {
                out.push(json!({"role": "user", "content": text}));
            }
        }
        Role::Assistant => {
            for part in &message.content {
                match part {
                    Part::Text { text } if !text.is_empty() => {
                        out.push(json!({"role": "assistant", "content": text}));
                    }
                    Part::ToolCall { id, name, input } => out.push(json!({
                        "type": "function_call", "call_id": id, "name": name, "arguments": input
                    })),
                    Part::Reasoning {
                        replay: Some(opaque),
                        ..
                    }
                    | Part::Opaque(opaque)
                        if opaque.provider == FAMILY =>
                    {
                        if let Ok(item) = serde_json::from_str::<Value>(&opaque.json) {
                            match item["items"].as_array() {
                                // A compacted window goes back item by item.
                                Some(window) if item["type"] == WINDOW => {
                                    out.extend(window.iter().cloned())
                                }
                                _ => out.push(item),
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
    }
}

/// Accumulates one streamed response.
#[derive(Default)]
struct Decoder {
    /// Finished output items by `output_index`.
    items: BTreeMap<u64, Value>,
    usage: Usage,
    stop: Option<StopReason>,
    done: bool,
}

impl Decoder {
    /// Returns `Ok(true)` once the response is complete.
    fn on_event(
        &mut self,
        event: &SseEvent,
        emit: &mut (dyn FnMut(StreamEvent) + Send),
    ) -> Result<bool, Error> {
        let data: Value = serde_json::from_str(&event.data)
            .map_err(|error| Error::Decode(format!("{error}: {}", event.data)))?;
        let text = |field: &str| data[field].as_str().unwrap_or_default().to_owned();
        match data["type"].as_str().unwrap_or(&event.event) {
            "response.output_item.added" if data["item"]["type"] == "function_call" => {
                emit(StreamEvent::ToolCall {
                    id: data["item"]["call_id"]
                        .as_str()
                        .unwrap_or_default()
                        .to_owned(),
                    name: data["item"]["name"].as_str().unwrap_or_default().to_owned(),
                });
            }
            "response.output_text.delta" => emit(StreamEvent::Text(text("delta"))),
            "response.reasoning_summary_text.delta" => {
                emit(StreamEvent::Reasoning(text("delta")));
            }
            "response.output_item.done" => {
                let index = data["output_index"]
                    .as_u64()
                    .unwrap_or(self.items.len() as u64);
                self.items.insert(index, data["item"].clone());
            }
            kind @ ("response.completed" | "response.incomplete" | "response.failed") => {
                let response = &data["response"];
                self.read_usage(&response["usage"]);
                if kind == "response.failed" {
                    return Err(Error::Api {
                        kind: response["error"]["code"]
                            .as_str()
                            .unwrap_or("failed")
                            .into(),
                        message: response["error"]["message"]
                            .as_str()
                            .unwrap_or_default()
                            .into(),
                    });
                }
                self.stop = Some(match response["incomplete_details"]["reason"].as_str() {
                    Some("max_output_tokens") => StopReason::MaxTokens,
                    Some("content_filter") => StopReason::Refusal,
                    Some(other) => StopReason::Other(other.to_owned()),
                    None => StopReason::EndTurn,
                });
                self.done = true;
                return Ok(true);
            }
            "error" => {
                return Err(Error::Api {
                    kind: data["code"].as_str().unwrap_or("error").into(),
                    message: text("message"),
                });
            }
            _ => {} // Other events (deltas we do not show, progress).
        }
        Ok(false)
    }

    /// Assumption (not stated in the sources read): `input_tokens` counts
    /// cached tokens too, so the uncached part is the difference.
    fn read_usage(&mut self, usage: &Value) {
        let number = |value: &Value| value.as_u64().unwrap_or(0);
        let cached = number(&usage["input_tokens_details"]["cached_tokens"]);
        self.usage = Usage {
            input_tokens: number(&usage["input_tokens"]).saturating_sub(cached),
            output_tokens: number(&usage["output_tokens"]),
            cache_read_tokens: cached,
            cache_write_tokens: number(&usage["input_tokens_details"]["cache_write_tokens"]),
        };
    }

    fn finish(self) -> Result<Response, Error> {
        if !self.done {
            return Err(Error::Decode(
                "stream ended before the response completed".into(),
            ));
        }
        let mut calls = false;
        let mut content = Vec::new();
        for item in self.items.into_values() {
            match item["type"].as_str() {
                Some("message") => {
                    let text: String = item["content"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(|part| part["text"].as_str().or(part["refusal"].as_str()))
                        .collect();
                    if !text.is_empty() {
                        content.push(Part::Text { text });
                    }
                }
                Some("function_call") => {
                    calls = true;
                    content.push(Part::ToolCall {
                        id: item["call_id"].as_str().unwrap_or_default().to_owned(),
                        name: item["name"].as_str().unwrap_or_default().to_owned(),
                        input: item["arguments"].as_str().unwrap_or("{}").to_owned(),
                    });
                }
                Some("reasoning") => {
                    let text = item["summary"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(|part| part["text"].as_str())
                        .collect::<Vec<_>>()
                        .join("\n\n");
                    content.push(Part::Reasoning {
                        text,
                        replay: Some(Opaque {
                            provider: FAMILY.into(),
                            json: item.to_string(),
                        }),
                    });
                }
                _ => content.push(Part::Opaque(Opaque {
                    provider: FAMILY.into(),
                    json: item.to_string(),
                })),
            }
        }
        let stop = match self.stop {
            Some(StopReason::EndTurn) if calls => StopReason::ToolUse,
            Some(stop) => stop,
            None => StopReason::Other("missing".into()),
        };
        Ok(Response {
            message: Message {
                role: Role::Assistant,
                content,
            },
            stop,
            usage: self.usage,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn event(data: Value) -> SseEvent {
        SseEvent {
            event: data["type"].as_str().unwrap().to_owned(),
            data: data.to_string(),
            id: None,
        }
    }

    #[test]
    fn damaged_streams_never_panic() {
        let call = json!({"type": "function_call", "id": "fc_1", "call_id": "call_1", "name": "read", "arguments": "{\"path\":\"a\"}", "status": "completed"});
        let valid: String = [
            json!({"type": "response.output_text.delta", "item_id": "m", "output_index": 0, "content_index": 0, "delta": "Hi", "sequence_number": 1}),
            json!({"type": "response.reasoning_summary_text.delta", "item_id": "r", "output_index": 1, "summary_index": 0, "delta": "Hm", "sequence_number": 2}),
            json!({"type": "response.output_item.added", "output_index": 2, "item": call, "sequence_number": 3}),
            json!({"type": "response.output_item.done", "output_index": 2, "item": call, "sequence_number": 4}),
            json!({"type": "response.completed", "sequence_number": 5, "response": {"status": "completed", "usage": {"input_tokens": 10, "input_tokens_details": {"cached_tokens": 4}, "output_tokens": 2}}}),
        ]
        .iter()
        .map(|data| format!("event: {}\ndata: {data}\n\n", data["type"].as_str().unwrap()))
        .collect();
        for stream in crate::sse::mutations(&valid, 0x2e5, 3000) {
            let mut decoder = Decoder::default();
            for event in crate::sse::SseParser::new().feed(stream.as_bytes()) {
                if decoder.on_event(&event, &mut |_| {}).is_err() {
                    break;
                }
            }
            let _ = decoder.finish();
        }
    }

    #[test]
    fn decodes_reasoning_text_and_a_function_call() {
        let reasoning = json!({"id": "rs_1", "type": "reasoning", "summary": [{"type": "summary_text", "text": "Check the file."}], "encrypted_content": "enc"});
        let call = json!({"type": "function_call", "id": "fc_1", "call_id": "call_1", "name": "read", "arguments": "{\"path\":\"a\"}", "status": "completed"});
        let events = [
            json!({"type": "response.reasoning_summary_text.delta", "item_id": "rs_1", "output_index": 0, "summary_index": 0, "delta": "Check the file.", "sequence_number": 1}),
            json!({"type": "response.output_item.done", "output_index": 0, "item": reasoning, "sequence_number": 2}),
            json!({"type": "response.output_text.delta", "item_id": "msg_1", "output_index": 1, "content_index": 0, "delta": "Reading.", "sequence_number": 3}),
            json!({"type": "response.output_item.done", "output_index": 1, "item": {"id": "msg_1", "type": "message", "role": "assistant", "status": "completed", "content": [{"type": "output_text", "text": "Reading."}]}, "sequence_number": 4}),
            json!({"type": "response.output_item.added", "output_index": 2, "item": call, "sequence_number": 5}),
            json!({"type": "response.output_item.done", "output_index": 2, "item": call, "sequence_number": 6}),
            json!({"type": "response.completed", "sequence_number": 7, "response": {"status": "completed", "usage": {"input_tokens": 100, "input_tokens_details": {"cached_tokens": 40, "cache_write_tokens": 0}, "output_tokens": 20, "output_tokens_details": {"reasoning_tokens": 5}, "total_tokens": 120}}}),
        ];
        let mut decoder = Decoder::default();
        let mut seen = Vec::new();
        for data in events {
            decoder
                .on_event(&event(data), &mut |e| seen.push(e))
                .unwrap();
        }
        assert_eq!(
            seen,
            [
                StreamEvent::Reasoning("Check the file.".into()),
                StreamEvent::Text("Reading.".into()),
                StreamEvent::ToolCall {
                    id: "call_1".into(),
                    name: "read".into()
                },
            ]
        );
        let response = decoder.finish().unwrap();
        assert_eq!(response.stop, StopReason::ToolUse);
        assert_eq!(
            (
                response.usage.input_tokens,
                response.usage.cache_read_tokens
            ),
            (60, 40)
        );
        // Replaying the turn sends the reasoning item back exactly.
        let client = OpenAiResponses::new("http://x/v1", None, "gpt-test");
        let body: Value = serde_json::from_str(&client.body(&Request {
            system: "sys",
            messages: &[Message::user_text("hi"), response.message],
            tools: &[],
        }))
        .unwrap();
        let input = body["input"].as_array().unwrap();
        assert_eq!(input[1], reasoning);
        assert_eq!(
            input[2],
            json!({"role": "assistant", "content": "Reading."})
        );
        assert_eq!(input[3]["type"], "function_call");
        assert_eq!(body["store"], false);
        assert_eq!(body["include"], json!(["reasoning.encrypted_content"]));
    }

    #[test]
    fn attached_images_become_input_images() {
        let client = OpenAiResponses::new("http://x/v1", None, "gpt-test");
        let with_image = Message {
            role: Role::User,
            content: vec![
                Part::Text {
                    text: "What is this?".into(),
                },
                Part::Image {
                    media_type: "image/png".into(),
                    data: "iVBOR".into(),
                },
            ],
        };
        let body: Value = serde_json::from_str(&client.body(&Request {
            system: "sys",
            messages: &[Message::user_text("plain"), with_image],
            tools: &[],
        }))
        .unwrap();
        let input = body["input"].as_array().unwrap();
        assert_eq!(input[0], json!({"role": "user", "content": "plain"}));
        assert_eq!(
            input[1],
            json!({"role": "user", "content": [
                {"type": "input_text", "text": "What is this?"},
                {"type": "input_image", "image_url": "data:image/png;base64,iVBOR"},
            ]})
        );
    }

    #[test]
    fn incomplete_and_failed_responses() {
        let mut decoder = Decoder::default();
        decoder
            .on_event(
                &event(json!({"type": "response.incomplete", "sequence_number": 1, "response": {"status": "incomplete", "incomplete_details": {"reason": "max_output_tokens"}}})),
                &mut |_| {},
            )
            .unwrap();
        assert_eq!(decoder.finish().unwrap().stop, StopReason::MaxTokens);
        let mut failed = Decoder::default();
        let error = failed
            .on_event(
                &event(json!({"type": "response.failed", "sequence_number": 1, "response": {"status": "failed", "error": {"code": "server_error", "message": "boom"}}})),
                &mut |_| {},
            )
            .unwrap_err();
        assert!(matches!(error, Error::Api { kind, .. } if kind == "server_error"));
    }
}
