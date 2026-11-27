use super::*;

fn config() -> Config {
    Config {
        model: "claude-opus-5-5".into(),
        mode: "ask".into(),
        cwd: "/work".into(),
        context_window: Some(1_000_000),
        root: std::path::PathBuf::from("/nonexistent"),
        sandbox: Some(true),
        price: Some([4.0, 20.0, 0.2]),
        history_file: None,
        fullscreen: false,
        status_command: None,
        status_padding: 1,
        status_refresh: None,
        sessions_dir: Some("/data/sessions".into()),
        skills: vec!["review".into(), "release-notes".into()],
    }
}

fn app() -> App {
    let mut app = App::new(config(), 60, 24);
    app.take_history();
    app
}

/// Text without style codes, as a terminal copy returns it.
fn plain(line: &str) -> String {
    let mut out = String::new();
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        if c == '\x1b' {
            for c in chars.by_ref() {
                if c.is_ascii_alphabetic() {
                    break;
                }
            }
        } else {
            out.push(c);
        }
    }
    out
}

fn key(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::NONE)
}

fn typed(app: &mut App, text: &str) {
    app.on_paste(text);
}

fn started(id: &str, item: Item) -> Event {
    Event::ItemStarted {
        item_id: id.into(),
        item,
    }
}

fn delta(id: &str, text: &str) -> Event {
    Event::ItemDelta {
        item_id: id.into(),
        delta: text.into(),
    }
}

fn agent() -> Item {
    Item::AgentMessage {
        text: String::new(),
    }
}

#[test]
fn streamed_markdown_copies_back_byte_exact() {
    let source = "# Plan\nUse **bold** and `code`:\n```rust\nfn main() {}\n```\nDone.";
    let mut app = app();
    app.on_event(started("1-1", agent()));
    // Odd split points, like a real stream.
    for piece in [
        "# Pl",
        "an\nUse **bo",
        "ld** and `co",
        "de`:\n```rust\nfn main() {}\n``",
        "`\nDone.",
    ] {
        app.on_event(delta("1-1", piece));
    }
    assert_eq!(
        plain(&app.frame().lines[0]),
        "Done.",
        "unfinished line is live"
    );
    app.on_event(Event::ItemCompleted {
        item_id: "1-1".into(),
        item: Item::AgentMessage {
            text: source.into(),
        },
    });
    let history = app.take_history();
    let copied: Vec<String> = history[1..].iter().map(|line| plain(line)).collect();
    assert_eq!(copied.join("\n"), source);
    assert!(history[1].starts_with(BOLD), "heading is styled");
    assert!(history[4].starts_with(CODE), "code block is styled");
}

#[test]
fn untrusted_text_cannot_reach_the_terminal() {
    let mut app = app();
    app.on_event(Event::Error {
        message: "bad \x1b]52;c;ZXZpbA==\x07 \x1b[2J news".into(),
    });
    app.on_event(started("1-1", agent()));
    app.on_event(delta("1-1", "evil \x1b[H\x1b[2Jtext\n"));
    for line in app.take_history() {
        for (index, _) in line.match_indices('\x1b') {
            assert!(
                line[index..].starts_with("\x1b[")
                    && !line[index..].starts_with("\x1b[2J")
                    && !line[index..].starts_with("\x1b[H"),
                "{line:?}"
            );
        }
    }
}

#[test]
fn enter_sends_or_steers_and_tab_queues() {
    let mut app = app();
    typed(&mut app, "hello");
    app.on_key(key(KeyCode::Enter));
    assert_eq!(
        std::mem::take(&mut app.ops),
        vec![Op::Send {
            text: "hello".into()
        }]
    );

    app.on_event(Event::TurnStarted {
        turn_id: "1".into(),
    });
    typed(&mut app, "also this");
    app.on_key(key(KeyCode::Enter));
    typed(&mut app, "later");
    app.on_key(key(KeyCode::Tab));
    assert_eq!(
        std::mem::take(&mut app.ops),
        vec![
            Op::Send {
                text: "also this".into()
            },
            Op::Queue {
                text: "later".into()
            }
        ]
    );
    let frame: Vec<String> = app.frame().lines.iter().map(|line| plain(line)).collect();
    assert!(frame.contains(&"↳ also this".to_owned()), "{frame:?}");

    // The engine takes the steer at a tool boundary.
    app.on_event(started(
        "1-2",
        Item::UserMessage {
            text: "also this".into(),
        },
    ));
    let frame: Vec<String> = app.frame().lines.iter().map(|line| plain(line)).collect();
    assert!(!frame.contains(&"↳ also this".to_owned()));

    // Esc interrupts; text the engine never took goes back to the input.
    app.on_key(key(KeyCode::Esc));
    assert_eq!(std::mem::take(&mut app.ops), vec![Op::Interrupt]);
    app.on_event(Event::TurnCompleted {
        turn_id: "1".into(),
        stop: StopReason::Interrupted,
        usage: Usage::default(),
    });
    assert_eq!(app.editor.text(), "later");
    assert!(!app.running());
}

#[test]
fn approvals_take_single_keys() {
    let mut app = app();
    app.on_event(Event::ApprovalRequested {
        request: ApprovalRequest {
            call_id: "c1".into(),
            tool: "edit".into(),
            subject: "src/a.rs".into(),
            input: serde_json::json!({
                "path": "src/a.rs",
                "old_string": "a\nb\nc",
                "new_string": "a\nB\nc"
            })
            .to_string(),
            reason: "changes a file".into(),
        },
    });
    let frame = app.frame();
    assert_eq!(frame.cursor, None, "no caret while a question waits");
    let shown: Vec<String> = frame.lines.iter().map(|line| plain(line)).collect();
    assert!(
        shown.contains(&"│ - b".to_owned()) && shown.contains(&"│ + B".to_owned()),
        "{shown:?}"
    );
    assert!(
        !shown.iter().any(|line| line.contains("- a")),
        "unchanged lines are hidden"
    );

    app.on_key(key(KeyCode::Char('x')));
    assert!(app.ops.is_empty(), "other keys do nothing");
    app.on_key(key(KeyCode::Char('a')));
    assert_eq!(
        app.ops,
        vec![Op::Approve {
            call_id: "c1".into(),
            answer: Answer::AllowSession
        }]
    );
    assert!(app.frame().cursor.is_some());
}

#[test]
fn long_commands_fit_the_screen() {
    let mut app = app();
    app.height = 12;
    app.on_event(Event::ApprovalRequested {
        request: ApprovalRequest {
            call_id: "c1".into(),
            tool: "bash".into(),
            subject: "x".repeat(5000),
            input: "{}".into(),
            reason: "runs a shell command".into(),
        },
    });
    let frame = app.frame();
    let rows: usize = frame.lines.iter().map(|line| rows(line, 60)).sum();
    assert!(rows < 12, "{rows} rows");
    assert!(plain(&frame.lines[frame.lines.len() - 2]).contains("y allow once"));
}

#[test]
fn modes_commands_and_paths() {
    let mut app = app();
    app.on_key(key(KeyCode::BackTab));
    typed(&mut app, "/mode read-only");
    app.on_key(key(KeyCode::Enter));
    typed(&mut app, "/new");
    app.on_key(key(KeyCode::Enter));
    typed(&mut app, "/usr/bin is missing");
    app.on_key(key(KeyCode::Enter));
    assert_eq!(
        app.ops,
        vec![
            Op::SetMode {
                mode: "accept-edits".into()
            },
            Op::SetMode {
                mode: "read-only".into()
            },
            Op::NewThread,
            Op::Send {
                text: "/usr/bin is missing".into()
            },
        ]
    );
    typed(&mut app, "/quit");
    app.on_key(key(KeyCode::Enter));
    assert!(app.quit);
}

#[test]
fn ctrl_c_interrupts_then_clears_then_quits() {
    let ctrl_c = KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL);
    let mut app = app();
    app.on_event(Event::TurnStarted {
        turn_id: "1".into(),
    });
    app.on_key(ctrl_c);
    assert_eq!(app.ops, vec![Op::Interrupt]);
    app.on_event(Event::TurnCompleted {
        turn_id: "1".into(),
        stop: StopReason::Interrupted,
        usage: Usage::default(),
    });
    typed(&mut app, "draft");
    app.on_key(ctrl_c);
    assert!(app.editor.is_empty() && !app.quit);
    app.on_key(KeyEvent::new(KeyCode::Up, KeyModifiers::NONE));
    assert_eq!(app.editor.text(), "draft", "Up brings a cleared draft back");
    app.on_key(ctrl_c);
    app.on_key(ctrl_c);
    assert!(app.quit);
}

#[test]
fn tool_results_show_a_short_preview() {
    let mut app = app();
    app.on_event(started(
        "t1",
        Item::ToolCall {
            name: "bash".into(),
            subject: "cargo test".into(),
            input: "{}".into(),
            output: None,
            is_error: false,
        },
    ));
    let frame: Vec<String> = app.frame().lines.iter().map(|line| plain(line)).collect();
    assert!(frame[0].ends_with("bash cargo test"), "{frame:?}");
    let output: String = (1..=9).map(|n| format!("line {n}\n")).collect();
    app.on_event(Event::ItemCompleted {
        item_id: "t1".into(),
        item: Item::ToolCall {
            name: "bash".into(),
            subject: "cargo test".into(),
            input: "{}".into(),
            output: Some(output),
            is_error: false,
        },
    });
    let history: Vec<String> = app.take_history().iter().map(|line| plain(line)).collect();
    assert_eq!(
        history,
        vec![
            "",
            "✓ bash cargo test",
            "  │ … 4 lines above",
            "  │ line 5",
            "  │ line 6",
            "  │ line 7",
            "  │ line 8",
            "  │ line 9",
        ]
    );
}

#[test]
fn footer_shows_mode_model_context_and_cache() {
    let mut app = app();
    app.on_event(Event::Usage {
        usage: Usage {
            input_tokens: 10_000,
            output_tokens: 1_000,
            cache_read_tokens: 30_000,
            cache_write_tokens: 0,
        },
    });
    let footer = plain(app.frame().lines.last().unwrap());
    assert!(footer.starts_with("ask "), "{footer}");
    app.width = 100;
    let wide = plain(app.frame().lines.last().unwrap());
    assert!(wide.starts_with("ask · shift+tab mode · /help"), "{wide}");
    assert!(
        footer.ends_with("claude-opus-5-5 · 4.1% context · cache 75% · $0.07"),
        "{footer}"
    );
}

#[test]
fn resumed_threads_show_their_last_items() {
    let mut app = app();
    let mut items = vec![Item::UserMessage { text: "old".into() }; 40];
    items.push(Item::Reasoning {
        text: "hidden".into(),
    });
    items.push(Item::ToolCall {
        name: "read".into(),
        subject: "a.txt".into(),
        input: "{}".into(),
        output: Some("No matches.".into()),
        is_error: false,
    });
    items.push(Item::AgentMessage {
        text: "line one\nline two".into(),
    });
    app.on_event(Event::ThreadStarted {
        thread_id: "t".into(),
        items,
    });
    let history: Vec<String> = app.take_history().iter().map(|line| plain(line)).collect();
    assert_eq!(history[1], "… 13 earlier items");
    assert!(!history.iter().any(|line| line.contains("hidden")));
    let end = &history[history.len() - 8..];
    assert_eq!(
        end,
        [
            "",
            "✓ read a.txt",
            "  │ No matches.",
            "",
            "line one",
            "line two",
            "",
            "── resumed ──"
        ]
    );
    assert!(!app.running());
}

#[test]
fn frame_cost_does_not_grow_with_the_transcript() {
    // Q5 (docs/PLAN.md §7): < 4 ms per frame with 10,000 transcript lines.
    let mut app = app();
    let mut screen = crate::render::Screen::new(120, 40);
    app.width = 120;
    app.height = 40;
    app.on_event(started("1-1", agent()));
    for n in 0..10_000 {
        app.on_event(delta(
            "1-1",
            &format!("line {n} with `code` and **bold** text\n"),
        ));
    }
    screen.draw(&app.take_history(), &app.frame());
    let start = Instant::now();
    for n in 0..100 {
        app.on_event(delta("1-1", &format!("tail {n} ")));
        app.tick += 1;
        screen.draw(&app.take_history(), &app.frame());
    }
    let per_frame = start.elapsed() / 100;
    assert!(
        per_frame < std::time::Duration::from_millis(4),
        "{per_frame:?}"
    );
}

#[test]
fn running_tools_show_their_latest_output() {
    let mut app = app();
    app.on_event(started(
        "t1",
        Item::ToolCall {
            name: "bash".into(),
            subject: "cargo build".into(),
            input: "{}".into(),
            output: None,
            is_error: false,
        },
    ));
    app.on_event(delta("t1", "one\ntwo\nthree\n"));
    app.on_event(delta("t1", "10%\r50%\r100%\n\x1b[31mfour\x1b[0m\n"));
    let frame: Vec<String> = app.frame().lines.iter().map(|line| plain(line)).collect();
    assert_eq!(frame[1..4], ["  │ three", "  │ 100%", "  │ four"]);
    assert!(
        app.take_history().is_empty(),
        "nothing goes to scrollback yet"
    );
}

#[test]
fn at_mentions_complete_file_paths() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("src")).unwrap();
    std::fs::write(dir.path().join("src/main.rs"), "").unwrap();
    std::fs::write(dir.path().join("src/many_matches.rs"), "").unwrap();
    std::fs::write(dir.path().join("README.md"), "").unwrap();
    let mut app = app();
    app.config.root = dir.path().to_owned();
    for c in "look at @mai".chars() {
        app.on_key(key(KeyCode::Char(c)));
    }
    let shown: Vec<String> = app.frame().lines.iter().map(|line| plain(line)).collect();
    assert!(shown.contains(&"tab @src/main.rs".to_owned()), "{shown:?}");
    app.on_key(key(KeyCode::Tab));
    assert_eq!(app.editor.text(), "look at @src/main.rs ");
    assert!(app.ops.is_empty(), "tab completed instead of queueing");
    let shown: Vec<String> = app.frame().lines.iter().map(|line| plain(line)).collect();
    assert!(!shown.iter().any(|line| line.starts_with("tab @")));
}

#[test]
fn notifications_only_when_unfocused() {
    let mut app = app();
    let done = Event::TurnCompleted {
        turn_id: "1".into(),
        stop: StopReason::EndTurn,
        usage: Usage::default(),
    };
    app.on_event(done.clone());
    assert_eq!(app.notify, None);
    app.focused = false;
    app.on_event(done);
    assert_eq!(app.notify.as_deref(), Some("Odin finished the turn"));
}

#[test]
fn prompts_are_kept_across_runs() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("history.jsonl");
    let make = || {
        let mut app = app();
        app.config.history_file = Some(file.clone());
        app.editor = Editor::with_history(load_history(Some(&file)));
        app
    };
    let mut first = make();
    for c in "line one\nline two".chars() {
        first.editor.insert(&c.to_string());
    }
    first.on_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    let mut second = make();
    second.on_key(KeyEvent::new(KeyCode::Up, KeyModifiers::NONE));
    assert_eq!(second.editor.text(), "line one\nline two");
}

#[test]
fn a_plan_shows_as_a_checklist() {
    let mut app = app();
    let input = r#"{"steps":[{"step":"read the code","status":"completed"},{"step":"fix the bug","status":"in_progress"},{"step":"run tests","status":"pending"}]}"#;
    app.on_event(Event::ItemCompleted {
        item_id: "p1".into(),
        item: Item::ToolCall {
            name: "plan".into(),
            subject: "1/3 done: fix the bug".into(),
            input: input.into(),
            output: Some("Plan updated: 1 of 3 steps completed.".into()),
            is_error: false,
        },
    });
    let history: Vec<String> = app.take_history().iter().map(|line| plain(line)).collect();
    let text = history.join("\n");
    assert!(
        text.contains("✓ read the code")
            && text.contains("▶ fix the bug")
            && text.contains("○ run tests"),
        "{history:?}"
    );
}

#[test]
fn status_line_gets_claude_style_json_and_shows_its_rows() {
    let mut app = app();
    assert!(app.status_due, "runs once at the start");
    app.on_event(Event::ThreadStarted {
        thread_id: "t1".into(),
        items: Vec::new(),
    });
    app.on_event(Event::Usage {
        usage: Usage {
            input_tokens: 100_000,
            output_tokens: 1_000,
            ..Usage::default()
        },
    });
    let input: serde_json::Value = serde_json::from_str(&app.status_input()).unwrap();
    assert_eq!(input["session_id"], "t1");
    assert_eq!(input["transcript_path"], "/data/sessions/t1.jsonl");
    assert_eq!(input["model"]["id"], "claude-opus-5-5");
    assert_eq!(input["context_window"]["used_percentage"], 10);
    assert_eq!(input["context_window"]["remaining_percentage"], 90);
    assert_eq!(input["cost"]["total_cost_usd"], 0.42);
    // Every field a status line script may read (Claude Code's names, plus
    // `odin`); a rename fails here.
    let keys = |value: &serde_json::Value| {
        let mut keys: Vec<String> = value.as_object().unwrap().keys().cloned().collect();
        keys.sort();
        keys.join(",")
    };
    assert_eq!(
        keys(&input),
        "context_window,cost,cwd,model,odin,session_id,transcript_path,version,workspace"
    );
    assert_eq!(keys(&input["model"]), "display_name,id");
    assert_eq!(keys(&input["workspace"]), "current_dir,project_dir");
    assert_eq!(
        keys(&input["context_window"]),
        "context_window_size,remaining_percentage,total_input_tokens,total_output_tokens,used_percentage"
    );
    assert_eq!(keys(&input["odin"]), "mode");
    app.status = vec!["main · 3 files".into()];
    let frame = app.frame();
    let rows: Vec<String> = frame.lines.iter().map(|line| plain(line)).collect();
    assert_eq!(rows[rows.len() - 2], " main · 3 files");
}

#[test]
fn double_esc_rewinds_and_puts_the_prompt_back() {
    let mut app = app();
    app.on_paste("fix the bug");
    app.on_key(key(KeyCode::Enter));
    app.on_event(Event::TurnStarted {
        turn_id: "1".into(),
    });
    app.on_event(Event::TurnCompleted {
        turn_id: "1".into(),
        stop: StopReason::EndTurn,
        usage: Usage::default(),
    });
    app.ops.clear();
    app.on_key(key(KeyCode::Esc));
    assert!(app.ops.is_empty(), "one Esc does nothing");
    app.on_key(key(KeyCode::Esc));
    assert_eq!(app.ops, [Op::Rewind]);
    assert_eq!(app.editor.text(), "fix the bug");
}

#[test]
fn slash_commands_are_suggested_and_tab_completes() {
    let mut app = app();
    app.on_paste("/re");
    let rows: Vec<String> = app.frame().lines.iter().map(|line| plain(line)).collect();
    assert!(
        rows.iter()
            .any(|row| row == "tab /rewind  /review  /release-notes"),
        "{rows:?}"
    );
    app.on_key(key(KeyCode::Tab));
    assert_eq!(app.editor.text(), "/rewind ");
    assert!(app.ops.is_empty(), "completing does not send");
    let rows: Vec<String> = app.frame().lines.iter().map(|line| plain(line)).collect();
    assert!(!rows.iter().any(|row| row.starts_with("tab /")));
}

#[test]
fn a_skill_runs_as_a_slash_command() {
    let mut app = app();
    app.on_paste("/rev");
    let rows: Vec<String> = app.frame().lines.iter().map(|line| plain(line)).collect();
    assert!(rows.iter().any(|row| row == "tab /review"), "{rows:?}");
    app.editor.set("/review src/lib.rs".into());
    app.on_key(key(KeyCode::Enter));
    assert_eq!(
        app.ops,
        [Op::Send {
            text: "Load the skill `review` with the skill tool and follow it.\n\nsrc/lib.rs".into()
        }]
    );
}

#[test]
fn pasted_invisible_characters_are_dropped() {
    let mut app = app();
    app.on_paste("fix\u{200b} it\u{e0049}\u{e0067}\u{feff} ls \u{202e}x");
    assert_eq!(app.editor.text(), "fix it ls <U+202E>x");
}

#[test]
fn long_pastes_show_as_a_chip_and_are_sent_whole() {
    let mut app = app();
    let long = "line\n".repeat(5);
    app.on_paste("look: ");
    app.on_paste(&long);
    assert_eq!(app.editor.text(), "look: [Pasted text #1 +5 lines]");
    app.on_key(key(KeyCode::Enter));
    assert_eq!(
        app.ops,
        [Op::Send {
            text: format!("look: <pasted_text>\n{long}\n</pasted_text>")
        }]
    );
}

#[test]
fn a_plan_in_read_only_mode_ends_with_how_to_start() {
    let mut app = app();
    app.on_event(Event::ModeChanged {
        mode: "read-only".into(),
    });
    app.take_history();
    app.on_event(Event::ItemStarted {
        item_id: "p1".into(),
        item: Item::ToolCall {
            name: "plan".into(),
            subject: String::new(),
            input: "{}".into(),
            output: None,
            is_error: false,
        },
    });
    app.on_event(Event::TurnCompleted {
        turn_id: "1".into(),
        stop: StopReason::EndTurn,
        usage: Usage::default(),
    });
    let text: String = app.take_history().iter().map(|line| plain(line)).collect();
    assert!(text.contains("Plan ready."), "{text}");
}

#[test]
fn up_takes_back_queued_text() {
    let mut app = app();
    app.on_event(Event::TurnStarted {
        turn_id: "1".into(),
    });
    app.on_paste("also check the tests");
    app.on_key(key(KeyCode::Tab));
    app.ops.clear();
    app.on_key(key(KeyCode::Up));
    assert_eq!(app.ops, [Op::Unqueue]);
    app.on_event(Event::Unqueued {
        text: "also check the tests".into(),
    });
    assert_eq!(app.editor.text(), "also check the tests");
    let rows: Vec<String> = app.frame().lines.iter().map(|line| plain(line)).collect();
    assert!(!rows.iter().any(|row| row.starts_with("↳")), "{rows:?}");
}

#[test]
fn enter_answers_the_models_question() {
    let mut app = app();
    app.on_event(Event::TurnStarted {
        turn_id: "1".into(),
    });
    app.on_event(Event::Question {
        call_id: "q1".into(),
        question: "Which color?".into(),
        options: vec!["red".into(), "blue".into()],
    });
    let text = app.take_history().join("\n");
    assert!(
        text.contains("Which color?") && text.contains("2. blue"),
        "{text}"
    );
    typed(&mut app, "2");
    app.on_key(key(KeyCode::Enter));
    app.on_event(Event::Question {
        call_id: "q2".into(),
        question: "Why?".into(),
        options: vec![],
    });
    typed(&mut app, "because");
    app.on_key(key(KeyCode::Enter));
    typed(&mut app, "steer");
    app.on_key(key(KeyCode::Enter));
    assert_eq!(
        app.ops,
        vec![
            Op::Answer {
                call_id: "q1".into(),
                text: Some("blue".into())
            },
            Op::Answer {
                call_id: "q2".into(),
                text: Some("because".into())
            },
            Op::Send {
                text: "steer".into()
            },
        ]
    );
}

#[test]
fn esc_esc_clears_typed_text_and_up_brings_it_back() {
    let mut app = app();
    typed(&mut app, "draft");
    app.on_key(key(KeyCode::Esc));
    assert_eq!(app.editor.text(), "draft", "one Esc keeps it");
    app.on_key(key(KeyCode::Esc));
    assert!(app.editor.is_empty() && app.ops.is_empty(), "no rewind");
    app.on_key(key(KeyCode::Up));
    assert_eq!(app.editor.text(), "draft");
}

#[test]
fn ctrl_x_ctrl_e_opens_the_editor_and_ctrl_e_alone_does_not() {
    let ctrl = |c| KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL);
    let mut app = app();
    typed(&mut app, "ab");
    app.on_key(ctrl('e'));
    assert!(!app.external_edit);
    app.on_key(ctrl('x'));
    app.on_key(ctrl('e'));
    assert!(app.external_edit);
    assert_eq!(app.editor.text(), "ab");
}

#[test]
fn patch_and_hashline_approvals_show_the_change() {
    let ask = |tool: &str, input: serde_json::Value| {
        let mut app = app();
        app.on_event(Event::ApprovalRequested {
            request: ApprovalRequest {
                call_id: "c1".into(),
                tool: tool.into(),
                subject: "a.rs".into(),
                input: input.to_string(),
                reason: "changes a file".into(),
            },
        });
        crate::render::strip_color(&app.frame().lines.join("\n"))
    };
    let patch = ask(
        "apply_patch",
        serde_json::json!({"input": "*** Begin Patch\n*** Update File: a.rs\n-old line\n+new line\n*** End Patch"}),
    );
    assert!(
        patch.contains("-old line") && patch.contains("+new line"),
        "{patch}"
    );
    let hashline = ask(
        "hashline_edit",
        serde_json::json!({"path": "a.rs", "edits": [{"start": "3#abc", "end": "4#def", "text": "fixed"}]}),
    );
    assert!(
        hashline.contains("@ 3#abc to 4#def") && hashline.contains("+ fixed"),
        "{hashline}"
    );
}

#[test]
fn help_lists_every_command() {
    let help = commands::HELP.join(" ");
    for name in commands::COMMANDS {
        assert!(help.contains(&format!("/{name}")), "/help misses /{name}");
    }
}

#[test]
fn header_makes_no_sandbox_claim_when_unknown() {
    let header = |sandbox| {
        let config = Config {
            sandbox,
            ..app().config.clone()
        };
        plain(&App::new(config, 60, 24).take_history()[0])
    };
    assert!(header(Some(true)).contains("sandbox on"));
    assert!(header(Some(false)).contains("no sandbox"));
    let unknown = header(None);
    assert!(!unknown.contains("sandbox"), "{unknown}");
    assert_eq!(unknown, "Odin · claude-opus-5-5 · ask · /work");
    let config = Config {
        mode: String::new(),
        sandbox: None,
        ..app().config.clone()
    };
    assert_eq!(
        plain(&App::new(config, 60, 24).take_history()[0]),
        "Odin · claude-opus-5-5 · /work"
    );
}

/// Any key and paste sequence, at any width, must leave a drawable frame.
#[test]
fn random_keys_and_pastes_never_panic() {
    const CODES: &[KeyCode] = &[
        KeyCode::Enter,
        KeyCode::Backspace,
        KeyCode::Delete,
        KeyCode::Left,
        KeyCode::Right,
        KeyCode::Up,
        KeyCode::Down,
        KeyCode::Home,
        KeyCode::End,
        KeyCode::Tab,
        KeyCode::BackTab,
        KeyCode::Esc,
        KeyCode::PageUp,
        KeyCode::PageDown,
    ];
    const TEXT: &[char] = &[
        'a', 'é', '日', '😀', ' ', '/', '@', '!', '\n', '\t', '\u{200b}',
    ];
    let mut state = 0x7e57_u64;
    let mut next = move |bound: usize| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        (state % bound as u64) as usize
    };
    for width in [0, 1, 2, 7, 60] {
        let mut app = app();
        app.width = width;
        app.height = [0, 1, 5][width % 3];
        for _ in 0..3000 {
            let mods = [
                KeyModifiers::NONE,
                KeyModifiers::CONTROL,
                KeyModifiers::ALT,
                KeyModifiers::SHIFT,
            ][next(4)];
            match next(6) {
                0 => {
                    let paste: String = (0..next(20)).map(|_| TEXT[next(TEXT.len())]).collect();
                    app.on_paste(&paste);
                }
                1 | 2 => {
                    // Half the time any ASCII letter, so Ctrl and Alt
                    // combinations (kill, yank, word moves) are all reached.
                    let c = if next(2) == 0 {
                        TEXT[next(TEXT.len())]
                    } else {
                        char::from(b'a' + next(26) as u8)
                    };
                    app.on_key(KeyEvent::new(KeyCode::Char(c), mods));
                }
                _ => app.on_key(KeyEvent::new(CODES[next(CODES.len())], mods)),
            }
            let _ = app.frame();
        }
    }
}

/// Events arrive in any order and repeat (a lost or replayed stream): the
/// UI must stay drawable. The events are the protocol's golden wire lines.
#[test]
fn random_event_order_with_keys_never_panics() {
    let golden = include_str!("../../../odin-protocol/src/wire_format.jsonl");
    let events: Vec<Event> = golden
        .lines()
        .filter(|line| line.contains("\"event\""))
        .map(|line| serde_json::from_str(line).expect(line))
        .collect();
    assert!(events.len() >= 14);
    let mut state = 0xe7e_u64;
    let mut next = move |bound: usize| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        (state % bound as u64) as usize
    };
    for width in [0, 1, 9, 60] {
        let mut app = app();
        app.width = width;
        for _ in 0..3000 {
            match next(5) {
                0 => app.on_key(key(KeyCode::Enter)),
                1 => app.on_key(key(KeyCode::Char('y'))),
                2 => app.on_key(key(KeyCode::Esc)),
                _ => app.on_event(events[next(events.len())].clone()),
            }
            let _ = app.frame();
        }
    }
}

/// The renderers draw whatever the app shows, at any terminal size, as the
/// real loop does: new history lines, then the frame.
#[test]
fn renderers_never_panic_on_random_sessions_at_tiny_sizes() {
    use crate::render::{FullScreen, Screen};
    let golden = include_str!("../../../odin-protocol/src/wire_format.jsonl");
    let events: Vec<Event> = golden
        .lines()
        .filter(|line| line.contains("\"event\""))
        .map(|line| serde_json::from_str(line).expect(line))
        .collect();
    // Long, wide, escape-laden text stresses wrapping and cursor math.
    let nasty = [
        "x".repeat(500),
        "日本語".repeat(120),
        "😀 emoji \u{200d}\u{200b} zero width ".repeat(40),
        "tab\there \x1b[31mred\x1b]0;t\x07 \r carriage".repeat(30),
        "line one\n\n\n".repeat(60),
    ];
    let mut events = events;
    for (index, text) in nasty.iter().enumerate() {
        let item = |kind: &str| {
            serde_json::json!({"event": "item_started", "item_id": format!("n{index}"),
                "item": {"kind": kind, "text": text}})
        };
        for kind in ["agent_message", "user_message", "reasoning"] {
            events.push(serde_json::from_value(item(kind)).unwrap());
        }
        events.push(
            serde_json::from_value(
                serde_json::json!({"event": "item_delta", "item_id": format!("n{index}"), "delta": text}),
            )
            .unwrap(),
        );
        events.push(
            serde_json::from_value(serde_json::json!({"event": "notice", "message": text}))
                .unwrap(),
        );
        // A finished tool call whose every field is long, wide or odd.
        for is_error in [false, true] {
            events.push(
                serde_json::from_value(serde_json::json!({"event": "item_completed",
                    "item_id": format!("t{index}"),
                    "item": {"kind": "tool_call", "name": text, "subject": text,
                        "input": text, "output": text, "is_error": is_error}}))
                .unwrap(),
            );
        }
    }
    // Approval prompts show the input (a diff for edits), so give them
    // long, wide and multi-line input of every shape.
    for (tool, input) in [
        (
            "edit",
            serde_json::json!({"path": "日本語/ファイル.rs", "old_string": "a\n".repeat(80), "new_string": "x".repeat(400)}),
        ),
        (
            "write",
            serde_json::json!({"path": "p", "content": "😀 wide\n".repeat(80)}),
        ),
        (
            "bash",
            serde_json::json!({"command": "echo \u{1b}[2J \r hidden ".repeat(40)}),
        ),
        (
            "apply_patch",
            serde_json::json!({"input": "*** Begin Patch\n*** Update File: a\n@@\n-old\n+new\n*** End Patch"}),
        ),
        ("edit", serde_json::json!({"path": 5})),
    ] {
        events.push(
            serde_json::from_value(serde_json::json!({"event": "approval_requested",
                "request": {"call_id": "ap", "tool": tool, "subject": "日本語".repeat(80),
                    "input": input.to_string(), "reason": "long reason ".repeat(40)}}))
            .unwrap(),
        );
    }
    events.push(
        serde_json::from_value(serde_json::json!({"event": "question", "call_id": "q",
            "question": "long question? ".repeat(60), "options": ["日本語".repeat(80), "b", ""]}))
        .unwrap(),
    );
    let mut prompts_drawn = std::collections::BTreeSet::new();
    let mut state = 0x5c7ee_u64;
    let mut next = move |bound: usize| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        (state % bound as u64) as usize
    };
    for (width, height) in [(0u16, 0u16), (1, 1), (2, 3), (5, 2), (10, 4), (40, 10)] {
        for full in [false, true] {
            let mut app = app();
            app.width = usize::from(width);
            app.height = usize::from(height);
            let mut inline = Screen::new(width, height);
            let mut fullscreen = FullScreen::new(width, height);
            for step in 0..1500 {
                match next(6) {
                    0 => app.on_key(key(KeyCode::Enter)),
                    1 => app.on_key(key(KeyCode::Char(
                        ['x', 'y', 'n', '1', '2', '3', 'a'][next(7)],
                    ))),
                    2 => app.on_paste("wide 日本語 😀 text\nline two"),
                    _ => app.on_event(events[next(events.len())].clone()),
                }
                if step % 500 == 499 {
                    // A resize in the middle, as a terminal can do.
                    inline.resize(width + 1, height + 1);
                    fullscreen.resize(width + 1, height + 1);
                    inline.resize(width, height);
                    fullscreen.resize(width, height);
                }
                let history = app.take_history();
                let frame = app.frame();
                for tool in ["edit", "write", "bash", "apply_patch"] {
                    if frame
                        .lines
                        .iter()
                        .any(|l| l.contains(&format!("Allow {tool}?")))
                    {
                        prompts_drawn.insert(tool);
                    }
                }
                let _ = if full {
                    fullscreen.draw(&history, &frame)
                } else {
                    inline.draw(&history, &frame)
                };
            }
        }
    }
    // The prompts were really drawn, not skipped.
    assert_eq!(prompts_drawn.len(), 4, "{prompts_drawn:?}");
}

/// A very large paste (a log file, say) must not stall the UI.
#[test]
fn a_huge_paste_is_handled_quickly() {
    let mut app = app();
    let started = std::time::Instant::now();
    app.on_paste(&"a line of pasted text, wide 日本語\n".repeat(200_000)); // about 6 MB
    let _ = app.frame();
    app.on_key(key(KeyCode::Char('x')));
    let _ = app.frame();
    assert!(
        started.elapsed() < std::time::Duration::from_secs(5),
        "{:?}",
        started.elapsed()
    );
}

#[cfg(unix)]
#[test]
fn the_prompt_history_file_is_private_and_skips_huge_prompts() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("history.jsonl");
    let mut app = App::new(
        Config {
            history_file: Some(path.clone()),
            ..config()
        },
        60,
        24,
    );
    typed(&mut app, "short prompt");
    app.on_key(key(KeyCode::Enter));
    let huge = "x".repeat(HISTORY_MAX_PROMPT + 1);
    app.on_paste(&huge);
    app.on_key(key(KeyCode::Enter));
    let saved = std::fs::read_to_string(&path).unwrap();
    assert_eq!(saved.lines().count(), 1, "{}", saved.len());
    assert!(saved.contains("short prompt"));
    assert_eq!(
        std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
        0o600
    );
}

/// Every slash command with odd arguments: the UI answers (a note, an op, or
/// nothing) and stays drawable.
#[test]
fn every_slash_command_survives_odd_arguments() {
    let args = [
        "",
        " ",
        "x",
        "日本語",
        "0",
        "-1",
        "99999999999999999999999",
        "../../etc/passwd",
        "a b c d e f",
        "\u{1b}[2J",
        "\u{200b}",
        &"y".repeat(5000),
    ];
    for command in commands::COMMANDS {
        for arg in args {
            let mut app = app();
            for width in [1, 60] {
                app.width = width;
                app.on_paste(&format!("/{command} {arg}"));
                app.on_key(key(KeyCode::Enter));
                let _ = app.frame();
                let _ = app.take_history();
                app.ops.clear();
            }
        }
    }
}
