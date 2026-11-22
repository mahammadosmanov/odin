//! Anthropic Messages API client (raw HTTP; Rust has no official SDK).
//!
//! Wire facts: `docs/research_notes/Odin agent harness design/anthropic_api_constraints.md`
//! and <https://platform.claude.com/docs/en/build-with-claude/streaming.md>.
//!
//! History rules the request builder keeps:
//! - output is deterministic (fixed field order, tools sorted by name), so a
//!   thread's request N is a byte prefix of request N+1 (prompt caching);
//! - thinking and unknown blocks are replayed exactly as received, because the
//!   API rejects edited history once thinking blocks are bound to it.

use std::collections::BTreeMap;

use odin_protocol::{Message, Opaque, Part, Role, StopReason, Usage};
use serde::Serialize;
use serde_json::Value;
use serde_json::value::RawValue;

use crate::sse::SseEvent;
use crate::{Error, Request, Response, StreamEvent, http};

pub(crate) const FAMILY: &str = "anthropic";
const API_VERSION: &str = "2023-06-01";
const DEFAULT_BASE_URL: &str = "https://api.anthropic.com";

#[derive(Debug, Clone)]
pub struct Anthropic {
    http: reqwest::Client,
    base_url: String,
    api_key: String,
    model: String,
    max_tokens: u32,
    effort: Option<String>,
    web: bool,
    tool_search: bool,
    clear_tool_results: bool,
}

/// Server-side web tools (claude-api skill, `shared/tool-use-concepts.md`):
/// they run on Anthropic's servers, outside Odin's sandbox and approvals.
const WEB_TOOLS: [(&str, &str); 2] = [
    ("web_fetch", "web_fetch_20260209"),
    ("web_search", "web_search_20260209"),
];

/// Server-side tool search (claude-api skill, Server Tools table): finds
/// deferred tools by BM25 when the model needs them.
const TOOL_SEARCH: (&str, &str) = ("tool_search_tool_bm25", "tool_search_tool_bm25_20251119");

/// Beta header for on-demand compaction.
const COMPACTION_BETA: &str = "compact-2026-09-04";

/// Server-side context editing (platform docs `context-editing`, fetched
/// 2026-11-23): old tool results are cleared before the prompt reaches the
/// model; "Your client application maintains the full, unmodified
/// conversation history". Clearing invalidates the cached prefix, so the docs
/// advise `clear_at_least`; 20,000 tokens is Odin's choice (inference).
const CONTEXT_EDITING_BETA: &str = "context-management-2025-06-27";

/// An opaque part holds a provider's compaction: Anthropic's compaction
/// block or a window from OpenAI's `/responses/compact`.
pub fn is_compaction(json: &str) -> bool {
    serde_json::from_str::<serde_json::Value>(json).is_ok_and(|block| {
        block["type"] == "compaction" || block["type"] == crate::openai_responses::WINDOW
    })
}

/// A paused server-tool loop is resumed at most this many times per call.
const MAX_RESUMES: usize = 5;

impl Anthropic {
    pub fn new(api_key: impl Into<String>, model: impl Into<String>) -> Self {
        let model = model.into();
        Self {
            http: reqwest::Client::new(),
            base_url: DEFAULT_BASE_URL.to_owned(),
            api_key: api_key.into(),
            max_tokens: crate::default_max_tokens(&model),
            model,
            effort: None,
            web: false,
            tool_search: false,
            clear_tool_results: false,
        }
    }

    /// Offers Anthropic's server-side `web_search` and `web_fetch` tools.
    pub fn with_web(mut self, web: bool) -> Self {
        self.web = web;
        self
    }

    /// Defers MCP tool definitions behind Anthropic's server-side tool
    /// search, so many MCP tools do not fill every request.
    pub fn with_tool_search(mut self, on: bool) -> Self {
        self.tool_search = on;
        self
    }

    /// Lets the server clear old tool results when the prompt grows
    /// (beta context editing, `clear_tool_uses_20250919`).
    pub fn with_clear_tool_results(mut self, on: bool) -> Self {
        self.clear_tool_results = on;
        self
    }

    pub fn with_base_url(mut self, base_url: &str) -> Self {
        self.base_url = base_url.trim_end_matches('/').to_owned();
        self
    }

    /// `low`, `medium`, `high`, `xhigh`, or `max`. Sent only to models with
    /// adaptive thinking. `None` keeps the model's own default.
    pub fn with_effort(mut self, effort: Option<String>) -> Self {
        self.effort = effort;
        self
    }

    pub fn model(&self) -> &str {
        &self.model
    }

    pub(crate) async fn stream(
        &self,
        request: &Request<'_>,
        on_event: &mut (dyn FnMut(StreamEvent) + Send),
    ) -> Result<Response, Error> {
        let mut response = self.stream_once(request, on_event).await?;
        // A server-tool loop that hit its limit stops with `pause_turn`; the
        // skill says to send the paused assistant turn back, with no new user
        // message, and the server resumes. The parts join one message.
        let mut resumes = 0;
        while response.stop == StopReason::Other("pause_turn".into()) && resumes < MAX_RESUMES {
            resumes += 1;
            let mut messages = request.messages.to_vec();
            messages.push(response.message.clone());
            let next = self
                .stream_once(
                    &Request {
                        messages: &messages,
                        ..*request
                    },
                    on_event,
                )
                .await?;
            response.message.content.extend(next.message.content);
            response.usage += next.usage;
            response.stop = next.stop;
        }
        Ok(response)
    }

    /// On-demand server compaction (beta `compact-2026-09-04`, platform
    /// docs `compaction-on-demand.md`, fetched 2026-11-22): the same request
    /// plus `"compaction": {"type": "summarize"}`. On success the reply is one
    /// `compaction` block (kept as an opaque part) and the stop reason is
    /// `compaction`.
    pub async fn compact(&self, request: &Request<'_>) -> Result<Response, Error> {
        let mut body: serde_json::Value = serde_json::from_str(&self.body(request)?)
            .map_err(|error| Error::Decode(error.to_string()))?;
        body["compaction"] = serde_json::json!({"type": "summarize"});
        self.send(body.to_string(), true, &mut |_| {}).await
    }

    async fn stream_once(
        &self,
        request: &Request<'_>,
        on_event: &mut (dyn FnMut(StreamEvent) + Send),
    ) -> Result<Response, Error> {
        // Every request that carries a compaction block needs the beta.
        let compacted = request
            .messages
            .iter()
            .flat_map(|m| &m.content)
            .any(|part| matches!(part, Part::Opaque(opaque) if is_compaction(&opaque.json)));
        self.send(self.body(request)?, compacted, on_event).await
    }

    async fn send(
        &self,
        body: String,
        compaction: bool,
        on_event: &mut (dyn FnMut(StreamEvent) + Send),
    ) -> Result<Response, Error> {
        let url = format!("{}/v1/messages", self.base_url);
        let mut headers = vec![
            ("x-api-key", self.api_key.as_str()),
            ("anthropic-version", API_VERSION),
        ];
        // One field line per beta; RFC 9110 §5.3 makes repeated lines
        // equal to a comma list (not yet tried against the real API).
        if compaction {
            headers.push(("anthropic-beta", COMPACTION_BETA));
        }
        if self.clear_tool_results {
            headers.push(("anthropic-beta", CONTEXT_EDITING_BETA));
        }
        let mut decoder = Decoder::default();
        http::post_sse(&self.http, &url, &headers, body, |event| {
            decoder.on_event(&event, on_event)
        })
        .await?;
        decoder.finish()
    }

    /// The exact request body. Deterministic for a given thread state.
    pub(crate) fn body(&self, request: &Request<'_>) -> Result<String, Error> {
        let adaptive = crate::model_info(&self.model).is_some_and(|info| info.adaptive_thinking);
        let mut tools: Vec<ToolDef<'_>> = request
            .tools
            .iter()
            .map(|tool| ToolDef::Client {
                name: &tool.name,
                description: &tool.description,
                input_schema: &tool.input_schema,
                eager_input_streaming: true,
                // MCP tools load only when the server-side search finds them;
                // built-in tools stay loaded (the API rejects a request whose
                // tools are all deferred).
                defer_loading: self.tool_search && tool.name.starts_with("mcp__"),
            })
            .collect();
        if self.tool_search
            && tools.iter().any(|tool| {
                matches!(
                    tool,
                    ToolDef::Client {
                        defer_loading: true,
                        ..
                    }
                )
            })
        {
            tools.push(ToolDef::Server {
                kind: TOOL_SEARCH.1,
                name: TOOL_SEARCH.0,
            });
        }
        if self.web {
            tools.extend(
                WEB_TOOLS
                    .iter()
                    .map(|&(name, kind)| ToolDef::Server { kind, name }),
            );
        }
        tools.sort_by(|a, b| a.name().cmp(b.name()));

        let empty_object: &RawValue = serde_json::from_str("{}").expect("valid JSON");
        let messages = request
            .messages
            .iter()
            .filter_map(|message| {
                let content: Vec<Block<'_>> = message
                    .content
                    .iter()
                    .filter_map(|part| block(part, empty_object))
                    .collect();
                // ponytail: a message that held only another provider's blocks is
                // dropped; switching providers inside one thread is not supported.
                (!content.is_empty()).then_some(Msg {
                    role: match message.role {
                        Role::User => "user",
                        Role::Assistant => "assistant",
                    },
                    content,
                })
            })
            .collect();

        let body = Body {
            model: &self.model,
            max_tokens: self.max_tokens,
            stream: true,
            system: [SystemText {
                kind: "text",
                text: request.system,
                cache_control: EPHEMERAL,
            }],
            tools,
            messages,
            thinking: adaptive.then_some(Thinking {
                kind: "adaptive",
                display: "summarized",
            }),
            output_config: self
                .effort
                .as_deref()
                .filter(|_| adaptive)
                .map(|effort| OutputConfig { effort }),
            cache_control: EPHEMERAL,
            context_management: self.clear_tool_results.then(|| {
                serde_json::json!({"edits": [{
                    "type": "clear_tool_uses_20250919",
                    "clear_at_least": {"type": "input_tokens", "value": 20_000}
                }]})
            }),
        };
        serde_json::to_string(&body).map_err(|error| Error::Decode(error.to_string()))
    }
}

fn block<'a>(part: &'a Part, empty_object: &'a RawValue) -> Option<Block<'a>> {
    match part {
        Part::Text { text } if text.is_empty() => None, // The API rejects empty text blocks.
        Part::Text { text } => Some(Block::Text { kind: "text", text }),
        Part::Reasoning {
            replay: Some(opaque),
            ..
        }
        | Part::Opaque(opaque)
            if opaque.provider == FAMILY =>
        {
            serde_json::from_str(&opaque.json).ok().map(Block::Raw)
        }
        Part::Reasoning { .. } | Part::Opaque(_) => None,
        Part::Image { media_type, data } => Some(Block::Image {
            kind: "image",
            source: ImageSource {
                kind: "base64",
                media_type,
                data,
            },
        }),
        Part::ToolCall { id, name, input } => Some(Block::ToolUse {
            kind: "tool_use",
            id,
            name,
            // Invalid model JSON cannot be replayed; the tool result already told
            // the model about the error.
            input: serde_json::from_str(input).unwrap_or(empty_object),
        }),
        Part::ToolResult {
            call_id,
            content,
            is_error,
        } => Some(Block::ToolResult {
            kind: "tool_result",
            tool_use_id: call_id,
            content,
            is_error: *is_error,
        }),
    }
}

#[derive(Serialize)]
struct Body<'a> {
    model: &'a str,
    max_tokens: u32,
    stream: bool,
    system: [SystemText<'a>; 1],
    #[serde(skip_serializing_if = "Vec::is_empty")]
    tools: Vec<ToolDef<'a>>,
    messages: Vec<Msg<'a>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    thinking: Option<Thinking>,
    #[serde(skip_serializing_if = "Option::is_none")]
    output_config: Option<OutputConfig<'a>>,
    /// Top-level automatic caching for the conversation tail.
    cache_control: CacheControl,
    #[serde(skip_serializing_if = "Option::is_none")]
    context_management: Option<serde_json::Value>,
}

#[derive(Serialize)]
struct SystemText<'a> {
    #[serde(rename = "type")]
    kind: &'static str,
    text: &'a str,
    cache_control: CacheControl,
}

#[derive(Serialize, Clone, Copy)]
struct CacheControl {
    #[serde(rename = "type")]
    kind: &'static str,
}

const EPHEMERAL: CacheControl = CacheControl { kind: "ephemeral" };

#[derive(Serialize)]
#[serde(untagged)]
enum ToolDef<'a> {
    Client {
        name: &'a str,
        description: &'a str,
        input_schema: &'a Value,
        eager_input_streaming: bool,
        #[serde(skip_serializing_if = "std::ops::Not::not")]
        defer_loading: bool,
    },
    Server {
        #[serde(rename = "type")]
        kind: &'static str,
        name: &'static str,
    },
}

impl ToolDef<'_> {
    fn name(&self) -> &str {
        match self {
            Self::Client { name, .. } => name,
            Self::Server { name, .. } => name,
        }
    }
}

#[derive(Serialize)]
struct Thinking {
    #[serde(rename = "type")]
    kind: &'static str,
    display: &'static str,
}

#[derive(Serialize)]
struct OutputConfig<'a> {
    effort: &'a str,
}

#[derive(Serialize)]
struct Msg<'a> {
    role: &'static str,
    content: Vec<Block<'a>>,
}

#[derive(Serialize)]
#[serde(untagged)]
enum Block<'a> {
    Text {
        #[serde(rename = "type")]
        kind: &'static str,
        text: &'a str,
    },
    ToolUse {
        #[serde(rename = "type")]
        kind: &'static str,
        id: &'a str,
        name: &'a str,
        input: &'a RawValue,
    },
    ToolResult {
        #[serde(rename = "type")]
        kind: &'static str,
        tool_use_id: &'a str,
        content: &'a str,
        #[serde(skip_serializing_if = "is_false")]
        is_error: bool,
    },
    Image {
        #[serde(rename = "type")]
        kind: &'static str,
        source: ImageSource<'a>,
    },
    Raw(&'a RawValue),
}

#[derive(Serialize)]
struct ImageSource<'a> {
    #[serde(rename = "type")]
    kind: &'static str,
    media_type: &'a str,
    data: &'a str,
}

fn is_false(value: &bool) -> bool {
    !value
}

/// Accumulates one streamed message.
#[derive(Default)]
struct Decoder {
    blocks: BTreeMap<u64, Acc>,
    usage: Usage,
    stop: Option<StopReason>,
    done: bool,
}

enum Acc {
    Text(String),
    Thinking {
        text: String,
        signature: String,
    },
    Tool {
        id: String,
        name: String,
        json: String,
    },
    /// Other blocks (for example `redacted_thinking`, `server_tool_use`),
    /// kept whole, plus any streamed input JSON.
    Other(Value, String),
}

impl Decoder {
    /// Returns `Ok(true)` once the message is complete.
    fn on_event(
        &mut self,
        event: &SseEvent,
        emit: &mut (dyn FnMut(StreamEvent) + Send),
    ) -> Result<bool, Error> {
        let data: Value = serde_json::from_str(&event.data)
            .map_err(|error| Error::Decode(format!("{error}: {}", event.data)))?;
        match data["type"].as_str().unwrap_or(&event.event) {
            "message_start" => self.read_usage(&data["message"]["usage"]),
            "content_block_start" => {
                let block = &data["content_block"];
                let acc = match block["type"].as_str() {
                    Some("text") => Acc::Text(text(block, "text")),
                    Some("thinking") => Acc::Thinking {
                        text: text(block, "thinking"),
                        signature: text(block, "signature"),
                    },
                    Some("tool_use") => {
                        let (id, name) = (text(block, "id"), text(block, "name"));
                        emit(StreamEvent::ToolCall {
                            id: id.clone(),
                            name: name.clone(),
                        });
                        Acc::Tool {
                            id,
                            name,
                            json: String::new(),
                        }
                    }
                    _ => Acc::Other(block.clone(), String::new()),
                };
                self.blocks.insert(index(&data)?, acc);
            }
            "content_block_delta" => {
                let delta = &data["delta"];
                match (self.blocks.get_mut(&index(&data)?), delta["type"].as_str()) {
                    (Some(Acc::Text(buffer)), Some("text_delta")) => {
                        let piece = text(delta, "text");
                        buffer.push_str(&piece);
                        emit(StreamEvent::Text(piece));
                    }
                    (Some(Acc::Thinking { text: buffer, .. }), Some("thinking_delta")) => {
                        let piece = text(delta, "thinking");
                        buffer.push_str(&piece);
                        emit(StreamEvent::Reasoning(piece));
                    }
                    (Some(Acc::Thinking { signature, .. }), Some("signature_delta")) => {
                        signature.push_str(&text(delta, "signature"));
                    }
                    (
                        Some(Acc::Tool { json, .. } | Acc::Other(_, json)),
                        Some("input_json_delta"),
                    ) => {
                        json.push_str(&text(delta, "partial_json"));
                    }
                    _ => {} // New delta types may appear; ignore them.
                }
            }
            "message_delta" => {
                if let Some(reason) = data["delta"]["stop_reason"].as_str() {
                    self.stop = Some(stop_reason(reason));
                }
                self.read_usage(&data["usage"]);
            }
            "message_stop" => {
                self.done = true;
                return Ok(true);
            }
            "error" => {
                return Err(Error::Api {
                    kind: data["error"]["type"].as_str().unwrap_or("error").into(),
                    message: text(&data["error"], "message"),
                });
            }
            _ => {} // `ping`, `content_block_stop`, and future event types.
        }
        Ok(false)
    }

    /// Usage counts are cumulative, so later values replace earlier ones.
    fn read_usage(&mut self, usage: &Value) {
        let fields = [
            ("input_tokens", &mut self.usage.input_tokens),
            ("output_tokens", &mut self.usage.output_tokens),
            ("cache_read_input_tokens", &mut self.usage.cache_read_tokens),
            (
                "cache_creation_input_tokens",
                &mut self.usage.cache_write_tokens,
            ),
        ];
        // Compaction calls report their real usage per iteration (top-level
        // counts are 0 or leave compaction out); the total is the sum of all
        // iterations (platform docs, compaction pages, fetched 2026-11-22).
        let iterations = usage["iterations"]
            .as_array()
            .filter(|list| !list.is_empty());
        for (name, slot) in fields {
            let value = match iterations {
                Some(list) => Some(list.iter().filter_map(|entry| entry[name].as_u64()).sum()),
                None => usage[name].as_u64(),
            };
            if let Some(value) = value {
                *slot = value;
            }
        }
    }

    fn finish(self) -> Result<Response, Error> {
        if !self.done {
            return Err(Error::Decode("stream ended before message_stop".into()));
        }
        let content = self
            .blocks
            .into_values()
            .filter_map(|acc| match acc {
                Acc::Text(text) => (!text.is_empty()).then_some(Part::Text { text }),
                Acc::Thinking { text, signature } => {
                    let json = serde_json::json!({
                        "type": "thinking",
                        "thinking": text,
                        "signature": signature,
                    })
                    .to_string();
                    Some(Part::Reasoning {
                        text,
                        replay: Some(Opaque {
                            provider: FAMILY.into(),
                            json,
                        }),
                    })
                }
                Acc::Tool { id, name, json } => Some(Part::ToolCall {
                    id,
                    name,
                    input: if json.trim().is_empty() {
                        "{}".into()
                    } else {
                        json
                    },
                }),
                Acc::Other(mut block, json) => {
                    // Assumption (not in the skill): a server tool's input may
                    // stream like a client tool's; replay the full input.
                    if let Ok(input) = serde_json::from_str::<Value>(&json) {
                        block["input"] = input;
                    }
                    Some(Part::Opaque(Opaque {
                        provider: FAMILY.into(),
                        json: block.to_string(),
                    }))
                }
            })
            .collect();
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

fn index(data: &Value) -> Result<u64, Error> {
    data["index"]
        .as_u64()
        .ok_or_else(|| Error::Decode(format!("missing block index: {data}")))
}

fn text(value: &Value, field: &str) -> String {
    value[field].as_str().unwrap_or_default().to_owned()
}

fn stop_reason(reason: &str) -> StopReason {
    match reason {
        "end_turn" => StopReason::EndTurn,
        "tool_use" => StopReason::ToolUse,
        "max_tokens" => StopReason::MaxTokens,
        "refusal" => StopReason::Refusal,
        other => StopReason::Other(other.to_owned()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sse::SseParser;
    use odin_protocol::ToolSpec;

    /// A recorded-style stream built from the documented event shapes.
    const STREAM: &str = r#"event: message_start
data: {"type":"message_start","message":{"id":"msg_1","type":"message","role":"assistant","model":"claude-opus-5-5","content":[],"stop_reason":null,"stop_sequence":null,"usage":{"input_tokens":120,"cache_creation_input_tokens":50,"cache_read_input_tokens":1000,"output_tokens":1}}}

event: content_block_start
data: {"type":"content_block_start","index":0,"content_block":{"type":"thinking","thinking":"","signature":""}}

event: content_block_delta
data: {"type":"content_block_delta","index":0,"delta":{"type":"thinking_delta","thinking":"Need the file."}}

event: content_block_delta
data: {"type":"content_block_delta","index":0,"delta":{"type":"signature_delta","signature":"sig123"}}

event: content_block_stop
data: {"type":"content_block_stop","index":0}

event: content_block_start
data: {"type":"content_block_start","index":1,"content_block":{"type":"text","text":""}}

event: content_block_delta
data: {"type":"content_block_delta","index":1,"delta":{"type":"text_delta","text":"Reading "}}

event: ping
data: {"type": "ping"}

event: content_block_delta
data: {"type":"content_block_delta","index":1,"delta":{"type":"text_delta","text":"it."}}

event: content_block_stop
data: {"type":"content_block_stop","index":1}

event: content_block_start
data: {"type":"content_block_start","index":2,"content_block":{"type":"redacted_thinking","data":"EmwKAhgB"}}

event: content_block_stop
data: {"type":"content_block_stop","index":2}

event: content_block_start
data: {"type":"content_block_start","index":3,"content_block":{"type":"tool_use","id":"toolu_1","name":"read","input":{}}}

event: content_block_delta
data: {"type":"content_block_delta","index":3,"delta":{"type":"input_json_delta","partial_json":""}}

event: content_block_delta
data: {"type":"content_block_delta","index":3,"delta":{"type":"input_json_delta","partial_json":"{\"path\": \"src/ma"}}

event: content_block_delta
data: {"type":"content_block_delta","index":3,"delta":{"type":"input_json_delta","partial_json":"in.rs\"}"}}

event: content_block_stop
data: {"type":"content_block_stop","index":3}

event: message_delta
data: {"type":"message_delta","delta":{"stop_reason":"tool_use","stop_sequence":null},"usage":{"output_tokens":42}}

event: message_stop
data: {"type":"message_stop"}

"#;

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

    #[test]
    fn decodes_thinking_text_redacted_and_tool_blocks() {
        let (response, events) = decode(STREAM);
        let response = response.unwrap();
        assert_eq!(
            response.message.content,
            vec![
                Part::Reasoning {
                    text: "Need the file.".into(),
                    replay: Some(Opaque {
                        provider: "anthropic".into(),
                        json: r#"{"type":"thinking","thinking":"Need the file.","signature":"sig123"}"#
                            .into(),
                    }),
                },
                Part::Text {
                    text: "Reading it.".into()
                },
                Part::Opaque(Opaque {
                    provider: "anthropic".into(),
                    json: r#"{"type":"redacted_thinking","data":"EmwKAhgB"}"#.into(),
                }),
                Part::ToolCall {
                    id: "toolu_1".into(),
                    name: "read".into(),
                    input: r#"{"path": "src/main.rs"}"#.into(),
                },
            ]
        );
        assert_eq!(response.stop, StopReason::ToolUse);
        assert_eq!(
            response.usage,
            Usage {
                input_tokens: 120,
                output_tokens: 42,
                cache_read_tokens: 1000,
                cache_write_tokens: 50,
            }
        );
        assert_eq!(
            events,
            vec![
                StreamEvent::Reasoning("Need the file.".into()),
                StreamEvent::Text("Reading ".into()),
                StreamEvent::Text("it.".into()),
                StreamEvent::ToolCall {
                    id: "toolu_1".into(),
                    name: "read".into()
                },
            ]
        );
    }

    #[test]
    fn error_event_and_truncated_stream_fail() {
        let (result, _) = decode(
            "event: error\ndata: {\"type\": \"error\", \"error\": {\"type\": \"overloaded_error\", \"message\": \"Overloaded\"}}\n\n",
        );
        let error = result.unwrap_err();
        assert!(matches!(&error, Error::Api { kind, .. } if kind == "overloaded_error"));
        assert!(error.is_retryable());

        let truncated = &STREAM[..STREAM.find("event: message_delta").unwrap()];
        assert!(matches!(decode(truncated).0, Err(Error::Decode(_))));
    }

    fn tools() -> Vec<ToolSpec> {
        ["write", "read"]
            .into_iter()
            .map(|name| ToolSpec {
                name: name.into(),
                description: format!("{name} a file"),
                input_schema: serde_json::json!({"type": "object", "properties": {"path": {"type": "string"}}}),
            })
            .collect()
    }

    #[test]
    fn compaction_usage_is_the_sum_of_iterations() {
        let mut decoder = Decoder::default();
        decoder.read_usage(&serde_json::json!({"input_tokens": 0, "output_tokens": 0,
            "iterations": [{"type": "compaction", "input_tokens": 144, "output_tokens": 276},
                           {"type": "message", "input_tokens": 10, "output_tokens": 5}]}));
        assert_eq!(
            (decoder.usage.input_tokens, decoder.usage.output_tokens),
            (154, 281)
        );
        decoder.read_usage(&serde_json::json!({"output_tokens": 7}));
        assert_eq!(
            decoder.usage.output_tokens, 7,
            "plain usage still reads as before"
        );
    }

    #[test]
    fn clear_tool_results_adds_context_management() {
        let request = Request {
            system: "s",
            tools: &[],
            messages: &[Message::user_text("hi")],
        };
        let on = Anthropic::new("key", "claude-opus-5-5").with_clear_tool_results(true);
        let body: serde_json::Value = serde_json::from_str(&on.body(&request).unwrap()).unwrap();
        assert_eq!(
            body["context_management"]["edits"][0]["type"],
            "clear_tool_uses_20250919"
        );
        let off = Anthropic::new("key", "claude-opus-5-5");
        assert!(!off.body(&request).unwrap().contains("context_management"));
    }

    #[test]
    fn tool_search_defers_only_mcp_tools() {
        let mut specs = tools();
        specs.push(ToolSpec {
            name: "mcp__docs__fetch".into(),
            description: "fetch docs".into(),
            input_schema: serde_json::json!({"type": "object"}),
        });
        let body = |client: &Anthropic, specs: &[ToolSpec]| -> Value {
            let messages = [Message::user_text("hi")];
            let text = client
                .body(&Request {
                    system: "s",
                    messages: &messages,
                    tools: specs,
                })
                .unwrap();
            serde_json::from_str(&text).unwrap()
        };
        let client = Anthropic::new("key", "claude-opus-5-5").with_tool_search(true);
        let tools = body(&client, &specs)["tools"].clone();
        let find = |name: &str| {
            tools
                .as_array()
                .unwrap()
                .iter()
                .find(|tool| tool["name"] == name)
                .unwrap()
                .clone()
        };
        assert_eq!(find("mcp__docs__fetch")["defer_loading"], true);
        assert!(find("read").get("defer_loading").is_none());
        assert_eq!(
            find("tool_search_tool_bm25")["type"],
            "tool_search_tool_bm25_20251119"
        );
        // Without MCP tools there is nothing to defer and no search tool.
        let plain = body(&client, &specs[..2]);
        assert!(!plain["tools"].to_string().contains("tool_search"));
    }

    #[test]
    fn body_is_exact_and_replays_history_verbatim() {
        let assistant = decode(STREAM).0.unwrap().message;
        let messages = vec![
            Message::user_text("open main"),
            assistant,
            Message {
                role: Role::User,
                content: vec![Part::ToolResult {
                    call_id: "toolu_1".into(),
                    content: "fn main() {}".into(),
                    is_error: false,
                }],
            },
        ];
        let client = Anthropic::new("key", "claude-opus-5-5").with_effort(Some("high".into()));
        let tools = tools();
        let body = client
            .body(&Request {
                system: "You are Odin.",
                messages: &messages,
                tools: &tools,
            })
            .unwrap();
        assert_eq!(
            body,
            concat!(
                r#"{"model":"claude-opus-5-5","max_tokens":64000,"stream":true,"#,
                r#""system":[{"type":"text","text":"You are Odin.","cache_control":{"type":"ephemeral"}}],"#,
                r#""tools":[{"name":"read","description":"read a file","input_schema":{"type":"object","properties":{"path":{"type":"string"}}},"eager_input_streaming":true},"#,
                r#"{"name":"write","description":"write a file","input_schema":{"type":"object","properties":{"path":{"type":"string"}}},"eager_input_streaming":true}],"#,
                r#""messages":[{"role":"user","content":[{"type":"text","text":"open main"}]},"#,
                r#"{"role":"assistant","content":[{"type":"thinking","thinking":"Need the file.","signature":"sig123"},"#,
                r#"{"type":"text","text":"Reading it."},{"type":"redacted_thinking","data":"EmwKAhgB"},"#,
                r#"{"type":"tool_use","id":"toolu_1","name":"read","input":{"path": "src/main.rs"}}]},"#,
                r#"{"role":"user","content":[{"type":"tool_result","tool_use_id":"toolu_1","content":"fn main() {}"}]}],"#,
                r#""thinking":{"type":"adaptive","display":"summarized"},"output_config":{"effort":"high"},"#,
                r#""cache_control":{"type":"ephemeral"}}"#,
            )
        );
    }

    #[test]
    fn images_use_the_base64_block() {
        let client = Anthropic::new("key", "claude-opus-5-5");
        let mut message = Message::user_text("what is this?");
        message.content.push(Part::Image {
            media_type: "image/png".into(),
            data: "iVBORw0KGgo=".into(),
        });
        let body = client
            .body(&Request {
                system: "sys",
                messages: &[message],
                tools: &[],
            })
            .unwrap();
        assert!(body.contains(
            r#"{"type":"image","source":{"type":"base64","media_type":"image/png","data":"iVBORw0KGgo="}}"#
        ));
    }

    #[test]
    fn each_request_is_a_byte_prefix_of_the_next() {
        let client = Anthropic::new("key", "claude-opus-5-5");
        let tools = tools();
        let mut messages = vec![Message::user_text("hi")];
        let mut previous: Option<String> = None;
        for step in 0..4 {
            let body = client
                .body(&Request {
                    system: "sys",
                    messages: &messages,
                    tools: &tools,
                })
                .unwrap();
            // Everything after the messages array is constant per thread, so
            // cut just before the array's closing bracket.
            let head = &body[..body.rfind("],\"thinking\"").expect("messages end")];
            if let Some(previous) = &previous {
                assert!(head.starts_with(previous.as_str()), "step {step}");
            }
            previous = Some(head.to_owned());
            messages.push(Message {
                role: if step % 2 == 0 {
                    Role::Assistant
                } else {
                    Role::User
                },
                content: vec![Part::Text {
                    text: format!("step {step}"),
                }],
            });
        }
    }

    #[test]
    fn models_without_adaptive_thinking_get_no_thinking_fields() {
        let client = Anthropic::new("key", "claude-haiku-4-5").with_effort(Some("high".into()));
        let body = client
            .body(&Request {
                system: "s",
                messages: &[Message::user_text("x")],
                tools: &[],
            })
            .unwrap();
        assert!(
            !body.contains("thinking") && !body.contains("effort"),
            "{body}"
        );
        assert!(body.contains(r#""max_tokens":64000"#));
    }
}
