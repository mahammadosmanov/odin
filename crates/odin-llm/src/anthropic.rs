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

/// A client for Anthropic's Messages API (streaming).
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
    /// A client for `model` with this API key, at the default base URL.
    pub fn new(api_key: impl Into<String>, model: impl Into<String>) -> Self {
        let model = model.into();
        Self {
            http: crate::http::client(),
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

    /// Sends requests to another base URL (a proxy or a test server).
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

    /// The model id.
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
mod tests;
