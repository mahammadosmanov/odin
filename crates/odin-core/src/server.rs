//! Serves one thread to one client over channels: the in-process transport
//! of the Odin protocol (`docs/PLAN.md` §4.2–4.3). The terminal UI uses it;
//! JSON-RPC servers (M6) will bridge the same channels.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use odin_protocol::{Answer, ApprovalRequest, Event, Op, StopReason};
use tokio::sync::{mpsc, oneshot};

use crate::{Client, Engine, Error, Mode, Thread};

/// Runs turns for the `ops` a client sends until it hangs up. Events go to
/// `events`. `new_thread` makes the thread for [`Op::NewThread`].
pub async fn serve(
    engine: &Engine,
    mut thread: Thread,
    mut new_thread: impl FnMut() -> Result<Thread, Error>,
    mut ops: mpsc::UnboundedReceiver<Op>,
    events: mpsc::UnboundedSender<Event>,
) {
    let shared = Arc::new(Mutex::new(Shared::default()));
    let mut queue: VecDeque<String> = VecDeque::new();
    // Told to the model with the next message (after an undo).
    let mut note: Option<String> = None;
    let say = |event| {
        let _ = events.send(event);
    };
    say(Event::ThreadStarted {
        thread_id: thread.id.clone(),
        items: thread.items(),
    });
    loop {
        let text = match queue.pop_front() {
            Some(text) => text,
            None => match ops.recv().await {
                None => return,
                Some(Op::Send { text } | Op::Queue { text }) => text,
                Some(Op::NewThread) => {
                    match new_thread() {
                        Ok(next) => {
                            thread = next;
                            say(Event::ThreadStarted {
                                thread_id: thread.id.clone(),
                                items: Vec::new(),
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
                Some(Op::Undo) => {
                    match thread.undo() {
                        Ok(paths) if paths.is_empty() => say(Event::Notice {
                            message: "Nothing to undo.".into(),
                        }),
                        Ok(paths) => {
                            let list: Vec<String> = paths
                                .iter()
                                .map(|path| {
                                    path.strip_prefix(&thread.cwd)
                                        .unwrap_or(path)
                                        .display()
                                        .to_string()
                                })
                                .collect();
                            say(Event::Notice {
                                message: format!("Restored {}.", list.join(", ")),
                            });
                            let line = format!(
                                "[The user undid your last file changes; these files are back to their earlier content: {}.]",
                                list.join(", ")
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
                Some(Op::Interrupt | Op::Approve { .. }) => continue,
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
        let turn = engine.run_turn(&mut thread, &text, &mut client, interrupt);
        tokio::pin!(turn);
        let mut hung_up = false;
        let result = loop {
            tokio::select! {
                result = &mut turn => break result,
                op = ops.recv(), if !hung_up => match op {
                    Some(Op::Send { text }) => lock(&shared).steer.push(text),
                    Some(Op::Queue { text }) => queue.push_back(text),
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
                    Some(Op::SetMode { mode }) => set_mode(engine, &mode, &say),
                    Some(Op::NewThread | Op::Undo) => say(Event::Error {
                        message: "a turn is running; interrupt it first".into(),
                    }),
                },
            }
        };
        if hung_up {
            return;
        }
        let mut shared = lock(&shared);
        shared.approvals.clear();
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

fn set_mode(engine: &Engine, name: &str, say: &impl Fn(Event)) {
    match Mode::parse(name) {
        Some(mode) => engine.set_mode(mode),
        None => say(Event::Error {
            message: format!("unknown mode `{name}`"),
        }),
    }
}

#[derive(Default)]
struct Shared {
    steer: Vec<String>,
    approvals: HashMap<String, oneshot::Sender<Answer>>,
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
}
