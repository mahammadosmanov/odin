//! OpenTelemetry spans written to a file (`docs/PLAN.md` §4.11).
//!
//! Off unless `ODIN_OTEL_FILE=FILE` is set. Each ended span is one line of
//! OTLP JSON (`TracesData`, the OpenTelemetry file exporter format), so a
//! Collector's `otlpjsonfile` receiver can read it. Nothing goes over the
//! network. Content is never written: no prompts, tool input or output,
//! reasoning, or file paths; only operation, provider, model, tool name,
//! call id, token counts, and error type.
//!
//! Sources: OTLP JSON encoding (ids in hex, 64-bit numbers as strings, enums
//! as integers; <https://opentelemetry.io/docs/specs/otlp/>), file exporter
//! (<https://opentelemetry.io/docs/specs/otel/protocol/file-exporter/>), GenAI
//! span conventions, status "Development"
//! (<https://github.com/open-telemetry/semantic-conventions-genai>, `docs/gen-ai/`),
//! all fetched 2026-12-12.

use std::hash::{BuildHasher, Hasher};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};

/// OTLP `SpanKind` numbers.
#[derive(Clone, Copy)]
pub(crate) enum Kind {
    Internal = 1,
    Client = 3,
}

/// A span attribute value.
pub(crate) enum Attr<'a> {
    Str(&'a str),
    Int(u64),
}

/// The file to write, when tracing is on.
fn path() -> Option<PathBuf> {
    std::env::var_os("ODIN_OTEL_FILE")
        .filter(|path| !path.is_empty())
        .map(PathBuf::from)
}

/// Unix time in nanoseconds.
pub(crate) fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |time| time.as_nanos() as u64)
}

/// `bytes` random bytes as hex. Ids need to be unique, not secret.
fn random_hex(bytes: usize) -> String {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let mut text = String::new();
    while text.len() < bytes * 2 {
        let mut hasher = std::collections::hash_map::RandomState::new().build_hasher();
        hasher.write_u64(now());
        hasher.write_u64(COUNTER.fetch_add(1, Ordering::Relaxed));
        text.push_str(&format!("{:016x}", hasher.finish()));
    }
    text.truncate(bytes * 2);
    text
}

/// One OTLP JSON line for one span.
#[allow(clippy::too_many_arguments)]
fn line(
    trace_id: &str,
    span_id: &str,
    parent: &str,
    name: &str,
    kind: Kind,
    start: u64,
    end: u64,
    attrs: &[(&str, Attr)],
    error: Option<&str>,
) -> String {
    let attributes: Vec<Value> = attrs
        .iter()
        .map(|(key, value)| {
            let value = match value {
                Attr::Str(text) => json!({"stringValue": text}),
                // 64-bit integers are decimal strings in OTLP JSON.
                Attr::Int(number) => json!({"intValue": number.to_string()}),
            };
            json!({"key": key, "value": value})
        })
        .collect();
    let mut attributes = attributes;
    if let Some(kind) = error {
        attributes.push(json!({"key": "error.type", "value": {"stringValue": kind}}));
    }
    let status = if error.is_some() {
        json!({"code": 2})
    } else {
        json!({})
    };
    let data = json!({"resourceSpans": [{
        "resource": {"attributes": [
            {"key": "service.name", "value": {"stringValue": "odin"}},
            {"key": "service.version", "value": {"stringValue": env!("CARGO_PKG_VERSION")}},
        ]},
        "scopeSpans": [{
            "scope": {"name": "odin"},
            "spans": [{
                "traceId": trace_id,
                "spanId": span_id,
                "parentSpanId": parent,
                "name": name,
                "kind": kind as u8,
                "startTimeUnixNano": start.to_string(),
                "endTimeUnixNano": end.to_string(),
                "attributes": attributes,
                "status": status,
            }],
        }],
    }]});
    data.to_string()
}

/// Appends a line, readable by you only. Errors are ignored: tracing must
/// never stop a turn.
fn append(path: &Path, text: &str) {
    let mut options = std::fs::OpenOptions::new();
    options.create(true).append(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let text = format!("{text}\n");
    let _ = options
        .open(path)
        .and_then(|mut file| std::io::Write::write_all(&mut file, text.as_bytes()));
}

/// The running turn: the parent of its model-call and tool spans.
#[derive(Debug)]
pub(crate) struct Turn {
    path: PathBuf,
    trace_id: String,
    span_id: String,
    start: u64,
}

impl Turn {
    /// A new turn, or `None` when tracing is off.
    pub(crate) fn begin() -> Option<Arc<Self>> {
        Some(Arc::new(Self {
            path: path()?,
            trace_id: random_hex(16),
            span_id: random_hex(8),
            start: now(),
        }))
    }

    /// A span below this turn that started at `start` and ends now.
    pub(crate) fn child(
        &self,
        name: &str,
        kind: Kind,
        start: u64,
        attrs: &[(&str, Attr)],
        error: Option<&str>,
    ) {
        let text = line(
            &self.trace_id,
            &random_hex(8),
            &self.span_id,
            name,
            kind,
            start,
            now(),
            attrs,
            error,
        );
        append(&self.path, &text);
    }

    /// Ends the turn's own `invoke_agent` span.
    pub(crate) fn finish(&self, attrs: &[(&str, Attr)], error: Option<&str>) {
        let text = line(
            &self.trace_id,
            &self.span_id,
            "",
            "invoke_agent odin",
            Kind::Internal,
            self.start,
            now(),
            attrs,
            error,
        );
        append(&self.path, &text);
    }
}

/// `gen_ai.provider.name` for a provider family. OpenAI-compatible servers
/// (Ollama, vLLM, ...) also report `openai`: the spec asks for the
/// instrumentation's best knowledge, and Odin cannot tell the upstream.
pub(crate) fn provider_name(family: &str) -> &str {
    match family {
        "openai-chat" | "openai-responses" => "openai",
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_span_line_follows_the_otlp_json_rules() {
        let text = line(
            &random_hex(16),
            &random_hex(8),
            "",
            "execute_tool bash",
            Kind::Internal,
            1_781_000_000_000_000_000,
            1_781_000_001_000_000_000,
            &[
                ("gen_ai.operation.name", Attr::Str("execute_tool")),
                ("gen_ai.usage.input_tokens", Attr::Int(42)),
            ],
            Some("tool_error"),
        );
        let value: Value = serde_json::from_str(&text).unwrap();
        let span = &value["resourceSpans"][0]["scopeSpans"][0]["spans"][0];
        assert_eq!(span["traceId"].as_str().unwrap().len(), 32);
        assert_eq!(span["spanId"].as_str().unwrap().len(), 16);
        assert_eq!(span["kind"], 1);
        assert_eq!(span["startTimeUnixNano"], "1781000000000000000");
        assert_eq!(span["status"]["code"], 2);
        let attributes = span["attributes"].as_array().unwrap();
        assert_eq!(attributes[1]["value"]["intValue"], "42");
        assert_eq!(attributes[2]["key"], "error.type");
        assert!(!text.contains('\n'));
    }

    #[test]
    fn ids_differ() {
        assert_ne!(random_hex(16), random_hex(16));
        assert_ne!(random_hex(8), random_hex(8));
    }
}
