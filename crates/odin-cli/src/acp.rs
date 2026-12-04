//! `odin acp`: Odin as an Agent Client Protocol agent, so editors such as
//! Zed can drive it. Wire facts from agentclientprotocol.com (fetched
//! 2026-11-22): JSON-RPC 2.0, one message per line on stdio, nothing else
//! on stdout (`/protocol/transports`); `initialize`, `session/new`,
//! `session/prompt`, `session/cancel`, `session/update`, and
//! `session/request_permission` (`/protocol/initialization`,
//! `/session-setup`, `/prompt-turn`, `/tool-calls`).
//!
//! `session/load` (offered unless `--no-log`) reopens an Odin session log,
//! replays its conversation as `session/update` notifications, and then
//! answers (`/session-setup`, "Loading a session", fetched 2026-12-03).
//!
//! This bridges ACP to Odin's own protocol: each ACP session is one
//! `odin_core::serve` with its own engine, all on this task.
//! Output of a running tool is streamed as `tool_call_update` content. That
//! content replaces the whole array (`docs/protocol/v1/tool-calls.mdx`,
//! fetched 2026-12-03), so each update carries the output so far, cut to its
//! last [`LIVE_OUTPUT`] bytes; the final update carries the tool's result.
//! A call sends at most one live update per [`LIVE_EVERY`].

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::{Duration, Instant};

use futures_util::stream::{FuturesUnordered, StreamExt};
use odin_protocol::{Answer, Event, Item, Op, StopReason};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt};
use tokio::sync::mpsc;

use crate::{Common, Setup, thread_maker};

const PROTOCOL_VERSION: u64 = 1;

type Lines = tokio::io::Split<tokio::io::BufReader<tokio::io::Stdin>>;
type Out = mpsc::UnboundedSender<Value>;

/// The most live tool output one update carries.
const LIVE_OUTPUT: usize = 4 * 1024;

/// The shortest time between two live updates of one call, so a command
/// that prints many lines does not flood the editor.
const LIVE_EVERY: Duration = Duration::from_millis(100);

/// The output of a running tool call, as sent so far.
#[derive(Default)]
struct Live {
    tail: String,
    sent: Option<Instant>,
    /// The tail holds text the client has not seen.
    unsent: bool,
}

impl Live {
    /// The update to send now, if there is news and the last one is old
    /// enough.
    fn due(&mut self, id: &str, now: Instant) -> Option<Value> {
        let early = self.sent.is_some_and(|sent| now - sent < LIVE_EVERY);
        if !self.unsent || early {
            return None;
        }
        (self.sent, self.unsent) = (Some(now), false);
        Some(tool_output(id, "in_progress", &self.tail))
    }
}

/// A `session/update` notification.
fn session_update(session_id: &str, update: Value) -> Value {
    json!({"jsonrpc": "2.0", "method": "session/update",
        "params": {"sessionId": session_id, "update": update}})
}

/// Appends `delta` and keeps the last [`LIVE_OUTPUT`] bytes, on a character
/// boundary.
fn keep_tail(output: &mut String, delta: &str) {
    output.push_str(delta);
    if output.len() > LIVE_OUTPUT {
        let mut start = output.len() - LIVE_OUTPUT;
        while !output.is_char_boundary(start) {
            start += 1;
        }
        output.drain(..start);
    }
}

/// A `tool_call_update` that sets a call's content to `text`.
fn tool_output(id: &str, status: &str, text: &str) -> Value {
    json!({
        "sessionUpdate": "tool_call_update",
        "toolCallId": id,
        "status": status,
        "content": [{"type": "content", "content": {"type": "text", "text": text}}],
    })
}

/// The bridge's view of one session.
#[derive(Default)]
struct Session {
    ops: Option<mpsc::UnboundedSender<Op>>,
    /// The open session/prompt request, answered when the turn ends.
    prompt: Option<Value>,
    cancelled: bool,
    /// Item kinds by item id, to route deltas.
    kinds: HashMap<String, &'static str>,
    /// Tool calls the client already knows (announced when asked about).
    announced: HashSet<String>,
    /// Output so far of running tool calls.
    running: HashMap<String, Live>,
}

impl Session {
    fn send(&self, op: Op) {
        if let Some(ops) = &self.ops {
            let _ = ops.send(op);
        }
    }
}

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
    tokio::join!(writer, bridge(common, out));
    Ok(ExitCode::SUCCESS)
}

async fn bridge(common: Common, out: Out) {
    let mut lines = tokio::io::BufReader::new(tokio::io::stdin()).split(b'\n');
    // Events of every session, tagged with its id.
    let (events_tx, mut events) = mpsc::unbounded_channel::<(String, Event)>();
    let mut servers = FuturesUnordered::new();
    let mut sessions: HashMap<String, Session> = HashMap::new();
    // Our permission requests: JSON-RPC id → (session id, Odin call id).
    let mut asking: HashMap<u64, (String, String)> = HashMap::new();
    let mut next_id = 0u64;
    let mut flush = tokio::time::interval(LIVE_EVERY);
    flush.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            message = next(&mut lines) => {
                let Some(message) = message else { break };
                let id = message["id"].clone();
                let params = &message["params"];
                let session_id = params["sessionId"].as_str().unwrap_or_default().to_owned();
                match message["method"].as_str() {
                    Some("initialize") => {
                        let asked = params["protocolVersion"].as_u64();
                        reply(&out, id, json!({
                            "protocolVersion": asked.filter(|v| *v == PROTOCOL_VERSION).unwrap_or(PROTOCOL_VERSION),
                            "agentCapabilities": {"loadSession": !common.no_log, "promptCapabilities": {}},
                            "agentInfo": {"name": "odin", "title": "Odin", "version": env!("CARGO_PKG_VERSION")},
                            "authMethods": []
                        }));
                    }
                    Some("session/new") => {
                        let mut common = common.clone();
                        common.cd = Some(PathBuf::from(params["cwd"].as_str().unwrap_or_default()));
                        common.extra_mcp = mcp_servers(&params["mcpServers"]);
                        match common.setup().await {
                            Ok(setup) => {
                                let session_id = setup.thread.id.clone();
                                let (ops, ops_rx) = mpsc::unbounded_channel();
                                let events_tx = events_tx.clone();
                                servers.push(run_session(setup, ops_rx, session_id.clone(), events_tx));
                                sessions.insert(session_id.clone(), Session { ops: Some(ops), ..Session::default() });
                                reply(&out, id, json!({"sessionId": session_id}));
                            }
                            Err(error) => fail(&out, id, -32603, &error),
                        }
                    }
                    Some("session/load") => {
                        if common.no_log || !plain_id(&session_id) {
                            fail(&out, id, -32602, "no such session log");
                        } else if sessions.contains_key(&session_id) {
                            fail(&out, id, -32600, "the session is already open");
                        } else if !crate::session_path(&session_id).is_file() {
                            fail(&out, id, -32002, "unknown session");
                        } else {
                            let mut common = common.clone();
                            common.cd = Some(PathBuf::from(params["cwd"].as_str().unwrap_or_default()));
                            common.extra_mcp = mcp_servers(&params["mcpServers"]);
                            common.resume = Some(session_id.clone());
                            // The log has its own folder: no new worktree for it.
                            (common.continue_last, common.fork, common.worktree) =
                                (false, false, false);
                            let wanted = common.cd.as_deref().and_then(|dir| dir.canonicalize().ok());
                            match common.setup().await {
                                // The log's folder is what the tools use.
                                Ok(setup) if wanted.as_deref() != Some(setup.cwd.as_path()) => {
                                    let message = format!("the session belongs to {}", setup.cwd.display());
                                    fail(&out, id, -32602, &message);
                                }
                                Ok(setup) => {
                                    for (index, item) in setup.thread.items().into_iter().enumerate() {
                                        let _ = out.send(session_update(&session_id, replayed(index, &item)));
                                    }
                                    let (ops, ops_rx) = mpsc::unbounded_channel();
                                    let events_tx = events_tx.clone();
                                    servers.push(run_session(setup, ops_rx, session_id.clone(), events_tx));
                                    sessions.insert(session_id.clone(), Session { ops: Some(ops), ..Session::default() });
                                    reply(&out, id, json!({}));
                                }
                                Err(error) => fail(&out, id, -32603, &error),
                            }
                        }
                    }
                    Some("session/prompt") => match sessions.get_mut(&session_id) {
                        None => fail(&out, id, -32002, "unknown session"),
                        Some(session) if session.prompt.is_some() => {
                            fail(&out, id, -32600, "a prompt turn is already running");
                        }
                        Some(session) => {
                            session.prompt = Some(id);
                            session.cancelled = false;
                            session.send(Op::Send { text: prompt_text(&params["prompt"]) });
                        }
                    },
                    Some("session/cancel") => {
                        if let Some(session) = sessions.get_mut(&session_id) {
                            session.cancelled = true;
                            session.send(Op::Interrupt);
                        }
                    }
                    Some(other) if !id.is_null() => fail(&out, id, -32601, &format!("method not found: {other}")),
                    Some(_) => {}
                    // A response to our permission request.
                    None => {
                        let Some((session_id, call_id)) = id.as_u64().and_then(|n| asking.remove(&n)) else { continue };
                        let outcome = &message["result"]["outcome"];
                        // Anything but a known allow is a refusal.
                        let answer = match (outcome["outcome"].as_str(), outcome["optionId"].as_str()) {
                            (Some("selected"), Some("allow-once")) => Answer::AllowOnce,
                            (Some("selected"), Some("allow-always")) => Answer::AllowSession,
                            _ => Answer::Deny,
                        };
                        if let Some(session) = sessions.get(&session_id) {
                            session.send(Op::Approve { call_id, answer });
                        }
                    }
                }
            }
            Some((session_id, event)) = events.recv() => {
                let Some(session) = sessions.get_mut(&session_id) else { continue };
                let update = |update: Value| {
                    let _ = out.send(session_update(&session_id, update));
                };
                match event {
                    Event::ItemStarted { item_id, item } => match item {
                        Item::ToolCall { name, subject, input, .. } => {
                            update(if session.announced.contains(&item_id) {
                                json!({"sessionUpdate": "tool_call_update",
                                    "toolCallId": item_id, "status": "in_progress"})
                            } else {
                                tool_call(&item_id, &name, &subject, &input, "in_progress")
                            });
                            session.running.insert(item_id, Live::default());
                        }
                        Item::AgentMessage { .. } => { session.kinds.insert(item_id, "agent_message_chunk"); }
                        Item::Reasoning { .. } => { session.kinds.insert(item_id, "agent_thought_chunk"); }
                        Item::UserMessage { .. } => {}
                    },
                    Event::ItemDelta { item_id, delta } => {
                        if let Some(kind) = session.kinds.get(&item_id) {
                            update(json!({"sessionUpdate": kind, "content": {"type": "text", "text": delta}}));
                        } else if let Some(live) = session.running.get_mut(&item_id) {
                            keep_tail(&mut live.tail, &delta);
                            live.unsent = true;
                            if let Some(news) = live.due(&item_id, Instant::now()) {
                                update(news);
                            }
                        }
                    }
                    Event::ItemCompleted { item_id, item: Item::ToolCall { output: Some(output), is_error, .. } } => {
                        session.running.remove(&item_id);
                        let status = if is_error { "failed" } else { "completed" };
                        update(tool_output(&item_id, status, &output));
                    }
                    Event::ApprovalRequested { request } => {
                        update(tool_call(&request.call_id, &request.tool, &request.subject, &request.input, "pending"));
                        session.announced.insert(request.call_id.clone());
                        next_id += 1;
                        asking.insert(next_id, (session_id.clone(), request.call_id.clone()));
                        let _ = out.send(json!({"jsonrpc": "2.0", "id": next_id, "method": "session/request_permission",
                            "params": {"sessionId": session_id, "toolCall": {"toolCallId": request.call_id},
                                "options": [
                                    {"optionId": "allow-once", "name": "Allow once", "kind": "allow_once"},
                                    {"optionId": "allow-always", "name": "Allow for this session", "kind": "allow_always"},
                                    {"optionId": "reject-once", "name": "Deny", "kind": "reject_once"}
                                ]}}));
                    }
                    // ACP v1 has no way to ask the user a free question here.
                    Event::Question { call_id, .. } => session.send(Op::Answer { call_id, text: None }),
                    Event::TurnCompleted { stop, .. } => {
                        if let Some(id) = session.prompt.take() {
                            reply(&out, id, json!({"stopReason": stop_reason(&stop, session.cancelled)}));
                        }
                    }
                    Event::Error { message } | Event::Notice { message } => eprintln!("odin: {message}"),
                    _ => {}
                }
            }
            Some(()) = servers.next() => {}
            // Output held back by the rate limit goes out even when the
            // command then falls silent.
            _ = flush.tick(), if sessions.values().any(|s| s.running.values().any(|l| l.unsent)) => {
                let now = Instant::now();
                for (session_id, session) in &mut sessions {
                    for (item_id, live) in &mut session.running {
                        if let Some(news) = live.due(item_id, now) {
                            let _ = out.send(session_update(session_id, news));
                        }
                    }
                }
            }
        }
    }
    // Stdin closed: stop every turn, end every session (SessionEnd hooks).
    for session in sessions.values_mut() {
        session.send(Op::Interrupt);
        session.ops = None;
    }
    drop(events_tx);
    while servers.next().await.is_some() {}
}

/// One session's engine server; its events go out tagged with its id.
async fn run_session(
    setup: Setup,
    ops: mpsc::UnboundedReceiver<Op>,
    session_id: String,
    tagged: mpsc::UnboundedSender<(String, Event)>,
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
    let model = engine.provider().model().to_owned();
    let new_thread = thread_maker(cwd, model, data, secret_vars, sandbox, proxy);
    let (events_tx, mut events) = mpsc::unbounded_channel();
    let forward = async move {
        while let Some(event) = events.recv().await {
            let _ = tagged.send((session_id.clone(), event));
        }
    };
    tokio::join!(
        odin_core::serve(&engine, thread, new_thread, ops, events_tx),
        forward
    );
}

/// The next JSON message on stdin; `None` at the end.
async fn next(lines: &mut Lines) -> Option<Value> {
    loop {
        let line = crate::lossy_line(lines.next_segment().await.ok()??);
        if line.trim().is_empty() {
            continue;
        }
        match serde_json::from_str(&line) {
            Ok(value) => return Some(value),
            Err(error) => eprintln!("odin acp: bad message: {error}"),
        }
    }
}

fn reply(out: &Out, id: Value, result: Value) {
    let _ = out.send(json!({"jsonrpc": "2.0", "id": id, "result": result}));
}

fn fail(out: &Out, id: Value, code: i64, message: &str) {
    let _ =
        out.send(json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}}));
}

/// An Odin session id: no path characters, so it names a log in the data
/// folder and nothing else.
fn plain_id(id: &str) -> bool {
    !id.is_empty() && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
}

/// A logged item as the `session/update` that replays it.
fn replayed(index: usize, item: &Item) -> Value {
    let chunk = |kind: &str, text: &str| json!({"sessionUpdate": kind, "content": {"type": "text", "text": text}});
    match item {
        Item::UserMessage { text } => chunk("user_message_chunk", text),
        Item::AgentMessage { text } => chunk("agent_message_chunk", text),
        Item::Reasoning { text } => chunk("agent_thought_chunk", text),
        Item::ToolCall {
            name,
            subject,
            input,
            output,
            is_error,
        } => {
            let status = if *is_error || output.is_none() {
                "failed"
            } else {
                "completed"
            };
            let mut call = tool_call(&format!("loaded-{index}"), name, subject, input, status);
            if let Some(output) = output {
                call["content"] =
                    json!([{"type": "content", "content": {"type": "text", "text": output}}]);
            }
            call
        }
    }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn live_output_keeps_its_tail_on_a_character_boundary() {
        let mut output = String::new();
        keep_tail(&mut output, "é");
        keep_tail(&mut output, &"x".repeat(LIVE_OUTPUT - 1));
        assert_eq!(output, "x".repeat(LIVE_OUTPUT - 1));
        keep_tail(&mut output, "end");
        assert!(output.len() <= LIVE_OUTPUT && output.ends_with("xend"));
    }
}
