//! `odin acp`: Odin as an Agent Client Protocol agent, so editors such as
//! Zed can drive it. Wire facts from agentclientprotocol.com (fetched
//! 2026-11-22): JSON-RPC 2.0, one message per line on stdio, nothing else
//! on stdout (`/protocol/transports`); `initialize`, `session/new`,
//! `session/prompt`, `session/cancel`, `session/update`, and
//! `session/request_permission` (`/protocol/initialization`,
//! `/session-setup`, `/prompt-turn`, `/tool-calls`).
//!
//! This bridges ACP to Odin's own protocol (`odin_core::serve`).
//! ponytail: one session per process; the client's `mcpServers` are not
//! started (Odin's own MCP config applies); tool output arrives when the
//! tool finishes, not streamed.

use std::collections::HashMap;
use std::path::PathBuf;
use std::process::ExitCode;

use odin_protocol::{Answer, Event, Item, Op, StopReason};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt};
use tokio::sync::mpsc;

use crate::{Common, Setup, thread_maker};

const PROTOCOL_VERSION: u64 = 1;

type Lines = tokio::io::Lines<tokio::io::BufReader<tokio::io::Stdin>>;

pub async fn run(common: Common) -> Result<ExitCode, String> {
    let (out, mut out_rx) = mpsc::unbounded_channel::<Value>();
    let writer = async move {
        let mut stdout = tokio::io::stdout();
        while let Some(message) = out_rx.recv().await {
            // serde_json never writes raw newlines inside a message.
            let mut line = message.to_string();
            line.push('\n');
            if stdout.write_all(line.as_bytes()).await.is_err() {
                break;
            }
            let _ = stdout.flush().await;
        }
    };
    let bridge = async move {
        let mut lines = tokio::io::BufReader::new(tokio::io::stdin()).lines();
        // Until a session exists: initialize, then session/new.
        while let Some(message) = next(&mut lines).await {
            let (id, method) = (message["id"].clone(), message["method"].as_str());
            match method {
                Some("initialize") => {
                    let asked = message["params"]["protocolVersion"].as_u64();
                    reply(
                        &out,
                        id,
                        json!({
                            "protocolVersion": asked.filter(|v| *v == PROTOCOL_VERSION).unwrap_or(PROTOCOL_VERSION),
                            "agentCapabilities": {"loadSession": false, "promptCapabilities": {}},
                            "agentInfo": {"name": "odin", "title": "Odin", "version": env!("CARGO_PKG_VERSION")},
                            "authMethods": []
                        }),
                    );
                }
                Some("session/new") => {
                    let cwd = PathBuf::from(message["params"]["cwd"].as_str().unwrap_or_default());
                    let mut common = common.clone();
                    common.cd = Some(cwd);
                    common.extra_mcp = mcp_servers(&message["params"]["mcpServers"]);
                    match common.setup().await {
                        Ok(setup) => {
                            session(setup, id, &mut lines, &out).await;
                            return;
                        }
                        Err(error) => fail(&out, id, -32603, &error),
                    }
                }
                Some(other) if !id.is_null() => {
                    fail(&out, id, -32601, &format!("method not found: {other}"));
                }
                _ => {} // Notifications before a session: nothing to do.
            }
        }
        drop(out);
    };
    tokio::join!(writer, bridge);
    Ok(ExitCode::SUCCESS)
}

/// The next JSON message on stdin; `None` at the end.
async fn next(lines: &mut Lines) -> Option<Value> {
    loop {
        let line = lines.next_line().await.ok()??;
        if line.trim().is_empty() {
            continue;
        }
        match serde_json::from_str(&line) {
            Ok(value) => return Some(value),
            Err(error) => eprintln!("odin acp: bad message: {error}"),
        }
    }
}

fn reply(out: &mpsc::UnboundedSender<Value>, id: Value, result: Value) {
    let _ = out.send(json!({"jsonrpc": "2.0", "id": id, "result": result}));
}

fn fail(out: &mpsc::UnboundedSender<Value>, id: Value, code: i64, message: &str) {
    let _ =
        out.send(json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}}));
}

/// Runs the one session: the engine server and the ACP bridge together.
async fn session(
    setup: Setup,
    new_id: Value,
    lines: &mut Lines,
    out: &mpsc::UnboundedSender<Value>,
) {
    let Setup {
        sandbox,
        proxy,
        engine,
        thread,
        cwd,
        data,
        secret_vars,
    } = setup;
    let session_id = thread.id.clone();
    reply(out, new_id, json!({"sessionId": session_id}));
    let model = engine.provider().model().to_owned();
    let new_thread = thread_maker(cwd.clone(), model, data, secret_vars, sandbox, proxy);
    let (ops, ops_rx) = mpsc::unbounded_channel();
    let (events_tx, mut events) = mpsc::unbounded_channel();
    let server = odin_core::serve(&engine, thread, new_thread, ops_rx, events_tx);
    let bridge = async move {
        let update = |update: Value| {
            let _ = out.send(json!({"jsonrpc": "2.0", "method": "session/update",
                "params": {"sessionId": session_id, "update": update}}));
        };
        // The open session/prompt request, answered when the turn ends.
        let mut prompt: Option<Value> = None;
        let mut cancelled = false;
        // Item kinds by item id, to route deltas.
        let mut kinds: HashMap<String, &'static str> = HashMap::new();
        // Our permission requests (JSON-RPC id → Odin call id).
        let mut asking: HashMap<u64, String> = HashMap::new();
        let mut next_id = 0u64;
        // Tool calls the client already knows (announced when asked about).
        let mut announced: std::collections::HashSet<String> = Default::default();
        loop {
            tokio::select! {
                message = next(lines) => {
                    let Some(message) = message else {
                        let _ = ops.send(Op::Interrupt);
                        break;
                    };
                    let id = message["id"].clone();
                    match message["method"].as_str() {
                        Some("session/prompt") => {
                            if prompt.is_some() {
                                fail(out, id, -32600, "a prompt turn is already running");
                                continue;
                            }
                            let text = prompt_text(&message["params"]["prompt"]);
                            prompt = Some(id);
                            cancelled = false;
                            let _ = ops.send(Op::Send { text });
                        }
                        Some("session/cancel") => {
                            cancelled = true;
                            let _ = ops.send(Op::Interrupt);
                        }
                        Some("session/new") => fail(out, id, -32603, "this agent serves one session per process"),
                        Some(other) if !id.is_null() => fail(out, id, -32601, &format!("method not found: {other}")),
                        Some(_) => {}
                        // A response to our permission request.
                        None => {
                            let Some(call_id) = id.as_u64().and_then(|n| asking.remove(&n)) else { continue };
                            let outcome = &message["result"]["outcome"];
                            // Anything but a known allow is a refusal.
                            let answer = match (outcome["outcome"].as_str(), outcome["optionId"].as_str()) {
                                (Some("selected"), Some("allow-once")) => Answer::AllowOnce,
                                (Some("selected"), Some("allow-always")) => Answer::AllowSession,
                                _ => Answer::Deny,
                            };
                            let _ = ops.send(Op::Approve { call_id, answer });
                        }
                    }
                }
                event = events.recv() => {
                    let Some(event) = event else { break };
                    match event {
                        Event::ItemStarted { item_id, item } => match item {
                            Item::AgentMessage { .. } => { kinds.insert(item_id, "agent_message_chunk"); }
                            Item::Reasoning { .. } => { kinds.insert(item_id, "agent_thought_chunk"); }
                            Item::ToolCall { .. } if announced.contains(&item_id) => update(json!({
                                "sessionUpdate": "tool_call_update",
                                "toolCallId": item_id,
                                "status": "in_progress",
                            })),
                            Item::ToolCall { name, subject, input, .. } => {
                                update(tool_call(&item_id, &name, &subject, &input, "in_progress"));
                            }
                            Item::UserMessage { .. } => {}
                        },
                        Event::ItemDelta { item_id, delta } => {
                            if let Some(kind) = kinds.get(&item_id) {
                                update(json!({"sessionUpdate": kind, "content": {"type": "text", "text": delta}}));
                            }
                        }
                        Event::ItemCompleted { item_id, item: Item::ToolCall { output: Some(output), is_error, .. } } => {
                            update(json!({
                                "sessionUpdate": "tool_call_update",
                                "toolCallId": item_id,
                                "status": if is_error { "failed" } else { "completed" },
                                "content": [{"type": "content", "content": {"type": "text", "text": output}}],
                            }));
                        }
                        Event::ApprovalRequested { request } => {
                            update(tool_call(&request.call_id, &request.tool, &request.subject, &request.input, "pending"));
                            announced.insert(request.call_id.clone());
                            next_id += 1;
                            asking.insert(next_id, request.call_id.clone());
                            let _ = out.send(json!({"jsonrpc": "2.0", "id": next_id, "method": "session/request_permission",
                                "params": {"sessionId": session_id, "toolCall": {"toolCallId": request.call_id},
                                    "options": [
                                        {"optionId": "allow-once", "name": "Allow once", "kind": "allow_once"},
                                        {"optionId": "allow-always", "name": "Allow for this session", "kind": "allow_always"},
                                        {"optionId": "reject-once", "name": "Deny", "kind": "reject_once"}
                                    ]}}));
                        }
                        Event::TurnCompleted { stop, .. } => {
                            if let Some(id) = prompt.take() {
                                reply(out, id, json!({"stopReason": stop_reason(&stop, cancelled)}));
                            }
                        }
                        Event::Error { message } | Event::Notice { message } => eprintln!("odin: {message}"),
                        _ => {}
                    }
                }
            }
        }
        drop(ops);
        // Let the server finish (SessionEnd hooks) before the process ends.
        while events.recv().await.is_some() {}
    };
    tokio::join!(server, bridge);
}

/// A `tool_call` session update.
fn tool_call(id: &str, name: &str, subject: &str, input: &str, status: &str) -> Value {
    json!({
        "sessionUpdate": "tool_call",
        "toolCallId": id,
        "title": if subject.is_empty() { name.to_owned() } else { format!("{name} {subject}") },
        "kind": tool_kind(name),
        "status": status,
        "rawInput": serde_json::from_str::<Value>(input).unwrap_or(json!({})),
    })
}

/// The client's MCP servers in Odin's config shape. ACP gives `env` and
/// `headers` as `{name, value}` lists; Odin's names allow a-z, 0-9, -, _.
/// ponytail: SSE servers (deprecated in ACP) are skipped.
fn mcp_servers(list: &Value) -> serde_json::Map<String, Value> {
    let pairs = |items: &Value| -> serde_json::Map<String, Value> {
        items
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|item| Some((item["name"].as_str()?.to_owned(), item["value"].clone())))
            .collect()
    };
    let mut servers = serde_json::Map::new();
    for server in list.as_array().into_iter().flatten() {
        let name: String = server["name"]
            .as_str()
            .unwrap_or("server")
            .to_lowercase()
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '_' {
                    c
                } else {
                    '-'
                }
            })
            .collect();
        let config = match server["type"].as_str() {
            None | Some("stdio") => json!({
                "command": server["command"],
                "args": server.get("args").filter(|args| args.is_array()).cloned().unwrap_or(json!([])),
                "env": pairs(&server["env"])
            }),
            Some("http") => json!({"url": server["url"], "headers": pairs(&server["headers"])}),
            Some(other) => {
                eprintln!("odin acp: MCP server `{name}`: transport `{other}` is not supported");
                continue;
            }
        };
        servers.insert(name, config);
    }
    servers
}

/// The text of a prompt: text blocks as they are, links as their URIs.
fn prompt_text(blocks: &Value) -> String {
    blocks
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|block| match block["type"].as_str() {
            Some("text") => block["text"].as_str().map(str::to_owned),
            Some("resource_link") => block["uri"].as_str().map(|uri| format!("[{uri}]")),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// ACP tool kinds: read, edit, delete, move, search, execute, think,
/// fetch, switch_mode, other.
fn tool_kind(name: &str) -> &'static str {
    match name {
        "read" | "skill" => "read",
        "write" | "edit" => "edit",
        "grep" | "glob" | "raven" => "search",
        "bash" => "execute",
        _ => "other",
    }
}

/// ACP stop reasons: end_turn, max_tokens, max_turn_requests, refusal,
/// cancelled. A cancelled turn must answer `cancelled`.
fn stop_reason(stop: &StopReason, cancelled: bool) -> &'static str {
    match stop {
        _ if cancelled => "cancelled",
        StopReason::Interrupted => "cancelled",
        StopReason::MaxTokens => "max_tokens",
        StopReason::RoundLimit => "max_turn_requests",
        StopReason::Refusal => "refusal",
        _ => "end_turn",
    }
}
