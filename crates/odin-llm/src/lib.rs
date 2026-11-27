//! Model provider clients for Odin.
//!
//! Every provider stream is decoded here and normalized into one
//! [`Response`] plus live [`StreamEvent`]s, so the agent loop never sees
//! provider-specific wire formats.

#![warn(missing_docs)]

mod anthropic;
mod http;
mod openai_chat;
mod openai_responses;
mod scripted;
pub mod sse;

use std::time::Duration;

use odin_protocol::{Message, StopReason, ToolSpec, Usage};

pub use anthropic::{Anthropic, is_compaction};
pub use openai_chat::OpenAiChat;
pub use openai_responses::OpenAiResponses;
pub use scripted::Scripted;

/// One model call: everything the provider needs, borrowed from the thread.
#[derive(Debug, Clone, Copy)]
pub struct Request<'a> {
    /// The system prompt.
    pub system: &'a str,
    /// The conversation, oldest first.
    pub messages: &'a [Message],
    /// The tools the model may call.
    pub tools: &'a [ToolSpec],
}

/// The finished assistant message of one model call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Response {
    /// The assistant message: text, reasoning, and tool calls.
    pub message: Message,
    /// Why the call ended.
    pub stop: StopReason,
    /// The call's token counts.
    pub usage: Usage,
}

/// Live output while a model call streams.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StreamEvent {
    /// More answer text.
    Text(String),
    /// More readable reasoning.
    Reasoning(String),
    /// A tool call started; its input arrives with the final [`Response`].
    ToolCall {
        /// The call id.
        id: String,
        /// The tool name.
        name: String,
    },
}

/// Why a model call failed.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// The provider answered with an HTTP error status.
    #[error("HTTP {status}: {body}")]
    Http {
        /// The status code.
        status: u16,
        /// The response body.
        body: String,
        /// The provider's `retry-after`, when it sent one.
        retry_after: Option<Duration>,
    },
    /// An `error` event inside the stream.
    #[error("provider error ({kind}): {message}")]
    Api {
        /// The provider's error type, such as `overloaded_error`.
        kind: String,
        /// The provider's message.
        message: String,
    },
    /// The request could not be sent or the connection failed.
    #[error("network error: {0}")]
    Network(#[from] reqwest::Error),
    /// The stream went silent for this long.
    #[error("no data from the provider for {0:?}")]
    Idle(Duration),
    /// Stream data Odin could not read.
    #[error("unexpected stream data: {0}")]
    Decode(String),
    /// A setup problem, such as a scripted provider with no answers left.
    #[error("{0}")]
    Config(String),
}

impl Error {
    /// True when the same request may succeed if sent again later.
    pub fn is_retryable(&self) -> bool {
        match self {
            Self::Http { status, .. } => matches!(status, 408 | 409 | 429 | 500..=599),
            Self::Api { kind, .. } => {
                matches!(
                    kind.as_str(),
                    "overloaded_error" | "rate_limit_error" | "api_error"
                )
            }
            Self::Network(error) => error.is_connect() || error.is_timeout(),
            Self::Idle(_) => true,
            Self::Decode(_) | Self::Config(_) => false,
        }
    }
}

/// A configured model provider. An enum, not a trait object: the set of
/// providers is small and known, and this keeps calls simple and static.
#[derive(Debug)]
pub enum Provider {
    /// Anthropic's Messages API.
    Anthropic(Anthropic),
    /// OpenAI Chat Completions, or any compatible API (Ollama, for one).
    OpenAiChat(OpenAiChat),
    /// OpenAI's Responses API.
    OpenAiResponses(OpenAiResponses),
    /// Fixed answers, for tests and `--replay`.
    Scripted(Scripted),
}

impl Provider {
    /// Streams one model call. `on_event` receives live output; the result
    /// holds the complete assistant message.
    pub async fn stream(
        &self,
        request: &Request<'_>,
        on_event: &mut (dyn FnMut(StreamEvent) + Send),
    ) -> Result<Response, Error> {
        match self {
            Self::Anthropic(provider) => provider.stream(request, on_event).await,
            Self::OpenAiChat(provider) => provider.stream(request, on_event).await,
            Self::OpenAiResponses(provider) => provider.stream(request, on_event).await,
            Self::Scripted(provider) => provider.stream(request, on_event),
        }
    }

    /// Provider family name, used to decide which opaque blocks to replay.
    pub fn family(&self) -> &'static str {
        match self {
            Self::Anthropic(_) => anthropic::FAMILY,
            Self::OpenAiChat(_) => openai_chat::FAMILY,
            Self::OpenAiResponses(_) => openai_responses::FAMILY,
            Self::Scripted(_) => "scripted",
        }
    }

    /// The model id requests go to.
    pub fn model(&self) -> &str {
        match self {
            Self::Anthropic(provider) => provider.model(),
            Self::OpenAiChat(provider) => provider.model(),
            Self::OpenAiResponses(provider) => provider.model(),
            Self::Scripted(_) => "scripted",
        }
    }
}

/// What Odin knows about a model. Unknown models get conservative defaults.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ModelInfo {
    /// The model id.
    pub id: &'static str,
    /// Tokens of context the model takes.
    pub context_window: u64,
    /// Largest `max_tokens` the model accepts, when known.
    pub max_output: Option<u32>,
    /// Accepts `thinking: {type: "adaptive"}` and `output_config.effort`.
    pub adaptive_thinking: bool,
    /// US dollars per million tokens, when known.
    pub price: Option<Price>,
}

/// Dollars per million tokens. Cache writes (5-minute TTL) cost 1.25 times
/// `input` (claude-api skill, `shared/prompt-caching.md`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Price {
    /// Per million uncached input tokens.
    pub input: f64,
    /// Per million output tokens.
    pub output: f64,
    /// Per million input tokens read from the cache.
    pub cache_read: f64,
}

/// Source: the `claude-api` skill model table (cached 2026-09-25); see
/// `docs/research_notes/Odin agent harness design/anthropic_api_constraints.md`.
/// Prices: the same skill, `shared/models.md` (read 2026-11-22). Haiku 4.5:
/// 64K output from that table; its price is not stated there. Fable 5.2,
/// Haiku 5.5, and the Sonnet 5.5 cache price: platform.claude.com models
/// overview and pricing pages (read 2026-11-24).
const KNOWN_MODELS: &[ModelInfo] = &[
    ModelInfo {
        id: "claude-opus-5-5",
        context_window: 1_000_000,
        max_output: Some(128_000),
        adaptive_thinking: true,
        price: Some(Price {
            input: 4.0,
            output: 20.0,
            cache_read: 0.20,
        }),
    },
    ModelInfo {
        id: "claude-sonnet-5-5",
        context_window: 1_000_000,
        max_output: Some(128_000),
        adaptive_thinking: true,
        price: Some(Price {
            input: 2.0,
            output: 10.0,
            cache_read: 0.10,
        }),
    },
    ModelInfo {
        id: "claude-fable-5-2",
        context_window: 1_000_000,
        max_output: Some(128_000),
        adaptive_thinking: true,
        price: Some(Price {
            input: 8.0,
            output: 40.0,
            cache_read: 0.20,
        }),
    },
    // ponytail: Haiku 5.5 has two price tiers (prompts over 100,000 tokens
    // cost 5x); one tier fits here, so the higher one, and `--max-cost`
    // never counts too little. Add tiers if Haiku 5.5 sees real use.
    ModelInfo {
        id: "claude-haiku-5-5",
        context_window: 1_000_000,
        max_output: Some(128_000),
        adaptive_thinking: true,
        price: Some(Price {
            input: 0.50,
            output: 2.50,
            cache_read: 0.05,
        }),
    },
    ModelInfo {
        id: "claude-fable-5-1",
        context_window: 1_000_000,
        max_output: Some(128_000),
        adaptive_thinking: true,
        price: Some(Price {
            input: 10.0,
            output: 50.0,
            cache_read: 0.25,
        }),
    },
    ModelInfo {
        id: "claude-haiku-4-5",
        context_window: 200_000,
        max_output: Some(64_000),
        adaptive_thinking: false,
        price: None,
    },
];

/// The models a local Ollama has pulled, from its native `GET /api/tags`
/// (`{"models": [{"name": ...}]}`; Ollama API docs, and the response of a
/// local Ollama checked on 2026-11-24). `base_url` is the OpenAI-style URL
/// Odin uses (`.../v1`); the native API sits beside it.
pub async fn ollama_models(base_url: &str) -> Result<Vec<String>, Error> {
    let root = base_url.trim_end_matches('/').trim_end_matches("/v1");
    let response = http::client()
        .get(format!("{root}/api/tags"))
        .timeout(Duration::from_secs(3))
        .send()
        .await?;
    if !response.status().is_success() {
        return Err(Error::Http {
            status: response.status().as_u16(),
            body: http::body_text(response, 64 * 1024).await,
            retry_after: None,
        });
    }
    let value: serde_json::Value = serde_json::from_str(&response.text().await?)
        .map_err(|error| Error::Decode(error.to_string()))?;
    Ok(value["models"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|model| model["name"].as_str().map(str::to_owned))
        .collect())
}

/// Dollars for `usage` on `model`, when its prices are known. Cache writes
/// cost 1.25 × input (claude-api skill, `shared/models.md`).
pub fn cost(model: &str, usage: &Usage) -> Option<f64> {
    let price = model_info(model)?.price?;
    Some(
        (usage.input_tokens as f64 * price.input
            + usage.cache_write_tokens as f64 * price.input * 1.25
            + usage.cache_read_tokens as f64 * price.cache_read
            + usage.output_tokens as f64 * price.output)
            / 1_000_000.0,
    )
}

/// Looks up a model by exact id.
pub fn model_info(id: &str) -> Option<ModelInfo> {
    KNOWN_MODELS.iter().copied().find(|model| model.id == id)
}

/// Output budget per call: 64K for long-output models (streaming makes that
/// safe), else 16K, which the claude-api skill names as a safe default.
pub fn default_max_tokens(model: &str) -> u32 {
    match model_info(model).and_then(|info| info.max_output) {
        Some(max) => max.min(64_000),
        None => 16_000,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prices_match_the_pricing_page() {
        let million = |input, output, cache_read| Usage {
            input_tokens: input,
            output_tokens: output,
            cache_read_tokens: cache_read,
            ..Usage::default()
        };
        let cost = |model, usage| cost(model, &usage).unwrap();
        // platform.claude.com pricing page, read 2026-11-24.
        assert_eq!(
            cost("claude-fable-5-2", million(1_000_000, 1_000_000, 0)),
            48.0
        );
        assert_eq!(cost("claude-sonnet-5-5", million(0, 0, 1_000_000)), 0.10);
        assert_eq!(cost("claude-haiku-5-5", million(1_000_000, 0, 0)), 0.50);
        assert_eq!(
            model_info("claude-haiku-5-5").unwrap().context_window,
            1_000_000
        );
    }
}
