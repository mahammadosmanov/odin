//! Text output for turns: `odin exec` (and `long-task`) print through
//! [`ExecClient`]; `odin --plain` is a line-by-line chat built on it.

use std::io::Write;
use std::process::ExitCode;

use odin_core::{Answer, ApprovalRequest, Client};
use odin_protocol::{Event, Item};

use crate::{Common, Setup, first_line, stop_label};

/// Prints a turn for humans (stdout: the answer; stderr: activity) or as
/// JSON lines. It never asks: actions that need approval are refused.
pub(crate) struct ExecClient {
    pub(crate) json: bool,
    /// Ask approval questions on the terminal (plain chat) instead of refusing.
    pub(crate) ask: bool,
    pub(crate) reasoning: bool,
    pub(crate) styled: bool,
    /// The answer text on stdout does not end with a newline yet.
    pub(crate) line_open: bool,
    pub(crate) reasoning_items: std::collections::HashSet<String>,
    pub(crate) tool_items: std::collections::HashSet<String>,
    pub(crate) budget: Option<Budget>,
}

/// `--max-cost`: stops the run once the estimated spend of this run (model
/// calls and ravens; not earlier runs of a resumed session) reaches `cap`
/// dollars, as Claude Code's `--max-budget-usd`. Spend can pass the cap by
/// the call in flight.
pub(crate) struct Budget {
    pub(crate) model: String,
    pub(crate) cap: f64,
    pub(crate) used: odin_protocol::Usage,
    pub(crate) reached: std::sync::Arc<tokio::sync::Notify>,
}

impl Budget {
    pub(crate) fn new(model: &str, cap: f64) -> Result<Self, String> {
        if cap.is_nan() || cap <= 0.0 {
            return Err("--max-cost must be above 0".into());
        }
        if odin_llm::cost(model, &Default::default()).is_none() {
            return Err(format!("--max-cost: no price is known for model {model}"));
        }
        Ok(Self {
            model: model.to_owned(),
            cap,
            used: Default::default(),
            reached: Default::default(),
        })
    }

    pub(crate) fn over(&self) -> bool {
        self.spent() >= self.cap
    }

    fn add(&mut self, usage: &odin_protocol::Usage) {
        self.used += *usage;
        if odin_llm::cost(&self.model, &self.used).is_some_and(|cost| cost >= self.cap) {
            self.reached.notify_one();
        }
    }

    pub(crate) fn spent(&self) -> f64 {
        odin_llm::cost(&self.model, &self.used).unwrap_or(0.0)
    }
}

/// Text safe to print on a terminal: control characters other than newline
/// and tab are dropped. Model text, tool names and commands come from outside
/// the user's trust; an escape sequence in them could rewrite the screen (a
/// carriage return can hide what an approval prompt shows), set the window
/// title, or write to the clipboard. Dropping `ESC` is enough to make the
/// rest plain text, and works one character at a time, so a sequence split
/// across streamed chunks is also safe.
pub(crate) fn printable(text: &str) -> String {
    text.chars()
        .filter(|c| matches!(c, '\n' | '\t') || !c.is_control())
        .collect()
}

/// Whether stdout is a terminal (looked up once).
fn stdout_is_terminal() -> bool {
    use std::io::IsTerminal;
    static TTY: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *TTY.get_or_init(|| std::io::stdout().is_terminal())
}

impl ExecClient {
    pub(crate) fn note(&mut self, text: &str) {
        if self.styled {
            eprintln!("\x1b[2m{}\x1b[0m", printable(text));
        } else {
            eprintln!("{text}");
        }
    }

    pub(crate) fn end_line(&mut self) {
        if self.line_open {
            println!();
            self.line_open = false;
        }
    }
}

impl Client for ExecClient {
    fn event(&mut self, event: Event) {
        if let (Some(budget), Event::Usage { usage } | Event::SubagentUsage { usage }) =
            (&mut self.budget, &event)
        {
            budget.add(usage);
        }
        if self.json {
            println!(
                "{}",
                serde_json::to_string(&event).expect("events serialize")
            );
            return;
        }
        match event {
            Event::ItemStarted {
                item_id,
                item: Item::ToolCall { name, subject, .. },
            } => {
                self.tool_items.insert(item_id);
                self.end_line();
                self.note(&format!("› {name} {}", first_line(&subject, 100)));
            }
            Event::ItemCompleted {
                item:
                    Item::ToolCall {
                        output: Some(output),
                        is_error: true,
                        ..
                    },
                ..
            } => self.note(&format!("  ✗ {}", first_line(&output, 160))),
            Event::ItemStarted {
                item_id,
                item: Item::Reasoning { .. },
            } => {
                self.reasoning_items.insert(item_id);
            }
            Event::ItemDelta { item_id, delta } if self.reasoning_items.contains(&item_id) => {
                if self.reasoning {
                    eprint!(
                        "{}",
                        if self.styled {
                            format!("\x1b[2m{}\x1b[0m", printable(&delta))
                        } else {
                            delta
                        }
                    );
                }
            }
            // Live tool output; the result line comes with the completed item.
            Event::ItemDelta { item_id, .. } if self.tool_items.contains(&item_id) => {}
            Event::ItemDelta { delta, .. } => {
                if stdout_is_terminal() {
                    print!("{}", printable(&delta));
                } else {
                    print!("{delta}"); // A pipe or file gets the exact text.
                }
                let _ = std::io::stdout().flush();
                self.line_open = !delta.ends_with('\n');
            }
            Event::ItemCompleted {
                item: Item::Reasoning { .. },
                ..
            } if self.reasoning => eprintln!(),
            Event::ItemCompleted {
                item: Item::AgentMessage { .. },
                ..
            } => self.end_line(),
            Event::TurnCompleted { stop, usage, .. } => {
                self.end_line();
                self.note(&format!(
                    "[{} · input {} · cached {} · output {}]",
                    stop_label(&stop),
                    usage.input_tokens + usage.cache_write_tokens,
                    usage.cache_read_tokens,
                    usage.output_tokens
                ));
            }
            Event::Error { message } => {
                self.end_line();
                if self.styled {
                    eprintln!("error: {}", printable(&message));
                } else {
                    eprintln!("error: {message}");
                }
            }
            _ => {}
        }
    }

    fn approve(&mut self, request: &ApprovalRequest) -> impl Future<Output = Answer> + Send {
        if self.ask {
            self.end_line();
            println!(
                "Odin asks to run {}: {}",
                printable(&request.tool),
                printable(&request.subject)
            );
            println!("Reason: {}", printable(&request.reason));
            // Diffs as +/- lines, as Claude Code's screen reader mode does
            // (notes `ui_ux_patterns.md`).
            for line in change_lines(&request.tool, &request.input) {
                println!("{}", printable(&line));
            }
            print!("Allow? 1 once, 2 always this session, 3 no: \x07");
            let _ = std::io::stdout().flush();
            let mut answer = String::new();
            let _ = std::io::stdin().read_line(&mut answer);
            let answer = match answer.trim() {
                "1" | "y" => Answer::AllowOnce,
                "2" | "a" => Answer::AllowSession,
                _ => Answer::Deny,
            };
            return std::future::ready(answer);
        }
        if !self.json {
            self.end_line();
            self.note(&format!(
                "  ✗ not run: {} needs approval ({}). Allow it with --allow '{}({}*)' or --mode.",
                request.tool,
                request.reason,
                request.tool,
                first_line(&request.subject, 40)
            ));
        }
        std::future::ready(Answer::Deny)
    }

    fn can_defer(&self) -> bool {
        !self.ask
    }

    fn ask(
        &mut self,
        _call_id: &str,
        question: &str,
        options: &[String],
    ) -> impl Future<Output = Option<String>> + Send {
        if !self.ask {
            return std::future::ready(None);
        }
        self.end_line();
        println!("Odin asks: {}", printable(question));
        for (number, option) in options.iter().enumerate() {
            println!("  {}. {}", number + 1, printable(option));
        }
        print!("Answer: \x07");
        let _ = std::io::stdout().flush();
        let mut answer = String::new();
        if std::io::stdin().read_line(&mut answer).unwrap_or(0) == 0 {
            return std::future::ready(None);
        }
        let answer = answer.trim();
        let picked = answer
            .parse::<usize>()
            .ok()
            .and_then(|number| options.get(number.wrapping_sub(1)).cloned());
        std::future::ready(Some(picked.unwrap_or_else(|| answer.to_owned())))
    }
}

/// The plain chat: read a line, run a turn, print it as text; `/quit` or
/// end of input ends it.
pub(crate) async fn plain(common: Common) -> Result<ExitCode, String> {
    use std::io::BufRead;
    let Setup {
        engine, mut thread, ..
    } = common.setup().await?;
    let mut client = ExecClient {
        json: false,
        ask: true,
        reasoning: false,
        styled: false,
        line_open: false,
        reasoning_items: Default::default(),
        tool_items: Default::default(),
        budget: None,
    };
    println!("Odin, plain mode. Type a message and press Enter; /quit ends.");
    loop {
        print!("> ");
        let _ = std::io::stdout().flush();
        let mut line = String::new();
        if std::io::stdin()
            .lock()
            .read_line(&mut line)
            .map_err(|error| error.to_string())?
            == 0
        {
            break;
        }
        match line.trim() {
            "" => continue,
            "/quit" | "/exit" => break,
            text => {
                let ctrl_c = async {
                    if tokio::signal::ctrl_c().await.is_err() {
                        std::future::pending::<()>().await;
                    }
                };
                let _ = engine
                    .run_turn(&mut thread, text, &mut client, ctrl_c)
                    .await;
            }
        }
    }
    engine.end_session(&thread, "other").await;
    if let Some(path) = thread.log_path() {
        println!(
            "Resume this session: odin --resume {}",
            path.file_stem()
                .and_then(|stem| stem.to_str())
                .unwrap_or("?")
        );
    }
    Ok(ExitCode::SUCCESS)
}

/// The change an approval would make, as plain `-`/`+` lines.
fn change_lines(tool: &str, input: &str) -> Vec<String> {
    let input: serde_json::Value = serde_json::from_str(input).unwrap_or_default();
    let text = |field: &str| input[field].as_str().unwrap_or_default().to_owned();
    let mark = |sign: &str, text: &str| -> Vec<String> {
        text.lines().map(|line| format!("{sign} {line}")).collect()
    };
    match tool {
        "edit" => [
            mark("-", &text("old_string")),
            mark("+", &text("new_string")),
        ]
        .concat(),
        "write" => mark("+", &text("content")),
        "apply_patch" => text("input").lines().map(str::to_owned).collect(),
        _ => Vec::new(),
    }
}

#[test]
fn approvals_list_the_change_as_plain_lines() {
    let edit =
        serde_json::json!({"path": "a", "old_string": "x\ny", "new_string": "z"}).to_string();
    assert_eq!(change_lines("edit", &edit), ["- x", "- y", "+ z"]);
    assert!(change_lines("bash", r#"{"command": "ls"}"#).is_empty());
}

#[cfg(test)]
mod tests {
    use super::printable;

    #[test]
    fn one_line_display_drops_control_characters() {
        assert_eq!(crate::first_line("a\x1b[0m\rb\nsecond", 100), "a[0mb");
        assert_eq!(crate::first_line("abcdef", 3), "abc…");
    }

    #[test]
    fn printable_drops_control_characters_only() {
        assert_eq!(
            printable("a\x1b[31mb\x1b]52;c;x\x07c\rd\u{9b}e"),
            "a[31mb]52;c;xcde"
        );
        assert_eq!(
            printable("tab\there\nnew 日本 👩\u{200d}💻"),
            "tab\there\nnew 日本 👩\u{200d}💻"
        );
    }
}
