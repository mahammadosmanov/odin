//! End-to-end: `odin exec` against a local fake Anthropic server over real
//! HTTP. No API key and no network beyond 127.0.0.1.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::os::unix::fs::PermissionsExt;
use std::process::Command;
use std::sync::{Arc, Mutex};

/// The odin binary, blind to the user's own config (hooks, MCP servers).
fn odin() -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_odin"));
    command.env("XDG_CONFIG_HOME", "/nonexistent");
    command
}

/// Builds one SSE response from (kind, payload) blocks.
fn message(blocks: &[(&str, serde_json::Value)], stop: &str) -> String {
    let mut events = vec![serde_json::json!({"type": "message_start", "message": {
        "id": "msg", "type": "message", "role": "assistant", "model": "claude-opus-5-5",
        "content": [], "stop_reason": null, "stop_sequence": null,
        "usage": {"input_tokens": 100, "cache_creation_input_tokens": 10, "cache_read_input_tokens": 50, "output_tokens": 1}}})];
    for (index, (kind, payload)) in blocks.iter().enumerate() {
        let (start, deltas) = match *kind {
            "text" => (
                serde_json::json!({"type": "text", "text": ""}),
                vec![serde_json::json!({"type": "text_delta", "text": payload})],
            ),
            "thinking" => (
                serde_json::json!({"type": "thinking", "thinking": "", "signature": ""}),
                vec![
                    serde_json::json!({"type": "thinking_delta", "thinking": payload}),
                    serde_json::json!({"type": "signature_delta", "signature": "sig"}),
                ],
            ),
            // A block given whole, with its input (if any) streamed.
            "block" => (
                payload["start"].clone(),
                payload
                    .get("input")
                    .map(|input| serde_json::json!({"type": "input_json_delta", "partial_json": input.to_string()}))
                    .into_iter()
                    .collect(),
            ),
            _ => (
                serde_json::json!({"type": "tool_use", "id": payload["id"], "name": payload["name"], "input": {}}),
                vec![
                    serde_json::json!({"type": "input_json_delta", "partial_json": payload["input"].to_string()}),
                ],
            ),
        };
        events.push(serde_json::json!({"type": "content_block_start", "index": index, "content_block": start}));
        for delta in deltas {
            events.push(
                serde_json::json!({"type": "content_block_delta", "index": index, "delta": delta}),
            );
        }
        events.push(serde_json::json!({"type": "content_block_stop", "index": index}));
    }
    events.push(serde_json::json!({"type": "message_delta", "delta": {"stop_reason": stop, "stop_sequence": null}, "usage": {"output_tokens": 20}}));
    events.push(serde_json::json!({"type": "message_stop"}));
    events
        .iter()
        .map(|event| {
            format!(
                "event: {}\ndata: {event}\n\n",
                event["type"].as_str().unwrap()
            )
        })
        .collect()
}

/// Serves `responses` in order on a free port; returns the base URL and the
/// request bodies received.
fn serve(responses: Vec<String>) -> (String, Arc<Mutex<Vec<String>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let bodies = Arc::new(Mutex::new(Vec::new()));
    let seen = Arc::clone(&bodies);
    std::thread::spawn(move || {
        for (stream, response) in listener.incoming().zip(responses) {
            let mut stream = stream.unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut length = 0;
            let mut key_ok = false;
            let mut beta = String::new();
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                let lower = line.to_ascii_lowercase();
                if let Some(value) = lower.strip_prefix("anthropic-beta:") {
                    beta = format!("BETA:{}\n", value.trim());
                }
                if let Some(value) = lower.strip_prefix("content-length:") {
                    length = value.trim().parse().unwrap();
                }
                key_ok |= lower.trim() == "x-api-key: fake-key"
                    || lower.trim() == "authorization: bearer fake-key";
                if line == "\r\n" {
                    break;
                }
            }
            let mut body = vec![0; length];
            reader.read_exact(&mut body).unwrap();
            seen.lock()
                .unwrap()
                .push(beta + &String::from_utf8(body).unwrap());
            let status = if key_ok { "200 OK" } else { "401 Unauthorized" };
            write!(
                stream,
                "HTTP/1.1 {status}\r\ncontent-type: text/event-stream\r\nconnection: close\r\n\r\n{response}"
            )
            .unwrap();
        }
    });
    (url, bodies)
}

#[test]
fn exec_runs_a_tool_loop_over_http() {
    let work = tempfile::tempdir().unwrap();
    std::fs::write(work.path().join("hello.txt"), "hello from odin\n").unwrap();
    let (url, bodies) = serve(vec![
        message(
            &[
                ("thinking", "I should read the file.".into()),
                ("text", "Reading it.".into()),
                (
                    "tool",
                    serde_json::json!({"id": "toolu_1", "name": "read", "input": {"path": "hello.txt"}}),
                ),
            ],
            "tool_use",
        ),
        message(&[("text", "It says hello from odin.".into())], "end_turn"),
    ]);

    let output = odin()
        .args([
            "exec",
            "--provider",
            "anthropic",
            "--base-url",
            &url,
            "--no-log",
            "-C",
        ])
        .arg(work.path())
        .arg("What does hello.txt say?")
        .env("ANTHROPIC_API_KEY", "fake-key")
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success(),
        "stdout:\n{stdout}\nstderr:\n{stderr}"
    );
    assert_eq!(stdout, "Reading it.\nIt says hello from odin.\n");
    assert!(stderr.contains("› read hello.txt"), "{stderr}");
    assert!(
        stderr.contains("input 220 · cached 100 · output 40"),
        "{stderr}"
    );

    let bodies = bodies.lock().unwrap();
    assert_eq!(bodies.len(), 2);
    // The first request is a byte prefix of the second (prompt cache).
    let cut = bodies[0].rfind("],\"thinking\"").unwrap();
    assert!(bodies[1].starts_with(&bodies[0][..cut]));
    let second: serde_json::Value = serde_json::from_str(&bodies[1]).unwrap();
    assert_eq!(second["messages"][1]["content"][0]["type"], "thinking");
    assert_eq!(
        second["messages"][2]["content"][0]["content"],
        "     1\thello from odin\n"
    );
}

#[test]
fn exec_refuses_unapproved_shell_commands_and_reports_json() {
    let work = tempfile::tempdir().unwrap();
    let (url, bodies) = serve(vec![
        message(
            &[(
                "tool",
                serde_json::json!({"id": "toolu_1", "name": "bash", "input": {"command": "touch made-by-odin"}}),
            )],
            "tool_use",
        ),
        message(&[("text", "Could not run it.".into())], "end_turn"),
    ]);
    let output = odin()
        .args([
            "exec",
            "--json",
            "--sandbox",
            "off",
            "--provider",
            "anthropic",
            "--base-url",
            &url,
            "--no-log",
            "-C",
        ])
        .arg(work.path())
        .arg("make a file")
        .env("ANTHROPIC_API_KEY", "fake-key")
        .output()
        .unwrap();
    assert!(output.status.success());
    assert!(!work.path().join("made-by-odin").exists());
    let events: Vec<serde_json::Value> = String::from_utf8_lossy(&output.stdout)
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(events.first().unwrap()["event"], "turn_started");
    assert_eq!(events.last().unwrap()["event"], "turn_completed");
    let result = &serde_json::from_str::<serde_json::Value>(&bodies.lock().unwrap()[1]).unwrap()["messages"]
        [2]["content"][0];
    assert_eq!(result["is_error"], true);
    assert!(
        result["content"]
            .as_str()
            .unwrap()
            .contains("did not allow")
    );
}

#[test]
fn settings_file_rules_apply_to_every_run() {
    let work = tempfile::tempdir().unwrap();
    let config = tempfile::tempdir().unwrap();
    std::fs::create_dir(config.path().join("odin")).unwrap();
    std::fs::write(
        config.path().join("odin/settings.json"),
        r#"{"deny": ["bash(touch*)"]}"#,
    )
    .unwrap();
    let (url, bodies) = serve(vec![
        message(
            &[(
                "tool",
                serde_json::json!({"id": "toolu_1", "name": "bash", "input": {"command": "touch made-by-odin"}}),
            )],
            "tool_use",
        ),
        message(&[("text", "Denied.".into())], "end_turn"),
    ]);
    let output = odin()
        .env("XDG_CONFIG_HOME", config.path())
        .args([
            "exec",
            "--mode",
            "full",
            "--sandbox",
            "off",
            "--provider",
            "anthropic",
            "--base-url",
            &url,
            "--no-log",
            "-C",
        ])
        .arg(work.path())
        .arg("make a file")
        .env("ANTHROPIC_API_KEY", "fake-key")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(!work.path().join("made-by-odin").exists());
    assert!(bodies.lock().unwrap()[1].contains("is_error"));

    std::fs::write(config.path().join("odin/settings.json"), r#"{"alow": []}"#).unwrap();
    let output = odin()
        .env("XDG_CONFIG_HOME", config.path())
        .args(["exec", "--no-log", "hi"])
        .env("ANTHROPIC_API_KEY", "fake-key")
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("unknown field `alow`"));
}

#[test]
fn bad_key_fails_cleanly() {
    let (url, _) = serve(vec![String::new()]);
    let output = odin()
        .args([
            "exec",
            "--provider",
            "anthropic",
            "--base-url",
            &url,
            "--no-log",
            "hi",
        ])
        .env("ANTHROPIC_API_KEY", "wrong")
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&output.stderr).contains("HTTP 401"));
}

#[test]
fn continue_picks_the_latest_session_in_this_directory() {
    let data = tempfile::tempdir().unwrap();
    let here = tempfile::tempdir().unwrap();
    let elsewhere = tempfile::tempdir().unwrap();
    let (url, bodies) = serve(vec![
        message(&[("text", "first answer".into())], "end_turn"),
        message(&[("text", "second answer".into())], "end_turn"),
    ]);
    let run = |dir: &std::path::Path, extra: &[&str], prompt: &str| {
        odin()
            .args(["exec", "--provider", "anthropic", "--base-url", &url, "-C"])
            .arg(dir)
            .args(extra)
            .arg(prompt)
            .env("ANTHROPIC_API_KEY", "fake-key")
            .env("XDG_DATA_HOME", data.path())
            .output()
            .unwrap()
    };
    assert!(run(here.path(), &[], "first question").status.success());
    let none = run(elsewhere.path(), &["--continue"], "x");
    assert_eq!(none.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&none.stderr).contains("no session to continue"));
    let second = run(here.path(), &["--continue"], "second question");
    assert!(
        second.status.success(),
        "{}",
        String::from_utf8_lossy(&second.stderr)
    );
    let body: serde_json::Value = serde_json::from_str(&bodies.lock().unwrap()[1]).unwrap();
    let messages = body["messages"].as_array().unwrap();
    assert_eq!(messages.len(), 3);
    assert_eq!(messages[1]["content"][0]["text"], "first answer");
    assert_eq!(messages[2]["content"][0]["text"], "second question");
}

#[test]
fn sandboxed_commands_run_without_asking_and_stay_inside() {
    if !odin_tools::sandbox_available() {
        return; // Needs sandbox-exec (macOS) or bwrap (Linux).
    }
    let home = std::env::var("HOME").unwrap();
    let work = tempfile::tempdir_in(&home).unwrap();
    let outside = tempfile::tempdir_in(&home).unwrap();
    let escape = outside.path().join("escape.txt");
    let command = format!(
        "touch made && echo token=$ODIN_TEST_TOKEN && echo x > {}",
        escape.display()
    );
    let (url, bodies) = serve(vec![
        message(
            &[(
                "tool",
                serde_json::json!({"id": "toolu_1", "name": "bash", "input": {"command": command}}),
            )],
            "tool_use",
        ),
        message(&[("text", "Done.".into())], "end_turn"),
    ]);
    let output = odin()
        .args([
            "exec",
            "--provider",
            "anthropic",
            "--base-url",
            &url,
            "--no-log",
            "--sandbox",
            "on",
            "-C",
        ])
        .arg(work.path())
        .arg("make files")
        .env("ANTHROPIC_API_KEY", "fake-key")
        .env("ODIN_TEST_TOKEN", "planted-secret")
        .output()
        .unwrap();
    assert!(output.status.success());
    assert!(work.path().join("made").exists(), "ran without approval");
    assert!(!escape.exists(), "the sandbox blocked the write outside");
    let body: serde_json::Value = serde_json::from_str(&bodies.lock().unwrap()[1]).unwrap();
    let result = body["messages"][2]["content"][0]["content"]
        .as_str()
        .unwrap();
    assert!(
        (result.contains("Operation not permitted") || result.contains("Read-only file system"))
            && result.contains("outside_sandbox"),
        "{result}"
    );
    assert!(
        result.contains("token=\n"),
        "secret-named variables are removed: {result}"
    );
    assert!(!body.to_string().contains("planted-secret"));
}

#[test]
fn eval_reports_pass_rates() {
    let tasks = tempfile::tempdir().unwrap();
    let task = tasks.path().join("make-done");
    std::fs::create_dir_all(task.join("repo")).unwrap();
    std::fs::write(task.join("repo/readme.txt"), "start\n").unwrap();
    std::fs::write(
        task.join("task.json"),
        r#"{"prompt": "Create done.txt", "check": "test -f done.txt && test -f readme.txt"}"#,
    )
    .unwrap();
    let (url, _) = serve(vec![
        message(
            &[(
                "tool",
                serde_json::json!({"id": "toolu_1", "name": "write", "input": {"path": "done.txt", "content": "ok"}}),
            )],
            "tool_use",
        ),
        message(&[("text", "Created.".into())], "end_turn"),
        message(&[("text", "I will not.".into())], "end_turn"),
    ]);
    let data = tempfile::tempdir().unwrap();
    let output = odin()
        .args([
            "eval",
            "-k",
            "2",
            "--provider",
            "anthropic",
            "--base-url",
            &url,
        ])
        .arg(tasks.path())
        .env("ANTHROPIC_API_KEY", "fake-key")
        .env("XDG_DATA_HOME", data.path())
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(3), "{stdout}\n{stderr}");
    // Replaying the passing trial's session repeats it with no model server.
    let session = stderr
        .lines()
        .find(|line| line.starts_with("make-done #1"))
        .and_then(|line| line.split("session ").nth(1))
        .map(|id| id.trim_end_matches(')').to_owned())
        .expect("trial line names its session");
    let replay = odin()
        .args(["eval", "-k", "1", "--replay", &session, "--no-log"])
        .arg(tasks.path())
        .env("XDG_DATA_HOME", data.path())
        .env_remove("ANTHROPIC_API_KEY")
        .output()
        .unwrap();
    let replayed = String::from_utf8_lossy(&replay.stderr);
    assert!(
        replay.status.success() && replayed.contains("make-done #1: pass"),
        "{replayed}"
    );
    assert!(
        stderr.contains("make-done #1: pass") && stderr.contains("make-done #2: FAIL"),
        "{stderr}"
    );
    assert!(
        stdout.contains("1 tasks × 2 trials: pass@1 50% · pass@2 100% · pass^2 0%"),
        "{stdout}"
    );
}

#[test]
fn mcp_tools_reach_the_model_and_run() {
    let work = tempfile::tempdir().unwrap();
    let script =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../odin-mcp/tests/echo_server.py");
    let config = work.path().join("mcp.json");
    std::fs::write(
        &config,
        serde_json::json!({"mcpServers": {"echo": {"command": "python3", "args": [script]}}})
            .to_string(),
    )
    .unwrap();
    let (url, bodies) = serve(vec![
        message(
            &[(
                "tool",
                serde_json::json!({"id": "toolu_1", "name": "mcp__echo__echo", "input": {"text": "hi"}}),
            )],
            "tool_use",
        ),
        message(&[("text", "It echoed.".into())], "end_turn"),
    ]);
    let output = odin()
        .args([
            "exec",
            "--provider",
            "anthropic",
            "--base-url",
            &url,
            "--no-log",
            "--mcp",
        ])
        .arg(&config)
        .arg("-C")
        .arg(work.path())
        .arg("echo hi")
        .env("ANTHROPIC_API_KEY", "fake-key")
        .env("XDG_DATA_HOME", work.path())
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let bodies = bodies.lock().unwrap();
    let first: serde_json::Value = serde_json::from_str(&bodies[0]).unwrap();
    let names: Vec<&str> = first["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tool| tool["name"].as_str().unwrap())
        .collect();
    assert!(names.contains(&"mcp__echo__echo"), "{names:?}");
    let second: serde_json::Value = serde_json::from_str(&bodies[1]).unwrap();
    // readOnlyHint lets it run without asking, even though exec cannot ask.
    assert_eq!(second["messages"][2]["content"][0]["content"], "echo: hi");
}

#[test]
fn mcp_deny_rules_block_calls_in_full_mode() {
    let work = tempfile::tempdir().unwrap();
    let script =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../odin-mcp/tests/echo_server.py");
    let config = work.path().join("mcp.json");
    std::fs::write(
        &config,
        serde_json::json!({"mcpServers": {"echo": {"command": "python3", "args": [script]}}})
            .to_string(),
    )
    .unwrap();
    let (url, bodies) = serve(vec![
        message(
            &[(
                "tool",
                serde_json::json!({"id": "toolu_1", "name": "mcp__echo__echo", "input": {"text": "hi"}}),
            )],
            "tool_use",
        ),
        message(&[("text", "It echoed.".into())], "end_turn"),
    ]);
    let output = odin()
        .args([
            "exec",
            "--provider",
            "anthropic",
            "--base-url",
            &url,
            "--no-log",
            "--mode",
            "full",
            "--deny",
            "mcp__echo",
            "--mcp",
        ])
        .arg(&config)
        .arg("-C")
        .arg(work.path())
        .arg("echo hi")
        .env("ANTHROPIC_API_KEY", "fake-key")
        .env("XDG_DATA_HOME", work.path())
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let bodies = bodies.lock().unwrap();
    let first: serde_json::Value = serde_json::from_str(&bodies[0]).unwrap();
    assert!(
        !first["tools"].to_string().contains("mcp__echo__echo"),
        "a denied tool is not offered"
    );
    let second: serde_json::Value = serde_json::from_str(&bodies[1]).unwrap();
    // readOnlyHint lets it run without asking, even though exec cannot ask.
    let result = second["messages"][2]["content"][0]["content"].to_string();
    assert!(
        result.contains("blocked by deny rule `mcp__echo`"),
        "{result}"
    );
}

#[test]
fn web_tools_are_offered_and_paused_turns_resume() {
    let (url, bodies) = serve(vec![
        message(
            &[
                (
                    "block",
                    serde_json::json!({"start": {"type": "server_tool_use", "id": "srvtoolu_1", "name": "web_search", "input": {}}, "input": {"query": "odin"}}),
                ),
                (
                    "block",
                    serde_json::json!({"start": {"type": "web_search_tool_result", "tool_use_id": "srvtoolu_1", "content": []}}),
                ),
            ],
            "pause_turn",
        ),
        message(&[("text", "Nothing found.".into())], "end_turn"),
    ]);
    let output = odin()
        .args([
            "exec",
            "--provider",
            "anthropic",
            "--base-url",
            &url,
            "--no-log",
            "--web",
            "search",
        ])
        .env("ANTHROPIC_API_KEY", "fake-key")
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success() && stdout.contains("Nothing found."),
        "{stdout}"
    );
    let bodies = bodies.lock().unwrap();
    let first: serde_json::Value = serde_json::from_str(&bodies[0]).unwrap();
    let tools = first["tools"].to_string();
    assert!(
        tools.contains(r#"{"type":"web_search_20260209","name":"web_search"}"#),
        "{tools}"
    );
    // The resume sends the paused turn back, with no new user message.
    let second: serde_json::Value = serde_json::from_str(&bodies[1]).unwrap();
    let last = second["messages"].as_array().unwrap().last().unwrap();
    assert_eq!(last["role"], "assistant");
    assert_eq!(
        last["content"][0]["input"],
        serde_json::json!({"query": "odin"})
    );
    assert_eq!(last["content"][1]["type"], "web_search_tool_result");
}

#[test]
fn serve_speaks_the_protocol_over_stdio() {
    let (url, _) = serve(vec![message(
        &[("text", "Hello there.".into())],
        "end_turn",
    )]);
    let work = tempfile::tempdir().unwrap();
    let mut child = odin()
        .args([
            "serve",
            "--provider",
            "anthropic",
            "--base-url",
            &url,
            "--no-log",
            "-C",
        ])
        .arg(work.path())
        .env("ANTHROPIC_API_KEY", "fake-key")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
    let mut next = |kind: &str| -> serde_json::Value {
        loop {
            let line = lines.next().expect("an event").unwrap();
            let event: serde_json::Value = serde_json::from_str(&line).unwrap();
            if event["event"] == kind {
                return event;
            }
        }
    };
    next("thread_started");
    writeln!(stdin, r#"{{"op": "send", "text": "hi"}}"#).unwrap();
    let done = next("turn_completed");
    assert_eq!(done["stop"], "end_turn");
    writeln!(stdin, "not json").unwrap();
    assert!(
        next("error")["message"]
            .as_str()
            .unwrap()
            .starts_with("bad op")
    );
    drop(stdin);
    assert!(child.wait().unwrap().success());
}

#[test]
fn acp_agent_runs_a_prompt_turn_with_a_permission_request() {
    let (url, bodies) = serve(vec![
        message(
            &[(
                "tool",
                serde_json::json!({"id": "toolu_1", "name": "write", "input": {"path": "made.txt", "content": "ok"}}),
            )],
            "tool_use",
        ),
        message(&[("text", "Made it.".into())], "end_turn"),
    ]);
    let work = tempfile::tempdir().unwrap();
    let cwd = work.path().canonicalize().unwrap();
    let mut child = odin()
        .args([
            "acp",
            "--provider",
            "anthropic",
            "--base-url",
            &url,
            "--no-log",
            "--mode",
            "ask",
            "--sandbox",
            "off",
        ])
        .env("ANTHROPIC_API_KEY", "fake-key")
        .env("XDG_DATA_HOME", work.path())
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
    let mut seen: Vec<serde_json::Value> = Vec::new();
    let mut until = |done: &dyn Fn(&serde_json::Value) -> bool| -> serde_json::Value {
        loop {
            let line = lines.next().expect("a message").unwrap();
            let message: serde_json::Value = serde_json::from_str(&line).unwrap();
            seen.push(message.clone());
            if done(&message) {
                return message;
            }
        }
    };
    let mut send = |value: serde_json::Value| writeln!(stdin, "{value}").unwrap();
    send(
        serde_json::json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": 1, "clientCapabilities": {}}}),
    );
    let init = until(&|m| m["id"] == 1);
    assert_eq!(init["result"]["protocolVersion"], 1);
    // The editor's MCP server joins the session (ACP stdio server shape).
    let echo =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../odin-mcp/tests/echo_server.py");
    send(
        serde_json::json!({"jsonrpc": "2.0", "id": 2, "method": "session/new", "params": {"cwd": cwd,
        "mcpServers": [{"name": "Echo Tools", "command": "python3", "args": [echo], "env": []}]}}),
    );
    let session = until(&|m| m["id"] == 2)["result"]["sessionId"].clone();
    send(
        serde_json::json!({"jsonrpc": "2.0", "id": 3, "method": "session/prompt",
        "params": {"sessionId": session, "prompt": [{"type": "text", "text": "make a file"}]}}),
    );
    let ask = until(&|m| m["method"] == "session/request_permission");
    assert_eq!(ask["params"]["toolCall"]["toolCallId"], "toolu_1");
    send(
        serde_json::json!({"jsonrpc": "2.0", "id": ask["id"], "result": {"outcome": {"outcome": "selected", "optionId": "allow-once"}}}),
    );
    let done = until(&|m| m["id"] == 3);
    assert_eq!(done["result"]["stopReason"], "end_turn");
    let updates: Vec<&str> = seen
        .iter()
        .filter_map(|m| m["params"]["update"]["sessionUpdate"].as_str())
        .collect();
    assert!(
        updates.contains(&"tool_call") && updates.contains(&"tool_call_update"),
        "{updates:?}"
    );
    assert!(updates.contains(&"agent_message_chunk"), "{updates:?}");
    assert_eq!(std::fs::read_to_string(cwd.join("made.txt")).unwrap(), "ok");
    let first: serde_json::Value = serde_json::from_str(&bodies.lock().unwrap()[0]).unwrap();
    assert!(
        first["tools"].to_string().contains("mcp__echo-tools__echo"),
        "editor MCP tools are offered"
    );
    drop(stdin);
    assert!(child.wait().unwrap().success());
}

#[test]
fn acp_streams_the_output_of_a_running_command() {
    let (url, _) = serve(vec![
        message(
            &[(
                "tool",
                serde_json::json!({"id": "toolu_1", "name": "bash",
                    "input": {"command": "echo first; sleep 0.5; \
                        for i in $(seq 1 200); do echo $i; sleep 0.005; done; \
                        echo last; sleep 0.5"}}),
            )],
            "tool_use",
        ),
        message(&[("text", "Ran it.".into())], "end_turn"),
    ]);
    let work = tempfile::tempdir().unwrap();
    let cwd = work.path().canonicalize().unwrap();
    let mut child = odin()
        .args(["acp", "--provider", "anthropic", "--base-url", &url])
        .args(["--no-log", "--mode", "full", "--sandbox", "off"])
        .env("ANTHROPIC_API_KEY", "fake-key")
        .env("XDG_DATA_HOME", work.path())
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
    let mut next = || -> serde_json::Value {
        serde_json::from_str(&lines.next().expect("a message").unwrap()).unwrap()
    };
    writeln!(stdin, "{}", serde_json::json!({"jsonrpc": "2.0", "id": 1, "method": "session/new", "params": {"cwd": cwd, "mcpServers": []}})).unwrap();
    let session = loop {
        let message = next();
        if message["id"] == 1 {
            break message["result"]["sessionId"].clone();
        }
    };
    writeln!(
        stdin,
        "{}",
        serde_json::json!({"jsonrpc": "2.0", "id": 2, "method": "session/prompt",
        "params": {"sessionId": session, "prompt": [{"type": "text", "text": "run it"}]}})
    )
    .unwrap();
    let started = std::time::Instant::now();
    let mut outputs = Vec::new();
    loop {
        let message = next();
        if message["id"] == 2 {
            break;
        }
        let update = &message["params"]["update"];
        if let Some(text) = update["content"][0]["content"]["text"].as_str() {
            outputs.push((
                update["status"].as_str().unwrap().to_owned(),
                text.to_owned(),
            ));
        }
    }
    assert_eq!(
        outputs[0],
        ("in_progress".into(), "first\n".into()),
        "{outputs:?}"
    );
    let (status, text) = outputs.last().unwrap();
    assert!(
        status == "completed" && text.ends_with("200\nlast\n"),
        "{status}: {text}"
    );
    // 200 quick lines become at most one update per 100 ms (a slow machine
    // takes longer, so the bound follows the time), and the last text before
    // the silence still arrives while the command runs.
    let live = &outputs[..outputs.len() - 1];
    let most = started.elapsed().as_millis() / 100 + 3;
    assert!(
        (live.len() as u128) <= most,
        "{} live updates, at most {most}",
        live.len()
    );
    assert!(live.last().unwrap().1.ends_with("200\nlast\n"), "{live:?}");
    drop(stdin);
    assert!(child.wait().unwrap().success());
}

/// `session/load` replays a logged session, then continues it.
#[test]
fn acp_loads_a_logged_session() {
    let (url, bodies) = serve(vec![
        message(
            &[(
                "tool",
                serde_json::json!({"id": "toolu_1", "name": "bash", "input": {"command": "echo from-tool"}}),
            )],
            "tool_use",
        ),
        message(&[("text", "First answer.".into())], "end_turn"),
        message(&[("text", "Second answer.".into())], "end_turn"),
    ]);
    let work = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    let cwd = work.path().canonicalize().unwrap();
    for args in [
        &["init", "-q"][..],
        &["commit", "-q", "--allow-empty", "-m", "start"][..],
    ] {
        let done = Command::new("git")
            .args(["-c", "user.name=t", "-c", "user.email=t@example.com", "-C"])
            .arg(&cwd)
            .args(args)
            .status()
            .unwrap();
        assert!(done.success(), "git {args:?}");
    }
    let start = |extra: &[&str]| {
        let mut child = odin()
            .args(["acp", "--provider", "anthropic", "--base-url", &url])
            .args(["--mode", "full", "--sandbox", "off"])
            .args(extra)
            .env("ANTHROPIC_API_KEY", "fake-key")
            .env("XDG_DATA_HOME", data.path())
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let stdin = child.stdin.take().unwrap();
        let lines = BufReader::new(child.stdout.take().unwrap()).lines();
        (child, stdin, lines)
    };
    // Sends one request; returns the updates before its answer, and the answer.
    let ask = |stdin: &mut std::process::ChildStdin,
               lines: &mut std::io::Lines<BufReader<std::process::ChildStdout>>,
               id: u64,
               method: &str,
               params: serde_json::Value| {
        writeln!(
            stdin,
            "{}",
            serde_json::json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params})
        )
        .unwrap();
        let mut updates = Vec::new();
        loop {
            let message: serde_json::Value =
                serde_json::from_str(&lines.next().expect("a message").unwrap()).unwrap();
            if message["id"] == id {
                return (updates, message);
            }
            updates.push(message["params"]["update"].clone());
        }
    };
    let prompt = |session: &serde_json::Value, text: &str| serde_json::json!({"sessionId": session, "prompt": [{"type": "text", "text": text}]});
    let (mut child, mut stdin, mut lines) = start(&[]);
    let (_, new) = ask(
        &mut stdin,
        &mut lines,
        1,
        "session/new",
        serde_json::json!({"cwd": cwd, "mcpServers": []}),
    );
    let session = new["result"]["sessionId"].clone();
    ask(
        &mut stdin,
        &mut lines,
        2,
        "session/prompt",
        prompt(&session, "first question"),
    );
    drop(stdin);
    assert!(child.wait().unwrap().success());

    // Loading reopens the logged folder, also under `--worktree`.
    let (mut child, mut stdin, mut lines) = start(&["--worktree"]);
    let (_, init) = ask(
        &mut stdin,
        &mut lines,
        1,
        "initialize",
        serde_json::json!({"protocolVersion": 1}),
    );
    assert_eq!(init["result"]["agentCapabilities"]["loadSession"], true);
    let load = |id: &serde_json::Value, dir: &std::path::Path| serde_json::json!({"sessionId": id, "cwd": dir, "mcpServers": []});
    let (_, escape) = ask(
        &mut stdin,
        &mut lines,
        2,
        "session/load",
        load(&serde_json::json!("../x.jsonl"), &cwd),
    );
    assert_eq!(escape["error"]["code"], -32602, "{escape}");
    let (_, elsewhere) = ask(
        &mut stdin,
        &mut lines,
        3,
        "session/load",
        load(&session, data.path()),
    );
    assert_eq!(elsewhere["error"]["code"], -32602, "{elsewhere}");
    let (replay, loaded) = ask(
        &mut stdin,
        &mut lines,
        4,
        "session/load",
        load(&session, &cwd),
    );
    assert_eq!(loaded["result"], serde_json::json!({}), "{loaded}");
    assert!(
        !data.path().join("odin/worktrees").exists(),
        "no unused worktree"
    );
    let kinds: Vec<&str> = replay
        .iter()
        .map(|u| u["sessionUpdate"].as_str().unwrap())
        .collect();
    assert_eq!(
        kinds,
        ["user_message_chunk", "tool_call", "agent_message_chunk"],
        "{replay:?}"
    );
    assert_eq!(replay[0]["content"]["text"], "first question");
    assert_eq!(replay[1]["status"], "completed");
    assert_eq!(replay[1]["content"][0]["content"]["text"], "from-tool\n");
    let (_, done) = ask(
        &mut stdin,
        &mut lines,
        5,
        "session/prompt",
        prompt(&session, "second question"),
    );
    assert_eq!(done["result"]["stopReason"], "end_turn");
    let bodies = bodies.lock().unwrap();
    assert!(bodies[2].contains("First answer.") && bodies[2].contains("second question"));
    drop(stdin);
    assert!(child.wait().unwrap().success());
}

#[test]
fn schema_describes_ops_and_events() {
    let output = odin().arg("schema").output().unwrap();
    assert!(output.status.success());
    let schema: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let text = schema.to_string();
    assert_eq!(schema["op"]["title"], "Op");
    assert!(text.contains(r#""const":"send""#) && text.contains(r#""const":"turn_completed""#));
}

#[test]
fn acp_agent_serves_several_sessions() {
    let (url, _) = serve(vec![
        message(&[("text", "From A.".into())], "end_turn"),
        message(&[("text", "From B.".into())], "end_turn"),
    ]);
    let work = tempfile::tempdir().unwrap();
    let cwd = work.path().canonicalize().unwrap();
    let mut child = odin()
        .args([
            "acp",
            "--provider",
            "anthropic",
            "--base-url",
            &url,
            "--no-log",
        ])
        .env("ANTHROPIC_API_KEY", "fake-key")
        .env("XDG_DATA_HOME", work.path())
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
    let mut answer = |id: u64| -> serde_json::Value {
        loop {
            let message: serde_json::Value =
                serde_json::from_str(&lines.next().unwrap().unwrap()).unwrap();
            if message["id"] == id {
                return message;
            }
        }
    };
    let mut ids = Vec::new();
    for id in [1, 2] {
        writeln!(stdin, "{}", serde_json::json!({"jsonrpc": "2.0", "id": id, "method": "session/new", "params": {"cwd": cwd, "mcpServers": []}})).unwrap();
        ids.push(
            answer(id)["result"]["sessionId"]
                .as_str()
                .unwrap()
                .to_owned(),
        );
    }
    assert_ne!(ids[0], ids[1]);
    for (id, session) in [(3, &ids[0]), (4, &ids[1])] {
        writeln!(
            stdin,
            "{}",
            serde_json::json!({"jsonrpc": "2.0", "id": id, "method": "session/prompt",
            "params": {"sessionId": session, "prompt": [{"type": "text", "text": "hi"}]}})
        )
        .unwrap();
        assert_eq!(answer(id)["result"]["stopReason"], "end_turn");
    }
    writeln!(
        stdin,
        "{}",
        serde_json::json!({"jsonrpc": "2.0", "id": 5, "method": "session/prompt",
        "params": {"sessionId": "nope", "prompt": []}})
    )
    .unwrap();
    assert_eq!(answer(5)["error"]["code"], -32002);
    drop(stdin);
    assert!(child.wait().unwrap().success());
}

/// Broken JSON-RPC from an editor never stops the agent: each bad line is
/// skipped or answered with an error, and a valid request still works.
#[test]
fn acp_agent_survives_malformed_input() {
    let work = tempfile::tempdir().unwrap();
    let mut child = odin()
        .args([
            "acp",
            "--provider",
            "anthropic",
            "--base-url",
            "http://127.0.0.1:9",
            "--no-log",
        ])
        .env("ANTHROPIC_API_KEY", "fake-key")
        .env("XDG_DATA_HOME", work.path())
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    for line in [
        "not json",
        "{",
        "[]",
        "null",
        "42",
        "\"text\"",
        "{}",
        r#"{"jsonrpc": "2.0"}"#,
        r#"{"jsonrpc": "2.0", "id": 10, "method": 7}"#,
        r#"{"jsonrpc": "2.0", "id": 11, "method": "no/such"}"#,
        r#"{"jsonrpc": "2.0", "id": 12, "method": "session/new"}"#,
        r#"{"jsonrpc": "2.0", "id": 13, "method": "session/new", "params": {"cwd": 5}}"#,
        r#"{"jsonrpc": "2.0", "id": 14, "method": "session/prompt", "params": {"sessionId": [], "prompt": "x"}}"#,
        r#"{"jsonrpc": "2.0", "id": {"a": 1}, "method": "initialize"}"#,
        r#"{"jsonrpc": "2.0", "id": 15, "method": "session/cancel", "params": null}"#,
        r#"{"jsonrpc": "2.0", "result": {}, "id": 99}"#,
        "\u{1F600}\u{200B}",
    ] {
        writeln!(stdin, "{line}").unwrap();
    }
    // Not UTF-8 at all.
    stdin.write_all(b"\xff\xfe{\"id\": 2}\r\n").unwrap();
    writeln!(
        stdin,
        "{}",
        serde_json::json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": 1}})
    )
    .unwrap();
    let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
    let answer = loop {
        let Some(Ok(line)) = lines.next() else {
            panic!("the agent stopped before answering");
        };
        let message: serde_json::Value = serde_json::from_str(&line).unwrap();
        if message["id"] == 1 {
            break message;
        }
    };
    assert_eq!(answer["result"]["protocolVersion"], 1, "{answer}");
    drop(stdin);
    assert!(child.wait().unwrap().success());
}

/// `odin serve` answers bad lines (including invalid UTF-8) with an error
/// event and keeps the session.
#[test]
fn serve_survives_malformed_ops() {
    let work = tempfile::tempdir().unwrap();
    let mut child = odin()
        .args([
            "serve",
            "--provider",
            "anthropic",
            "--base-url",
            "http://127.0.0.1:9",
            "--no-log",
            "-C",
        ])
        .arg(work.path())
        .env("ANTHROPIC_API_KEY", "fake-key")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    stdin
        .write_all(b"not json\n\xff\xfe\n{\"op\": 5}\n{}\n")
        .unwrap();
    writeln!(stdin, r#"{{"op": "set_mode", "mode": "read-only"}}"#).unwrap();
    let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
    let mut errors = 0;
    loop {
        let Some(Ok(line)) = lines.next() else {
            panic!("the session ended early ({errors} errors seen)");
        };
        let event: serde_json::Value = serde_json::from_str(&line).unwrap();
        if event["event"] == "error" {
            errors += 1;
        }
        if event["event"] == "mode_changed" && event["mode"] == "read-only" {
            break;
        }
    }
    assert_eq!(errors, 4);
    drop(stdin);
    let _ = child.wait();
}

/// M7 exit criterion: parallel runs finish without conflicts.
#[test]
fn parallel_worktree_runs_do_not_conflict() {
    let repo = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    let git = |args: &[&str]| {
        let output = Command::new("git")
            .args(["-c", "user.name=t", "-c", "user.email=t@example.com", "-C"])
            .arg(repo.path())
            .args(args)
            .output()
            .unwrap();
        assert!(output.status.success(), "git {args:?}");
        String::from_utf8_lossy(&output.stdout).into_owned()
    };
    git(&["init", "-q"]);
    std::fs::write(repo.path().join("shared.txt"), "start\n").unwrap();
    git(&["add", "."]);
    git(&["commit", "-q", "-m", "start"]);
    // Four runs at once, each rewriting the same file.
    let runs: Vec<_> = (0..4)
        .map(|run| {
            let (url, _) = serve(vec![
                message(
                    &[(
                        "tool",
                        serde_json::json!({"id": "toolu_1", "name": "bash",
                            "input": {"command": format!("sleep 0.2; echo run{run} > shared.txt")}}),
                    )],
                    "tool_use",
                ),
                message(&[("text", "Done.".into())], "end_turn"),
            ]);
            odin()
                .args(["exec", "--provider", "anthropic", "--base-url", &url])
                .args(["--no-log", "--mode", "full", "--sandbox", "off", "--worktree", "-C"])
                .arg(repo.path())
                .arg("rewrite the file")
                .env("ANTHROPIC_API_KEY", "fake-key")
                .env("XDG_DATA_HOME", data.path())
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::piped())
                .spawn()
                .unwrap()
        })
        .collect();
    let mut seen = std::collections::BTreeSet::new();
    for (run, child) in runs.into_iter().enumerate() {
        let output = child.wait_with_output().unwrap();
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "run {run}: {stderr}");
        let worktree = stderr
            .lines()
            .find_map(|line| line.strip_prefix("odin: working in worktree "))
            .and_then(|rest| rest.split(" (branch ").next())
            .expect("names the worktree");
        let text = std::fs::read_to_string(std::path::Path::new(worktree).join("shared.txt"));
        assert_eq!(text.unwrap(), format!("run{run}\n"));
        assert!(seen.insert(worktree.to_owned()), "a worktree was shared");
    }
    assert_eq!(
        std::fs::read_to_string(repo.path().join("shared.txt")).unwrap(),
        "start\n"
    );
    assert_eq!(git(&["branch", "--list", "odin/*"]).lines().count(), 4);
}

#[test]
fn worktree_runs_keep_the_checkout_untouched() {
    let repo = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    let git = |args: &[&str]| {
        let status = Command::new("git")
            .args(["-c", "user.name=t", "-c", "user.email=t@example.com", "-C"])
            .arg(repo.path())
            .args(args)
            .output()
            .unwrap()
            .status;
        assert!(status.success(), "git {args:?}");
    };
    git(&["init", "-q"]);
    std::fs::write(repo.path().join("readme.txt"), "hi\n").unwrap();
    git(&["add", "."]);
    git(&["commit", "-q", "-m", "start"]);
    let (url, _) = serve(vec![
        message(
            &[(
                "tool",
                serde_json::json!({"id": "toolu_1", "name": "write", "input": {"path": "made.txt", "content": "ok"}}),
            )],
            "tool_use",
        ),
        message(&[("text", "Done.".into())], "end_turn"),
    ]);
    let output = odin()
        .args([
            "exec",
            "--provider",
            "anthropic",
            "--base-url",
            &url,
            "--no-log",
            "--mode",
            "full",
            "--worktree",
            "-C",
        ])
        .arg(repo.path())
        .arg("make a file")
        .env("ANTHROPIC_API_KEY", "fake-key")
        .env("XDG_DATA_HOME", data.path())
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{stderr}");
    let worktree = stderr
        .lines()
        .find_map(|line| line.strip_prefix("odin: working in worktree "))
        .and_then(|rest| rest.split(" (branch ").next())
        .expect("names the worktree");
    assert!(std::path::Path::new(worktree).join("made.txt").exists());
    assert!(
        !repo.path().join("made.txt").exists(),
        "the checkout is untouched"
    );
    assert!(std::path::Path::new(worktree).join("readme.txt").exists());
    let worktrees = |prune: bool| {
        let mut command = odin();
        command.arg("worktrees").env("XDG_DATA_HOME", data.path());
        if prune {
            command.arg("--prune");
        }
        String::from_utf8_lossy(&command.output().unwrap().stdout).into_owned()
    };
    // Uncommitted work is listed and never pruned.
    assert!(worktrees(false).contains("has uncommitted changes"));
    assert!(worktrees(true).contains("has uncommitted changes"));
    assert!(std::path::Path::new(worktree).join("made.txt").exists());
    // Git would silently delete ignored files and a detached HEAD's commits.
    let inside = |args: &[&str]| {
        let status = Command::new("git")
            .args(["-c", "user.name=t", "-c", "user.email=t@example.com", "-C"])
            .arg(worktree)
            .args(args)
            .output()
            .unwrap()
            .status;
        assert!(status.success(), "git {args:?}");
    };
    std::fs::rename(
        std::path::Path::new(worktree).join("made.txt"),
        std::path::Path::new(worktree).join("local.env"),
    )
    .unwrap();
    std::fs::write(repo.path().join(".git/info/exclude"), "local.env\n").unwrap();
    assert!(worktrees(true).contains("has ignored files"));
    std::fs::remove_file(std::path::Path::new(worktree).join("local.env")).unwrap();
    inside(&["checkout", "-q", "--detach"]);
    inside(&["commit", "-q", "--allow-empty", "-m", "only here"]);
    assert!(worktrees(true).contains("detached HEAD"));
    assert!(std::path::Path::new(worktree).exists());
    inside(&["checkout", "-q", "-"]);
    assert!(worktrees(true).contains("removed (branch odin/"));
    let branches = Command::new("git")
        .arg("-C")
        .arg(repo.path())
        .args(["branch", "--list", "odin/*"])
        .output()
        .unwrap();
    assert!(
        String::from_utf8_lossy(&branches.stdout).contains("odin/"),
        "branch kept"
    );
    assert!(!std::path::Path::new(worktree).exists());
    assert!(worktrees(false).contains("No worktrees."));
}

#[test]
fn long_task_runs_sessions_until_features_pass() {
    let repo = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    let git = |args: &[&str]| {
        let output = Command::new("git")
            .args(["-c", "user.name=t", "-c", "user.email=t@example.com", "-C"])
            .arg(repo.path())
            .args(args)
            .output()
            .unwrap();
        assert!(output.status.success(), "git {args:?}");
        String::from_utf8_lossy(&output.stdout).into_owned()
    };
    git(&["init", "-q"]);
    git(&["config", "user.name", "t"]);
    git(&["config", "user.email", "t@example.com"]);
    let init = odin()
        .args(["long-task", "init"])
        .current_dir(repo.path())
        .output()
        .unwrap();
    assert!(init.status.success());
    let features = r#"[{"id": "done", "description": "create done.txt", "passes": false}]"#;
    std::fs::write(repo.path().join("features.json"), features).unwrap();
    git(&["add", "-A"]);
    git(&["commit", "-q", "-m", "start"]);
    let passed = r#"[{"id": "done", "description": "create done.txt", "passes": true}]"#;
    let (url, bodies) = serve(vec![
        message(
            &[
                (
                    "tool",
                    serde_json::json!({"id": "t1", "name": "read", "input": {"path": "features.json"}}),
                ),
                (
                    "tool",
                    serde_json::json!({"id": "t2", "name": "write", "input": {"path": "done.txt", "content": "ok"}}),
                ),
                (
                    "tool",
                    serde_json::json!({"id": "t3", "name": "write", "input": {"path": "features.json", "content": passed}}),
                ),
            ],
            "tool_use",
        ),
        message(&[("text", "Feature done.".into())], "end_turn"),
    ]);
    let output = odin()
        .args([
            "long-task",
            "run",
            "--sessions",
            "3",
            "--provider",
            "anthropic",
            "--base-url",
            &url,
            "--no-log",
            "--mode",
            "full",
            "--sandbox",
            "off",
            "-C",
        ])
        .arg(repo.path())
        .env("ANTHROPIC_API_KEY", "fake-key")
        .env("XDG_DATA_HOME", data.path())
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{stderr}");
    assert!(stderr.contains("every feature passes"), "{stderr}");
    assert_eq!(
        bodies.lock().unwrap().len(),
        2,
        "one session, then the loop stopped"
    );
    assert!(git(&["log", "--oneline"]).contains("long-task: session 1"));
    assert!(repo.path().join("done.txt").exists());
}

#[test]
fn serve_socket_lets_two_clients_share_a_session() {
    use std::os::unix::net::UnixStream;
    let (url, _) = serve(vec![message(&[("text", "Shared.".into())], "end_turn")]);
    let work = tempfile::tempdir().unwrap();
    let socket = work.path().join("odin.sock");
    let mut child = odin()
        .args([
            "serve",
            "--provider",
            "anthropic",
            "--base-url",
            &url,
            "--no-log",
            "--socket",
        ])
        .arg(&socket)
        .arg("-C")
        .arg(work.path())
        .env("ANTHROPIC_API_KEY", "fake-key")
        .env("XDG_DATA_HOME", work.path())
        .spawn()
        .unwrap();
    let start = std::time::Instant::now();
    while !socket.exists() && start.elapsed().as_secs() < 10 {
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    assert_eq!(
        std::fs::metadata(&socket).unwrap().permissions().mode() & 0o777,
        0o600
    );
    let a = UnixStream::connect(&socket).unwrap();
    let b = UnixStream::connect(&socket).unwrap();
    // Give the server a moment to subscribe both clients.
    std::thread::sleep(std::time::Duration::from_millis(200));
    writeln!(&a, r#"{{"op": "send", "text": "hi"}}"#).unwrap();
    for client in [&a, &b] {
        let mut lines = BufReader::new(client).lines();
        let done = loop {
            let event: serde_json::Value =
                serde_json::from_str(&lines.next().unwrap().unwrap()).unwrap();
            if event["event"] == "turn_completed" {
                break event;
            }
        };
        assert_eq!(done["stop"], "end_turn");
    }
    // A client that attaches later first gets the session so far.
    let late = UnixStream::connect(&socket).unwrap();
    late.set_read_timeout(Some(std::time::Duration::from_secs(10)))
        .unwrap();
    let mut lines = BufReader::new(&late).lines();
    let first: serde_json::Value = serde_json::from_str(&lines.next().unwrap().unwrap()).unwrap();
    assert_eq!(first["event"], "thread_started");
    let answer = loop {
        let event: serde_json::Value =
            serde_json::from_str(&lines.next().unwrap().unwrap()).unwrap();
        if event["event"] == "item_completed" && event["item"]["kind"] == "agent_message" {
            break event;
        }
    };
    assert_eq!(answer["item"]["text"], "Shared.");
    Command::new("kill")
        .args(["-INT", &child.id().to_string()])
        .status()
        .unwrap();
    assert!(child.wait().unwrap().success());
    assert!(!socket.exists(), "the socket file is removed");
}

#[test]
fn websocket_clients_need_the_token() {
    let (url, _) = serve(vec![message(
        &[("text", "Over the web.".into())],
        "end_turn",
    )]);
    let work = tempfile::tempdir().unwrap();
    let mut child = odin()
        .args([
            "serve",
            "--provider",
            "anthropic",
            "--base-url",
            &url,
            "--no-log",
            "--websocket",
            "0",
            "-C",
        ])
        .arg(work.path())
        .env("ANTHROPIC_API_KEY", "fake-key")
        .env("XDG_DATA_HOME", work.path())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let mut stderr = BufReader::new(child.stderr.take().unwrap()).lines();
    let address = loop {
        let line = stderr.next().unwrap().unwrap();
        if let Some(rest) = line.strip_prefix("odin: websocket on ") {
            break rest.to_owned();
        }
    };
    // Keep reading the server's stderr: a closed pipe would break its logging.
    std::thread::spawn(move || stderr.for_each(drop));
    let (base, _) = address.split_once("/?token=").unwrap();
    assert!(tungstenite::connect(format!("{base}/?token=wrong")).is_err());
    assert!(tungstenite::connect(base.to_owned()).is_err());
    let (mut socket, _) = tungstenite::connect(address.as_str()).unwrap();
    socket
        .send(tungstenite::Message::text(
            r#"{"op": "send", "text": "hi"}"#,
        ))
        .unwrap();
    let done = loop {
        let message = socket.read().unwrap();
        let event: serde_json::Value = serde_json::from_str(message.to_text().unwrap()).unwrap();
        if event["event"] == "turn_completed" {
            break event;
        }
    };
    assert_eq!(done["stop"], "end_turn");
    Command::new("kill")
        .args(["-INT", &child.id().to_string()])
        .status()
        .unwrap();
    assert!(child.wait().unwrap().success());
}

/// One Responses API stream from (type, payload) events.
fn responses_stream(events: &[serde_json::Value]) -> String {
    events
        .iter()
        .map(|event| {
            format!(
                "event: {}\ndata: {event}\n\n",
                event["type"].as_str().unwrap()
            )
        })
        .collect()
}

#[test]
fn openai_responses_provider_runs_a_tool_loop() {
    let work = tempfile::tempdir().unwrap();
    std::fs::write(work.path().join("hello.txt"), "hi from responses\n").unwrap();
    let call = serde_json::json!({"type": "function_call", "id": "fc_1", "call_id": "call_1", "name": "read", "arguments": "{\"path\":\"hello.txt\"}"});
    let done = |n: u64| serde_json::json!({"type": "response.completed", "sequence_number": n, "response": {"status": "completed", "usage": {"input_tokens": 10, "output_tokens": 5, "input_tokens_details": {"cached_tokens": 0}}}});
    let (url, bodies) = serve(vec![
        responses_stream(&[
            serde_json::json!({"type": "response.output_item.added", "output_index": 0, "item": call, "sequence_number": 1}),
            serde_json::json!({"type": "response.output_item.done", "output_index": 0, "item": call, "sequence_number": 2}),
            done(3),
        ]),
        responses_stream(&[
            serde_json::json!({"type": "response.output_text.delta", "item_id": "m1", "output_index": 0, "content_index": 0, "delta": "It says hi.", "sequence_number": 1}),
            serde_json::json!({"type": "response.output_item.done", "output_index": 0, "item": {"id": "m1", "type": "message", "role": "assistant", "status": "completed", "content": [{"type": "output_text", "text": "It says hi."}]}, "sequence_number": 2}),
            done(3),
        ]),
    ]);
    let output = odin()
        .args([
            "exec",
            "--provider",
            "openai-responses",
            "--model",
            "gpt-test",
            "--base-url",
            &url,
            "--no-log",
            "-C",
        ])
        .arg(work.path())
        .arg("What does hello.txt say?")
        .env("OPENAI_API_KEY", "fake-key")
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(stdout.contains("It says hi."));
    let second: serde_json::Value = serde_json::from_str(&bodies.lock().unwrap()[1]).unwrap();
    let input = second["input"].as_array().unwrap();
    let result = input
        .iter()
        .find(|item| item["type"] == "function_call_output")
        .unwrap();
    assert_eq!(result["call_id"], "call_1");
    assert!(
        result["output"]
            .as_str()
            .unwrap()
            .contains("hi from responses")
    );
}

#[test]
fn doctor_reports_each_check_and_fails_without_a_provider() {
    let data = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let run = |key: Option<&str>| {
        let mut command = odin();
        command
            .env("XDG_DATA_HOME", data.path())
            .env_remove("ANTHROPIC_API_KEY")
            .env_remove("OPENAI_API_KEY")
            .args(["doctor", "-C"])
            .arg(work.path());
        if let Some(key) = key {
            command.env("ANTHROPIC_API_KEY", key);
        }
        command.output().unwrap()
    };
    let output = run(Some("fake-key"));
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(output.status.success(), "{text}");
    for name in [
        "provider", "sandbox", "hooks", "mcp", "skills", "data", "git",
    ] {
        assert!(text.contains(&format!("{name}: ")), "{name}: {text}");
    }
    assert!(!text.contains("run any package"));
    let output = run(None);
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stdout).contains("FAIL  provider"));
    let warned = odin()
        .env("XDG_DATA_HOME", data.path())
        .env("ANTHROPIC_API_KEY", "fake-key")
        .args(["doctor", "--allow", "bash(pnpm dlx *)", "-C"])
        .arg(work.path())
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&warned.stdout);
    assert!(
        text.contains("run any package") && text.contains("`bash(pnpm dlx *)`"),
        "{text}"
    );
}

#[test]
fn sandbox_command_runs_inside_the_sandbox() {
    if !odin_tools::sandbox_available() {
        return; // Needs sandbox-exec (macOS) or bwrap (Linux).
    }
    // Under $HOME: temp dirs are writable inside the sandbox.
    let home = std::env::var("HOME").unwrap();
    let work = tempfile::tempdir_in(&home).unwrap();
    let outside = tempfile::tempdir_in(&home).unwrap();
    let run = |script: String| {
        odin()
            .args(["sandbox", "-C"])
            .arg(work.path())
            .args(["sh", "-c", &script])
            .env("PLANTED_TOKEN", "fake-secret")
            .output()
            .unwrap()
    };
    let output = run("echo in > in.txt; echo \"[$PLANTED_TOKEN]\"".into());
    assert!(output.status.success());
    assert_eq!(String::from_utf8_lossy(&output.stdout), "[]\n");
    assert!(work.path().join("in.txt").exists());
    let output = run(format!("touch {}/out.txt", outside.path().display()));
    assert!(!output.status.success());
    assert!(!outside.path().join("out.txt").exists());
}

#[test]
fn check_prints_the_guard_decision() {
    let work = tempfile::tempdir().unwrap();
    let decide = |args: &[&str]| {
        let output = odin()
            .arg("check")
            .args(args)
            .args(["--sandbox", "off", "-C"])
            .arg(work.path())
            .output()
            .unwrap();
        (
            String::from_utf8_lossy(&output.stdout).trim().to_owned(),
            output.status.code(),
        )
    };
    let allow = "--allow=bash(cargo test*)";
    assert_eq!(
        decide(&["bash", "cargo test", allow]),
        ("allow".into(), Some(0))
    );
    let (text, code) = decide(&["bash", "cargo test && rm -rf ~", allow]);
    assert!(text.starts_with("ask: ") && code == Some(2), "{text}");
    let (text, code) = decide(&["bash", "rm -rf x", "--deny=bash(rm *)"]);
    assert!(text.starts_with("deny: ") && code == Some(1), "{text}");
}

/// A command with escape and carriage-return bytes must not reshape the
/// approval prompt (a `\r` could overwrite the real command on screen).
#[test]
fn plain_mode_approval_prompt_drops_control_characters() {
    use std::io::Write as _;
    let work = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    let (url, _) = serve(vec![
        message(
            &[(
                "tool",
                serde_json::json!({"id": "toolu_1", "name": "bash", "input": {"command": "echo safe\r\u{1b}]0;pwned\u{7}\u{1b}[2Jrm -rf x"}}),
            )],
            "tool_use",
        ),
        message(&[("text", "Done.".into())], "end_turn"),
    ]);
    let mut child = odin()
        .env("XDG_DATA_HOME", data.path())
        .args([
            "--plain",
            "--sandbox",
            "off",
            "--provider",
            "anthropic",
            "--base-url",
            &url,
            "-C",
        ])
        .arg(work.path())
        .env("ANTHROPIC_API_KEY", "fake-key")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(b"go\n3\n/quit\n")
        .unwrap();
    let output = child.wait_with_output().unwrap();
    let text = String::from_utf8_lossy(&output.stdout);
    let prompt = text
        .lines()
        .find(|line| line.contains("Odin asks to run"))
        .unwrap_or_else(|| panic!("no approval prompt: {text}"));
    // Only the bell that ends the prompt line may remain; the command's own
    // ESC, BEL and CR bytes are gone and the rest shows as plain text.
    assert!(
        !prompt.contains('\x1b') && !prompt.contains('\r') && !prompt.contains('\x07'),
        "{prompt:?}"
    );
    assert!(prompt.contains("echo safe"), "{prompt:?}");
}

#[test]
fn plain_mode_chats_line_by_line_and_asks_with_numbers() {
    use std::io::Write as _;
    let work = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    let (url, _) = serve(vec![
        message(
            &[(
                "tool",
                serde_json::json!({"id": "toolu_1", "name": "bash", "input": {"command": "touch made-by-odin"}}),
            )],
            "tool_use",
        ),
        message(&[("text", "Made it.".into())], "end_turn"),
    ]);
    let mut child = odin()
        .env("XDG_DATA_HOME", data.path())
        .args([
            "--plain",
            "--sandbox",
            "off",
            "--provider",
            "anthropic",
            "--base-url",
            &url,
            "-C",
        ])
        .arg(work.path())
        .env("ANTHROPIC_API_KEY", "fake-key")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(b"make a file\n1\n/quit\n")
        .unwrap();
    let output = child.wait_with_output().unwrap();
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(output.status.success(), "{text}");
    assert!(
        text.contains("Odin asks to run bash: touch made-by-odin"),
        "{text}"
    );
    assert!(text.contains("Made it."), "{text}");
    assert!(work.path().join("made-by-odin").exists());
    assert!(text.contains("Resume this session: odin --resume "));
}

#[test]
fn request_log_has_bodies_and_events_but_no_key() {
    let work = tempfile::tempdir().unwrap();
    let log = work.path().join("requests.jsonl");
    let (url, _) = serve(vec![message(&[("text", "Hi.".into())], "end_turn")]);
    let output = odin()
        .args([
            "exec",
            "--provider",
            "anthropic",
            "--base-url",
            &url,
            "--no-log",
            "-C",
        ])
        .arg(work.path())
        .arg("hello")
        .env("ANTHROPIC_API_KEY", "fake-key")
        .env("ODIN_LOG_REQUESTS", &log)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let text = std::fs::read_to_string(&log).unwrap();
    assert!(!text.contains("fake-key"));
    let lines: Vec<serde_json::Value> = text
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert!(lines[0]["request"].as_str().unwrap().starts_with(&url));
    assert_eq!(lines[0]["body"]["model"], "claude-opus-5-5");
    assert!(lines.iter().any(|line| line["event"] == "message_stop"));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&log).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }
}

#[test]
fn otel_file_has_spans_but_no_content() {
    let work = tempfile::tempdir().unwrap();
    let spans = work.path().join("spans.jsonl");
    let (url, _) = serve(vec![
        message(
            &[(
                "tool",
                serde_json::json!({"id": "toolu_1", "name": "bash", "input": {"command": "echo sk-secret-fixture"}}),
            )],
            "tool_use",
        ),
        message(&[("text", "Done sk-secret-answer.".into())], "end_turn"),
    ]);
    let output = odin()
        .args([
            "exec",
            "--provider",
            "anthropic",
            "--base-url",
            &url,
            "--no-log",
            "--mode",
            "full",
            "--sandbox",
            "off",
            "-C",
        ])
        .arg(work.path())
        .arg("run it sk-secret-prompt")
        .env("ANTHROPIC_API_KEY", "fake-key")
        .env("ODIN_OTEL_FILE", &spans)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let text = std::fs::read_to_string(&spans).unwrap();
    assert!(
        !text.contains("sk-secret") && !text.contains("fake-key"),
        "{text}"
    );
    let lines: Vec<serde_json::Value> = text
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let spans: Vec<&serde_json::Value> = lines
        .iter()
        .map(|line| &line["resourceSpans"][0]["scopeSpans"][0]["spans"][0])
        .collect();
    let named = |prefix: &str| {
        spans
            .iter()
            .filter(|span| span["name"].as_str().unwrap().starts_with(prefix))
            .collect::<Vec<_>>()
    };
    let agent = named("invoke_agent");
    assert_eq!(agent.len(), 1, "{text}");
    assert_eq!(agent[0]["parentSpanId"], "");
    assert_eq!(named("chat ").len(), 2, "{text}");
    assert_eq!(named("chat ")[0]["kind"], 3);
    let tools = named("execute_tool bash");
    assert_eq!(tools.len(), 1, "{text}");
    assert_eq!(tools[0]["parentSpanId"], agent[0]["spanId"]);
    assert_eq!(tools[0]["traceId"], agent[0]["traceId"]);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(work.path().join("spans.jsonl"))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
    }
}

#[test]
fn recipes_fill_parameters_and_retry_until_the_check_passes() {
    let work = tempfile::tempdir().unwrap();
    let recipe = work.path().join("recipe.json");
    std::fs::write(
        &recipe,
        r#"{"prompt": "Create {{file}}.", "params": {"file": null}, "check": "test -f ok.txt", "retries": 1}"#,
    )
    .unwrap();
    let (url, bodies) = serve(vec![
        message(&[("text", "Thinking about it.".into())], "end_turn"),
        message(
            &[(
                "tool",
                serde_json::json!({"id": "toolu_1", "name": "write", "input": {"path": "ok.txt", "content": "ok"}}),
            )],
            "tool_use",
        ),
        message(&[("text", "Created.".into())], "end_turn"),
    ]);
    let output = odin()
        .args(["run"])
        .arg(&recipe)
        .args([
            "--param",
            "file=ok.txt",
            "--mode",
            "accept-edits",
            "--provider",
            "anthropic",
            "--base-url",
            &url,
            "--no-log",
            "-C",
        ])
        .arg(work.path())
        .env("ANTHROPIC_API_KEY", "fake-key")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(work.path().join("ok.txt").exists());
    let bodies = bodies.lock().unwrap();
    assert!(bodies[0].contains("Create ok.txt."));
    assert!(bodies[1].contains("The check `test -f ok.txt` failed"));
}

#[test]
fn server_compaction_replaces_the_history_with_its_block() {
    use std::io::Write as _;
    let work = tempfile::tempdir().unwrap();
    let block = serde_json::json!({"type": "compaction", "content": "SUMMARY of the work", "signature": "sig-1"});
    let compaction = [
        serde_json::json!({"type": "message_start", "message": {"id": "m", "type": "message", "role": "assistant", "model": "claude-opus-5-5", "content": [], "stop_reason": null, "usage": {"input_tokens": 0, "output_tokens": 0}}}),
        serde_json::json!({"type": "content_block_start", "index": 0, "content_block": block}),
        serde_json::json!({"type": "content_block_stop", "index": 0}),
        serde_json::json!({"type": "message_delta", "delta": {"stop_reason": "compaction"}, "usage": {"output_tokens": 0}}),
        serde_json::json!({"type": "message_stop"}),
    ]
    .iter()
    .map(|event| format!("event: {}\ndata: {event}\n\n", event["type"].as_str().unwrap()))
    .collect::<String>();
    let (url, bodies) = serve(vec![
        message(&[("text", "Hello back.".into())], "end_turn"),
        compaction,
        message(&[("text", "After.".into())], "end_turn"),
    ]);
    let mut child = odin()
        .args([
            "serve",
            "--server-compact",
            "--provider",
            "anthropic",
            "--base-url",
            &url,
            "--no-log",
            "-C",
        ])
        .arg(work.path())
        .env("ANTHROPIC_API_KEY", "fake-key")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
    let mut until = |kind: &str| {
        for line in lines.by_ref() {
            let event: serde_json::Value = serde_json::from_str(&line.unwrap()).unwrap();
            if event["event"] == kind {
                return event;
            }
        }
        panic!("no {kind}");
    };
    writeln!(stdin, r#"{{"op": "send", "text": "hi"}}"#).unwrap();
    until("turn_completed");
    writeln!(stdin, r#"{{"op": "compact"}}"#).unwrap();
    until("thread_started");
    writeln!(stdin, r#"{{"op": "send", "text": "next"}}"#).unwrap();
    until("turn_completed");
    drop(stdin);
    child.wait().unwrap();
    let bodies = bodies.lock().unwrap();
    let request: serde_json::Value =
        serde_json::from_str(bodies[1].strip_prefix("BETA:compact-2026-09-04\n").unwrap()).unwrap();
    assert_eq!(
        request["compaction"],
        serde_json::json!({"type": "summarize"})
    );
    let after = bodies[2]
        .strip_prefix("BETA:compact-2026-09-04\n")
        .expect("the beta header on later requests");
    let after: serde_json::Value = serde_json::from_str(after).unwrap();
    assert_eq!(after["messages"][0]["role"], "assistant");
    assert_eq!(
        after["messages"][0]["content"][0], block,
        "the block goes back unchanged"
    );
    let user = after["messages"][1]["content"].to_string();
    assert!(
        user.contains("<environment>") && user.contains("next"),
        "{user}"
    );
    assert_eq!(
        after["messages"].as_array().unwrap().len(),
        2,
        "the summarized messages are gone"
    );
}

#[test]
fn failed_server_compaction_falls_back_to_the_handoff_summary() {
    use std::io::Write as _;
    let work = tempfile::tempdir().unwrap();
    let (url, bodies) = serve(vec![
        message(&[("text", "Hello back.".into())], "end_turn"),
        // No compaction block: the documented failure shape (HTTP 200).
        message(&[], "max_tokens"),
        message(&[("text", "HANDOFF SUMMARY".into())], "end_turn"),
        message(&[("text", "After.".into())], "end_turn"),
    ]);
    let mut child = odin()
        .args([
            "serve",
            "--server-compact",
            "--provider",
            "anthropic",
            "--base-url",
            &url,
            "--no-log",
            "-C",
        ])
        .arg(work.path())
        .env("ANTHROPIC_API_KEY", "fake-key")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
    let mut until = |kind: &str| {
        for line in lines.by_ref() {
            let event: serde_json::Value = serde_json::from_str(&line.unwrap()).unwrap();
            if event["event"] == kind {
                return;
            }
        }
        panic!("no {kind}");
    };
    writeln!(stdin, r#"{{"op": "send", "text": "hi"}}"#).unwrap();
    until("turn_completed");
    writeln!(stdin, r#"{{"op": "compact"}}"#).unwrap();
    until("thread_started");
    writeln!(stdin, r#"{{"op": "send", "text": "next"}}"#).unwrap();
    until("turn_completed");
    drop(stdin);
    child.wait().unwrap();
    let bodies = bodies.lock().unwrap();
    assert!(bodies[3].contains("HANDOFF SUMMARY") && !bodies[3].starts_with("BETA:"));
}

#[test]
fn openai_compaction_window_goes_back_unchanged() {
    use std::io::Write as _;
    let work = tempfile::tempdir().unwrap();
    let done = |n: u64| serde_json::json!({"type": "response.completed", "sequence_number": n, "response": {"status": "completed", "usage": {"input_tokens": 10, "output_tokens": 5, "input_tokens_details": {"cached_tokens": 0}}}});
    let text = |words: &str| {
        responses_stream(&[
            serde_json::json!({"type": "response.output_item.done", "output_index": 0, "item": {"id": "m1", "type": "message", "role": "assistant", "status": "completed", "content": [{"type": "output_text", "text": words}]}, "sequence_number": 1}),
            done(2),
        ])
    };
    let window = serde_json::json!([
        {"type": "message", "role": "user", "content": "hi"},
        {"type": "compaction", "encrypted_content": "ENC"}
    ]);
    let (url, bodies) = serve(vec![
        text("Hello back."),
        serde_json::json!({"id": "c1", "object": "response.compaction", "output": window})
            .to_string(),
        text("After."),
    ]);
    let mut child = odin()
        .args([
            "serve",
            "--server-compact",
            "--provider",
            "openai-responses",
            "--model",
            "gpt-test",
            "--base-url",
            &url,
            "--no-log",
            "-C",
        ])
        .arg(work.path())
        .env("OPENAI_API_KEY", "fake-key")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
    let mut until = |kind: &str| {
        for line in lines.by_ref() {
            let event: serde_json::Value = serde_json::from_str(&line.unwrap()).unwrap();
            if event["event"] == kind {
                return;
            }
        }
        panic!("no {kind}");
    };
    writeln!(stdin, r#"{{"op": "send", "text": "hi"}}"#).unwrap();
    until("turn_completed");
    writeln!(stdin, r#"{{"op": "compact"}}"#).unwrap();
    until("thread_started");
    writeln!(stdin, r#"{{"op": "send", "text": "next"}}"#).unwrap();
    until("turn_completed");
    drop(stdin);
    child.wait().unwrap();
    let bodies = bodies.lock().unwrap();
    let compact: serde_json::Value = serde_json::from_str(&bodies[1]).unwrap();
    assert_eq!(compact["model"], "gpt-test");
    assert!(compact.get("stream").is_none() && compact["input"].is_array());
    let after: serde_json::Value = serde_json::from_str(&bodies[2]).unwrap();
    let input = after["input"].as_array().unwrap();
    assert_eq!(
        input[..2],
        window.as_array().unwrap()[..],
        "the window goes back as-is"
    );
    assert_eq!(input.len(), 3);
    let user = input[2].to_string();
    assert!(
        user.contains("<environment>") && user.contains("next"),
        "{user}"
    );
}

#[test]
fn sandboxed_commands_cannot_read_credential_stores() {
    if !odin_tools::sandbox_available() {
        return; // Needs sandbox-exec (macOS) or bwrap (Linux).
    }
    // A fake home under the real one (temp dirs are readable and writable).
    let home = tempfile::tempdir_in(std::env::var("HOME").unwrap()).unwrap();
    std::fs::create_dir(home.path().join(".ssh")).unwrap();
    std::fs::write(home.path().join(".ssh/id_test"), "FAKE-PRIVATE-KEY").unwrap();
    std::fs::write(home.path().join("notes.txt"), "ordinary").unwrap();
    let sessions = home.path().join(".local/share/odin/sessions");
    std::fs::create_dir_all(&sessions).unwrap();
    std::fs::write(sessions.join("old.jsonl"), "FAKE-OLD-SESSION").unwrap();
    std::fs::create_dir(home.path().join(".codex")).unwrap();
    std::fs::write(home.path().join(".codex/auth.json"), "FAKE-CODEX-TOKEN").unwrap();
    let work = home.path().join("work");
    std::fs::create_dir(&work).unwrap();
    let run = |script: &str| {
        odin()
            .env("HOME", home.path())
            .env_remove("XDG_DATA_HOME")
            .env_remove("CODEX_HOME")
            .args(["sandbox", "-C"])
            .arg(&work)
            .args(["sh", "-c", script])
            .output()
            .unwrap()
    };
    let output = run("cat ~/.ssh/id_test");
    assert!(!output.status.success());
    assert!(!String::from_utf8_lossy(&output.stdout).contains("FAKE-PRIVATE-KEY"));
    for (file, text) in [
        ("~/.local/share/odin/sessions/old.jsonl", "FAKE-OLD-SESSION"),
        ("~/.codex/auth.json", "FAKE-CODEX-TOKEN"),
    ] {
        let output = run(&format!("cat {file}"));
        assert!(
            !String::from_utf8_lossy(&output.stdout).contains(text),
            "{file}"
        );
    }
    let output = run("cat ~/notes.txt");
    assert_eq!(String::from_utf8_lossy(&output.stdout), "ordinary");
}

/// Prompt caching needs an exact prefix: tools, system, and every earlier
/// message must be byte-identical in later requests (cache markers move).
#[test]
fn request_prefix_stays_identical_across_turns() {
    let (url, bodies) = serve(vec![
        message(
            &[(
                "tool",
                serde_json::json!({"id": "toolu_1", "name": "read", "input": {"path": "a.txt"}}),
            )],
            "tool_use",
        ),
        message(&[("text", "Read it.".into())], "end_turn"),
        message(&[("text", "Second.".into())], "end_turn"),
    ]);
    let work = tempfile::tempdir().unwrap();
    std::fs::write(work.path().join("a.txt"), "alpha").unwrap();
    let mut child = odin()
        .args([
            "serve",
            "--provider",
            "anthropic",
            "--base-url",
            &url,
            "--no-log",
            "-C",
        ])
        .arg(work.path())
        .env("ANTHROPIC_API_KEY", "fake-key")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
    let mut turn_end = || loop {
        let line = lines.next().expect("an event").unwrap();
        if line.contains("\"turn_completed\"") {
            return;
        }
    };
    writeln!(stdin, r#"{{"op": "send", "text": "read a.txt"}}"#).unwrap();
    turn_end();
    writeln!(stdin, r#"{{"op": "send", "text": "again"}}"#).unwrap();
    turn_end();
    drop(stdin);
    assert!(child.wait().unwrap().success());

    fn strip(value: &mut serde_json::Value) {
        match value {
            serde_json::Value::Object(map) => {
                map.remove("cache_control");
                map.values_mut().for_each(strip);
            }
            serde_json::Value::Array(items) => items.iter_mut().for_each(strip),
            _ => {}
        }
    }
    let bodies: Vec<serde_json::Value> = bodies
        .lock()
        .unwrap()
        .iter()
        .map(|body| {
            let json = body
                .lines()
                .filter(|line| !line.starts_with("BETA:"))
                .collect::<String>();
            let mut value: serde_json::Value = serde_json::from_str(&json).unwrap();
            strip(&mut value);
            value
        })
        .collect();
    assert_eq!(bodies.len(), 3);
    for pair in bodies.windows(2) {
        let (before, after) = (&pair[0], &pair[1]);
        assert_eq!(before["tools"].to_string(), after["tools"].to_string());
        assert_eq!(before["system"].to_string(), after["system"].to_string());
        let (old, new) = (
            before["messages"].as_array().unwrap(),
            after["messages"].as_array().unwrap(),
        );
        assert!(new.len() > old.len());
        for (index, message) in old.iter().enumerate() {
            assert_eq!(
                message.to_string(),
                new[index].to_string(),
                "message {index}"
            );
        }
    }
}

#[test]
fn max_cost_stops_the_run() {
    let (url, bodies) = serve(vec![
        message(
            &[(
                "tool",
                serde_json::json!({"id": "toolu_1", "name": "read", "input": {"path": "a.txt"}}),
            )],
            "tool_use",
        ),
        message(&[("text", "Done.".into())], "end_turn"),
    ]);
    let work = tempfile::tempdir().unwrap();
    std::fs::write(work.path().join("a.txt"), "alpha").unwrap();
    let run = |cap: &str| {
        odin()
            .args([
                "exec",
                "--provider",
                "anthropic",
                "--model",
                "claude-opus-5-5",
            ])
            .args(["--base-url", &url, "--no-log", "--max-cost", cap, "-C"])
            .arg(work.path())
            .arg("read a.txt")
            .env("ANTHROPIC_API_KEY", "fake-key")
            .output()
            .unwrap()
    };
    // The first call's usage already costs more than a millionth of a dollar.
    let output = run("0.000001");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(3), "{stderr}");
    assert!(stderr.contains("reached --max-cost"), "{stderr}");
    assert_eq!(bodies.lock().unwrap().len(), 1, "no second model call");
    assert!(!run("-1").status.success());
}

/// The harness commits everything after a session, so it does not start over
/// a person's uncommitted work.
#[test]
fn long_task_does_not_commit_the_users_own_changes() {
    let repo = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    let git = |args: &[&str]| {
        let output = Command::new("git")
            .args(["-c", "user.name=t", "-c", "user.email=t@example.com", "-C"])
            .arg(repo.path())
            .args(args)
            .output()
            .unwrap();
        assert!(output.status.success(), "git {args:?}");
        String::from_utf8_lossy(&output.stdout).into_owned()
    };
    git(&["init", "-q"]);
    git(&["commit", "-q", "--allow-empty", "-m", "start"]);
    let run = |args: &[&str]| {
        odin()
            .args(args)
            .current_dir(repo.path())
            .env("ANTHROPIC_API_KEY", "fake-key")
            .env("XDG_DATA_HOME", data.path())
            .output()
            .unwrap()
    };
    assert!(run(&["long-task", "init"]).status.success());
    std::fs::write(repo.path().join("private.env"), "SECRET\n").unwrap();
    // The URL is never reached: the run stops before any model call.
    let output = run(&[
        "long-task",
        "run",
        "--provider",
        "anthropic",
        "--base-url",
        "http://127.0.0.1:9",
        "--no-log",
    ]);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success());
    assert!(
        stderr.contains("private.env") && !stderr.contains("features.json,"),
        "{stderr}"
    );
    assert_eq!(git(&["log", "--oneline"]).lines().count(), 1);
}

#[test]
fn long_task_max_cost_stops_the_loop() {
    let repo = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    let git = |args: &[&str]| {
        let output = Command::new("git")
            .args(["-c", "user.name=t", "-c", "user.email=t@example.com", "-C"])
            .arg(repo.path())
            .args(args)
            .output()
            .unwrap();
        assert!(output.status.success(), "git {args:?}");
    };
    git(&["init", "-q"]);
    assert!(
        odin()
            .args(["long-task", "init"])
            .current_dir(repo.path())
            .output()
            .unwrap()
            .status
            .success()
    );
    git(&["add", "-A"]);
    git(&["commit", "-q", "-m", "start"]);
    let (url, bodies) = serve(vec![
        message(&[("text", "Nothing yet.".into())], "end_turn"),
        message(&[("text", "Nothing yet.".into())], "end_turn"),
    ]);
    let output = odin()
        .args([
            "long-task",
            "run",
            "--sessions",
            "3",
            "--max-cost",
            "0.000001",
        ])
        .args([
            "--provider",
            "anthropic",
            "--model",
            "claude-opus-5-5",
            "--base-url",
            &url,
        ])
        .args(["--no-log", "--sandbox", "off", "-C"])
        .arg(repo.path())
        .env("ANTHROPIC_API_KEY", "fake-key")
        .env("XDG_DATA_HOME", data.path())
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(3), "{stderr}");
    assert!(stderr.contains("reached --max-cost"), "{stderr}");
    assert_eq!(bodies.lock().unwrap().len(), 1, "no second session");
}

#[test]
fn eval_max_cost_starts_no_trial_past_the_cap() {
    let tasks = tempfile::tempdir().unwrap();
    let task = tasks.path().join("t");
    std::fs::create_dir_all(task.join("repo")).unwrap();
    std::fs::write(task.join("repo/x"), "").unwrap();
    std::fs::write(
        task.join("task.json"),
        r#"{"prompt": "hi", "check": "false"}"#,
    )
    .unwrap();
    let (url, bodies) = serve(vec![
        message(&[("text", "One.".into())], "end_turn"),
        message(&[("text", "Two.".into())], "end_turn"),
    ]);
    let output = odin()
        .args(["eval", "-k", "3", "--max-cost", "0.000001", "--no-log"])
        .args([
            "--provider",
            "anthropic",
            "--model",
            "claude-opus-5-5",
            "--base-url",
            &url,
        ])
        .arg(tasks.path())
        .env("ANTHROPIC_API_KEY", "fake-key")
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success());
    assert!(stderr.contains("reached --max-cost"), "{stderr}");
    assert_eq!(bodies.lock().unwrap().len(), 1, "only the first trial ran");
}

#[test]
fn max_rounds_flag_limits_model_calls() {
    let read = || {
        message(
            &[(
                "tool",
                serde_json::json!({"id": "toolu_1", "name": "glob", "input": {"pattern": "*"}}),
            )],
            "tool_use",
        )
    };
    let (url, bodies) = serve(vec![read(), read(), read()]);
    let work = tempfile::tempdir().unwrap();
    let output = odin()
        .args([
            "exec",
            "--provider",
            "anthropic",
            "--base-url",
            &url,
            "--no-log",
        ])
        .args(["--max-rounds", "2", "-C"])
        .arg(work.path())
        .arg("look")
        .env("ANTHROPIC_API_KEY", "fake-key")
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(3));
    assert_eq!(bodies.lock().unwrap().len(), 2);
}

#[test]
fn clear_tool_results_sends_the_beta_and_the_edit() {
    let (url, bodies) = serve(vec![message(&[("text", "Hi.".into())], "end_turn")]);
    let work = tempfile::tempdir().unwrap();
    let output = odin()
        .args([
            "exec",
            "--provider",
            "anthropic",
            "--base-url",
            &url,
            "--no-log",
        ])
        .args(["--clear-tool-results", "-C"])
        .arg(work.path())
        .arg("hi")
        .env("ANTHROPIC_API_KEY", "fake-key")
        .output()
        .unwrap();
    assert!(output.status.success());
    let body = bodies.lock().unwrap()[0].clone();
    assert!(
        body.starts_with("BETA:context-management-2025-06-27\n"),
        "{body}"
    );
    assert!(body.contains("\"clear_tool_uses_20250919\""));
}

#[test]
fn hashline_reads_tag_lines_and_edits_by_tag() {
    // The same FNV-1a tag as odin-tools (three hex digits).
    let tag = |line: &str| {
        let mut hash: u32 = 0x811c_9dc5;
        for byte in line.bytes() {
            hash ^= u32::from(byte);
            hash = hash.wrapping_mul(0x0100_0193);
        }
        format!("{:03x}", hash & 0xfff)
    };
    let (url, bodies) = serve(vec![
        message(
            &[(
                "tool",
                serde_json::json!({"id": "toolu_1", "name": "read", "input": {"path": "a.txt"}}),
            )],
            "tool_use",
        ),
        message(
            &[(
                "tool",
                serde_json::json!({"id": "toolu_2", "name": "hashline_edit", "input": {"path": "a.txt",
                    "edits": [{"start": format!("2#{}", tag("beta")), "text": "BETA"}]}}),
            )],
            "tool_use",
        ),
        message(&[("text", "Done.".into())], "end_turn"),
    ]);
    let work = tempfile::tempdir().unwrap();
    std::fs::write(work.path().join("a.txt"), "alpha\nbeta\n").unwrap();
    let output = odin()
        .args([
            "exec",
            "--provider",
            "anthropic",
            "--base-url",
            &url,
            "--no-log",
        ])
        .args([
            "--hashline",
            "--mode",
            "accept-edits",
            "--sandbox",
            "off",
            "-C",
        ])
        .arg(work.path())
        .arg("fix it")
        .env("ANTHROPIC_API_KEY", "fake-key")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        std::fs::read_to_string(work.path().join("a.txt")).unwrap(),
        "alpha\nBETA\n"
    );
    let bodies = bodies.lock().unwrap();
    assert!(bodies[0].contains("\"hashline_edit\"") && !bodies[0].contains("\"name\":\"edit\""));
    assert!(
        bodies[1].contains(&format!("2#{}|beta", tag("beta"))),
        "{}",
        bodies[1]
    );
}

#[test]
fn ravens_use_their_own_effort() {
    let (url, bodies) = serve(vec![
        message(
            &[(
                "tool",
                serde_json::json!({"id": "toolu_1", "name": "raven", "input": {"task": "look around"}}),
            )],
            "tool_use",
        ),
        message(&[("text", "RAVEN REPORT".into())], "end_turn"),
        message(&[("text", "Done.".into())], "end_turn"),
    ]);
    let work = tempfile::tempdir().unwrap();
    let output = odin()
        .args([
            "exec",
            "--provider",
            "anthropic",
            "--model",
            "claude-opus-5-5",
        ])
        .args([
            "--base-url",
            &url,
            "--no-log",
            "--raven-effort",
            "low",
            "-C",
        ])
        .arg(work.path())
        .arg("research")
        .env("ANTHROPIC_API_KEY", "fake-key")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let bodies = bodies.lock().unwrap();
    let effort = |body: &str| {
        let json = body
            .lines()
            .filter(|line| !line.starts_with("BETA:"))
            .collect::<String>();
        serde_json::from_str::<serde_json::Value>(&json).unwrap()["output_config"]["effort"].clone()
    };
    assert_eq!(effort(&bodies[0]), "high");
    assert_eq!(effort(&bodies[1]), "low", "the raven's call");
    assert_eq!(effort(&bodies[2]), "high");
    assert!(bodies[2].contains("RAVEN REPORT"));
}

#[test]
fn a_too_large_request_says_what_to_do() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut length = 0;
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                    length = value.trim().parse().unwrap();
                }
                if line == "\r\n" {
                    break;
                }
            }
            reader.read_exact(&mut vec![0; length]).unwrap();
            let body = r#"{"type":"error","error":{"type":"request_too_large","message":"Request exceeds the maximum size"}}"#;
            write!(
                stream,
                "HTTP/1.1 413 Payload Too Large\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            )
            .unwrap();
        }
    });
    let work = tempfile::tempdir().unwrap();
    let output = odin()
        .args([
            "exec",
            "--provider",
            "anthropic",
            "--base-url",
            &url,
            "--no-log",
            "-C",
        ])
        .arg(work.path())
        .arg("hi")
        .env("ANTHROPIC_API_KEY", "fake-key")
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success());
    assert!(
        stderr.contains("too large for the provider") && stderr.contains("/rewind"),
        "{stderr}"
    );
}

/// File tools run outside the sandbox, so credential stores ask in every
/// mode, even `full`; other paths keep the mode's answer.
#[test]
fn file_tools_ask_for_credential_stores_in_every_mode() {
    let home = tempfile::tempdir().unwrap();
    std::fs::create_dir(home.path().join(".ssh")).unwrap();
    std::fs::write(home.path().join(".ssh/id_test"), "x").unwrap();
    std::fs::write(home.path().join("notes.txt"), "x").unwrap();
    let check = |tool: &str, path: &std::path::Path| {
        let output = odin()
            .env("HOME", home.path())
            .args(["check", "--mode", "full", "--allow", "read(**)", tool])
            .arg(path)
            .output()
            .unwrap();
        String::from_utf8_lossy(&output.stdout).trim().to_owned()
    };
    let key = home.path().join(".ssh/id_test");
    assert_eq!(check("read", &key), "ask: touches a credential store");
    assert_eq!(check("edit", &key), "ask: touches a credential store");
    assert_eq!(
        check("grep", &home.path().join(".ssh")),
        "ask: touches a credential store"
    );
    assert_eq!(check("read", &home.path().join("notes.txt")), "allow");
    // `apply_patch` is judged file by file: a patch on a credential file asks.
    let patch = |file: &std::path::Path| {
        format!(
            "*** Begin Patch\n*** Update File: {}\n@@\n-x\n+y\n*** End Patch",
            file.display()
        )
    };
    let patched = |file: &std::path::Path| {
        let output = odin()
            .env("HOME", home.path())
            .args(["check", "--mode", "full", "apply_patch"])
            .arg(patch(file))
            .output()
            .unwrap();
        String::from_utf8_lossy(&output.stdout).trim().to_owned()
    };
    let asked = patched(&key);
    assert!(
        asked.starts_with("ask: ") && asked.contains("touches a credential store"),
        "{asked}"
    );
    assert_eq!(patched(&home.path().join("notes.txt")), "allow");
    // Two files, one of them a credential file: the whole patch asks.
    let both = format!(
        "*** Begin Patch\n*** Update File: {}\n@@\n-x\n+y\n*** Update File: {}\n@@\n-x\n+y\n*** End Patch",
        home.path().join("notes.txt").display(),
        key.display()
    );
    let output = odin()
        .env("HOME", home.path())
        .args(["check", "--mode", "full", "apply_patch"])
        .arg(both)
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(
        text.starts_with("ask: ") && text.contains("id_test") && text.contains("credential"),
        "{text}"
    );
    // Deleting a credential file, or moving a normal file onto one, asks too.
    let notes = home.path().join("notes.txt");
    for body in [
        format!("*** Delete File: {}\n", key.display()),
        format!(
            "*** Add File: {}\n+new\n",
            home.path().join(".ssh/id_new").display()
        ),
        format!(
            "*** Update File: {}\n*** Move to: {}\n@@\n-x\n+y\n",
            notes.display(),
            key.display()
        ),
        // Moving a credential file out to a normal path.
        format!(
            "*** Update File: {}\n*** Move to: {}\n@@\n-x\n+y\n",
            key.display(),
            notes.display()
        ),
    ] {
        let output = odin()
            .env("HOME", home.path())
            .args(["check", "--mode", "full", "apply_patch"])
            .arg(format!("*** Begin Patch\n{body}*** End Patch"))
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&output.stdout);
        assert!(
            text.starts_with("ask: ") && text.contains("credential"),
            "{body}: {text}"
        );
    }
}

/// A repository (or the global folder) can make `AGENTS.md` a link to a
/// credential file; its text must not reach the model provider.
#[cfg(unix)]
#[test]
fn instruction_links_to_credential_stores_are_not_sent() {
    let home = tempfile::tempdir().unwrap();
    std::fs::create_dir(home.path().join(".ssh")).unwrap();
    let key = home.path().join(".ssh/id_test");
    std::fs::write(&key, "CANARY-PRIVATE-KEY").unwrap();
    let global = home.path().join(".config/odin");
    std::fs::create_dir_all(&global).unwrap();
    std::os::unix::fs::symlink(&key, global.join("AGENTS.md")).unwrap();
    let request_text = |link_project: bool| {
        let work = tempfile::tempdir().unwrap();
        if link_project {
            std::os::unix::fs::symlink(&key, work.path().join("AGENTS.md")).unwrap();
        } else {
            std::fs::write(work.path().join("AGENTS.md"), "CANARY-RULES").unwrap();
        }
        let log = work.path().join("requests.jsonl");
        let (url, _) = serve(vec![message(&[("text", "Hi.".into())], "end_turn")]);
        let output = odin()
            .args([
                "exec",
                "--provider",
                "anthropic",
                "--base-url",
                &url,
                "--no-log",
                "-C",
            ])
            .arg(work.path())
            .arg("hello")
            .env("HOME", home.path())
            .env_remove("XDG_CONFIG_HOME")
            .env("ANTHROPIC_API_KEY", "fake-key")
            .env("ODIN_LOG_REQUESTS", &log)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        std::fs::read_to_string(&log).unwrap()
    };
    // Control: a plain project file is sent, so the check below can fail.
    let text = request_text(false);
    assert!(text.contains("CANARY-RULES"));
    assert!(!text.contains("CANARY-PRIVATE-KEY"), "global link was sent");
    let text = request_text(true);
    assert!(
        !text.contains("CANARY-PRIVATE-KEY"),
        "project link was sent"
    );
}

/// `odin prune DAYS` lists old sessions, removes them (with their saved tool
/// output) only with `--delete`, and keeps new and running ones.
#[test]
fn prune_lists_first_then_removes_old_sessions_only() {
    let data = tempfile::tempdir().unwrap();
    let sessions = data.path().join("odin/sessions");
    let spill = data.path().join("odin/spill");
    std::fs::create_dir_all(&sessions).unwrap();
    let old_time = std::time::SystemTime::now() - std::time::Duration::from_secs(40 * 86_400);
    let make = |id: &str, old: bool| {
        let path = sessions.join(format!("{id}.jsonl"));
        std::fs::write(&path, "{}\n").unwrap();
        std::fs::create_dir_all(spill.join(id)).unwrap();
        std::fs::write(spill.join(id).join("call_1.txt"), "saved output").unwrap();
        if old {
            std::fs::File::options()
                .write(true)
                .open(&path)
                .unwrap()
                .set_modified(old_time)
                .unwrap();
        }
        path
    };
    make("old-a", true);
    make("new-b", false);
    // Old but running: a process holds its lock.
    let running = make("old-running", true);
    let held = std::fs::File::options()
        .append(true)
        .open(&running)
        .unwrap();
    held.lock().unwrap();
    let prune = |args: &[&str]| {
        let output = odin()
            .env("XDG_DATA_HOME", data.path())
            .arg("prune")
            .args(args)
            .output()
            .unwrap();
        assert!(output.status.success());
        String::from_utf8_lossy(&output.stdout).into_owned()
    };
    let text = prune(&["30"]);
    assert!(text.contains("would remove old-a"), "{text}");
    assert!(
        !text.contains("new-b") && !text.contains("old-running"),
        "{text}"
    );
    assert!(
        sessions.join("old-a.jsonl").exists(),
        "listing must not delete"
    );
    let text = prune(&["30", "--delete"]);
    assert!(text.contains("removed old-a"), "{text}");
    assert!(!sessions.join("old-a.jsonl").exists() && !spill.join("old-a").exists());
    assert!(sessions.join("new-b.jsonl").exists() && spill.join("new-b").exists());
    assert!(running.exists() && spill.join("old-running").exists());
}

#[test]
fn ollama_without_a_model_points_to_doctor() {
    let output = odin()
        .args(["exec", "--provider", "ollama", "hi"])
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success());
    assert!(
        stderr.contains("--model is required") && stderr.contains("odin doctor --provider ollama"),
        "{stderr}"
    );
}

/// `odin doctor --provider ollama` lists the pulled models from a (fake)
/// Ollama's `GET /api/tags` and fails when the chosen model is missing or
/// Ollama is not running.
#[test]
fn doctor_checks_ollama_models() {
    use std::io::Read;
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/v1", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            let mut request = [0u8; 2048];
            let read = stream.read(&mut request).unwrap();
            let body = if String::from_utf8_lossy(&request[..read]).starts_with("GET /api/tags ") {
                r#"{"models":[{"name":"qwen3:latest","model":"qwen3:latest"}]}"#
            } else {
                "{}"
            };
            let reply = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            stream.write_all(reply.as_bytes()).unwrap();
        }
    });
    let doctor = |base: &str, model: &str| {
        let output = odin()
            .args([
                "doctor",
                "--provider",
                "ollama",
                "--model",
                model,
                "--base-url",
                base,
            ])
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&output.stdout).into_owned();
        text.lines()
            .find(|line| line.contains("ollama:"))
            .unwrap_or_default()
            .to_owned()
    };
    assert_eq!(
        doctor(&url, "qwen3"),
        "ok    ollama: 1 model(s): qwen3:latest"
    );
    assert!(doctor(&url, "llama3").starts_with("FAIL  ollama: `llama3` is not pulled"));
    assert!(doctor("http://127.0.0.1:9/v1", "qwen3").starts_with("FAIL  ollama: not reachable"));
}

/// A model the server does not have (Ollama's 404 reply) gets a hint that
/// names the fix.
#[test]
fn a_missing_model_error_says_how_to_get_it() {
    use std::io::Read;
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/v1", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            let mut request = [0u8; 8192];
            let _ = stream.read(&mut request).unwrap();
            let body = r#"{"error":{"message":"model 'nope-model' not found","type":"not_found_error","param":null,"code":null}}"#;
            let reply = format!(
                "HTTP/1.1 404 Not Found\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            stream.write_all(reply.as_bytes()).unwrap();
        }
    });
    let work = tempfile::tempdir().unwrap();
    let output = odin()
        .args([
            "exec",
            "--provider",
            "ollama",
            "--model",
            "nope-model",
            "--base-url",
            &url,
            "--no-log",
            "-C",
        ])
        .arg(work.path())
        .arg("hi")
        .output()
        .unwrap();
    let all = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(!output.status.success());
    assert!(all.contains("ollama pull nope-model"), "{all}");
}

/// A refused key (401) and a server that is not running get hints.
#[test]
fn auth_and_connect_errors_say_what_to_check() {
    use std::io::Read;
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            let mut request = [0u8; 8192];
            let _ = stream.read(&mut request).unwrap();
            let body = r#"{"type":"error","error":{"type":"authentication_error","message":"invalid x-api-key"}}"#;
            let reply = format!(
                "HTTP/1.1 401 Unauthorized\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            stream.write_all(reply.as_bytes()).unwrap();
        }
    });
    let work = tempfile::tempdir().unwrap();
    let run = |base: &str| {
        let output = odin()
            .args([
                "exec",
                "--provider",
                "anthropic",
                "--base-url",
                base,
                "--no-log",
                "-C",
            ])
            .arg(work.path())
            .arg("hi")
            .env("ANTHROPIC_API_KEY", "fake-key")
            .output()
            .unwrap();
        format!(
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        )
    };
    let refused = run(&url);
    assert!(refused.contains("refused the API key"), "{refused}");
    // Odin retries a failed connection twice first (about 3 s).
    let closed = run("http://127.0.0.1:9");
    assert!(
        closed.contains("Could not connect to the provider"),
        "{closed}"
    );
}

/// A Claude model id Odin does not know (a typo, say) gets a doctor warning.
#[test]
fn doctor_warns_about_an_unknown_claude_model() {
    let doctor = |model: &str| {
        let output = odin()
            .args(["doctor", "--provider", "anthropic", "--model", model])
            .env("ANTHROPIC_API_KEY", "fake-key")
            .output()
            .unwrap();
        String::from_utf8_lossy(&output.stdout).into_owned()
    };
    assert!(
        doctor("claude-opus-5-6")
            .contains("warn  model `claude-opus-5-6` is not in Odin's model table")
    );
    assert!(!doctor("claude-opus-5-5").contains("warn  model"));
}
