//! Serves one thread to one client over channels: the in-process transport
//! of the Odin protocol (`docs/PLAN.md` §4.2–4.3). The terminal UI uses it;
//! JSON-RPC servers (M6) will bridge the same channels.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use odin_protocol::{Answer, ApprovalRequest, Event, Op, StopReason};
use tokio::sync::{mpsc, oneshot};

use crate::{Client, Engine, Error, Mode, Thread};

/// Threads compact by themselves when a model call used this share of the
/// context window.
const AUTO_COMPACT_PERCENT: u64 = 85;

/// Runs turns for the `ops` a client sends until it hangs up. Events go to
/// `events`. `new_thread` makes the thread for [`Op::NewThread`] (`None`) and
/// for compaction (`Some((old thread id, summary))`).
pub async fn serve(
    engine: &Engine,
    mut thread: Thread,
    mut new_thread: impl FnMut(Option<(&str, &str)>) -> Result<Thread, Error>,
    mut ops: mpsc::UnboundedReceiver<Op>,
    events: mpsc::UnboundedSender<Event>,
) {
    let shared = Arc::new(Mutex::new(Shared::default()));
    let mut queue: VecDeque<String> = VecDeque::new();
    // Told to the model with the next message (after an undo).
    let mut note: Option<String> = None;
    // Counts the user's shell commands, for their item ids.
    let mut shells = 0u64;
    let say = |event| {
        let _ = events.send(event);
    };
    say(Event::ThreadStarted {
        thread_id: thread.id.clone(),
        items: thread.items(),
    });
    say(Event::ModeChanged {
        mode: engine.mode().name().into(),
    });
    loop {
        let text = match queue.pop_front() {
            Some(text) => text,
            None => match ops.recv().await {
                None => {
                    engine.end_session(&thread, "other").await;
                    return;
                }
                Some(Op::Send { text } | Op::Queue { text }) => text,
                Some(Op::Compact) => {
                    if let Some(next) =
                        compact(engine, &thread, &mut new_thread, &say, "manual").await
                    {
                        thread = next;
                    }
                    continue;
                }
                Some(Op::NewThread) => {
                    match new_thread(None) {
                        Ok(next) => {
                            engine.end_session(&thread, "clear").await;
                            thread = next;
                            say(Event::ThreadStarted {
                                thread_id: thread.id.clone(),
                                items: Vec::new(),
                            });
                            say(Event::ModeChanged {
                                mode: engine.mode().name().into(),
                            });
                        }
                        Err(error) => say(Event::Error {
                            message: error.to_string(),
                        }),
                    }
                    continue;
                }
                Some(Op::SetMode { mode }) => {
                    set_mode(engine, &mode, &say);
                    continue;
                }
                Some(Op::Shell { command }) => {
                    shells += 1;
                    let item_id = format!("shell-{shells}");
                    let output = thread.shell(&command, &item_id).await;
                    let item =
                        |output: Option<&odin_tools::Output>| odin_protocol::Item::ToolCall {
                            name: "bash".into(),
                            subject: command.clone(),
                            input: serde_json::json!({ "command": command }).to_string(),
                            output: output.map(|output| output.content.clone()),
                            is_error: output.is_some_and(|output| output.is_error),
                        };
                    say(Event::ItemStarted {
                        item_id: item_id.clone(),
                        item: item(None),
                    });
                    say(Event::ItemCompleted {
                        item_id,
                        item: item(Some(&output)),
                    });
                    let line = format!(
                        "[The user ran `{command}` in the shell. Output:\n{}]",
                        output.content
                    );
                    note = Some(match note.take() {
                        Some(earlier) => format!("{earlier}\n{line}"),
                        None => line,
                    });
                    continue;
                }
                Some(Op::Export { path }) => {
                    let path = thread.cwd.join(path);
                    // A transcript can hold tool output with secrets: private.
                    let mut options = std::fs::OpenOptions::new();
                    options.write(true).create_new(true);
                    #[cfg(unix)]
                    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
                    let written = options.open(&path).and_then(|mut file| {
                        std::io::Write::write_all(
                            &mut file,
                            crate::mimir::transcript(&thread.messages).as_bytes(),
                        )
                    });
                    say(match written {
                        Ok(()) => Event::Notice {
                            message: format!("Wrote the conversation to {}.", path.display()),
                        },
                        Err(error) => Event::Error {
                            message: format!("export {}: {error}", path.display()),
                        },
                    });
                    continue;
                }
                Some(Op::Context) => {
                    say(Event::Notice {
                        message: engine.context_report(&thread),
                    });
                    continue;
                }
                Some(Op::Aside { question }) => {
                    match engine.aside(&thread, &question).await {
                        Ok((answer, usage)) => {
                            say(Event::Usage { usage });
                            say(Event::Notice {
                                message: format!("btw: {answer}"),
                            });
                        }
                        Err(error) => say(Event::Error {
                            message: format!("btw: {error}"),
                        }),
                    }
                    continue;
                }
                Some(Op::Consult { question }) => {
                    match engine.consult(&thread, &question).await {
                        Ok((answer, usage)) => {
                            say(Event::Notice {
                                message: format!(
                                    "Mímir ({} in / {} out tokens):\n{answer}",
                                    usage.input_tokens
                                        + usage.cache_read_tokens
                                        + usage.cache_write_tokens,
                                    usage.output_tokens
                                ),
                            });
                            let line = format!(
                                "[The user asked another model (Mímir) for a second opinion: \"{question}\". Its answer:\n{answer}]"
                            );
                            note = Some(match note.take() {
                                Some(earlier) => format!("{earlier}\n{line}"),
                                None => line,
                            });
                        }
                        Err(error) => say(Event::Error {
                            message: format!("mimir: {error}"),
                        }),
                    }
                    continue;
                }
                Some(Op::Rewind) => {
                    let message = match thread.rewind() {
                        Ok(None) => "Nothing to rewind.".to_owned(),
                        Ok(Some(paths)) if paths.is_empty() => format!(
                            "Rewound the last turn; the model no longer sees it.{}",
                            kept_note(&thread)
                        ),
                        Ok(Some(paths)) => format!(
                            "Rewound the last turn; restored {}.{}",
                            names(&thread.cwd, &paths),
                            kept_note(&thread)
                        ),
                        Err(error) => {
                            say(Event::Error {
                                message: format!("rewind failed: {error}"),
                            });
                            continue;
                        }
                    };
                    say(Event::Notice { message });
                    continue;
                }
                Some(Op::Undo) => {
                    match thread.undo() {
                        Ok(paths) if paths.is_empty() => say(Event::Notice {
                            message: match kept_note(&thread) {
                                note if note.is_empty() => "Nothing to undo.".into(),
                                note => format!("Nothing restored.{note}"),
                            },
                        }),
                        Ok(paths) => {
                            let list = names(&thread.cwd, &paths);
                            say(Event::Notice {
                                message: format!("Restored {list}.{}", kept_note(&thread)),
                            });
                            let line = format!(
                                "[The user undid your last file changes; these files are back to their earlier content: {list}.]"
                            );
                            note = Some(match note.take() {
                                Some(earlier) => format!("{earlier}\n{line}"),
                                None => line,
                            });
                        }
                        Err(error) => say(Event::Error {
                            message: format!("undo failed: {error}"),
                        }),
                    }
                    continue;
                }
                // Nothing to stop or answer between turns.
                Some(Op::Interrupt | Op::Approve { .. } | Op::Answer { .. } | Op::Unqueue) => {
                    continue;
                }
            },
        };

        let text = match note.take() {
            Some(note) => format!("{note}\n\n{text}"),
            None => text,
        };
        let (stop, stopped) = oneshot::channel::<()>();
        let mut stop = Some(stop);
        let interrupt = async {
            // A dropped sender means "never".
            if stopped.await.is_err() {
                std::future::pending::<()>().await;
            }
        };
        let mut client = Channel {
            events: events.clone(),
            shared: Arc::clone(&shared),
        };
        let mut hung_up = false;
        let result = {
            let turn = engine.run_turn(&mut thread, &text, &mut client, interrupt);
            tokio::pin!(turn);
            loop {
                tokio::select! {
                    result = &mut turn => break result,
                    op = ops.recv(), if !hung_up => match op {
                        Some(Op::Send { text }) => lock(&shared).steer.push(text),
                        Some(Op::Queue { text }) => queue.push_back(text),
                        Some(Op::Unqueue) => {
                            let taken = queue.pop_back().or_else(|| lock(&shared).steer.pop());
                            if let Some(text) = taken {
                                say(Event::Unqueued { text });
                            }
                        }
                        Some(Op::Interrupt) | None => {
                            hung_up |= op.is_none();
                            if let Some(stop) = stop.take() {
                                let _ = stop.send(());
                            }
                        }
                        Some(Op::Approve { call_id, answer }) => {
                            if let Some(reply) = lock(&shared).approvals.remove(&call_id) {
                                let _ = reply.send(answer);
                            }
                        }
                        Some(Op::Answer { call_id, text }) => {
                            if let Some(reply) = lock(&shared).questions.remove(&call_id) {
                                let _ = reply.send(text);
                            }
                        }
                        Some(Op::SetMode { mode }) => set_mode(engine, &mode, &say),
                        Some(
                            Op::NewThread
                            | Op::Undo
                            | Op::Rewind
                            | Op::Compact
                            | Op::Consult { .. }
                            | Op::Aside { .. }
                            | Op::Context
                            | Op::Export { .. }
                            | Op::Shell { .. },
                        ) => say(Event::Error {
                            message: "a turn is running; interrupt it first".into(),
                        }),
                    },
                }
            }
        };
        if hung_up {
            engine.end_session(&thread, "other").await;
            return;
        }
        let window =
            odin_llm::model_info(engine.provider().model()).map(|info| info.context_window);
        let used = std::mem::take(&mut lock(&shared).context);
        if result.is_ok()
            && let Some(window) = window
            && used * 100 >= window * AUTO_COMPACT_PERCENT
        {
            say(Event::Notice {
                message: format!("Context is {}% full; compacting.", used * 100 / window),
            });
            if let Some(next) = compact(engine, &thread, &mut new_thread, &say, "auto").await {
                thread = next;
            }
        }
        let mut shared = lock(&shared);
        shared.approvals.clear();
        shared.questions.clear();
        if matches!(result, Ok(StopReason::Interrupted)) {
            // The user stopped the work; do not start what they sent meanwhile.
            shared.steer.clear();
            queue.clear();
        } else {
            // Text that came too late for a tool boundary runs next.
            let late = std::mem::take(&mut shared.steer);
            for text in late.into_iter().rev() {
                queue.push_front(text);
            }
        }
    }
}

/// Summarizes `thread` and returns the new thread that starts with the
/// summary; reports errors and returns `None` (the old thread stays).
async fn compact(
    engine: &Engine,
    thread: &Thread,
    new_thread: &mut impl FnMut(Option<(&str, &str)>) -> Result<Thread, Error>,
    say: &impl Fn(Event),
    trigger: &str,
) -> Option<Thread> {
    if thread.messages.is_empty() {
        say(Event::Notice {
            message: "Nothing to compact.".into(),
        });
        return None;
    }
    let pre = engine
        .hook(
            thread,
            "PreCompact",
            trigger,
            serde_json::json!({"trigger": trigger, "custom_instructions": null}),
        )
        .await;
    if let Some(reason) = pre.block {
        say(Event::Notice {
            message: format!("A hook blocked compaction: {reason}"),
        });
        return None;
    }
    let instructions = (!pre.context.is_empty()).then(|| pre.context.join("\n"));
    // The provider's own compaction first (opt-in; hook instructions are
    // not passed to it), then the handoff summary.
    let server = match instructions {
        None => engine.server_compaction(thread).await,
        Some(_) => None,
    };
    let result = if let Some((block, summary, usage)) = server {
        say(Event::Usage { usage });
        new_thread(None).and_then(|mut next| {
            next.push(odin_protocol::Message {
                role: odin_protocol::Role::Assistant,
                content: vec![block],
            })?;
            Ok((next, summary))
        })
    } else {
        match engine.summarize(thread, instructions.as_deref()).await {
            Ok((summary, usage)) => {
                say(Event::Usage { usage });
                new_thread(Some((&thread.id, &summary))).map(|next| (next, summary))
            }
            Err(error) => Err(error),
        }
    };
    match result {
        Ok((mut next, summary)) => {
            next.session_start = Some("compact");
            engine
                .hook(
                    &next,
                    "PostCompact",
                    trigger,
                    serde_json::json!({"trigger": trigger, "compact_summary": summary}),
                )
                .await;
            say(Event::Notice {
                message: format!("Compacted into a new session. Summary:\n{summary}"),
            });
            say(Event::ThreadStarted {
                thread_id: next.id.clone(),
                items: Vec::new(),
            });
            say(Event::ModeChanged {
                mode: engine.mode().name().into(),
            });
            Some(next)
        }
        Err(error) => {
            say(Event::Error {
                message: format!("compaction failed: {error}"),
            });
            None
        }
    }
}

fn set_mode(engine: &Engine, name: &str, say: &impl Fn(Event)) {
    match Mode::parse(name) {
        Some(mode) => {
            engine.set_mode(mode);
            say(Event::ModeChanged {
                mode: mode.name().into(),
            });
        }
        None => say(Event::Error {
            message: format!("unknown mode `{name}`"),
        }),
    }
}

#[derive(Default)]
struct Shared {
    steer: Vec<String>,
    /// Tokens in the latest model call (about the context size).
    context: u64,
    approvals: HashMap<String, oneshot::Sender<Answer>>,
    questions: HashMap<String, oneshot::Sender<Option<String>>>,
}

fn lock(shared: &Mutex<Shared>) -> MutexGuard<'_, Shared> {
    shared.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The engine's view of a channel client.
struct Channel {
    events: mpsc::UnboundedSender<Event>,
    shared: Arc<Mutex<Shared>>,
}

impl Client for Channel {
    fn event(&mut self, event: Event) {
        if let Event::Usage { usage } = &event {
            lock(&self.shared).context = usage.input_tokens
                + usage.cache_read_tokens
                + usage.cache_write_tokens
                + usage.output_tokens;
        }
        let _ = self.events.send(event);
    }

    fn approve(&mut self, request: &ApprovalRequest) -> impl Future<Output = Answer> + Send {
        let (reply, answer) = oneshot::channel();
        lock(&self.shared)
            .approvals
            .insert(request.call_id.clone(), reply);
        let _ = self.events.send(Event::ApprovalRequested {
            request: request.clone(),
        });
        async move { answer.await.unwrap_or(Answer::Deny) }
    }

    fn steer(&mut self) -> Vec<String> {
        std::mem::take(&mut lock(&self.shared).steer)
    }

    fn ask(
        &mut self,
        call_id: &str,
        question: &str,
        options: &[String],
    ) -> impl Future<Output = Option<String>> + Send {
        let (reply, answer) = oneshot::channel();
        lock(&self.shared)
            .questions
            .insert(call_id.to_owned(), reply);
        let _ = self.events.send(Event::Question {
            call_id: call_id.to_owned(),
            question: question.to_owned(),
            options: options.to_vec(),
        });
        async move { answer.await.ok().flatten() }
    }
}

/// Paths as the user knows them, comma-separated.
fn names(cwd: &std::path::Path, paths: &[std::path::PathBuf]) -> String {
    let shown: Vec<String> = paths
        .iter()
        .map(|path| path.strip_prefix(cwd).unwrap_or(path).display().to_string())
        .collect();
    shown.join(", ")
}

/// What the last undo left alone, as a sentence (empty when nothing).
fn kept_note(thread: &Thread) -> String {
    let kept = thread.kept_by_last_undo();
    if kept.is_empty() {
        return String::new();
    }
    format!(
        " Kept {} (changed since Odin wrote it).",
        names(&thread.cwd, &kept)
    )
}
