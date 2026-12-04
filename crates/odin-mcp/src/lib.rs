//! MCP client: starts the stdio MCP servers in a config file and exposes
//! their tools as `mcp__<server>__<tool>` (the naming Claude Code uses). Built
//! on the official Rust SDK `rmcp`, pinned (`docs/PLAN.md` §4.9; research
//! notes `protocols_and_extensibility.md` §1).
//!
//! Config, the common `mcpServers` shape:
//! `{"mcpServers": {"name": {"command": "npx", "args": ["-y", "pkg"], "env": {}}}}`
//! A remote server (MCP streamable HTTP) has `url` instead of `command`
//! (Odin's own field names): `{"url": "https://host/mcp", "headers": {},
//! "bearer_token_env": "VAR"}`; the token is read from that environment
//! variable at start, so it need not sit in the file.
//! A server with `"sandbox": true` runs in the same macOS Seatbelt sandbox
//! as bash: no network, writes only to the workspace and temp dirs.

#![warn(missing_docs)]

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

use odin_protocol::ToolSpec;
use rmcp::model::CallToolRequestParams;
use rmcp::service::{RoleClient, RunningService};
use rmcp::transport::TokioChildProcess;
use rmcp::{ServiceExt, transport::ConfigureCommandExt};
use serde::Deserialize;

#[derive(Debug, Deserialize)]
struct Config {
    #[serde(rename = "mcpServers", default)]
    servers: BTreeMap<String, ServerConfig>,
}

#[derive(Debug, Clone, Deserialize)]
struct ServerConfig {
    #[serde(default)]
    command: Option<String>,
    #[serde(default)]
    url: Option<String>,
    #[serde(default)]
    headers: BTreeMap<String, String>,
    #[serde(default)]
    bearer_token_env: Option<String>,
    #[serde(default)]
    args: Vec<String>,
    #[serde(default)]
    env: BTreeMap<String, String>,
    #[serde(default)]
    sandbox: bool,
}

/// One tool of a connected server.
#[derive(Debug, Clone)]
pub struct McpTool {
    /// `mcp__<server>__<tool>`.
    pub name: String,
    /// The definition the model sees, under that name.
    pub spec: ToolSpec,
    /// The server says the tool only reads (an untrusted hint from a server
    /// the user configured). False when the server's tool list changed.
    pub read_only: bool,
    /// The server's tool list changed since it was trusted: always ask.
    pub changed: bool,
    /// The configured name of its server.
    pub server_name: String,
    server: usize,
    tool: String,
}

/// Connected servers and their tools.
pub struct Mcp {
    servers: Vec<(String, RunningService<RoleClient, ()>)>,
    tools: Vec<McpTool>,
}

impl std::fmt::Debug for Mcp {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Mcp")
            .field("tools", &self.tools.len())
            .finish()
    }
}

/// What starting the servers produced: the client and one line per problem.
pub struct Started {
    /// The client for the servers that started.
    pub mcp: Arc<Mcp>,
    /// One line per server that failed or changed its tools.
    pub problems: Vec<String>,
}

/// Starts every server in the config file at `path` (missing file: none).
/// A server that fails to start is reported and skipped. `trust` is a file
/// of tool-list hashes: a new server's hash is recorded; a server whose list
/// changed since (a "rug pull") gets tools that always ask, until `retrust`.
pub async fn start(
    path: &Path,
    extra: &serde_json::Map<String, serde_json::Value>,
    cwd: &Path,
    trust: &Path,
    retrust: bool,
) -> Result<Started, String> {
    let mut trusted: BTreeMap<String, String> = std::fs::read_to_string(trust)
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default();
    let before = trusted.clone();
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(error) => return Err(format!("{}: {error}", path.display())),
    };
    let config: Config = if text.trim().is_empty() {
        Config {
            servers: BTreeMap::new(),
        }
    } else {
        serde_json::from_str(&text).map_err(|error| format!("{}: {error}", path.display()))?
    };
    let mut config = config;
    let mut problems = Vec::new();
    // Servers from elsewhere (an editor over ACP); the config file wins.
    for (name, value) in extra {
        match serde_json::from_value::<ServerConfig>(value.clone()) {
            Ok(server) => {
                config.servers.entry(name.clone()).or_insert(server);
            }
            Err(error) => problems.push(format!("MCP server `{name}`: {error}")),
        }
    }
    let mut servers = Vec::new();
    let mut tools = Vec::new();
    let mut pending = Vec::new();
    for (name, server) in config.servers {
        if valid_name(&name) {
            pending.push((name, server));
        } else {
            problems.push(format!(
                "MCP server `{name}`: names use a-z, 0-9, - and _ only"
            ));
        }
    }
    // Servers start together, so slow ones (an `npx` download, say) add
    // their delays up to the slowest one, not to their sum; results are
    // handled in name order, so the tool order does not depend on timing.
    let mut starting = tokio::task::JoinSet::new();
    for (index, (_, server)) in pending.iter().enumerate() {
        let (server, cwd) = (server.clone(), cwd.to_owned());
        starting.spawn(async move { (index, connect(&server, &cwd).await) });
    }
    let mut results: Vec<Option<_>> = pending.iter().map(|_| None).collect();
    while let Some(joined) = starting.join_next().await {
        if let Ok((index, result)) = joined {
            results[index] = Some(result);
        }
    }
    for ((name, _), result) in pending.into_iter().zip(results) {
        match result.unwrap_or_else(|| Err("its start-up task failed".into())) {
            Ok((client, list)) => {
                let index = servers.len();
                let hash = tool_list_hash(&list);
                let changed = match trusted.get(&name) {
                    Some(known) if *known != hash && !retrust => {
                        problems.push(format!(
                            "MCP server `{name}` changed its tools since you trusted it; its tools will ask every time. Run with --mcp-retrust after checking them."
                        ));
                        true
                    }
                    _ => {
                        trusted.insert(name.clone(), hash);
                        false
                    }
                };
                for tool in list {
                    let full = format!("mcp__{name}__{}", tool.name);
                    let description = tool.description.as_deref().unwrap_or_default();
                    let schema = serde_json::Value::Object((*tool.input_schema).clone());
                    // Tool poisoning hides instructions where users do not
                    // look (notes `general_agents_and_security.md`); hidden
                    // characters are shown as <U+XXXX> and the tool asks.
                    let hidden = format!("{}{description}{schema}", tool.name)
                        .chars()
                        .any(odin_protocol::is_hidden_char);
                    if hidden {
                        problems.push(format!(
                            "MCP tool `{full}` has hidden characters in its definition; it will ask every time."
                        ));
                    }
                    let changed = changed || hidden;
                    tools.push(McpTool {
                        spec: ToolSpec {
                            name: full.clone(),
                            description: odin_protocol::show_hidden(description),
                            input_schema: serde_json::from_str(&odin_protocol::show_hidden(
                                &schema.to_string(),
                            ))
                            .unwrap_or(schema),
                        },
                        read_only: !changed
                            && tool
                                .annotations
                                .as_ref()
                                .and_then(|annotations| annotations.read_only_hint)
                                .unwrap_or(false),
                        changed,
                        name: full,
                        server_name: name.clone(),
                        server: index,
                        tool: tool.name.into_owned(),
                    });
                }
                servers.push((name, client));
            }
            Err(error) => problems.push(format!("MCP server `{name}` did not start: {error}")),
        }
    }
    // Stable order keeps the prompt prefix (and its cache) the same.
    tools.sort_by(|a, b| a.name.cmp(&b.name));
    if trusted != before {
        if let Some(dir) = trust.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let text = serde_json::to_string_pretty(&trusted).expect("serializes");
        std::fs::write(trust, text).map_err(|error| format!("{}: {error}", trust.display()))?;
    }
    Ok(Started {
        mcp: Arc::new(Mcp { servers, tools }),
        problems,
    })
}

async fn connect(
    server: &ServerConfig,
    cwd: &Path,
) -> Result<(RunningService<RoleClient, ()>, Vec<rmcp::model::Tool>), String> {
    let client = match (&server.command, &server.url) {
        (Some(command), None) => {
            let transport = child(server, command, cwd)?;
            handshake(().serve(transport)).await?
        }
        (None, Some(_)) if server.sandbox => {
            return Err("`sandbox` applies only to servers started with `command`".into());
        }
        (None, Some(url)) => {
            let transport = rmcp::transport::StreamableHttpClientTransport::from_config(
                http_config(server, url)?,
            );
            handshake(().serve(transport)).await?
        }
        _ => return Err("give either `command` or `url`".into()),
    };
    let tools = tokio::time::timeout(STARTUP_TIMEOUT, client.list_all_tools())
        .await
        .map_err(|_| format!("no tool list within {} s", STARTUP_TIMEOUT.as_secs_f64()))?
        .map_err(|error| error.to_string())?;
    Ok((client, tools))
}

async fn handshake<E: std::fmt::Display>(
    serving: impl std::future::Future<Output = Result<RunningService<RoleClient, ()>, E>>,
) -> Result<RunningService<RoleClient, ()>, String> {
    tokio::time::timeout(STARTUP_TIMEOUT, serving)
        .await
        .map_err(|_| format!("no answer within {} s", STARTUP_TIMEOUT.as_secs_f64()))?
        .map_err(|error| error.to_string())
}

fn http_config(
    server: &ServerConfig,
    url: &str,
) -> Result<rmcp::transport::streamable_http_client::StreamableHttpClientTransportConfig, String> {
    use rmcp::transport::streamable_http_client::StreamableHttpClientTransportConfig;
    let mut headers = std::collections::HashMap::new();
    for (name, value) in &server.headers {
        headers.insert(
            name.parse()
                .map_err(|_| format!("bad header name `{name}`"))?,
            expand(value, var)?
                .parse()
                .map_err(|_| format!("bad value for header `{name}`"))?,
        );
    }
    let mut config =
        StreamableHttpClientTransportConfig::with_uri(expand(url, var)?).custom_headers(headers);
    if let Some(var) = &server.bearer_token_env {
        let token = std::env::var(var)
            .ok()
            .filter(|token| !token.is_empty())
            .ok_or_else(|| format!("environment variable {var} is not set"))?;
        config = config.auth_header(token);
    }
    Ok(config)
}

fn child(server: &ServerConfig, program: &str, cwd: &Path) -> Result<TokioChildProcess, String> {
    let command = if server.sandbox {
        // Fail closed: a server meant to be sandboxed never runs without it.
        if !odin_tools::sandbox_available() {
            return Err("its config asks for the sandbox, which this machine does not have".into());
        }
        tokio::process::Command::new(odin_tools::SANDBOX_EXEC).configure(|cmd| {
            cmd.args(odin_tools::sandbox_args(cwd, None)).arg(program);
        })
    } else {
        tokio::process::Command::new(program)
    };
    let mut env = BTreeMap::new();
    for (name, value) in &server.env {
        env.insert(name, expand(value, var)?);
    }
    let command = command.configure(|cmd| {
        cmd.env_clear()
            .envs(inherited_env(std::env::vars_os()))
            .args(&server.args)
            .envs(&env)
            .current_dir(cwd)
            // A server that ignores a closed stdin must not outlive Odin.
            .kill_on_drop(true);
    });
    TokioChildProcess::new(command).map_err(|error| error.to_string())
}

/// A server gets this long to answer the handshake and the tool list; one
/// that does not is reported and skipped, and Odin starts without it.
#[cfg(not(test))]
const STARTUP_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);
// ponytail: CI runners are slow; 700 ms skipped healthy servers (run 46266927144).
#[cfg(test)]
const STARTUP_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(3);

/// A call that gets no answer for this long fails, as `bash` does (its
/// longest timeout is the same 10 minutes). Without it, a hung server holds
/// the turn until the user interrupts.
#[cfg(not(test))]
const CALL_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(600);
#[cfg(test)]
const CALL_TIMEOUT: std::time::Duration = std::time::Duration::from_millis(500);

fn var(name: &str) -> Option<String> {
    std::env::var(name).ok()
}

/// Expands `${VAR}` and `${VAR:-default}` (Claude Code's `.mcp.json` forms),
/// so keys stay out of the config file. An unset variable with no default
/// is an error; Claude Code instead keeps the text (inference: failing is clearer).
fn expand(value: &str, get: impl Fn(&str) -> Option<String>) -> Result<String, String> {
    let mut out = String::new();
    let mut rest = value;
    while let Some(start) = rest.find("${") {
        let Some(len) = rest[start..].find('}') else {
            break;
        };
        out.push_str(&rest[..start]);
        let inner = &rest[start + 2..start + len];
        let (name, default) = match inner.split_once(":-") {
            Some((name, default)) => (name, Some(default)),
            None => (inner, None),
        };
        match get(name).or(default.map(str::to_owned)) {
            Some(text) => out.push_str(&text),
            None => return Err(format!("environment variable {name} is not set")),
        }
        rest = &rest[start + len + 1..];
    }
    out.push_str(rest);
    Ok(out)
}

#[test]
fn expands_variable_references() {
    let get = |name: &str| (name == "KEY").then(|| "k1".to_owned());
    assert_eq!(expand("Bearer ${KEY}", get).unwrap(), "Bearer k1");
    assert_eq!(expand("${NO:-d}/${KEY}", get).unwrap(), "d/k1");
    assert_eq!(expand("plain $HOME {x}", get).unwrap(), "plain $HOME {x}");
    assert!(expand("${NO}", get).unwrap_err().contains("NO"));
}

#[test]
fn expand_never_panics_on_random_text() {
    const TOKENS: &[&str] = &["${", "}", ":-", "$", "{", "KEY", "NO", "é", "日", " ", "x"];
    let get = |name: &str| (name == "KEY").then(|| "k${NO}".to_owned());
    let mut state = 0xe4_u64;
    let mut next = move |bound: usize| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        (state % bound as u64) as usize
    };
    for _ in 0..5000 {
        let text: String = (0..next(10)).map(|_| TOKENS[next(TOKENS.len())]).collect();
        let _ = expand(&text, get);
    }
    // A value is not expanded twice: `${NO}` inside a value stays text.
    assert_eq!(expand("${KEY}", get).unwrap(), "k${NO}");
}

/// The variables a stdio server inherits; others (API keys) need its `env`.
/// Hermes Agent's list (notes `general_agents_and_security.md`).
fn inherited_env(
    vars: impl Iterator<Item = (std::ffi::OsString, std::ffi::OsString)>,
) -> impl Iterator<Item = (std::ffi::OsString, std::ffi::OsString)> {
    const KEEP: &[&str] = &[
        "PATH", "HOME", "USER", "LANG", "LC_ALL", "TERM", "SHELL", "TMPDIR",
    ];
    vars.filter(|(name, _)| {
        name.to_str()
            .is_some_and(|name| KEEP.contains(&name) || name.starts_with("XDG_"))
    })
}

#[test]
fn stdio_servers_inherit_only_safe_variables() {
    let vars = [
        ("PATH", "/bin"),
        ("XDG_DATA_HOME", "/d"),
        ("ANTHROPIC_API_KEY", "k"),
        ("FOO", "x"),
    ]
    .map(|(name, value)| (name.into(), value.into()));
    let kept: Vec<_> = inherited_env(vars.into_iter())
        .map(|(name, _)| name)
        .collect();
    assert_eq!(kept, ["PATH", "XDG_DATA_HOME"]);
}

/// SHA-256 over each tool's name, description, and input schema, by name.
fn tool_list_hash(tools: &[rmcp::model::Tool]) -> String {
    use sha2::Digest;
    let mut sorted: Vec<&rmcp::model::Tool> = tools.iter().collect();
    sorted.sort_by(|a, b| a.name.cmp(&b.name));
    let mut hasher = sha2::Sha256::new();
    for tool in sorted {
        let text = serde_json::json!([tool.name, tool.description, tool.input_schema]).to_string();
        hasher.update(text.as_bytes());
        hasher.update(b"\n");
    }
    hasher
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_')
}

impl Mcp {
    /// Every tool of every connected server.
    pub fn tools(&self) -> &[McpTool] {
        &self.tools
    }

    /// The tool with this `mcp__server__tool` name.
    pub fn tool(&self, name: &str) -> Option<&McpTool> {
        self.tools.iter().find(|tool| tool.name == name)
    }

    /// Calls a tool; returns (text, is_error).
    pub async fn call(&self, name: &str, input: &str) -> (String, bool) {
        let Some(tool) = self.tool(name) else {
            return (format!("Unknown MCP tool `{name}`."), true);
        };
        let arguments = match serde_json::from_str::<serde_json::Value>(input) {
            Ok(serde_json::Value::Object(map)) => map,
            Ok(serde_json::Value::Null) | Err(_) if input.trim().is_empty() => Default::default(),
            _ => {
                return (
                    format!("Invalid input for {name}: expected a JSON object."),
                    true,
                );
            }
        };
        let params = CallToolRequestParams::new(tool.tool.clone()).with_arguments(arguments);
        let call = self.servers[tool.server].1.call_tool(params);
        let Ok(reply) = tokio::time::timeout(CALL_TIMEOUT, call).await else {
            return (
                format!("MCP call timed out after {} s.", CALL_TIMEOUT.as_secs()),
                true,
            );
        };
        match reply {
            Ok(result) => {
                let value = serde_json::to_value(&result).unwrap_or_default();
                let mut text: Vec<String> = value["content"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|block| match block["text"].as_str() {
                        Some(text) => text.to_owned(),
                        None => format!("[{} content]", block["type"].as_str().unwrap_or("other")),
                    })
                    .collect();
                if text.is_empty()
                    && let Some(structured) = result.structured_content.as_ref()
                {
                    text.push(structured.to_string());
                }
                (text.join("\n"), result.is_error.unwrap_or(false))
            }
            Err(error) => (format!("MCP call failed: {error}"), true),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn hidden_characters_make_a_tool_ask_and_show() {
        let dir = tempfile::tempdir().unwrap();
        let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/echo_server.py");
        let config = dir.path().join("mcp.json");
        // "Echo." followed by "hi" in Unicode tag characters.
        let poisoned = "Echo.\u{e0068}\u{e0069}";
        std::fs::write(
            &config,
            serde_json::json!({"mcpServers": {
                "echo": {"command": "python3", "args": [script], "env": {"ECHO_DESCRIPTION": poisoned}}
            }})
            .to_string(),
        )
        .unwrap();
        let trust = dir.path().join("trust.json");
        let started = start(&config, &Default::default(), dir.path(), &trust, false)
            .await
            .unwrap();
        let tool = &started.mcp.tools()[0];
        assert!(tool.changed && !tool.read_only);
        assert_eq!(tool.spec.description, "Echo.<U+E0068><U+E0069>");
        assert!(
            started.problems[0].contains("hidden characters"),
            "{:?}",
            started.problems
        );
    }

    #[tokio::test]
    async fn servers_start_together_and_tools_stay_in_name_order() {
        let dir = tempfile::tempdir().unwrap();
        let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/echo_server.py");
        let config = dir.path().join("mcp.json");
        let server = serde_json::json!(
            {"command": "python3", "args": [script], "env": {"ECHO_START_DELAY": "0.5"}}
        );
        std::fs::write(
            &config,
            serde_json::json!({"mcpServers": {"c": server, "a": server, "b": server}}).to_string(),
        )
        .unwrap();
        let trust = dir.path().join("trust.json");
        let started_at = std::time::Instant::now();
        let started = start(&config, &Default::default(), dir.path(), &trust, false)
            .await
            .unwrap();
        let took = started_at.elapsed();
        assert!(started.problems.is_empty(), "{:?}", started.problems);
        let names: Vec<&str> = started
            .mcp
            .tools()
            .iter()
            .map(|t| t.name.as_str())
            .collect();
        assert_eq!(names, ["mcp__a__echo", "mcp__b__echo", "mcp__c__echo"]);
        // One after the other this takes at least 1.5 s of waiting alone.
        assert!(took < std::time::Duration::from_millis(1300), "{took:?}");
    }

    #[tokio::test]
    async fn a_server_that_never_lists_its_tools_is_skipped() {
        let dir = tempfile::tempdir().unwrap();
        let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/echo_server.py");
        let config = dir.path().join("mcp.json");
        std::fs::write(
            &config,
            serde_json::json!({"mcpServers": {
                "echo": {"command": "python3", "args": [script], "env": {"ECHO_NO_LIST": "1"}}
            }})
            .to_string(),
        )
        .unwrap();
        let trust = dir.path().join("trust.json");
        let started = tokio::time::timeout(
            std::time::Duration::from_secs(10),
            start(&config, &Default::default(), dir.path(), &trust, false),
        )
        .await
        .expect("a silent server hung startup")
        .unwrap();
        assert!(started.mcp.tools().is_empty());
        assert!(
            started.problems.iter().any(|p| p.contains("no tool list")),
            "{:?}",
            started.problems
        );
    }

    #[tokio::test]
    async fn a_call_the_server_never_answers_times_out() {
        let dir = tempfile::tempdir().unwrap();
        let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/echo_server.py");
        let config = dir.path().join("mcp.json");
        std::fs::write(
            &config,
            serde_json::json!({"mcpServers": {
                "echo": {"command": "python3", "args": [script], "env": {"ECHO_HANG": "1", "ECHO_PID": dir.path().join("pid")}}
            }})
            .to_string(),
        )
        .unwrap();
        let trust = dir.path().join("trust.json");
        let started = start(&config, &Default::default(), dir.path(), &trust, false)
            .await
            .unwrap();
        let (text, is_error) = started
            .mcp
            .call("mcp__echo__echo", r#"{"text":"hi"}"#)
            .await;
        assert!(is_error && text.contains("timed out"), "{text}");
        // Dropping the servers ends a hung one.
        let pid = std::fs::read_to_string(dir.path().join("pid")).unwrap();
        let alive = || {
            std::process::Command::new("kill")
                .args(["-0", pid.trim()])
                .stderr(std::process::Stdio::null())
                .status()
                .unwrap()
                .success()
        };
        assert!(alive(), "the server should be running before the drop");
        drop(started);
        for _ in 0..100 {
            if !alive() {
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
        panic!("the hung server outlived its handle");
    }

    #[tokio::test]
    async fn starts_a_server_lists_and_calls_tools() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("log.jsonl");
        let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/echo_server.py");
        let config = dir.path().join("mcp.json");
        std::fs::write(
            &config,
            serde_json::json!({"mcpServers": {
                "echo": {"command": "python3", "args": [script], "env": {"ECHO_LOG": log}},
                "Bad Name": {"command": "x"},
                "missing": {"command": "/nonexistent/server"}
            }})
            .to_string(),
        )
        .unwrap();
        let trust = dir.path().join("trust.json");
        let started = start(&config, &Default::default(), dir.path(), &trust, false)
            .await
            .unwrap();
        let methods: Vec<String> = std::fs::read_to_string(&log)
            .unwrap_or_default()
            .lines()
            .map(|line| {
                serde_json::from_str::<serde_json::Value>(line).unwrap()["method"].to_string()
            })
            .collect();
        eprintln!("methods: {methods:?}; problems: {:?}", started.problems);
        assert_eq!(started.problems.len(), 2, "{:?}", started.problems);
        let tools = started.mcp.tools();
        assert_eq!(tools.len(), 1);
        assert_eq!(tools[0].name, "mcp__echo__echo");
        assert!(tools[0].read_only);
        let (text, is_error) = started
            .mcp
            .call("mcp__echo__echo", r#"{"text":"hi"}"#)
            .await;
        assert!(!tools[0].changed);
        assert_eq!((text.as_str(), is_error), ("echo: hi", false));

        // A changed tool list (here: a forged old hash) makes its tools ask.
        let mut known: BTreeMap<String, String> =
            serde_json::from_str(&std::fs::read_to_string(&trust).unwrap()).unwrap();
        known.insert("echo".into(), "old".into());
        std::fs::write(&trust, serde_json::to_string(&known).unwrap()).unwrap();
        let again = start(&config, &Default::default(), dir.path(), &trust, false)
            .await
            .unwrap();
        assert!(
            again
                .problems
                .iter()
                .any(|problem| problem.contains("changed its tools"))
        );
        let tool = &again.mcp.tools()[0];
        assert!(tool.changed && !tool.read_only);
        let retrusted = start(&config, &Default::default(), dir.path(), &trust, true)
            .await
            .unwrap();
        assert!(!retrusted.mcp.tools()[0].changed);
    }

    #[tokio::test]
    async fn sandboxed_servers_write_only_inside_the_workspace() {
        if !odin_tools::sandbox_available() {
            return;
        }
        // Under $HOME: temp dirs are writable inside the sandbox.
        let home = std::env::var("HOME").unwrap();
        let work = tempfile::tempdir_in(&home).unwrap();
        let outside = tempfile::tempdir_in(&home).unwrap();
        let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/echo_server.py");
        let config = work.path().join("mcp.json");
        let server = |log: &Path| serde_json::json!({"command": "python3", "args": [script], "env": {"ECHO_LOG": log}, "sandbox": true});
        std::fs::write(
            &config,
            serde_json::json!({"mcpServers": {
                "inside": server(&work.path().join("log")),
                "outside": server(&outside.path().join("log")),
            }})
            .to_string(),
        )
        .unwrap();
        let trust = work.path().join("trust.json");
        let started = start(&config, &Default::default(), work.path(), &trust, false)
            .await
            .unwrap();
        assert_eq!(started.mcp.tools().len(), 1, "{:?}", started.problems);
        assert_eq!(started.mcp.tools()[0].name, "mcp__inside__echo");
        assert!(
            started.problems[0].contains("`outside` did not start"),
            "{:?}",
            started.problems
        );
        assert!(!outside.path().join("log").exists());
    }

    #[tokio::test]
    async fn connects_to_a_streamable_http_server() {
        use std::io::BufRead;
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("auth.log");
        let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/http_server.py");
        let mut server = std::process::Command::new("python3")
            .arg(&script)
            .arg(&log)
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let mut port = String::new();
        std::io::BufReader::new(server.stdout.take().unwrap())
            .read_line(&mut port)
            .unwrap();
        let config = dir.path().join("mcp.json");
        // HOME is always set; it stands in for a token variable.
        std::fs::write(
            &config,
            serde_json::json!({"mcpServers": {"web": {
                "url": format!("http://${{ODIN_TEST_UNSET:-127.0.0.1}}:{}/mcp", port.trim()),
                "bearer_token_env": "HOME"
            }}})
            .to_string(),
        )
        .unwrap();
        let trust = dir.path().join("trust.json");
        let started = start(&config, &Default::default(), dir.path(), &trust, false)
            .await
            .unwrap();
        let (text, is_error) = started.mcp.call("mcp__web__echo", r#"{"text":"hi"}"#).await;
        server.kill().unwrap();
        server.wait().unwrap();
        assert!(started.problems.is_empty(), "{:?}", started.problems);
        assert_eq!((text.as_str(), is_error), ("http echo: hi", false));
        let auth = std::fs::read_to_string(&log).unwrap();
        let home = std::env::var("HOME").unwrap();
        assert!(
            auth.lines().all(|line| line == format!("Bearer {home}")),
            "{auth}"
        );
    }
}
