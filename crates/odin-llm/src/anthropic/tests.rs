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

#[test]
fn damaged_streams_never_panic() {
    for stream in crate::sse::mutations(STREAM, 0xa11, 3000) {
        let _ = decode(&stream);
    }
}
