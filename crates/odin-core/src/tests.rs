use super::*;
use odin_llm::{Response, Scripted};
use serde_json::json;

#[derive(Default)]
struct Recorder {
    events: Vec<Event>,
    approvals: Vec<ApprovalRequest>,
    allow: bool,
}

impl Client for Recorder {
    fn event(&mut self, event: Event) {
        self.events.push(event);
    }

    fn approve(&mut self, request: &ApprovalRequest) -> impl Future<Output = bool> + Send {
        self.approvals.push(request.clone());
        let allow = self.allow;
        async move { allow }
    }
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
    let stop = engine
        .run_turn(&mut thread, "hi", &mut client)
        .await
        .unwrap();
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
    let stop = engine
        .run_turn(&mut thread, "look", &mut client)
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
        engine
            .run_turn(&mut thread, "run it", &mut client)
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
    engine
        .run_turn(&mut thread, "go", &mut client)
        .await
        .unwrap();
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
    engine
        .run_turn(&mut thread, "go", &mut Recorder::default())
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
    let stop = engine
        .run_turn(&mut thread, "go", &mut Recorder::default())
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
    let error = engine.run_turn(&mut thread, "go", &mut client).await;
    assert!(matches!(error, Err(Error::Provider(_))));
    assert!(matches!(client.events.last(), Some(Event::Error { .. })));
}

#[tokio::test]
async fn resume_restores_history_and_closes_dangling_calls() {
    let s = setup();
    let data = s.cwd.join("data");
    let engine1 = engine(vec![Response::text("first")], &s.cwd, Mode::Ask, &[]);
    let mut thread = Thread::new(s.cwd.clone(), "test", Some(&data)).unwrap();
    engine1
        .run_turn(&mut thread, "one", &mut Recorder::default())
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
    engine2
        .run_turn(&mut resumed, "two", &mut Recorder::default())
        .await
        .unwrap();
    let last_request = requests(&engine2).pop().unwrap();
    let last = last_request.last().unwrap();
    assert!(
        matches!(&last.content[0], Part::ToolResult { call_id, is_error: true, .. } if call_id == "c9")
    );
    assert_eq!(last.text(), "two", "no second preamble");
}
