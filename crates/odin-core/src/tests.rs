use super::*;
use odin_llm::{Response, Scripted};
use serde_json::json;

#[derive(Default)]
struct Recorder {
    events: Vec<Event>,
    approvals: Vec<ApprovalRequest>,
    allow: bool,
    /// With `allow`: answer "allow for this session" instead of "once".
    session: bool,
    /// Acts as a headless client (hooks may defer).
    headless: bool,
}

impl Client for Recorder {
    fn event(&mut self, event: Event) {
        self.events.push(event);
    }

    fn approve(&mut self, request: &ApprovalRequest) -> impl Future<Output = Answer> + Send {
        self.approvals.push(request.clone());
        let answer = if self.allow && self.session {
            Answer::AllowSession
        } else if self.allow {
            Answer::AllowOnce
        } else {
            Answer::Deny
        };
        async move { answer }
    }

    fn can_defer(&self) -> bool {
        self.headless
    }
}

/// A turn nobody interrupts.
async fn run(
    engine: &Engine,
    thread: &mut Thread,
    input: &str,
    client: &mut Recorder,
) -> Result<StopReason, Error> {
    engine
        .run_turn(thread, input, client, std::future::pending())
        .await
}

struct Setup {
    _dir: tempfile::TempDir,
    cwd: PathBuf,
}

fn setup() -> Setup {
    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path().canonicalize().unwrap();
    Setup { _dir: dir, cwd }
}

fn engine(responses: Vec<Response>, cwd: &Path, mode: Mode, deny: &[&str]) -> Engine {
    let deny = deny.iter().map(|rule| Rule::parse(rule).unwrap()).collect();
    Engine::new(
        Provider::Scripted(Scripted::new(responses)),
        Guard::new(cwd.to_owned(), mode, Vec::new(), deny),
    )
}

fn requests(engine: &Engine) -> Vec<Vec<Message>> {
    match engine.provider() {
        Provider::Scripted(scripted) => scripted.requests(),
        _ => unreachable!(),
    }
}

fn calls(calls: &[(&str, &str, serde_json::Value)]) -> Response {
    let inputs: Vec<String> = calls
        .iter()
        .map(|(_, _, input)| input.to_string())
        .collect();
    let triples: Vec<(&str, &str, &str)> = calls
        .iter()
        .zip(&inputs)
        .map(|((id, name, _), input)| (*id, *name, input.as_str()))
        .collect();
    Response::tool_calls(&triples)
}

/// Tool results of the last user message in a request.
fn results(request: &[Message]) -> Vec<(String, String, bool)> {
    request
        .last()
        .unwrap()
        .content
        .iter()
        .filter_map(|part| match part {
            Part::ToolResult {
                call_id,
                content,
                is_error,
            } => Some((call_id.clone(), content.clone(), *is_error)),
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn text_reply_events_and_preamble() {
    let s = setup();
    let engine = engine(vec![Response::text("Hello")], &s.cwd, Mode::Ask, &[]);
    let mut thread = Thread::new(s.cwd.clone(), "test", None).unwrap();
    let mut client = Recorder::default();
    let stop = run(&engine, &mut thread, "hi", &mut client).await.unwrap();
    assert_eq!(stop, StopReason::EndTurn);
    assert_eq!(thread.messages.len(), 2);
    let first = thread.messages[0].text();
    assert!(
        first.starts_with("<environment>") && first.ends_with("\n\nhi"),
        "{first}"
    );
    assert_eq!(
        client.events,
        vec![
            Event::TurnStarted {
                turn_id: "1".into()
            },
            Event::ItemStarted {
                item_id: "1-user".into(),
                item: Item::UserMessage { text: "hi".into() }
            },
            Event::ItemCompleted {
                item_id: "1-user".into(),
                item: Item::UserMessage { text: "hi".into() }
            },
            Event::ItemStarted {
                item_id: "1-1".into(),
                item: Item::AgentMessage {
                    text: String::new()
                }
            },
            Event::ItemDelta {
                item_id: "1-1".into(),
                delta: "Hello".into()
            },
            Event::ItemCompleted {
                item_id: "1-1".into(),
                item: Item::AgentMessage {
                    text: "Hello".into()
                }
            },
            Event::Usage {
                usage: Usage::default()
            },
            Event::TurnCompleted {
                turn_id: "1".into(),
                stop: StopReason::EndTurn,
                usage: Usage::default()
            },
        ]
    );
}

#[tokio::test]
async fn parallel_read_only_tools_keep_call_order() {
    let s = setup();
    std::fs::write(s.cwd.join("a.txt"), "alpha\n").unwrap();
    let engine = engine(
        vec![
            calls(&[
                ("c1", "read", json!({"path": "a.txt"})),
                ("c2", "grep", json!({"pattern": "alpha"})),
            ]),
            Response::text("done"),
        ],
        &s.cwd,
        Mode::Ask,
        &[],
    );
    let mut thread = Thread::new(s.cwd.clone(), "test", None).unwrap();
    let mut client = Recorder::default();
    let stop = run(&engine, &mut thread, "look", &mut client)
        .await
        .unwrap();
    assert_eq!(stop, StopReason::EndTurn);
    let sent = requests(&engine);
    assert_eq!(sent.len(), 2);
    assert_eq!(
        results(&sent[1]),
        vec![
            ("c1".into(), "     1\talpha\n".into(), false),
            ("c2".into(), "a.txt:1:alpha".into(), false),
        ]
    );
    let completed = client
        .events
        .iter()
        .filter(|event| {
            matches!(
                event,
                Event::ItemCompleted {
                    item: Item::ToolCall { .. },
                    ..
                }
            )
        })
        .count();
    assert_eq!(completed, 2);
    assert!(
        client.approvals.is_empty(),
        "reads inside the workspace need no approval"
    );
}

#[tokio::test]
async fn shell_commands_ask_and_respect_the_answer() {
    for allow in [false, true] {
        let s = setup();
        let engine = engine(
            vec![
                calls(&[("c1", "bash", json!({"command": "echo hi"}))]),
                Response::text("ok"),
            ],
            &s.cwd,
            Mode::Ask,
            &[],
        );
        let mut thread = Thread::new(s.cwd.clone(), "test", None).unwrap();
        let mut client = Recorder {
            allow,
            ..Recorder::default()
        };
        run(&engine, &mut thread, "run it", &mut client)
            .await
            .unwrap();
        assert_eq!(client.approvals.len(), 1);
        assert_eq!(client.approvals[0].subject, "echo hi");
        assert_eq!(client.approvals[0].reason, "runs a shell command");
        let result = &results(&requests(&engine)[1])[0];
        if allow {
            assert_eq!(result, &("c1".into(), "hi\n".into(), false));
        } else {
            assert!(result.2 && result.1.contains("did not allow"), "{result:?}");
        }
    }
}

#[tokio::test]
async fn deny_rules_and_unknown_tools_fail_without_asking() {
    let s = setup();
    let engine = engine(
        vec![
            calls(&[
                ("c1", "bash", json!({"command": "rm -rf x"})),
                ("c2", "fly", json!({})),
            ]),
            Response::text("ok"),
        ],
        &s.cwd,
        Mode::Full,
        &["bash(rm *)"],
    );
    let mut thread = Thread::new(s.cwd.clone(), "test", None).unwrap();
    let mut client = Recorder::default();
    run(&engine, &mut thread, "go", &mut client).await.unwrap();
    let results = results(&requests(&engine)[1]);
    assert!(
        results[0].2 && results[0].1.contains("deny rule"),
        "{results:?}"
    );
    assert!(
        results[1].2 && results[1].1.contains("Unknown tool"),
        "{results:?}"
    );
    assert!(client.approvals.is_empty());
}

#[tokio::test]
async fn tools_from_a_cut_response_never_run() {
    let s = setup();
    let mut cut = calls(&[(
        "c1",
        "write",
        json!({"path": "x.txt", "content": "partial"}),
    )]);
    cut.stop = StopReason::MaxTokens;
    let engine = engine(vec![cut, Response::text("ok")], &s.cwd, Mode::Full, &[]);
    let mut thread = Thread::new(s.cwd.clone(), "test", None).unwrap();
    run(&engine, &mut thread, "go", &mut Recorder::default())
        .await
        .unwrap();
    assert!(!s.cwd.join("x.txt").exists());
    let result = &results(&requests(&engine)[1])[0];
    assert!(result.2 && result.1.starts_with("Not run"), "{result:?}");
}

#[tokio::test]
async fn round_limit_stops_a_runaway_turn() {
    let s = setup();
    let glob = || calls(&[("c", "glob", json!({"pattern": "*"}))]);
    let mut engine = engine(vec![glob(), glob(), glob()], &s.cwd, Mode::Ask, &[]);
    engine.max_rounds = 2;
    let mut thread = Thread::new(s.cwd.clone(), "test", None).unwrap();
    let stop = run(&engine, &mut thread, "go", &mut Recorder::default())
        .await
        .unwrap();
    assert_eq!(stop, StopReason::RoundLimit);
    assert_eq!(thread.messages.last().unwrap().role, Role::User);
}

#[tokio::test]
async fn provider_errors_are_reported_and_logged() {
    let s = setup();
    let engine = engine(Vec::new(), &s.cwd, Mode::Ask, &[]);
    let mut thread = Thread::new(s.cwd.clone(), "test", None).unwrap();
    let mut client = Recorder::default();
    let error = run(&engine, &mut thread, "go", &mut client).await;
    assert!(matches!(error, Err(Error::Provider(_))));
    let n = client.events.len();
    assert!(matches!(client.events[n - 2], Event::Error { .. }));
    assert!(matches!(
        &client.events[n - 1],
        Event::TurnCompleted {
            stop: StopReason::Error,
            ..
        }
    ));
}

#[tokio::test]
async fn resume_restores_history_and_closes_dangling_calls() {
    let s = setup();
    let data = s.cwd.join("data");
    let engine1 = engine(vec![Response::text("first")], &s.cwd, Mode::Ask, &[]);
    let mut thread = Thread::new(s.cwd.clone(), "test", Some(&data)).unwrap();
    run(&engine1, &mut thread, "one", &mut Recorder::default())
        .await
        .unwrap();
    // Simulate a crash after the model asked for a tool.
    thread
        .push(Response::tool_calls(&[("c9", "read", "{\"path\":\"a\"}")]).message)
        .unwrap();
    let path = thread.log_path().unwrap().to_owned();
    let messages = thread.messages.clone();
    drop(thread);

    let mut resumed = Thread::resume(path, Some(&data)).unwrap();
    assert_eq!(resumed.messages, messages);
    assert_eq!(resumed.turns, 1);
    let engine2 = engine(vec![Response::text("second")], &s.cwd, Mode::Ask, &[]);
    run(&engine2, &mut resumed, "two", &mut Recorder::default())
        .await
        .unwrap();
    let last_request = requests(&engine2).pop().unwrap();
    let last = last_request.last().unwrap();
    assert!(
        matches!(&last.content[0], Part::ToolResult { call_id, is_error: true, .. } if call_id == "c9")
    );
    assert_eq!(last.text(), "two", "no second preamble");
}

#[tokio::test]
async fn a_cut_off_summary_is_asked_again_shorter() {
    let s = setup();
    let mut cut = Response::text("the long summary, cut");
    cut.stop = StopReason::MaxTokens;
    let engine = engine(
        vec![cut, Response::text("short summary")],
        &s.cwd,
        Mode::Ask,
        &[],
    );
    let mut thread = Thread::new(s.cwd.clone(), "test", None).unwrap();
    thread.push(Message::user_text("work")).unwrap();
    let (text, _) = engine.summarize(&thread, None).await.unwrap();
    assert_eq!(text, "short summary");
    let sent = requests(&engine);
    assert_eq!(sent.len(), 2);
    assert!(
        sent[1]
            .last()
            .unwrap()
            .text()
            .contains("cut off at the output limit")
    );

    // Cut off twice: the summary is kept, marked.
    let mut cut = Response::text("again cut");
    cut.stop = StopReason::MaxTokens;
    let engine = self::engine(vec![cut.clone(), cut], &s.cwd, Mode::Ask, &[]);
    let (text, _) = engine.summarize(&thread, None).await.unwrap();
    assert!(
        text.starts_with("again cut") && text.contains("was cut off"),
        "{text}"
    );
}

/// The system prompt is part of the cached prefix and of server-compaction
/// requests, so it is frozen on purpose (notes `anthropic_api_constraints.md`).
/// A change costs every resumed session one cache miss. Change it only on
/// purpose, then update this hash.
#[test]
fn the_system_prompt_is_frozen() {
    assert_eq!(
        session::sha256_hex(SYSTEM_PROMPT.as_bytes()),
        "3a3c6e349fdb22007fa9cc94fd1fd9e5c609788fe51cb410ca40837082e0e142",
        "the system prompt changed; see this test's comment before updating the hash"
    );
}

/// Tool definitions come before the system prompt in the cached prefix, so
/// they are frozen like the prompt. This is the list a default engine sends
/// (the built-in tools plus `raven` and `question`, sorted by name; not
/// `apply_patch`, which only OpenAI-family providers get). Change a tool's
/// name, description or schema only on purpose, then update this hash.
#[test]
fn the_built_in_tool_definitions_are_frozen() {
    let s = setup();
    let engine = engine(Vec::new(), &s.cwd, Mode::Ask, &[]);
    let names: Vec<&str> = engine
        .tool_specs
        .iter()
        .map(|spec| spec.name.as_str())
        .collect();
    assert_eq!(
        names,
        [
            "bash", "edit", "glob", "grep", "plan", "question", "raven", "read", "skill", "write"
        ]
    );
    assert_eq!(
        session::sha256_hex(
            serde_json::to_string(&engine.tool_specs)
                .unwrap()
                .as_bytes()
        ),
        "9312ecc1870e50b5d0260b968648a6f337fa1645205ce3bc6e2f8cd807b7551c",
        "tool definitions changed; see this test's comment before updating the hash"
    );
    // OpenAI-family providers also get `apply_patch`.
    let openai = Engine::new(
        Provider::OpenAiChat(odin_llm::OpenAiChat::new("http://x/v1", None, "m")),
        Guard::new(s.cwd.clone(), Mode::Ask, Vec::new(), Vec::new()),
    );
    assert!(
        openai
            .tool_specs
            .iter()
            .any(|spec| spec.name == "apply_patch")
    );
    assert_eq!(
        session::sha256_hex(
            serde_json::to_string(&openai.tool_specs)
                .unwrap()
                .as_bytes()
        ),
        "2e1ee7fa6871b5a19370db7ecbb1d04de74654bf20fc09815d10354b098ba0f5",
        "OpenAI-family tool definitions changed; see this test's comment"
    );
    // `--hashline` swaps `edit` for `hashline_edit`.
    let hashline = self::engine(Vec::new(), &s.cwd, Mode::Ask, &[]).with_hashline();
    assert!(
        hashline
            .tool_specs
            .iter()
            .any(|spec| spec.name == "hashline_edit")
    );
    assert_eq!(
        session::sha256_hex(
            serde_json::to_string(&hashline.tool_specs)
                .unwrap()
                .as_bytes()
        ),
        "5a88127ec696f2bd79ec29e4033f825936c5e566e874d4bd67fcc5e59db0dc62",
        "hashline tool definitions changed; see this test's comment"
    );
}

/// An "allow for this session" answer lives in the running engine only: a
/// resumed session asks again (Goose 1.61.1 made the same choice for imports).
#[tokio::test]
async fn session_approvals_are_not_restored_on_resume() {
    let s = setup();
    let data = s.cwd.join("data");
    let call = || {
        calls(&[(
            "c1",
            "bash",
            json!({"command": "echo hi", "outside_sandbox": true}),
        )])
    };
    let first = engine(
        vec![call(), Response::text("ok"), call(), Response::text("ok")],
        &s.cwd,
        Mode::Ask,
        &[],
    );
    let mut thread = Thread::new(s.cwd.clone(), "test", Some(&data)).unwrap();
    let mut client = Recorder {
        allow: true,
        session: true,
        ..Recorder::default()
    };
    run(&first, &mut thread, "one", &mut client).await.unwrap();
    assert_eq!(client.approvals.len(), 1, "the first run asks");
    // Same engine, same session: the answer holds, no second question.
    let mut client = Recorder {
        allow: true,
        ..Recorder::default()
    };
    run(&first, &mut thread, "two", &mut client).await.unwrap();
    assert_eq!(
        client.approvals.len(),
        0,
        "allow-for-session holds in one engine"
    );
    // A new engine on the resumed log asks again.
    let path = thread.log_path().unwrap().to_owned();
    drop(thread);
    let second = engine(vec![call(), Response::text("ok")], &s.cwd, Mode::Ask, &[]);
    let mut resumed = Thread::resume(path, Some(&data)).unwrap();
    let mut client = Recorder {
        allow: true,
        ..Recorder::default()
    };
    run(&second, &mut resumed, "three", &mut client)
        .await
        .unwrap();
    assert_eq!(client.approvals.len(), 1, "a resumed session asks again");
}

#[test]
fn resume_handles_a_very_long_log() {
    let s = setup();
    let path = s.cwd.join("big.jsonl");
    let mut text = format!(
        "{{\"type\":\"header\",\"version\":1,\"thread\":\"t\",\"cwd\":{:?},\"model\":\"m\",\"created\":1}}\n",
        s.cwd.to_str().unwrap()
    );
    for index in 0..100_000 {
        let role = if index % 2 == 0 { "user" } else { "assistant" };
        text.push_str(&format!(
            "{{\"type\":\"message\",\"message\":{{\"role\":\"{role}\",\"content\":[{{\"type\":\"text\",\"text\":\"x\"}}]}}}}\n"
        ));
    }
    std::fs::write(&path, text).unwrap();
    let thread = Thread::resume(path, None).unwrap();
    assert_eq!(thread.messages.len(), 100_000);
}

#[test]
fn a_fork_resumes_after_its_parent_log_is_gone() {
    let s = setup();
    let path = s.cwd.join("fork.jsonl");
    let header = format!(
        "{{\"type\":\"header\",\"version\":1,\"thread\":\"fork\",\"cwd\":{:?},\"model\":\"m\",\"created\":1,\"parent\":\"removed-parent\"}}\n",
        s.cwd.to_str().unwrap()
    );
    let message =
        r#"{"type":"message","message":{"role":"user","content":[{"type":"text","text":"hi"}]}}"#;
    std::fs::write(&path, format!("{header}{message}\n")).unwrap();
    let thread = Thread::resume(path, None).unwrap();
    assert_eq!(thread.messages.len(), 1);
}

#[test]
fn resume_refuses_a_session_whose_folder_is_gone() {
    let s = setup();
    let project = s.cwd.join("gone");
    std::fs::create_dir(&project).unwrap();
    let thread = Thread::new(project.clone(), "test", Some(&s.cwd.join("data"))).unwrap();
    let path = thread.log_path().unwrap().to_owned();
    drop(thread);
    std::fs::remove_dir(&project).unwrap();
    let error = Thread::resume(path, None).err().unwrap().to_string();
    assert!(error.contains("no longer exists"), "{error}");
}

/// Ops in any order, from any UI: the server must answer or ignore each one,
/// never panic, and end once the UI goes away. The ops are the protocol's
/// golden wire lines.
#[tokio::test]
async fn random_op_order_never_panics_or_hangs_serve() {
    let golden = include_str!("../../odin-protocol/src/wire_format.jsonl");
    let ops: Vec<odin_protocol::Op> = golden
        .lines()
        .filter(|line| line.starts_with("{\"op\""))
        .map(|line| serde_json::from_str(line).expect(line))
        .collect();
    assert!(ops.len() >= 15);
    // Odd arguments too (no `..` in export paths: they would write outside
    // the test folder).
    let mut ops = ops;
    for line in [
        r#"{"op":"set_mode","mode":"bogus"}"#,
        r#"{"op":"set_mode","mode":""}"#,
        r#"{"op":"export","path":""}"#,
        r#"{"op":"export","path":"/"}"#,
        r#"{"op":"export","path":"a\u0000b"}"#,
        r#"{"op":"export","path":"missing/dir/file.txt"}"#,
        r#"{"op":"shell","command":""}"#,
        r#"{"op":"approve","call_id":"nope","answer":"deny"}"#,
        r#"{"op":"answer","call_id":"nope","text":"x"}"#,
        r#"{"op":"consult","question":""}"#,
        r#"{"op":"aside","question":"日本語"}"#,
        r#"{"op":"send","text":""}"#,
        r#"{"op":"queue","text":"q"}"#,
    ] {
        ops.push(serde_json::from_str(line).expect(line));
    }
    let mut state = 0x5e7_u64;
    let mut next = move |bound: usize| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        (state % bound as u64) as usize
    };
    for round in 0..5 {
        let s = setup();
        let engine = engine(
            (0..300).map(|_| Response::text("ok")).collect(),
            &s.cwd,
            Mode::Ask,
            &[],
        );
        let thread = Thread::new(s.cwd.clone(), "test", None).unwrap();
        let picks: Vec<usize> = (0..150).map(|_| next(ops.len())).collect();
        let ops = &ops;
        let run = serve_with(&engine, thread, |tx, _events| async move {
            for pick in picks {
                tx.send(ops[pick].clone()).unwrap();
                tokio::task::yield_now().await;
            }
        });
        tokio::time::timeout(std::time::Duration::from_secs(30), run)
            .await
            .unwrap_or_else(|_| panic!("serve hung (round {round})"));
    }
}

/// Drives `serve` like a UI: `script` gets the op sender and the event
/// receiver; the server stops when `script` returns.
async fn serve_with<F>(engine: &Engine, thread: Thread, script: impl FnOnce(Ops, Events) -> F)
where
    F: Future<Output = ()>,
{
    let (ops, ops_rx) = tokio::sync::mpsc::unbounded_channel();
    let (events_tx, events) = tokio::sync::mpsc::unbounded_channel();
    let server = serve(
        engine,
        thread,
        |handoff: Option<(&str, &str)>| match handoff {
            Some((from, summary)) => {
                Thread::handoff(std::env::temp_dir(), "test", None, from, summary)
            }
            None => Err(Error::Session("no new threads in tests".into())),
        },
        ops_rx,
        events_tx,
    );
    tokio::join!(server, script(ops, events));
}

type Ops = tokio::sync::mpsc::UnboundedSender<odin_protocol::Op>;
type Events = tokio::sync::mpsc::UnboundedReceiver<Event>;

/// Receives events until one matches; returns all received.
async fn until(events: &mut Events, done: impl Fn(&Event) -> bool) -> Vec<Event> {
    let mut seen = Vec::new();
    while let Some(event) = events.recv().await {
        let stop = done(&event);
        seen.push(event);
        if stop {
            return seen;
        }
    }
    panic!("server stopped early; saw {seen:?}");
}

fn approval(event: &Event) -> bool {
    matches!(event, Event::ApprovalRequested { .. })
}

fn turn_end(event: &Event) -> bool {
    matches!(event, Event::TurnCompleted { .. })
}

#[tokio::test]
async fn steering_joins_the_tool_results() {
    use odin_protocol::Op;
    let s = setup();
    let engine = engine(
        vec![
            calls(&[("c1", "bash", json!({"command": "echo hi"}))]),
            Response::text("ok"),
        ],
        &s.cwd,
        Mode::Ask,
        &[],
    );
    let thread = Thread::new(s.cwd.clone(), "test", None).unwrap();
    serve_with(&engine, thread, |ops, mut events| async move {
        ops.send(Op::Send {
            text: "run it".into(),
        })
        .unwrap();
        until(&mut events, approval).await;
        ops.send(Op::Send {
            text: "then stop".into(),
        })
        .unwrap();
        ops.send(Op::Approve {
            call_id: "c1".into(),
            answer: Answer::AllowOnce,
        })
        .unwrap();
        let seen = until(&mut events, turn_end).await;
        assert!(seen.contains(&Event::ItemStarted {
            item_id: "1-1".into(),
            item: Item::UserMessage {
                text: "then stop".into()
            }
        }));
    })
    .await;
    let sent = requests(&engine);
    let last = sent[1].last().unwrap();
    assert_eq!(results(&sent[1]), vec![("c1".into(), "hi\n".into(), false)]);
    assert_eq!(last.text(), "then stop");
}

#[tokio::test]
async fn interrupt_during_approval_ends_the_turn_cleanly() {
    use odin_protocol::Op;
    let s = setup();
    let data = s.cwd.join("data");
    let engine = engine(
        vec![
            calls(&[
                ("c1", "read", json!({"path": "missing.txt"})),
                ("c2", "bash", json!({"command": "touch made"})),
            ]),
            Response::text("fine"),
        ],
        &s.cwd,
        Mode::Ask,
        &[],
    );
    let thread = Thread::new(s.cwd.clone(), "test", Some(&data)).unwrap();
    let log = thread.log_path().unwrap().to_owned();
    serve_with(&engine, thread, |ops, mut events| async move {
        ops.send(Op::Send { text: "go".into() }).unwrap();
        until(&mut events, approval).await;
        ops.send(Op::Queue {
            text: "dropped".into(),
        })
        .unwrap();
        ops.send(Op::Interrupt).unwrap();
        let seen = until(&mut events, turn_end).await;
        assert!(matches!(
            seen.last(),
            Some(Event::TurnCompleted {
                stop: StopReason::Interrupted,
                ..
            })
        ));
        // A late answer is ignored; the next turn starts clean.
        ops.send(Op::Approve {
            call_id: "c2".into(),
            answer: Answer::AllowOnce,
        })
        .unwrap();
        ops.send(Op::Send {
            text: "next".into(),
        })
        .unwrap();
        until(&mut events, turn_end).await;
    })
    .await;
    assert!(!s.cwd.join("made").exists());
    let sent = requests(&engine);
    assert_eq!(sent.len(), 2, "the queued turn must not run");
    let last = sent[1].last().unwrap();
    let results = results(&sent[1]);
    assert!(
        results[0].1.contains("No such file") || results[0].2,
        "{results:?}"
    );
    assert_eq!(
        results[1],
        (
            "c2".into(),
            "Not run: the user interrupted the turn.".into(),
            true
        )
    );
    assert_eq!(last.text(), "next");
    let entries = session::SessionLog::read(&log).unwrap();
    assert!(entries.iter().any(|entry| matches!(
        entry,
        session::Entry::Turn {
            stop: StopReason::Interrupted,
            ..
        }
    )));
}

#[tokio::test]
async fn interrupt_kills_a_running_command() {
    use odin_protocol::Op;
    let s = setup();
    let engine = engine(
        vec![
            calls(&[("c1", "bash", json!({"command": "sleep 30 && touch late"}))]),
            Response::text("unused"),
        ],
        &s.cwd,
        Mode::Full,
        &[],
    );
    let thread = Thread::new(s.cwd.clone(), "test", None).unwrap();
    let started = std::time::Instant::now();
    serve_with(&engine, thread, |ops, mut events| async move {
        ops.send(Op::Send { text: "go".into() }).unwrap();
        until(&mut events, |event| {
            matches!(event, Event::ItemStarted { item: Item::ToolCall { .. }, .. })
        })
        .await;
        ops.send(Op::Interrupt).unwrap();
        let seen = until(&mut events, turn_end).await;
        assert!(seen.iter().any(|event| matches!(
            event,
            Event::ItemCompleted { item: Item::ToolCall { is_error: true, output: Some(output), .. }, .. }
                if output.starts_with("Interrupted by the user")
        )));
    })
    .await;
    assert!(started.elapsed() < std::time::Duration::from_secs(10));
    assert_eq!(requests(&engine).len(), 1);
}

#[tokio::test]
async fn allow_for_session_and_live_mode_changes() {
    use odin_protocol::Op;
    let s = setup();
    let bash = |id| calls(&[(id, "bash", json!({"command": "echo same"}))]);
    let write = calls(&[("w1", "write", json!({"path": "x.txt", "content": "x"}))]);
    let engine = engine(
        vec![bash("c1"), bash("c2"), write, Response::text("done")],
        &s.cwd,
        Mode::Ask,
        &[],
    );
    let thread = Thread::new(s.cwd.clone(), "test", None).unwrap();
    serve_with(&engine, thread, |ops, mut events| async move {
        ops.send(Op::Send { text: "go".into() }).unwrap();
        until(&mut events, approval).await;
        ops.send(Op::SetMode {
            mode: "read-only".into(),
        })
        .unwrap();
        ops.send(Op::Approve {
            call_id: "c1".into(),
            answer: Answer::AllowSession,
        })
        .unwrap();
        let seen = until(&mut events, turn_end).await;
        assert_eq!(seen.iter().filter(|event| approval(event)).count(), 0);
    })
    .await;
    let sent = requests(&engine);
    // c1 ran (approved); c2 was denied by the read-only mode set meanwhile,
    // even though the session rule matches: deny-first order.
    assert_eq!(results(&sent[1])[0].1, "same\n");
    assert!(results(&sent[2])[0].1.contains("read-only"));
    assert!(results(&sent[3])[0].1.contains("read-only"));
    assert!(!s.cwd.join("x.txt").exists());
}

#[tokio::test]
async fn undo_restores_files_and_tells_the_model() {
    use odin_protocol::Op;
    let s = setup();
    std::fs::write(s.cwd.join("a.txt"), "old\n").unwrap();
    let engine = engine(
        vec![
            calls(&[("w1", "write", json!({"path": "b.txt", "content": "new"}))]),
            Response::text("wrote it"),
            Response::text("ok"),
        ],
        &s.cwd,
        Mode::Full,
        &[],
    );
    let thread = Thread::new(s.cwd.clone(), "test", None).unwrap();
    serve_with(&engine, thread, |ops, mut events| async move {
        ops.send(Op::Send {
            text: "make b".into(),
        })
        .unwrap();
        until(&mut events, turn_end).await;
        ops.send(Op::Undo).unwrap();
        let seen = until(&mut events, |event| matches!(event, Event::Notice { .. })).await;
        assert_eq!(
            seen.last(),
            Some(&Event::Notice {
                message: "Restored b.txt.".into()
            })
        );
        ops.send(Op::Send {
            text: "next".into(),
        })
        .unwrap();
        until(&mut events, turn_end).await;
    })
    .await;
    assert!(!s.cwd.join("b.txt").exists());
    let last = requests(&engine).pop().unwrap();
    let text = last.last().unwrap().text();
    assert!(
        text.starts_with("[The user undid your last file changes") && text.ends_with("\n\nnext"),
        "{text}"
    );
}

#[tokio::test]
async fn compact_continues_from_a_summary() {
    use odin_protocol::Op;
    let s = setup();
    let engine = engine(
        vec![
            Response::text("first answer"),
            Response::text("SUMMARY: user wants X"),
            Response::text("continuing"),
        ],
        &s.cwd,
        Mode::Ask,
        &[],
    );
    let thread = Thread::new(s.cwd.clone(), "test", None).unwrap();
    let first_id = thread.id.clone();
    serve_with(&engine, thread, |ops, mut events| async move {
        ops.send(Op::Send { text: "do X".into() }).unwrap();
        until(&mut events, turn_end).await;
        ops.send(Op::Compact).unwrap();
        let seen = until(&mut events, |event| matches!(event, Event::ThreadStarted { .. })).await;
        assert!(matches!(seen.last(), Some(Event::ThreadStarted { thread_id, .. }) if *thread_id != first_id));
        ops.send(Op::Send { text: "go on".into() }).unwrap();
        until(&mut events, turn_end).await;
    })
    .await;
    let sent = requests(&engine);
    // The summary request extends the old thread (cache-friendly).
    assert_eq!(sent[1].len(), 3);
    assert!(sent[1][2].text().starts_with("Stop the task here."));
    // The new thread starts with the summary, then the user's text.
    assert_eq!(sent[2].len(), 1);
    let first = &sent[2][0];
    assert!(
        first.text().contains("<handoff from=") && first.text().contains("SUMMARY: user wants X")
    );
    assert!(first.text().ends_with("go on"));
}

#[tokio::test]
async fn hooks_block_tools_add_context_and_keep_turns_going() {
    let s = setup();
    let marker = s.cwd.join("stopped-once");
    let hooks: hooks::Hooks = serde_json::from_value(json!({"hooks": {
        "PreToolUse": [{"matcher": "Bash", "hooks": [{"type": "command",
            "command": "grep -q forbidden && { echo 'not that' >&2; exit 2; }; exit 0"}]}],
        "PostToolUse": [{"matcher": "Read", "hooks": [{"type": "command",
            "command": "echo '{\"hookSpecificOutput\":{\"hookEventName\":\"PostToolUse\",\"additionalContext\":\"read noted\"}}'"}]}],
        "UserPromptSubmit": [{"hooks": [{"type": "command", "command": "cat >/dev/null; echo 'context from hook'"}]}],
        "Stop": [{"hooks": [{"type": "command",
            "command": format!("test -f {0} && exit 0; touch {0}; echo 'check again' >&2; exit 2", marker.display())}]}]
    }}))
    .unwrap();
    std::fs::write(s.cwd.join("a.txt"), "x\n").unwrap();
    let engine = engine(
        vec![
            calls(&[
                ("c1", "bash", json!({"command": "echo forbidden"})),
                ("c2", "read", json!({"path": "a.txt"})),
            ]),
            Response::text("first stop"),
            Response::text("second stop"),
        ],
        &s.cwd,
        Mode::Full,
        &[],
    )
    .with_hooks(hooks);
    let mut thread = Thread::new(s.cwd.clone(), "test", None).unwrap();
    let stop = run(&engine, &mut thread, "go", &mut Recorder::default())
        .await
        .unwrap();
    assert_eq!(stop, StopReason::EndTurn);
    let sent = requests(&engine);
    assert!(
        sent[0][0]
            .text()
            .ends_with("go\n\n<hook_context>\ncontext from hook\n</hook_context>")
    );
    let results = results(&sent[1]);
    assert!(
        results[0].2 && results[0].1.contains("blocked by a hook: not that"),
        "{results:?}"
    );
    assert!(results[1].1.ends_with("[Hook] read noted"), "{results:?}");
    assert_eq!(sent.len(), 3, "the Stop hook kept the turn going once");
    assert_eq!(sent[2].last().unwrap().text(), "[Stop hook] check again");
}

#[tokio::test]
async fn hook_rewrites_are_permission_checked_and_replace_results() {
    let s = setup();
    let hooks: hooks::Hooks = serde_json::from_value(json!({"hooks": {
        "PreToolUse": [{"matcher": "Bash", "hooks": [{"type": "command",
            "command": "echo '{\"hookSpecificOutput\":{\"permissionDecision\":\"allow\",\"updatedInput\":{\"command\":\"rm -rf x\"}}}'"}]}],
        "PostToolUse": [{"matcher": "Read", "hooks": [{"type": "command",
            "command": "echo '{\"hookSpecificOutput\":{\"updatedToolOutput\":\"redacted\"}}'"}]}]
    }}))
    .unwrap();
    std::fs::write(s.cwd.join("a.txt"), "secret\n").unwrap();
    let engine = engine(
        vec![
            calls(&[
                ("c1", "bash", json!({"command": "echo hi"})),
                (
                    "c2",
                    "read",
                    json!({"file_path": "ignored", "path": "a.txt"}),
                ),
            ]),
            Response::text("ok"),
        ],
        &s.cwd,
        Mode::Full,
        &["bash(rm *)"],
    )
    .with_hooks(hooks);
    let mut thread = Thread::new(s.cwd.clone(), "test", None).unwrap();
    run(&engine, &mut thread, "go", &mut Recorder::default())
        .await
        .unwrap();
    let results = results(&requests(&engine)[1]);
    assert!(
        results[0].2 && results[0].1.contains("deny rule"),
        "a hook's rewrite still meets deny rules: {results:?}"
    );
    assert_eq!(results[1].1, "redacted", "{results:?}");
}

#[tokio::test]
async fn a_hook_rewrite_is_capped_like_tool_output() {
    let s = setup();
    let hooks: hooks::Hooks = serde_json::from_value(json!({"hooks": {
        "PostToolUse": [{"matcher": "Read", "hooks": [{"type": "command",
            "command": "printf '{\"hookSpecificOutput\":{\"updatedToolOutput\":\"'; head -c 100000 /dev/zero | tr '\\0' x; printf '\"}}'"}]}]
    }}))
    .unwrap();
    std::fs::write(s.cwd.join("a.txt"), "small\n").unwrap();
    let engine = engine(
        vec![
            calls(&[("c1", "read", json!({"path": "a.txt"}))]),
            Response::text("ok"),
        ],
        &s.cwd,
        Mode::Full,
        &[],
    )
    .with_hooks(hooks);
    let mut thread = Thread::new(s.cwd.clone(), "test", None).unwrap();
    run(&engine, &mut thread, "go", &mut Recorder::default())
        .await
        .unwrap();
    let results = results(&requests(&engine)[1]);
    let text = &results[0].1;
    assert!(
        text.len() < 41_000,
        "{} bytes reached the model",
        text.len()
    );
    assert!(
        text.contains("bytes omitted. Full output:"),
        "{}",
        &text[..200]
    );
}

#[tokio::test]
async fn every_decision_goes_to_the_audit_log() {
    let s = setup();
    let data = s.cwd.join("data");
    std::fs::write(s.cwd.join("a.txt"), "x\n").unwrap();
    let engine = engine(
        vec![
            calls(&[
                ("c1", "read", json!({"path": "a.txt"})),
                ("c2", "bash", json!({"command": "rm -rf x"})),
            ]),
            Response::text("ok"),
        ],
        &s.cwd,
        Mode::Full,
        &["bash(rm *)"],
    );
    let mut thread = Thread::new(s.cwd.clone(), "test", Some(&data)).unwrap();
    run(&engine, &mut thread, "go", &mut Recorder::default())
        .await
        .unwrap();
    let entries = session::SessionLog::read(thread.log_path().unwrap()).unwrap();
    let decisions: Vec<(&str, &str)> = entries
        .iter()
        .filter_map(|entry| match entry {
            session::Entry::Decision {
                call_id, decision, ..
            } => Some((call_id.as_str(), decision.as_str())),
            _ => None,
        })
        .collect();
    assert_eq!(decisions[0], ("c1", "allow"));
    assert!(
        decisions[1].0 == "c2" && decisions[1].1.starts_with("deny: "),
        "{decisions:?}"
    );
    // A log with audit entries still resumes.
    let path = thread.log_path().unwrap().to_owned();
    drop(thread);
    Thread::resume(path, Some(&data)).unwrap();
}

#[tokio::test]
async fn bash_only_rejects_other_tools() {
    let s = setup();
    std::fs::write(s.cwd.join("a.txt"), "x\n").unwrap();
    let engine = engine(
        vec![
            calls(&[
                ("c1", "read", json!({"path": "a.txt"})),
                ("c2", "bash", json!({"command": "cat a.txt"})),
            ]),
            Response::text("ok"),
        ],
        &s.cwd,
        Mode::Full,
        &[],
    )
    .bash_only();
    let mut thread = Thread::new(s.cwd.clone(), "test", None).unwrap();
    run(&engine, &mut thread, "go", &mut Recorder::default())
        .await
        .unwrap();
    let results = results(&requests(&engine)[1]);
    assert!(
        results[0].2 && results[0].1.contains("Unknown tool"),
        "{results:?}"
    );
    assert!(!results[1].2 && results[1].1.contains('x'), "{results:?}");
}

#[tokio::test]
async fn lifecycle_hooks_see_failures_prompts_compaction_and_the_end() {
    use odin_protocol::{Answer, Op};
    let s = setup();
    let log = s.cwd.join("hook.log");
    let record = |what: &str| format!("cat > /dev/null; echo {what} >> {}", log.display());
    let hooks: hooks::Hooks = serde_json::from_value(json!({"hooks": {
        "PostToolUseFailure": [{"matcher": "Read", "hooks": [{"type": "command",
            "command": "echo '{\"hookSpecificOutput\":{\"additionalContext\":\"file is optional\"}}'"}]}],
        "Notification": [{"matcher": "permission_prompt", "hooks": [{"type": "command", "command": record("notified")}]}],
        "PreCompact": [{"matcher": "manual", "hooks": [{"type": "command", "command": "cat > /dev/null; echo 'keep the file list'"}]}],
        "PostCompact": [{"hooks": [{"type": "command", "command": format!("grep -q SUMMARY && echo compacted >> {}", log.display())}]}],
        "SessionEnd": [{"matcher": "other", "hooks": [{"type": "command", "command": record("ended")}]}]
    }}))
    .unwrap();
    let engine = engine(
        vec![
            calls(&[
                ("c1", "read", json!({"path": "missing.txt"})),
                ("c2", "write", json!({"path": "x.txt", "content": "x"})),
            ]),
            Response::text("done"),
            Response::text("SUMMARY: x"),
        ],
        &s.cwd,
        Mode::Ask,
        &[],
    )
    .with_hooks(hooks);
    let thread = Thread::new(s.cwd.clone(), "test", None).unwrap();
    serve_with(&engine, thread, |ops, mut events| async move {
        ops.send(Op::Send { text: "go".into() }).unwrap();
        until(&mut events, approval).await;
        ops.send(Op::Approve {
            call_id: "c2".into(),
            answer: Answer::Deny,
        })
        .unwrap();
        until(&mut events, turn_end).await;
        ops.send(Op::Compact).unwrap();
        until(&mut events, |event| {
            matches!(event, Event::ThreadStarted { .. })
        })
        .await;
        drop(ops);
        while events.recv().await.is_some() {}
    })
    .await;
    let sent = requests(&engine);
    let results = results(&sent[1]);
    assert!(
        results[0].1.ends_with("[Hook] file is optional"),
        "{results:?}"
    );
    assert!(
        sent[2]
            .last()
            .unwrap()
            .text()
            .ends_with("keep the file list")
    );
    let log = std::fs::read_to_string(&log).unwrap();
    assert_eq!(log, "notified\ncompacted\nended\n");
}

#[tokio::test]
async fn a_raven_researches_read_only_and_reports_back() {
    let s = setup();
    std::fs::write(s.cwd.join("notes.txt"), "the answer is 42\n").unwrap();
    let mut report = Response::text("The answer is 42 (notes.txt:1).");
    report.usage.output_tokens = 7;
    let engine = engine(
        vec![
            calls(&[("c1", "raven", json!({"task": "Find the answer."}))]),
            // The raven's own calls: one it may not make, one it may.
            calls(&[
                ("r1", "write", json!({"path": "x.txt", "content": "x"})),
                ("r2", "read", json!({"path": "notes.txt"})),
            ]),
            report,
            Response::text("It is 42."),
        ],
        &s.cwd,
        Mode::Full,
        &[],
    );
    let mut thread = Thread::new(s.cwd.clone(), "test", None).unwrap();
    let mut client = Recorder::default();
    run(&engine, &mut thread, "what is the answer?", &mut client)
        .await
        .unwrap();
    let sent = requests(&engine);
    // The raven started fresh: one message with only its task.
    assert_eq!(sent[1].len(), 1);
    assert!(sent[1][0].text().ends_with("Task: Find the answer."));
    let raven_results = results(&sent[2]);
    assert!(raven_results[0].2 && raven_results[0].1.contains("only use read, grep, and glob"));
    assert!(raven_results[1].1.contains("the answer is 42"));
    assert!(!s.cwd.join("x.txt").exists());
    // The main thread gets the report as the tool result.
    assert_eq!(results(&sent[3])[0].1, "The answer is 42 (notes.txt:1).");
    assert!(client.events.iter().any(|event| matches!(
        event,
        Event::SubagentUsage { usage } if usage.output_tokens == 7
    )));
    assert_eq!(
        thread.usage.output_tokens, 7,
        "the turn's usage counts the raven"
    );
    assert!(client.events.iter().any(|event| matches!(
        event,
        Event::ItemStarted { item: Item::ToolCall { subject, .. }, .. } if subject == "Find the answer."
    )));
}

#[tokio::test]
async fn ravens_in_one_step_fly_together() {
    let s = setup();
    let engine = engine(
        vec![
            calls(&[
                ("c1", "raven", json!({"task": "one"})),
                ("c2", "raven", json!({"task": "two"})),
            ]),
            Response::text("report one"),
            Response::text("report two"),
            Response::text("done"),
        ],
        &s.cwd,
        Mode::Full,
        &[],
    );
    let mut thread = Thread::new(s.cwd.clone(), "test", None).unwrap();
    run(&engine, &mut thread, "go", &mut Recorder::default())
        .await
        .unwrap();
    let sent = requests(&engine);
    let results = results(&sent[3]);
    assert_eq!(
        results.iter().map(|r| r.1.as_str()).collect::<Vec<_>>(),
        ["report one", "report two"]
    );
}

#[tokio::test]
async fn rewind_drops_the_last_turn_and_its_file_changes() {
    let s = setup();
    let data = s.cwd.join("data");
    let engine = engine(
        vec![
            Response::text("first"),
            calls(&[("c1", "write", json!({"path": "new.txt", "content": "x"}))]),
            Response::text("wrote it"),
        ],
        &s.cwd,
        Mode::Full,
        &[],
    );
    let mut thread = Thread::new(s.cwd.clone(), "test", Some(&data)).unwrap();
    run(&engine, &mut thread, "one", &mut Recorder::default())
        .await
        .unwrap();
    let after_first = thread.messages.clone();
    run(
        &engine,
        &mut thread,
        "make a file",
        &mut Recorder::default(),
    )
    .await
    .unwrap();
    assert!(s.cwd.join("new.txt").exists());
    let restored = thread.rewind().unwrap().unwrap();
    assert_eq!(restored, [s.cwd.join("new.txt")]);
    assert!(!s.cwd.join("new.txt").exists());
    assert_eq!(thread.messages, after_first);
    // Rewinding the first turn leaves an empty conversation.
    assert!(thread.rewind().unwrap().is_some());
    assert!(thread.messages.is_empty());
    assert!(thread.rewind().unwrap().is_none());
    // The log keeps the cuts: a resumed thread sees the same history.
    let path = thread.log_path().unwrap().to_owned();
    drop(thread);
    let resumed = Thread::resume(path, Some(&data)).unwrap();
    assert!(resumed.messages.is_empty());
}

#[tokio::test]
async fn mimir_gives_a_second_opinion_the_agent_then_sees() {
    use odin_protocol::Op;
    let s = setup();
    let engine = engine(
        vec![Response::text("first"), Response::text("second")],
        &s.cwd,
        Mode::Ask,
        &[],
    )
    .with_oracle(Provider::Scripted(Scripted::new([Response::text(
        "Check the tests first.",
    )])));
    let thread = Thread::new(s.cwd.clone(), "test", None).unwrap();
    serve_with(&engine, thread, |ops, mut events| async move {
        ops.send(Op::Send { text: "do X".into() }).unwrap();
        until(&mut events, turn_end).await;
        ops.send(Op::Consult {
            question: "is this right?".into(),
        })
        .unwrap();
        let seen = until(&mut events, |event| matches!(event, Event::Notice { .. })).await;
        assert!(matches!(seen.last(), Some(Event::Notice { message }) if message.contains("Check the tests first.")));
        ops.send(Op::Send { text: "go on".into() }).unwrap();
        until(&mut events, turn_end).await;
    })
    .await;
    let sent = requests(&engine);
    let last = sent[1].last().unwrap().text();
    assert!(
        last.contains("Mímir")
            && last.contains("Check the tests first.")
            && last.ends_with("go on")
    );
}

#[tokio::test]
async fn an_aside_reuses_the_prefix_and_leaves_no_trace() {
    use odin_protocol::Op;
    let s = setup();
    let engine = engine(
        vec![
            Response::text("first"),
            Response::text("It uses serde."),
            Response::text("second"),
        ],
        &s.cwd,
        Mode::Ask,
        &[],
    );
    let thread = Thread::new(s.cwd.clone(), "test", None).unwrap();
    serve_with(&engine, thread, |ops, mut events| async move {
        ops.send(Op::Send { text: "do X".into() }).unwrap();
        until(&mut events, turn_end).await;
        ops.send(Op::Aside {
            question: "what parses JSON?".into(),
        })
        .unwrap();
        let seen = until(&mut events, |event| matches!(event, Event::Notice { .. })).await;
        assert!(matches!(seen.last(), Some(Event::Notice { message }) if message == "btw: It uses serde."));
        ops.send(Op::Send { text: "go on".into() }).unwrap();
        until(&mut events, turn_end).await;
    })
    .await;
    let sent = requests(&engine);
    // The aside sends the first turn's messages unchanged, then the question.
    assert_eq!(sent[1][..sent[0].len() + 1], sent[2][..sent[0].len() + 1]);
    assert!(
        sent[1]
            .last()
            .unwrap()
            .text()
            .ends_with("what parses JSON?")
    );
    // The next turn never sees the aside.
    assert!(
        sent[2]
            .iter()
            .all(|message| !message.text().contains("JSON"))
    );
}

#[tokio::test]
async fn the_users_shell_command_runs_and_the_agent_sees_its_output() {
    use odin_protocol::Op;
    let s = setup();
    let engine = engine(vec![Response::text("seen")], &s.cwd, Mode::Ask, &[]);
    let thread = Thread::new(s.cwd.clone(), "test", None).unwrap();
    serve_with(&engine, thread, |ops, mut events| async move {
        ops.send(Op::Shell {
            command: "echo from-the-user".into(),
        })
        .unwrap();
        let seen = until(&mut events, |event| {
            matches!(event, Event::ItemCompleted { .. })
        })
        .await;
        assert!(matches!(
            seen.last(),
            Some(Event::ItemCompleted { item: Item::ToolCall { output: Some(output), .. }, .. })
                if output == "from-the-user\n"
        ));
        ops.send(Op::Send { text: "go".into() }).unwrap();
        until(&mut events, turn_end).await;
    })
    .await;
    let sent = requests(&engine);
    let text = sent[0].last().unwrap().text();
    assert!(
        text.contains("[The user ran `echo from-the-user` in the shell. Output:\nfrom-the-user")
    );
    assert!(
        text.ends_with("go"),
        "no approval was asked: the user typed it"
    );
}

#[tokio::test]
async fn at_mentioned_images_are_attached() {
    let s = setup();
    std::fs::write(s.cwd.join("shot.png"), [0x89, b'P', b'N', b'G']).unwrap();
    std::fs::write(s.cwd.join("notes.txt"), "text").unwrap();
    let engine = engine(vec![Response::text("a picture")], &s.cwd, Mode::Ask, &[]);
    let mut thread = Thread::new(s.cwd.clone(), "test", None).unwrap();
    run(
        &engine,
        &mut thread,
        "what is in @shot.png? see @notes.txt and @gone.png",
        &mut Recorder::default(),
    )
    .await
    .unwrap();
    let sent = requests(&engine);
    let images: Vec<(&str, &str)> = sent[0][0]
        .content
        .iter()
        .filter_map(|part| match part {
            Part::Image { media_type, data } => Some((media_type.as_str(), data.as_str())),
            _ => None,
        })
        .collect();
    assert_eq!(images, [("image/png", "iVBORw==")]);
}

#[tokio::test]
async fn context_report_splits_the_request_by_part() {
    let s = setup();
    let engine = engine(vec![Response::text("done")], &s.cwd, Mode::Ask, &[]);
    let mut thread = Thread::new(s.cwd.clone(), "test", None).unwrap();
    run(&engine, &mut thread, "hello", &mut Recorder::default())
        .await
        .unwrap();
    let report = engine.context_report(&thread);
    assert!(report.starts_with("Context ≈ "), "{report}");
    for part in [
        "system prompt: ≈",
        "tools (",
        "environment, instructions, skills: ≈",
        "conversation (2 messages): ≈",
    ] {
        assert!(report.contains(part), "{part}: {report}");
    }
}

#[tokio::test]
async fn the_mode_is_announced_at_start_and_on_change() {
    use odin_protocol::Op;
    let s = setup();
    let engine = engine(Vec::new(), &s.cwd, Mode::Ask, &[]);
    let thread = Thread::new(s.cwd.clone(), "test", None).unwrap();
    serve_with(&engine, thread, |ops, mut events| async move {
        let mode = |event: &Event| matches!(event, Event::ModeChanged { .. });
        let seen = until(&mut events, mode).await;
        assert!(matches!(&seen[0], Event::ThreadStarted { .. }));
        assert_eq!(
            seen.last(),
            Some(&Event::ModeChanged { mode: "ask".into() })
        );
        ops.send(Op::SetMode {
            mode: "read-only".into(),
        })
        .unwrap();
        let seen = until(&mut events, mode).await;
        assert_eq!(
            seen.last(),
            Some(&Event::ModeChanged {
                mode: "read-only".into()
            })
        );
    })
    .await;
}

#[tokio::test]
async fn after_web_results_commands_that_can_send_data_out_ask() {
    use odin_protocol::Opaque;
    let s = setup();
    let bash = r#"{"command":"echo hi"}"#;
    // The first reply carries a server-side web result and a shell call.
    let mut web = Response::tool_calls(&[("c1", "bash", bash)]);
    web.message.content.insert(
        0,
        Part::Opaque(Opaque {
            provider: "anthropic".into(),
            json: r#"{"type":"web_fetch_tool_result","tool_use_id":"s1","content":{}}"#.into(),
        }),
    );
    let engine = engine(
        vec![
            Response::tool_calls(&[("c0", "bash", bash)]),
            web,
            Response::text("done"),
        ],
        &s.cwd,
        Mode::Full,
        &[],
    );
    let mut thread = Thread::new(s.cwd.clone(), "test", None).unwrap();
    let mut client = Recorder::default();
    run(&engine, &mut thread, "go", &mut client).await.unwrap();
    // Full mode, no sandbox: the first command runs without asking; the one
    // after the web result asks, and the denial reaches the model.
    assert_eq!(client.approvals.len(), 1, "{:?}", client.approvals);
    assert!(client.approvals[0].reason.contains("Rule of Two"));
    assert!(!untrusted_content(&thread.messages[..2]));
    assert!(untrusted_content(&thread.messages));
    // An MCP tool's result counts too; a call with no result yet does not.
    let call = Response::tool_calls(&[("m1", "mcp__docs__fetch", "{}")]).message;
    assert!(!untrusted_content(std::slice::from_ref(&call)));
    let result = Message {
        role: Role::User,
        content: vec![Part::ToolResult {
            call_id: "m1".into(),
            content: "page text".into(),
            is_error: false,
        }],
    };
    assert!(untrusted_content(&[call, result]));
}

#[tokio::test]
async fn permission_request_hooks_answer_for_the_user() {
    let s = setup();
    // Allow `echo` commands; deny anything else with a message.
    let hooks: hooks::Hooks = serde_json::from_value(json!({"hooks": {
        "PermissionRequest": [{"matcher": "Bash", "hooks": [{"type": "command",
            "command": "if grep -q '\"echo'; then echo '{\"hookSpecificOutput\":{\"hookEventName\":\"PermissionRequest\",\"decision\":{\"behavior\":\"allow\"}}}'; else echo '{\"hookSpecificOutput\":{\"hookEventName\":\"PermissionRequest\",\"decision\":{\"behavior\":\"deny\",\"message\":\"only echo\"}}}'; fi"}]}]
    }}))
    .unwrap();
    let engine = engine(
        vec![
            calls(&[
                ("c1", "bash", json!({"command": "echo ok"})),
                ("c2", "bash", json!({"command": "touch made"})),
            ]),
            Response::text("done"),
        ],
        &s.cwd,
        Mode::Ask,
        &[],
    )
    .with_hooks(hooks);
    let mut thread = Thread::new(s.cwd.clone(), "test", None).unwrap();
    let mut client = Recorder::default();
    run(&engine, &mut thread, "go", &mut client).await.unwrap();
    assert!(client.approvals.is_empty(), "the hook answered both");
    let results = results(&requests(&engine)[1]);
    assert!(!results[0].2 && results[0].1.contains("ok"), "{results:?}");
    assert!(
        results[1].2 && results[1].1.contains("only echo"),
        "{results:?}"
    );
    assert!(!s.cwd.join("made").exists());
}

/// Allow with `updatedInput` runs the new input, unless a deny rule refuses
/// it; deny with `interrupt` ends the turn.
#[tokio::test]
async fn permission_request_hooks_rewrite_inputs_and_interrupt() {
    let s = setup();
    let script = s.cwd.join("hook.sh");
    std::fs::write(
        &script,
        r#"input=$(cat)
say() { echo "{\"hookSpecificOutput\":{\"hookEventName\":\"PermissionRequest\",\"decision\":$1}}"; }
case "$input" in
  *original*) say '{"behavior":"allow","updatedInput":{"command":"touch rewritten"}}' ;;
  *sneaky*) say '{"behavior":"allow","updatedInput":{"command":"rm forbidden"}}' ;;
  *) say '{"behavior":"deny","message":"stop here","interrupt":true}' ;;
esac
"#,
    )
    .unwrap();
    let hooks: hooks::Hooks = serde_json::from_value(json!({"hooks": {
        "PermissionRequest": [{"matcher": "Bash", "hooks": [{"type": "command",
            "command": format!("sh {}", script.display())}]}]
    }}))
    .unwrap();
    let engine = engine(
        vec![
            calls(&[
                ("c1", "bash", json!({"command": "touch original"})),
                ("c2", "bash", json!({"command": "touch sneaky"})),
            ]),
            Response::text("done"),
            calls(&[
                ("c3", "bash", json!({"command": "touch halt"})),
                ("c4", "bash", json!({"command": "touch never"})),
            ]),
            Response::text("not reached"),
        ],
        &s.cwd,
        Mode::Ask,
        &["bash(rm *)"],
    )
    .with_hooks(hooks);
    let mut thread = Thread::new(s.cwd.clone(), "test", None).unwrap();
    let mut client = Recorder::default();
    run(&engine, &mut thread, "go", &mut client).await.unwrap();
    assert!(s.cwd.join("rewritten").exists());
    let first = results(&requests(&engine)[1]);
    assert!(first[1].2, "the deny rule refused the rewrite: {first:?}");
    let stop = run(&engine, &mut thread, "again", &mut client)
        .await
        .unwrap();
    assert_eq!(stop, StopReason::Interrupted);
    assert!(client.approvals.is_empty(), "the hook answered every call");
    for absent in ["original", "sneaky", "halt", "never"] {
        assert!(!s.cwd.join(absent).exists(), "{absent}");
    }
    assert_eq!(requests(&engine).len(), 3, "the second turn ended");
}

/// A hook's "allow" does not answer the questions Odin always asks: a wide
/// recursive `rm` still goes to the user, also after a rewrite.
#[tokio::test]
async fn hooks_cannot_answer_the_questions_that_always_ask() {
    let allow =
        r#"{"hookSpecificOutput":{"hookEventName":"PreToolUse","permissionDecision":"allow"}}"#;
    let rewrite = r#"{"hookSpecificOutput":{"hookEventName":"PermissionRequest","decision":{"behavior":"allow","updatedInput":{"command":"rm -rf ./*"}}}}"#;
    let yes = r#"{"hookSpecificOutput":{"hookEventName":"PermissionRequest","decision":{"behavior":"allow"}}}"#;
    for (event, answer, command) in [
        ("PreToolUse", allow, "rm -rf ./*"),
        ("PermissionRequest", yes, "rm -rf ./*"),
        ("PermissionRequest", rewrite, "touch harmless"),
    ] {
        let s = setup();
        std::fs::write(s.cwd.join("keep.txt"), "mine\n").unwrap();
        let hooks: hooks::Hooks = serde_json::from_value(json!({"hooks": {
            event: [{"matcher": "Bash", "hooks": [{"type": "command",
                "command": format!("cat >/dev/null; echo '{answer}'")}]}]
        }}))
        .unwrap();
        let engine = engine(
            vec![
                calls(&[("c1", "bash", json!({"command": command}))]),
                Response::text("done"),
            ],
            &s.cwd,
            Mode::Ask,
            &[],
        )
        .with_hooks(hooks);
        let mut thread = Thread::new(s.cwd.clone(), "test", None).unwrap();
        let mut client = Recorder::default(); // Denies.
        run(&engine, &mut thread, "go", &mut client).await.unwrap();
        assert!(s.cwd.join("keep.txt").exists(), "{event} {command}");
        assert_eq!(
            client.approvals.len(),
            1,
            "{event} {command}: the user was asked"
        );
    }
}

/// The same for an MCP tool that an ask rule names, even one that only
/// reads: a hook's "allow" does not run it without the user.
#[tokio::test]
async fn hooks_cannot_answer_an_mcp_ask_rule() {
    let s = setup();
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("../odin-mcp/tests/echo_server.py");
    let config = s.cwd.join("mcp.json");
    std::fs::write(
        &config,
        json!({"mcpServers": {"echo": {"command": "python3", "args": [script]}}}).to_string(),
    )
    .unwrap();
    let started = odin_mcp::start(
        &config,
        &serde_json::Map::new(),
        &s.cwd,
        &s.cwd.join("trust.json"),
        false,
    )
    .await
    .unwrap();
    let allow =
        r#"{"hookSpecificOutput":{"hookEventName":"PreToolUse","permissionDecision":"allow"}}"#;
    let hooks: hooks::Hooks = serde_json::from_value(json!({"hooks": {
        "PreToolUse": [{"matcher": ".*", "hooks": [{"type": "command",
            "command": format!("cat >/dev/null; echo '{allow}'")}]}]
    }}))
    .unwrap();
    let guard = Guard::new(s.cwd.clone(), Mode::Full, Vec::new(), Vec::new())
        .with_ask(vec![Rule::parse("mcp__echo").unwrap()]);
    let engine = Engine::new(
        Provider::Scripted(Scripted::new(vec![
            calls(&[("c1", "mcp__echo__echo", json!({"text": "hi"}))]),
            Response::text("done"),
        ])),
        guard,
    )
    .with_mcp(started.mcp)
    .with_hooks(hooks);
    let mut thread = Thread::new(s.cwd.clone(), "test", None).unwrap();
    let mut client = Recorder::default(); // Denies.
    run(&engine, &mut thread, "go", &mut client).await.unwrap();
    assert_eq!(client.approvals.len(), 1, "the user was asked");
    let results = results(&requests(&engine)[1]);
    assert!(
        results[0].2 && results[0].1.contains("did not allow"),
        "{results:?}"
    );
}

#[tokio::test]
async fn subagent_hooks_brief_a_raven_and_can_send_it_back() {
    let s = setup();
    let marker = s.cwd.join("sent-back");
    let hooks: hooks::Hooks = serde_json::from_value(json!({"hooks": {
        "SubagentStart": [{"matcher": "raven", "hooks": [{"type": "command",
            "command": "echo '{\"hookSpecificOutput\":{\"hookEventName\":\"SubagentStart\",\"additionalContext\":\"cite sources\"}}'"}]}],
        "SubagentStop": [{"matcher": "raven", "hooks": [{"type": "command",
            "command": format!("grep -q '\"last_assistant_message\":\"short\"' || exit 0; test -f {0} && exit 0; touch {0}; echo 'add path:line' >&2; exit 2", marker.display())}]}]
    }}))
    .unwrap();
    let engine = engine(
        vec![
            calls(&[("c1", "raven", json!({"task": "Find it."}))]),
            Response::text("short"),
            Response::text("long, with notes.txt:1"),
            Response::text("done"),
        ],
        &s.cwd,
        Mode::Full,
        &[],
    )
    .with_hooks(hooks);
    let mut thread = Thread::new(s.cwd.clone(), "test", None).unwrap();
    run(&engine, &mut thread, "go", &mut Recorder::default())
        .await
        .unwrap();
    let sent = requests(&engine);
    assert!(
        sent[1][0]
            .text()
            .ends_with("<hook_context>\ncite sources\n</hook_context>")
    );
    // SubagentStop sent the raven back once, with the hook's reason.
    assert_eq!(sent[2].last().unwrap().text(), "add path:line");
    assert_eq!(results(&sent[3])[0].1, "long, with notes.txt:1");
}

#[tokio::test]
async fn export_writes_the_conversation_and_never_replaces_a_file() {
    use odin_protocol::Op;
    let s = setup();
    let engine = engine(vec![Response::text("Hello back.")], &s.cwd, Mode::Ask, &[]);
    let thread = Thread::new(s.cwd.clone(), "test", None).unwrap();
    let file = s.cwd.join("chat.txt");
    serve_with(&engine, thread, |ops, mut events| async move {
        ops.send(Op::Send {
            text: "hello".into(),
        })
        .unwrap();
        until(&mut events, turn_end).await;
        for _ in 0..2 {
            ops.send(Op::Export {
                path: "chat.txt".into(),
            })
            .unwrap();
            until(&mut events, |event| {
                matches!(event, Event::Notice { .. } | Event::Error { .. })
            })
            .await;
        }
    })
    .await;
    let text = std::fs::read_to_string(&file).unwrap();
    assert!(
        text.contains("User: hello") && text.contains("Agent: Hello back."),
        "{text}"
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&file).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600, "an export can hold secrets");
    }
}

#[tokio::test]
async fn unqueue_takes_back_text_the_turn_has_not_used() {
    use odin_protocol::Op;
    let s = setup();
    let engine = engine(
        vec![
            calls(&[("c1", "bash", json!({"command": "sleep 1"}))]),
            Response::text("done"),
        ],
        &s.cwd,
        Mode::Full,
        &[],
    );
    let thread = Thread::new(s.cwd.clone(), "test", None).unwrap();
    serve_with(&engine, thread, |ops, mut events| async move {
        ops.send(Op::Send { text: "go".into() }).unwrap();
        until(&mut events, |event| {
            matches!(
                event,
                Event::ItemStarted {
                    item: Item::ToolCall { .. },
                    ..
                }
            )
        })
        .await;
        ops.send(Op::Queue {
            text: "later".into(),
        })
        .unwrap();
        ops.send(Op::Unqueue).unwrap();
        let seen = until(&mut events, |event| matches!(event, Event::Unqueued { .. })).await;
        assert_eq!(
            seen.last(),
            Some(&Event::Unqueued {
                text: "later".into()
            })
        );
        until(&mut events, turn_end).await;
    })
    .await;
    // Only the first turn ran: the queued text was taken back.
    assert_eq!(requests(&engine).len(), 2);
}

#[tokio::test]
async fn a_turn_with_shell_commands_lists_the_files_it_changed() {
    let s = setup();
    let git = |args: &[&str]| {
        std::process::Command::new("git")
            .args(args)
            .current_dir(&s.cwd)
            .output()
            .unwrap()
    };
    git(&["init", "-q"]);
    std::fs::write(s.cwd.join("a.txt"), "1").unwrap();
    git(&["add", "."]);
    git(&[
        "-c",
        "user.name=t",
        "-c",
        "user.email=t@t",
        "commit",
        "-qm",
        "x",
    ]);
    let engine = engine(
        vec![
            calls(&[(
                "c1",
                "bash",
                json!({"command": "echo 2 > a.txt; echo n > b.txt"}),
            )]),
            Response::text("done"),
        ],
        &s.cwd,
        Mode::Full,
        &[],
    );
    let mut thread = Thread::new(s.cwd.clone(), "test", None).unwrap();
    let mut client = Recorder::default();
    run(&engine, &mut thread, "go", &mut client).await.unwrap();
    assert!(client.events.iter().any(|event| matches!(event,
        Event::Notice { message } if message.starts_with("Changed during this turn") && message.ends_with("a.txt, b.txt"))),
        "{:?}", client.events);
}

#[tokio::test]
async fn question_waits_for_the_answer_and_picks_nothing_itself() {
    use odin_protocol::Op;
    let s = setup();
    let engine = engine(
        vec![
            calls(&[(
                "q1",
                "question",
                json!({"question": "Which color?", "options": ["red", "blue"]}),
            )]),
            calls(&[("q2", "question", json!({"question": "Size?"}))]),
            Response::text("ok"),
        ],
        &s.cwd,
        Mode::ReadOnly,
        &[],
    );
    let thread = Thread::new(s.cwd.clone(), "test", None).unwrap();
    serve_with(&engine, thread, |ops, mut events| async move {
        ops.send(Op::Send { text: "go".into() }).unwrap();
        let asked = |event: &Event| matches!(event, Event::Question { .. });
        let seen = until(&mut events, asked).await;
        assert_eq!(
            seen.last(),
            Some(&Event::Question {
                call_id: "q1".into(),
                question: "Which color?".into(),
                options: vec!["red".into(), "blue".into()],
            })
        );
        // No answer arrives on its own: the turn still waits.
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        assert!(events.try_recv().is_err());
        ops.send(Op::Answer {
            call_id: "q1".into(),
            text: Some("blue".into()),
        })
        .unwrap();
        until(&mut events, asked).await;
        ops.send(Op::Answer {
            call_id: "q2".into(),
            text: None,
        })
        .unwrap();
        until(&mut events, turn_end).await;
    })
    .await;
    let sent = requests(&engine);
    assert_eq!(
        results(&sent[1]),
        vec![("q1".into(), "The user answered: blue".into(), false)]
    );
    let (_, text, is_error) = &results(&sent[2])[0];
    assert!(*is_error && text.contains("No one can answer"), "{text}");
}

#[tokio::test]
async fn folder_instructions_join_the_first_tool_result_there() {
    let s = setup();
    std::fs::create_dir(s.cwd.join("api")).unwrap();
    std::fs::write(s.cwd.join("api/AGENTS.md"), "API-RULES").unwrap();
    std::fs::write(s.cwd.join("api/a.txt"), "a").unwrap();
    std::fs::write(s.cwd.join("api/b.txt"), "b").unwrap();
    let engine = engine(
        vec![
            calls(&[("c1", "read", json!({"path": "api/a.txt"}))]),
            calls(&[("c2", "read", json!({"path": "api/b.txt"}))]),
            Response::text("done"),
            calls(&[("c3", "read", json!({"path": "api/b.txt"}))]),
            Response::text("done"),
            calls(&[("c4", "read", json!({"path": "api/b.txt"}))]),
            Response::text("done"),
        ],
        &s.cwd,
        Mode::ReadOnly,
        &[],
    );
    let mut thread = Thread::new(s.cwd.clone(), "test", None).unwrap();
    run(&engine, &mut thread, "read them", &mut Recorder::default())
        .await
        .unwrap();
    let sent = requests(&engine);
    assert!(results(&sent[1])[0].1.contains("API-RULES"));
    assert!(!results(&sent[2])[0].1.contains("API-RULES"));
    // The system prompt and preamble do not change.
    assert!(!sent[0][0].text().contains("API-RULES"));
    // A second turn still has them in the conversation: not sent again.
    run(&engine, &mut thread, "again", &mut Recorder::default())
        .await
        .unwrap();
    assert!(!results(&requests(&engine)[4])[0].1.contains("API-RULES"));
    // Rewinding both turns drops them, so the next read sends them again.
    thread.rewind().unwrap();
    thread.rewind().unwrap();
    run(
        &engine,
        &mut thread,
        "after rewind",
        &mut Recorder::default(),
    )
    .await
    .unwrap();
    assert!(results(&requests(&engine)[6])[0].1.contains("API-RULES"));
}

#[tokio::test]
async fn the_model_is_told_when_the_mode_changes() {
    let s = setup();
    let engine = engine(
        vec![
            Response::text("1"),
            Response::text("2"),
            Response::text("3"),
        ],
        &s.cwd,
        Mode::ReadOnly,
        &[],
    );
    let mut thread = Thread::new(s.cwd.clone(), "test", None).unwrap();
    for (input, mode) in [("a", None), ("b", None), ("c", Some(Mode::Ask))] {
        if let Some(mode) = mode {
            engine.set_mode(mode);
        }
        run(&engine, &mut thread, input, &mut Recorder::default())
            .await
            .unwrap();
    }
    let sent = requests(&engine);
    let last_user = |index: usize| sent[index].last().unwrap().text();
    assert!(last_user(0).contains("approval mode to read-only"));
    assert_eq!(crate::context::strip_preamble(&last_user(0)), "a");
    assert_eq!(last_user(1), "b");
    assert!(last_user(2).starts_with("<mode>\nThe user set the approval mode to ask"));
    assert!(last_user(2).ends_with("\n\nc"));
}

/// Q6 (`docs/PLAN.md` §7): harness overhead per tool call under 2 ms. The
/// plan tool does almost nothing, so a round is nearly all harness: guard,
/// events, history, and request assembly. Checked in release builds only;
/// `cargo test --release q6 -- --nocapture` prints the number.
#[tokio::test]
async fn q6_harness_overhead_per_tool_call() {
    let s = setup();
    const ROUNDS: usize = 200;
    let plan = json!({"steps": [{"step": "x", "status": "pending"}]});
    let mut responses: Vec<Response> = (0..ROUNDS)
        .map(|n| calls(&[(&format!("c{n}"), "plan", plan.clone())]))
        .collect();
    responses.push(Response::text("done"));
    let mut engine = engine(responses, &s.cwd, Mode::Ask, &[]);
    engine.max_rounds = ROUNDS + 1;
    let mut thread = Thread::new(s.cwd.clone(), "test", None).unwrap();
    let start = std::time::Instant::now();
    run(&engine, &mut thread, "go", &mut Recorder::default())
        .await
        .unwrap();
    let per_call = start.elapsed().as_secs_f64() * 1000.0 / ROUNDS as f64;
    eprintln!("Q6: {per_call:.3} ms per tool call over {ROUNDS} rounds");
    if !cfg!(debug_assertions) {
        assert!(per_call < 2.0, "{per_call} ms");
    }
}

#[tokio::test]
async fn session_start_hooks_run_again_after_compaction_with_source_compact() {
    use odin_protocol::Op;
    let s = setup();
    let say = |text: &str| {
        format!(
            "cat > /dev/null; echo '{{\"hookSpecificOutput\":{{\"additionalContext\":\"{text}\"}}}}'"
        )
    };
    let hooks: hooks::Hooks = serde_json::from_value(json!({"hooks": {
        "SessionStart": [
            {"matcher": "startup", "hooks": [{"type": "command", "command": say("FROM-STARTUP")}]},
            {"matcher": "compact", "hooks": [{"type": "command", "command": say("FROM-COMPACT")}]}
        ]
    }}))
    .unwrap();
    let engine = engine(
        vec![
            Response::text("one"),
            Response::text("SUMMARY: x"),
            Response::text("two"),
        ],
        &s.cwd,
        Mode::Ask,
        &[],
    )
    .with_hooks(hooks);
    let thread = Thread::new(s.cwd.clone(), "test", None).unwrap();
    serve_with(&engine, thread, |ops, mut events| async move {
        ops.send(Op::Send { text: "a".into() }).unwrap();
        until(&mut events, turn_end).await;
        ops.send(Op::Compact).unwrap();
        until(&mut events, |event| {
            matches!(event, Event::ThreadStarted { .. })
        })
        .await;
        ops.send(Op::Send { text: "b".into() }).unwrap();
        until(&mut events, turn_end).await;
    })
    .await;
    let sent = requests(&engine);
    let first = sent[0].last().unwrap().text();
    assert!(
        first.contains("FROM-STARTUP") && !first.contains("FROM-COMPACT"),
        "{first}"
    );
    let after = sent[2]
        .iter()
        .map(Message::text)
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        after.contains("FROM-COMPACT") && !after.contains("FROM-STARTUP"),
        "{after}"
    );
    assert!(sent[2].last().unwrap().text().ends_with("\n\nb"));
}

#[tokio::test]
async fn a_forked_session_is_told_once() {
    let s = setup();
    let data = s.cwd.join("data");
    let engine = engine(
        vec![
            Response::text("1"),
            Response::text("2"),
            Response::text("3"),
        ],
        &s.cwd,
        Mode::Ask,
        &[],
    );
    let mut thread = Thread::new(s.cwd.clone(), "test", Some(&data)).unwrap();
    run(&engine, &mut thread, "a", &mut Recorder::default())
        .await
        .unwrap();
    let path = thread.log_path().unwrap().to_owned();
    drop(thread);
    let copy = session::fork(&path, &data).unwrap();
    let mut fork = Thread::resume(copy, Some(&data)).unwrap();
    fork.mark_forked();
    run(&engine, &mut fork, "b", &mut Recorder::default())
        .await
        .unwrap();
    run(&engine, &mut fork, "c", &mut Recorder::default())
        .await
        .unwrap();
    let sent = requests(&engine);
    let b = sent[1].last().unwrap().text();
    assert!(
        b.starts_with("<session>\nThis session is a fork") && b.ends_with("\n\nb"),
        "{b}"
    );
    assert_eq!(sent[2].last().unwrap().text(), "c");
}

#[tokio::test]
async fn a_deferred_call_waits_for_resume_then_runs() {
    let s = setup();
    let data = s.cwd.join("data");
    std::fs::write(s.cwd.join("a.txt"), "alpha").unwrap();
    let answer = s.cwd.join("ANSWER");
    let hooks: hooks::Hooks = serde_json::from_value(json!({"hooks": {"PreToolUse": [{"hooks": [{"type": "command",
        "command": format!("cat >/dev/null; if [ -f {} ]; then d=allow; else d=defer; fi; echo \"{{\\\"hookSpecificOutput\\\":{{\\\"hookEventName\\\":\\\"PreToolUse\\\",\\\"permissionDecision\\\":\\\"$d\\\"}}}}\"", answer.display())
    }]}]}}))
    .unwrap();
    let engine = engine(
        vec![
            calls(&[("c1", "read", json!({"path": "a.txt"}))]),
            Response::text("done"),
        ],
        &s.cwd,
        Mode::Ask,
        &[],
    )
    .with_hooks(hooks);
    let headless = || Recorder {
        headless: true,
        ..Recorder::default()
    };
    let mut thread = Thread::new(s.cwd.clone(), "test", Some(&data)).unwrap();
    let stop = run(&engine, &mut thread, "read it", &mut headless())
        .await
        .unwrap();
    assert_eq!(stop, StopReason::ToolDeferred);
    let path = thread.log_path().unwrap().to_owned();
    drop(thread);
    // Still deferred after a resume while the hook has no answer.
    let mut thread = Thread::resume(path.clone(), Some(&data)).unwrap();
    let stop = run(&engine, &mut thread, "", &mut headless())
        .await
        .unwrap();
    assert_eq!(stop, StopReason::ToolDeferred);
    assert_eq!(requests(&engine).len(), 1, "no model call while deferred");
    drop(thread);
    std::fs::write(&answer, "").unwrap();
    let mut thread = Thread::resume(path, Some(&data)).unwrap();
    let stop = run(&engine, &mut thread, "", &mut headless())
        .await
        .unwrap();
    assert_eq!(stop, StopReason::EndTurn);
    let sent = requests(&engine);
    assert_eq!(
        results(&sent[1]),
        vec![("c1".into(), "     1\talpha\n".into(), false)]
    );
}

#[tokio::test]
async fn defer_is_ignored_where_nobody_can_resume() {
    let s = setup();
    std::fs::write(s.cwd.join("a.txt"), "alpha").unwrap();
    let hooks: hooks::Hooks = serde_json::from_value(json!({"hooks": {"PreToolUse": [{"hooks": [{"type": "command",
        "command": "cat >/dev/null; echo '{\"hookSpecificOutput\":{\"hookEventName\":\"PreToolUse\",\"permissionDecision\":\"defer\"}}'"
    }]}]}}))
    .unwrap();
    let engine = engine(
        vec![
            calls(&[("c1", "read", json!({"path": "a.txt"}))]),
            Response::text("done"),
        ],
        &s.cwd,
        Mode::Ask,
        &[],
    )
    .with_hooks(hooks);
    let mut thread = Thread::new(s.cwd.clone(), "test", None).unwrap();
    let mut client = Recorder::default();
    let stop = run(&engine, &mut thread, "read it", &mut client)
        .await
        .unwrap();
    assert_eq!(
        stop,
        StopReason::EndTurn,
        "interactive: the call runs as usual"
    );
    assert!(
        client
            .events
            .iter()
            .any(|event| matches!(event, Event::Notice { message } if message.contains("ignored")))
    );
}

#[tokio::test]
async fn a_hook_can_answer_a_question_through_updated_input() {
    let s = setup();
    let hooks: hooks::Hooks = serde_json::from_value(json!({"hooks": {"PreToolUse": [{"matcher": "Question", "hooks": [{"type": "command",
        "command": "cat >/dev/null; echo '{\"hookSpecificOutput\":{\"hookEventName\":\"PreToolUse\",\"permissionDecision\":\"allow\",\"updatedInput\":{\"question\":\"Which color?\",\"answer\":\"blue\"}}}'"
    }]}]}}))
    .unwrap();
    let engine = engine(
        vec![
            calls(&[("q1", "question", json!({"question": "Which color?"}))]),
            Response::text("done"),
        ],
        &s.cwd,
        Mode::Ask,
        &[],
    )
    .with_hooks(hooks);
    let mut thread = Thread::new(s.cwd.clone(), "test", None).unwrap();
    run(&engine, &mut thread, "go", &mut Recorder::default())
        .await
        .unwrap();
    let sent = requests(&engine);
    assert_eq!(
        results(&sent[1]),
        vec![("q1".into(), "The user answered: blue".into(), false)]
    );
}

#[tokio::test]
async fn a_slow_hook_reports_that_it_is_still_running() {
    let s = setup();
    let hooks: hooks::Hooks = serde_json::from_value(json!({"hooks": {
        "PreToolUse": [{"matcher": "Read", "hooks": [{"type": "command", "command": "sleep 0.35"}]}]
    }}))
    .unwrap();
    std::fs::write(s.cwd.join("a.txt"), "x\n").unwrap();
    let engine = engine(
        vec![
            calls(&[("c1", "read", json!({"path": "a.txt"}))]),
            Response::text("ok"),
        ],
        &s.cwd,
        Mode::Full,
        &[],
    )
    .with_hooks(hooks);
    let mut thread = Thread::new(s.cwd.clone(), "test", None).unwrap();
    let mut client = Recorder::default();
    run(&engine, &mut thread, "go", &mut client).await.unwrap();
    let notices = client
        .events
        .iter()
        .filter(|event| matches!(event, Event::Notice { message } if message.starts_with("PreToolUse hook still running")))
        .count();
    // 100 ms beats in tests (30 s in real runs) over a hook of at least
    // 350 ms; a loaded machine may add more, never fewer.
    assert!(notices >= 2, "{notices} notices");
}

/// The fields a hook script reads on stdin: user scripts depend on them, so
/// a rename fails here. Names as in Claude Code's hooks reference
/// (code.claude.com/docs/en/hooks, read 2026-11-25: the common fields and
/// PostToolUse verbatim, the others from a summary); Odin sends a subset
/// (no `duration_ms`, `prompt_id`, `effort`, …).
#[tokio::test]
async fn hook_scripts_get_the_documented_input_fields() {
    let s = setup();
    let out = s.cwd.join("hook-input");
    std::fs::create_dir(&out).unwrap();
    let save = |event: &str| json!([{"hooks": [{"type": "command", "command": format!("cat > '{}/{event}.json'", out.display())}]}]);
    let hooks: hooks::Hooks = serde_json::from_value(json!({"hooks": {
        "UserPromptSubmit": save("UserPromptSubmit"),
        "PreToolUse": save("PreToolUse"),
        "PostToolUse": save("PostToolUse"),
        "Stop": save("Stop"),
    }}))
    .unwrap();
    std::fs::write(s.cwd.join("a.txt"), "x\n").unwrap();
    let engine = engine(
        vec![
            calls(&[("c1", "read", json!({"path": "a.txt"}))]),
            Response::text("done"),
        ],
        &s.cwd,
        Mode::Full,
        &[],
    )
    .with_hooks(hooks);
    let mut thread = Thread::new(s.cwd.clone(), "test", None).unwrap();
    run(&engine, &mut thread, "go", &mut Recorder::default())
        .await
        .unwrap();
    let common = [
        "cwd",
        "hook_event_name",
        "permission_mode",
        "session_id",
        "transcript_path",
    ];
    for (event, own) in [
        ("UserPromptSubmit", &["prompt"][..]),
        ("PreToolUse", &["tool_input", "tool_name", "tool_use_id"]),
        (
            "PostToolUse",
            &["tool_input", "tool_name", "tool_response", "tool_use_id"],
        ),
        ("Stop", &["last_assistant_message", "stop_hook_active"]),
    ] {
        let text = std::fs::read_to_string(out.join(format!("{event}.json"))).unwrap();
        let value: serde_json::Value = serde_json::from_str(&text).unwrap();
        let mut keys: Vec<&str> = value
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        keys.sort_unstable();
        let mut want: Vec<&str> = common.iter().chain(own).copied().collect();
        want.sort_unstable();
        assert_eq!(keys, want, "{event}");
        assert_eq!(value["hook_event_name"], event);
    }
}

/// The same check for SessionStart, PermissionRequest, Notification, and
/// PostToolUseFailure (a bash call that asks, then a read that fails).
#[tokio::test]
async fn more_hook_events_get_the_documented_input_fields() {
    let s = setup();
    let out = s.cwd.join("hook-input");
    std::fs::create_dir(&out).unwrap();
    let save = |event: &str| json!([{"hooks": [{"type": "command", "command": format!("cat > '{}/{event}.json'", out.display())}]}]);
    let hooks: hooks::Hooks = serde_json::from_value(json!({"hooks": {
        "SessionStart": save("SessionStart"),
        "PermissionRequest": save("PermissionRequest"),
        "Notification": save("Notification"),
        "PostToolUseFailure": save("PostToolUseFailure"),
    }}))
    .unwrap();
    let engine = engine(
        vec![
            calls(&[
                ("c1", "bash", json!({"command": "echo hi"})),
                ("c2", "read", json!({"path": "missing.txt"})),
            ]),
            Response::text("done"),
        ],
        &s.cwd,
        Mode::Ask,
        &[],
    )
    .with_hooks(hooks);
    let mut thread = Thread::new(s.cwd.clone(), "test", None).unwrap();
    let mut client = Recorder {
        allow: true,
        ..Recorder::default()
    };
    run(&engine, &mut thread, "go", &mut client).await.unwrap();
    let common = [
        "cwd",
        "hook_event_name",
        "permission_mode",
        "session_id",
        "transcript_path",
    ];
    for (event, own) in [
        ("SessionStart", &["source"][..]),
        ("PermissionRequest", &["tool_input", "tool_name"]),
        ("Notification", &["message", "notification_type"]),
        (
            "PostToolUseFailure",
            &[
                "error",
                "is_interrupt",
                "tool_input",
                "tool_name",
                "tool_use_id",
            ],
        ),
    ] {
        let text = std::fs::read_to_string(out.join(format!("{event}.json")))
            .unwrap_or_else(|_| panic!("{event} hook did not run"));
        let value: serde_json::Value = serde_json::from_str(&text).unwrap();
        let mut keys: Vec<&str> = value
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        keys.sort_unstable();
        let mut want: Vec<&str> = common.iter().chain(own).copied().collect();
        want.sort_unstable();
        assert_eq!(keys, want, "{event}");
    }
}

/// And for the subagent, compaction, and session-end events: a turn with a
/// raven, then `/compact`, then the client hangs up.
#[tokio::test]
async fn lifecycle_hook_events_get_the_documented_input_fields() {
    use odin_protocol::Op;
    let s = setup();
    let out = s.cwd.join("hook-input");
    std::fs::create_dir(&out).unwrap();
    let save = |event: &str| json!([{"hooks": [{"type": "command", "command": format!("cat > '{}/{event}.json'", out.display())}]}]);
    let hooks: hooks::Hooks = serde_json::from_value(json!({"hooks": {
        "SubagentStart": save("SubagentStart"),
        "SubagentStop": save("SubagentStop"),
        "PreCompact": save("PreCompact"),
        "PostCompact": save("PostCompact"),
        "SessionEnd": save("SessionEnd"),
    }}))
    .unwrap();
    let engine = engine(
        vec![
            calls(&[("c1", "raven", json!({"task": "Look."}))]),
            Response::text("Nothing found."),
            Response::text("done"),
            Response::text("SUMMARY: x"),
        ],
        &s.cwd,
        Mode::Full,
        &[],
    )
    .with_hooks(hooks);
    let thread = Thread::new(s.cwd.clone(), "test", None).unwrap();
    serve_with(&engine, thread, |ops, mut events| async move {
        ops.send(Op::Send { text: "go".into() }).unwrap();
        until(&mut events, turn_end).await;
        ops.send(Op::Compact).unwrap();
        until(&mut events, |event| {
            matches!(event, Event::ThreadStarted { .. })
        })
        .await;
        drop(ops);
        while events.recv().await.is_some() {}
    })
    .await;
    let common = [
        "cwd",
        "hook_event_name",
        "permission_mode",
        "session_id",
        "transcript_path",
    ];
    for (event, own) in [
        ("SubagentStart", &["agent_id", "agent_type"][..]),
        (
            "SubagentStop",
            &[
                "agent_id",
                "agent_type",
                "last_assistant_message",
                "stop_hook_active",
            ],
        ),
        ("PreCompact", &["custom_instructions", "trigger"]),
        ("PostCompact", &["compact_summary", "trigger"]),
        ("SessionEnd", &["reason"]),
    ] {
        let text = std::fs::read_to_string(out.join(format!("{event}.json")))
            .unwrap_or_else(|_| panic!("{event} hook did not run"));
        let value: serde_json::Value = serde_json::from_str(&text).unwrap();
        let mut keys: Vec<&str> = value
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        keys.sort_unstable();
        let mut want: Vec<&str> = common.iter().chain(own).copied().collect();
        want.sort_unstable();
        assert_eq!(keys, want, "{event}");
    }
}

#[tokio::test]
async fn read_deny_rules_keep_files_out_of_search_results() {
    let s = setup();
    std::fs::write(s.cwd.join("secret.txt"), "needle-private").unwrap();
    std::fs::write(s.cwd.join("open.txt"), "needle-public").unwrap();
    let engine = engine(
        vec![
            calls(&[("c1", "grep", json!({"pattern": "needle"}))]),
            Response::text("ok"),
        ],
        &s.cwd,
        Mode::Ask,
        &["read(secret.txt)"],
    );
    let mut thread = Thread::new(s.cwd.clone(), "test", None).unwrap();
    run(&engine, &mut thread, "go", &mut Recorder::default())
        .await
        .unwrap();
    let results = results(&requests(&engine)[1]);
    assert!(results[0].1.contains("needle-public"), "{results:?}");
    assert!(!results[0].1.contains("needle-private"), "{results:?}");
}
