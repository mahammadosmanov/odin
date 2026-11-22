//! `odin`: entry point for every Odin surface.
//!
//! `odin` starts the terminal UI, `odin exec` runs one headless turn, and
//! `odin sessions` lists sessions. Protocol servers come later; see
//! `docs/PLAN.md` §8.

use std::io::{IsTerminal, Read, Write};
use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Parser, Subcommand};

mod acp;
mod eval;
mod long_task;
mod shared;
use odin_core::session::{Entry, SessionLog, data_dir};
use odin_core::{Answer, ApprovalRequest, Client, Engine, Guard, Mode, Rule, Thread};
use odin_llm::{Anthropic, OpenAiChat, Provider};
use odin_protocol::{Event, Item, StopReason};

#[derive(Parser)]
#[command(
    name = "odin",
    version,
    about = "Odin: a fast, modular AI agent harness"
)]
struct Cli {
    #[command(subcommand)]
    command: Option<Command>,
    #[command(flatten)]
    common: Common,
}

#[derive(Subcommand)]
enum Command {
    /// Run one turn without a UI and print the result.
    Exec(Box<ExecArgs>),
    /// Run eval tasks several times and report pass rates. A task is a
    /// folder with task.json ({"prompt", "check"}) and an optional repo/.
    Eval(Box<EvalArgs>),
    /// Serve the engine protocol for other programs: one JSON op per line
    /// in, one JSON event per line out. On stdio, closing stdin interrupts a
    /// running turn and ends the session. With --socket, any number of
    /// clients may attach and detach; Ctrl+C ends the session.
    Serve(Box<ServeArgs>),
    /// Run as an Agent Client Protocol agent on stdio, for editors such as
    /// Zed. One session per process.
    Acp(Box<Common>),
    /// Long work across many fresh sessions, with state in files: `init`
    /// writes the template, `run` loops sessions until every feature passes.
    #[command(subcommand)]
    LongTask(LongTask),
    /// Show what the permission guard decides for one action with your mode,
    /// rules, and sandbox: `odin check bash "cargo test"`, `odin check edit
    /// src/main.rs`. Hooks and the Rule of Two are not applied.
    Check(Box<CheckArgs>),
    /// Run a command in the sandbox Odin gives shell commands (no network,
    /// writes only in the directory), to see what it allows. Secret-named
    /// variables are removed, as for the agent.
    Sandbox(SandboxArgs),
    /// Open the terminal UI on a session served with `odin serve --socket
    /// PATH`. Several UIs and clients can share it; quitting detaches.
    Attach(AttachArgs),
    /// Check the setup: provider, sandbox, config files, MCP servers,
    /// skills, instructions, and the data directory. Calls no model.
    Doctor(Box<Common>),
    /// Print the JSON Schema of the `odin serve` protocol (ops and events),
    /// for generating client types.
    Schema,
    /// List recent sessions.
    Sessions {
        /// How many to show.
        #[arg(short, long, default_value_t = 20)]
        limit: usize,
        /// Only sessions whose messages contain this text (any case).
        #[arg(long)]
        search: Option<String>,
    },
}

#[derive(clap::Args)]
struct EvalArgs {
    /// Task folders, or folders that contain task folders.
    #[arg(required = true)]
    paths: Vec<PathBuf>,
    /// Trials per task.
    #[arg(long, short = 'k', default_value_t = 3)]
    trials: usize,
    /// Print one JSON line per trial.
    #[arg(long)]
    json: bool,
    /// Control run: the model gets only the bash tool, to measure what the
    /// other tools add.
    #[arg(long)]
    bash_only: bool,
    /// Options as for `exec`. Mode `ask` becomes `accept-edits` here, since
    /// nobody can answer questions during an eval.
    #[command(flatten)]
    common: Common,
}

#[derive(clap::Args)]
struct ServeArgs {
    /// Listen on this Unix socket (created with mode 0600) instead of stdio.
    #[arg(long, value_name = "PATH")]
    socket: Option<PathBuf>,
    /// Also (or instead) listen for WebSocket clients on 127.0.0.1 at this
    /// port (0: any free port). Clients must give the printed token.
    #[arg(long, value_name = "PORT")]
    websocket: Option<u16>,
    #[command(flatten)]
    common: Common,
}

#[derive(clap::Args)]
struct CheckArgs {
    /// Tool: bash, read, write, edit, grep, glob.
    tool: String,
    /// The command (bash) or path (other tools).
    argument: String,
    #[command(flatten)]
    common: Common,
}

#[derive(clap::Args)]
struct SandboxArgs {
    /// Working directory (default: the current directory).
    #[arg(long, short = 'C')]
    cd: Option<PathBuf>,
    /// The program and its arguments.
    #[arg(required = true, trailing_var_arg = true, allow_hyphen_values = true)]
    command: Vec<String>,
}

#[derive(clap::Args)]
struct AttachArgs {
    /// The session's socket.
    socket: PathBuf,
    /// Use the alternate screen with a scrollable transcript.
    #[arg(long)]
    fullscreen: bool,
}

#[derive(Subcommand)]
enum LongTask {
    /// Write features.json, progress.md, init.sh, and LONG_TASK.md here
    /// (existing files are kept).
    Init,
    /// Run fresh sessions until every feature in features.json passes.
    Run {
        /// At most this many sessions.
        #[arg(long, default_value_t = 10)]
        sessions: usize,
        #[command(flatten)]
        common: Box<Common>,
    },
}

#[derive(clap::Args)]
struct ExecArgs {
    /// The prompt. Use `-` to read it from stdin.
    prompt: String,
    /// Print every event as one JSON line on stdout.
    #[arg(long)]
    json: bool,
    /// Also print model reasoning summaries (to stderr).
    #[arg(long)]
    reasoning: bool,
    #[command(flatten)]
    common: Common,
}

/// Options for every surface that runs turns.
#[derive(clap::Args, Clone)]
struct Common {
    /// anthropic, openai (Chat Completions; any OpenAI-compatible API),
    /// openai-responses (OpenAI Responses API, with reasoning replay), or ollama.
    /// Default: anthropic if ANTHROPIC_API_KEY is set, else openai if
    /// OPENAI_API_KEY is set.
    #[arg(long, env = "ODIN_PROVIDER")]
    provider: Option<String>,
    /// Model id. Default for anthropic: claude-opus-5-5.
    #[arg(long, short, env = "ODIN_MODEL")]
    model: Option<String>,
    /// API base URL, for example http://localhost:11434/v1.
    #[arg(long)]
    base_url: Option<String>,
    /// Reasoning effort for models that support it: low, medium, high, xhigh, max.
    #[arg(long, default_value = "high")]
    effort: String,
    /// read-only, ask, accept-edits, or full. `exec` cannot ask, so actions
    /// that need approval are refused unless a rule or mode allows them.
    #[arg(long, default_value = "ask")]
    mode: String,
    /// auto (on where available: macOS), on, or off. Sandboxed shell
    /// commands have no network and write only inside the working
    /// directory, so they run without asking in `ask` mode.
    #[arg(long, default_value = "auto")]
    sandbox: String,
    /// MCP config file ({"mcpServers": {...}}). Default:
    /// ~/.config/odin/mcp.json when it exists.
    #[arg(long, value_name = "FILE")]
    mcp: Option<PathBuf>,
    /// Trust the current hooks.json again (after it changed and you checked it).
    #[arg(long)]
    hooks_retrust: bool,
    /// Trust the current tool lists of all MCP servers again (after a
    /// server changed its tools and you checked them).
    #[arg(long)]
    mcp_retrust: bool,
    /// Allow rule, for example 'bash(cargo test*)' or 'edit(src/**)'. Repeatable.
    #[arg(long = "allow", value_name = "RULE")]
    allow: Vec<String>,
    /// Deny rule; deny always wins. Repeatable.
    #[arg(long = "deny", value_name = "RULE")]
    deny: Vec<String>,
    /// Continue a session: its id or the path of its log file. Without a
    /// value: pick from a numbered list of recent sessions.
    #[arg(long, conflicts_with = "continue_last", num_args = 0..=1, default_missing_value = "")]
    resume: Option<String>,
    /// Continue the most recent session in this directory.
    #[arg(long = "continue")]
    continue_last: bool,
    /// With --resume or --continue: continue in a copy of the session (a new
    /// id), leaving the original as it was.
    #[arg(long)]
    fork: bool,
    /// Do not write a session log.
    #[arg(long)]
    no_log: bool,
    /// MCP servers given by an ACP client, in Odin's config shape.
    #[arg(skip)]
    extra_mcp: serde_json::Map<String, serde_json::Value>,
    /// The status line from settings.json (terminal UI only).
    #[arg(skip)]
    status_line: Option<StatusLine>,
    /// Line-by-line chat instead of the terminal UI: no screen redraws,
    /// numbered approval questions, a bell when Odin waits (for screen
    /// readers and simple terminals; also when TERM=dumb).
    #[arg(long, conflicts_with = "fullscreen")]
    plain: bool,
    /// Terminal UI on the alternate screen, with the transcript in a
    /// scrollable view (PgUp/PgDn). Default: inline, in your scrollback.
    #[arg(long)]
    fullscreen: bool,
    /// Work in a new git worktree of this repository, on a new branch
    /// `odin/<id>`, so the run cannot touch your checkout. Uncommitted
    /// changes are not in it. The worktree stays for you to review.
    #[arg(long, conflicts_with_all = ["resume", "continue_last"])]
    worktree: bool,
    /// A second model, same provider, that `/mimir` consults for a second
    /// opinion (for example a stronger one).
    #[arg(long, value_name = "MODEL")]
    oracle_model: Option<String>,
    /// Let sandboxed commands reach this domain (and its subdomains) over
    /// HTTPS through Odin's local proxy. Repeatable. Needs the sandbox.
    #[arg(long = "allow-domain", value_name = "DOMAIN")]
    allow_domain: Vec<String>,
    /// Offer Anthropic's server-side web_search and web_fetch tools. They run
    /// on Anthropic's servers without Odin's approval or sandbox, and a page
    /// can try to make the model send your data out in a URL. Off by default.
    #[arg(long)]
    web: bool,
    /// Replay the model's answers from a logged session (id or log path)
    /// instead of calling a model. Tools run for real; costs nothing.
    #[arg(long, value_name = "SESSION")]
    replay: Option<String>,
    /// Working directory (default: the current directory).
    #[arg(long, short = 'C')]
    cd: Option<PathBuf>,
}

/// Everything a surface needs to run turns.
struct Setup {
    sandbox: bool,
    proxy: Option<u16>,
    engine: Engine,
    thread: Thread,
    cwd: PathBuf,
    data: Option<PathBuf>,
    secret_vars: Vec<String>,
}

impl Common {
    fn sandbox(&self) -> Result<bool, String> {
        match self.sandbox.as_str() {
            // The Linux (bubblewrap) sandbox is not tested yet: opt-in only.
            "auto" => Ok(cfg!(target_os = "macos") && odin_tools::sandbox_available()),
            "off" => Ok(false),
            "on" if odin_tools::sandbox_available() => Ok(true),
            "on" => Err(
                "no OS sandbox on this machine (macOS sandbox-exec, or Linux /usr/bin/bwrap)"
                    .into(),
            ),
            other => Err(format!(
                "unknown --sandbox `{other}` (use auto, on, or off)"
            )),
        }
    }

    /// Starts the egress proxy when domains are allowed; returns its port.
    async fn proxy(&self, sandbox: bool) -> Result<Option<u16>, String> {
        if self.allow_domain.is_empty() {
            return Ok(None);
        }
        if !sandbox {
            // Settings may list domains for every run; without the sandbox
            // commands already have the whole network, so this is a note.
            eprintln!(
                "odin: allowed domains are ignored without the sandbox (commands have the whole network)"
            );
            return Ok(None);
        }
        if cfg!(target_os = "linux") {
            return Err("--allow-domain is not supported with the Linux sandbox yet".into());
        }
        let port = odin_tools::proxy::start(
            self.allow_domain.clone(),
            (!self.no_log).then(|| data_dir().join("egress.jsonl")),
        )
        .await
        .map_err(|error| format!("egress proxy: {error}"))?;
        Ok(Some(port))
    }

    async fn setup(&self) -> Result<Setup, String> {
        let cwd = match &self.cd {
            Some(dir) => dir.clone(),
            None => std::env::current_dir().map_err(|error| error.to_string())?,
        }
        .canonicalize()
        .map_err(|error| format!("bad working directory: {error}"))?;
        let cwd = if self.worktree {
            new_worktree(&cwd)?
        } else {
            cwd
        };
        let (provider, secret_vars) = provider(self)?;
        let mode = Mode::parse(&self.mode).ok_or_else(|| {
            format!(
                "unknown mode `{}` (use read-only, ask, accept-edits, or full)",
                self.mode
            )
        })?;
        let sandbox = self.sandbox()?;
        let data = (!self.no_log).then(data_dir);
        let resume = match (&self.resume, self.continue_last) {
            (Some(target), _) if target.is_empty() => Some(pick_session()?),
            (Some(target), _) => Some(session_path(target)),
            (None, true) => Some(
                latest_session(&cwd)
                    .ok_or_else(|| format!("no session to continue in {}", cwd.display()))?,
            ),
            (None, false) => None,
        };
        let resume = match (resume, self.fork, &data) {
            (Some(path), true, Some(data)) => {
                Some(odin_core::session::fork(&path, data).map_err(|error| error.to_string())?)
            }
            (Some(_), true, None) => return Err("--fork needs a session log (no --no-log)".into()),
            (None, true, _) => return Err("--fork needs --resume or --continue".into()),
            (resume, false, _) => resume,
        };
        let mut thread = match resume {
            Some(path) => {
                Thread::resume(path, data.as_deref()).map_err(|error| error.to_string())?
            }
            None => Thread::new(cwd, provider.model(), data.as_deref())
                .map_err(|error| error.to_string())?,
        };
        thread.scrub_env(secret_vars.clone());
        thread.set_sandbox(sandbox);
        let proxy = self.proxy(sandbox).await?;
        thread.set_proxy(proxy);
        // A resumed thread keeps its own directory; the guard must judge
        // paths against the same directory the tools use.
        let parse = |rules: &[String]| -> Result<Vec<Rule>, String> {
            rules.iter().map(|rule| Rule::parse(rule)).collect()
        };
        let mut guard = Guard::new(
            thread.cwd.clone(),
            mode,
            parse(&self.allow)?,
            parse(&self.deny)?,
        );
        guard.sandbox = sandbox;
        let (hooks, warning) = odin_core::hooks::Hooks::load_trusted(
            &odin_core::session::config_dir().join("hooks.json"),
            &data_dir().join("hook-trust.json"),
            self.hooks_retrust,
        )?;
        if let Some(warning) = warning {
            eprintln!("odin: {warning}");
        }
        let mut engine = Engine::new(provider, guard).with_hooks(hooks);
        if let Some(model) = &self.oracle_model {
            let mut oracle = self.clone();
            oracle.model = Some(model.clone());
            oracle.replay = None;
            engine = engine.with_oracle(crate::provider(&oracle)?.0);
        }
        let config = self
            .mcp
            .clone()
            .unwrap_or_else(|| odin_core::session::config_dir().join("mcp.json"));
        let trust = data_dir().join("mcp-trust.json");
        let started = odin_mcp::start(
            &config,
            &self.extra_mcp,
            &thread.cwd,
            &trust,
            self.mcp_retrust,
        )
        .await?;
        for problem in &started.problems {
            eprintln!("odin: {problem}");
        }
        if !started.mcp.tools().is_empty() {
            engine = engine.with_mcp(started.mcp);
        }
        Ok(Setup {
            sandbox,
            proxy,
            engine,
            cwd: thread.cwd.clone(),
            thread,
            data,
            secret_vars,
        })
    }
}

/// Adds a git worktree of the repository holding `cwd`, on a new branch,
/// under the data directory; returns the same subdirectory inside it.
fn new_worktree(cwd: &std::path::Path) -> Result<PathBuf, String> {
    let git = |args: &[&str]| -> Result<String, String> {
        let output = std::process::Command::new("git")
            .arg("-C")
            .arg(cwd)
            .args(args)
            .output()
            .map_err(|error| format!("git: {error}"))?;
        if !output.status.success() {
            return Err(format!(
                "git {}: {}",
                args.join(" "),
                String::from_utf8_lossy(&output.stderr).trim()
            ));
        }
        Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
    };
    let root = PathBuf::from(git(&["rev-parse", "--show-toplevel"])?);
    let root = root.canonicalize().unwrap_or(root);
    let id = odin_core::session::new_thread_id();
    let name = root
        .file_name()
        .map_or_else(|| "repo".into(), |name| name.to_string_lossy().into_owned());
    let path = data_dir().join("worktrees").join(format!("{name}-{id}"));
    let branch = format!("odin/{id}");
    let target = path.to_string_lossy().into_owned();
    git(&["worktree", "add", "-b", &branch, &target, "HEAD"])?;
    eprintln!("odin: working in worktree {target} (branch {branch})");
    let inside = path.join(cwd.strip_prefix(&root).unwrap_or(std::path::Path::new("")));
    inside
        .canonicalize()
        .map_err(|error| format!("worktree: {error}"))
}

/// The newest logged session that ran in `cwd`. Ids sort by time.
fn latest_session(cwd: &std::path::Path) -> Option<PathBuf> {
    let mut files: Vec<PathBuf> = std::fs::read_dir(data_dir().join("sessions"))
        .ok()?
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "jsonl"))
        .collect();
    files.sort();
    files.into_iter().rev().find(|path| {
        let Ok(file) = std::fs::File::open(path) else {
            return false;
        };
        let mut header = String::new();
        let _ = std::io::BufRead::read_line(&mut std::io::BufReader::new(file), &mut header);
        matches!(
            serde_json::from_str::<Entry>(&header),
            Ok(Entry::Header { cwd: logged, .. }) if logged == cwd
        )
    })
}

/// `settings.json` in the config directory: rules and domains that join
/// the command line's on every run. A project cannot add to it.
#[derive(serde::Deserialize, Default)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
struct Settings {
    allow: Vec<String>,
    deny: Vec<String>,
    allow_domains: Vec<String>,
    status_line: Option<StatusLine>,
}

/// Claude Code's `statusLine` setting: `{"type": "command", "command": ...}`.
#[derive(serde::Deserialize, Clone)]
#[serde(deny_unknown_fields)]
struct StatusLine {
    #[serde(rename = "type")]
    kind: StatusKind,
    command: String,
    #[serde(default)]
    padding: usize,
    /// Also re-run every this many seconds (at least 1).
    #[serde(default, rename = "refreshInterval")]
    refresh_interval: Option<u64>,
}

#[derive(serde::Deserialize, Clone)]
#[serde(rename_all = "lowercase")]
enum StatusKind {
    Command,
}

impl Settings {
    fn load() -> Result<Self, String> {
        let path = odin_core::session::config_dir().join("settings.json");
        match std::fs::read_to_string(&path) {
            Ok(text) => {
                serde_json::from_str(&text).map_err(|error| format!("{}: {error}", path.display()))
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(error) => Err(format!("{}: {error}", path.display())),
        }
    }

    fn apply(self, common: &mut Common) {
        common.allow.extend(self.allow);
        common.deny.extend(self.deny);
        common.allow_domain.extend(self.allow_domains);
        common.status_line = self.status_line;
    }
}

fn main() -> ExitCode {
    let mut cli = Cli::parse();
    let settings = match Settings::load() {
        Ok(settings) => settings,
        Err(message) => {
            eprintln!("odin: {message}");
            return ExitCode::FAILURE;
        }
    };
    let mut status = None;
    match &mut cli.command {
        None => settings.apply(&mut cli.common),
        Some(Command::Exec(args)) => settings.apply(&mut args.common),
        Some(Command::Eval(args)) => settings.apply(&mut args.common),
        Some(Command::Serve(args)) => settings.apply(&mut args.common),
        Some(Command::Check(args)) => settings.apply(&mut args.common),
        Some(
            Command::LongTask(LongTask::Run { common, .. })
            | Command::Acp(common)
            | Command::Doctor(common),
        ) => settings.apply(common),
        Some(Command::Attach(_)) => status = settings.status_line,
        Some(_) => {}
    }
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("tokio runtime");
    let result = match cli.command {
        None => runtime.block_on(tui(cli.common)),
        Some(Command::Exec(args)) => runtime.block_on(exec(*args)),
        Some(Command::Eval(args)) => runtime.block_on(eval_command(*args)),
        Some(Command::Serve(args)) => match (args.socket, args.websocket) {
            (None, None) => runtime.block_on(serve_stdio(args.common)),
            (socket, websocket) => runtime.block_on(shared::serve(args.common, socket, websocket)),
        },
        Some(Command::LongTask(LongTask::Init)) => std::env::current_dir()
            .map_err(|error| error.to_string())
            .and_then(|dir| long_task::init(&dir)),
        Some(Command::LongTask(LongTask::Run { sessions, common })) => {
            runtime.block_on(long_task::run(*common, sessions))
        }
        Some(Command::Acp(common)) => runtime.block_on(acp::run(*common)),
        Some(Command::Doctor(common)) => runtime.block_on(doctor(*common)),
        Some(Command::Attach(args)) => runtime.block_on(attach(args, status)),
        Some(Command::Sandbox(args)) => sandbox_run(args),
        Some(Command::Check(args)) => check(*args),
        Some(Command::Sessions { limit, search }) => sessions(limit, search.as_deref()),
        Some(Command::Schema) => {
            let schema = serde_json::json!({
                "op": schemars::schema_for!(odin_protocol::Op),
                "event": schemars::schema_for!(odin_protocol::Event),
            });
            println!(
                "{}",
                serde_json::to_string_pretty(&schema).expect("serializes")
            );
            Ok(ExitCode::SUCCESS)
        }
    };
    match result {
        Ok(code) => code,
        Err(message) => {
            eprintln!("odin: {message}");
            ExitCode::FAILURE
        }
    }
}

/// Makes the threads for `/new` and compaction, set up like the first.
fn thread_maker(
    cwd: PathBuf,
    model: String,
    data: Option<PathBuf>,
    secret_vars: Vec<String>,
    sandbox: bool,
    proxy: Option<u16>,
) -> impl FnMut(Option<(&str, &str)>) -> Result<Thread, odin_core::Error> {
    move |handoff| {
        let mut thread = match handoff {
            Some((from, summary)) => {
                Thread::handoff(cwd.clone(), &model, data.as_deref(), from, summary)?
            }
            None => Thread::new(cwd.clone(), &model, data.as_deref())?,
        };
        thread.scrub_env(secret_vars.clone());
        thread.set_sandbox(sandbox);
        thread.set_proxy(proxy);
        Ok(thread)
    }
}

/// `odin serve`: the protocol server on stdin and stdout.
async fn serve_stdio(common: Common) -> Result<ExitCode, String> {
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt};
    let Setup {
        sandbox,
        proxy,
        engine,
        thread,
        cwd,
        data,
        secret_vars,
    } = common.setup().await?;
    let model = engine.provider().model().to_owned();
    let new_thread = thread_maker(cwd, model, data, secret_vars, sandbox, proxy);
    let (ops_tx, ops_rx) = tokio::sync::mpsc::unbounded_channel();
    let (events_tx, mut events_rx) = tokio::sync::mpsc::unbounded_channel();
    let errors = events_tx.clone();
    let read = async move {
        let mut lines = tokio::io::BufReader::new(tokio::io::stdin()).lines();
        while let Ok(Some(line)) = lines.next_line().await {
            if line.trim().is_empty() {
                continue;
            }
            match serde_json::from_str::<odin_protocol::Op>(&line) {
                Ok(op) => {
                    let _ = ops_tx.send(op);
                }
                Err(error) => {
                    let _ = errors.send(Event::Error {
                        message: format!("bad op: {error}"),
                    });
                }
            }
        }
        // Dropping the sender (and this clone) ends the session.
        drop(errors);
    };
    let write = async move {
        let mut stdout = tokio::io::stdout();
        while let Some(event) = events_rx.recv().await {
            let mut line = serde_json::to_string(&event).expect("serializes");
            line.push('\n');
            if stdout.write_all(line.as_bytes()).await.is_err() {
                break;
            }
            let _ = stdout.flush().await;
        }
    };
    let server = odin_core::serve(&engine, thread, new_thread, ops_rx, events_tx);
    tokio::join!(server, read, write);
    Ok(ExitCode::SUCCESS)
}

/// The terminal UI: the engine and the UI run on one thread and talk
/// through protocol channels.
async fn tui(common: Common) -> Result<ExitCode, String> {
    if common.plain || std::env::var("TERM").is_ok_and(|term| term == "dumb") {
        return plain(common).await;
    }
    if !std::io::stdin().is_terminal() || !std::io::stdout().is_terminal() {
        return Err("the terminal UI needs a terminal; for scripts use `odin exec`".into());
    }
    let Setup {
        sandbox,
        proxy,
        engine,
        thread,
        cwd,
        data,
        secret_vars,
    } = common.setup().await?;
    let model = engine.provider().model().to_owned();
    let config = ui_config(
        &model,
        &cwd,
        engine.mode().name(),
        sandbox,
        data.as_deref(),
        common.fullscreen,
        common.status_line.as_ref(),
    );
    let logging = data.is_some();
    let new_thread = thread_maker(cwd, model, data, secret_vars, sandbox, proxy);
    let (ops_tx, ops_rx) = tokio::sync::mpsc::unbounded_channel();
    let (events_tx, events_rx) = tokio::sync::mpsc::unbounded_channel();
    let server = odin_core::serve(&engine, thread, new_thread, ops_rx, events_tx);
    let ui = odin_tui::run(config, ops_tx, events_rx);
    let ((), result) = tokio::join!(server, ui);
    let exit = result.map_err(|error| format!("terminal: {error}"))?;
    if logging && !exit.thread_id.is_empty() {
        println!("Resume this session: odin --resume {}", exit.thread_id);
    }
    Ok(ExitCode::SUCCESS)
}

fn check(args: CheckArgs) -> Result<ExitCode, String> {
    let common = &args.common;
    let tool = odin_tools::Tool::from_name(&args.tool)
        .ok_or_else(|| format!("unknown tool `{}`", args.tool))?;
    let mode =
        Mode::parse(&common.mode).ok_or_else(|| format!("unknown mode `{}`", common.mode))?;
    let cwd = match &common.cd {
        Some(dir) => dir.clone(),
        None => std::env::current_dir().map_err(|error| error.to_string())?,
    }
    .canonicalize()
    .map_err(|error| format!("bad working directory: {error}"))?;
    let parse = |rules: &[String]| -> Result<Vec<Rule>, String> {
        rules.iter().map(|rule| Rule::parse(rule)).collect()
    };
    let mut guard = Guard::new(cwd, mode, parse(&common.allow)?, parse(&common.deny)?);
    guard.sandbox = common.sandbox()?;
    let field = if tool == odin_tools::Tool::Bash {
        "command"
    } else {
        "path"
    };
    let input = serde_json::json!({ field: args.argument }).to_string();
    let (word, code) = match guard.check(tool, &input) {
        odin_core::Decision::Allow => ("allow".to_owned(), 0),
        odin_core::Decision::Ask(reason) => (format!("ask: {reason}"), 2),
        odin_core::Decision::Deny(reason) => (format!("deny: {reason}"), 1),
    };
    println!("{word}");
    Ok(ExitCode::from(code))
}

fn sandbox_run(args: SandboxArgs) -> Result<ExitCode, String> {
    if !odin_tools::sandbox_available() {
        return Err(
            "no OS sandbox on this machine (macOS sandbox-exec, or Linux /usr/bin/bwrap)".into(),
        );
    }
    let cwd = match args.cd {
        Some(dir) => dir,
        None => std::env::current_dir().map_err(|error| error.to_string())?,
    }
    .canonicalize()
    .map_err(|error| format!("bad working directory: {error}"))?;
    let mut command = std::process::Command::new(odin_tools::SANDBOX_EXEC);
    command
        .args(odin_tools::sandbox_args(&cwd, None))
        .args(&args.command)
        .current_dir(&cwd);
    for (name, _) in std::env::vars_os() {
        if name.to_str().is_some_and(odin_tools::is_secret_name) {
            command.env_remove(name);
        }
    }
    let status = command.status().map_err(|error| error.to_string())?;
    Ok(match status.code() {
        Some(0) => ExitCode::SUCCESS,
        Some(code) => ExitCode::from(u8::try_from(code).unwrap_or(1)),
        None => ExitCode::FAILURE,
    })
}

/// Terminal UI settings shared by `odin` and `odin attach`.
fn ui_config(
    model: &str,
    cwd: &std::path::Path,
    mode: &str,
    sandbox: bool,
    data: Option<&std::path::Path>,
    fullscreen: bool,
    status: Option<&StatusLine>,
) -> odin_tui::Config {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let shown_cwd = match home.as_deref().and_then(|home| cwd.strip_prefix(home).ok()) {
        Some(rest) => format!("~/{}", rest.display()),
        None => cwd.display().to_string(),
    };
    let info = odin_llm::model_info(model);
    odin_tui::Config {
        context_window: info.as_ref().map(|info| info.context_window),
        price: info
            .as_ref()
            .and_then(|info| info.price)
            .map(|price| [price.input, price.output, price.cache_read]),
        model: model.to_owned(),
        mode: mode.to_owned(),
        cwd: shown_cwd,
        root: cwd.to_owned(),
        sandbox,
        history_file: data.map(|dir| dir.join("history.jsonl")),
        fullscreen,
        status_command: status.map(|line| {
            let StatusKind::Command = line.kind;
            line.command.clone()
        }),
        status_padding: status.map_or(0, |line| line.padding),
        status_refresh: status
            .and_then(|line| line.refresh_interval)
            .map(|seconds| std::time::Duration::from_secs(seconds.max(1))),
        sessions_dir: data.map(|dir| dir.join("sessions")),
        skills: odin_tools::list_skills(&odin_tools::skill_roots(cwd, home.as_deref()))
            .into_iter()
            .map(|skill| skill.name)
            .collect(),
    }
}

/// The terminal UI on a session that `odin serve --socket` runs. Quitting
/// detaches; the session goes on.
async fn attach(args: AttachArgs, status: Option<StatusLine>) -> Result<ExitCode, String> {
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt};
    if !std::io::stdin().is_terminal() || !std::io::stdout().is_terminal() {
        return Err("attach needs a terminal".into());
    }
    let stream = tokio::net::UnixStream::connect(&args.socket)
        .await
        .map_err(|error| format!("{}: {error}", args.socket.display()))?;
    let (read, mut write) = stream.into_split();
    let mut lines = tokio::io::BufReader::new(read).lines();
    // A session's replay starts with its thread; its log names the model.
    let first = loop {
        match lines.next_line().await {
            Ok(Some(line)) => {
                if let Ok(event) = serde_json::from_str::<Event>(&line) {
                    break event;
                }
            }
            _ => return Err("the session closed".into()),
        }
    };
    let data = data_dir();
    let header = match &first {
        Event::ThreadStarted { thread_id, .. } => {
            SessionLog::read(&data.join("sessions").join(format!("{thread_id}.jsonl")))
                .ok()
                .and_then(|entries| match entries.into_iter().next() {
                    Some(Entry::Header { model, cwd, .. }) => Some((model, cwd)),
                    _ => None,
                })
        }
        _ => None,
    };
    let (model, cwd) = header.unwrap_or_else(|| ("unknown model".into(), PathBuf::from("?")));
    // The server sends its mode (`mode_changed`) in the replay. ponytail:
    // the sandbox setting is not in the protocol; the header assumes on.
    let config = ui_config(
        &model,
        &cwd,
        "ask",
        true,
        Some(&data),
        args.fullscreen,
        status.as_ref(),
    );
    let (ops_tx, mut ops_rx) = tokio::sync::mpsc::unbounded_channel::<odin_protocol::Op>();
    let (events_tx, events_rx) = tokio::sync::mpsc::unbounded_channel();
    let _ = events_tx.send(first);
    tokio::spawn(async move {
        while let Ok(Some(line)) = lines.next_line().await {
            if let Ok(event) = serde_json::from_str(&line)
                && events_tx.send(event).is_err()
            {
                break;
            }
        }
    });
    tokio::spawn(async move {
        while let Some(op) = ops_rx.recv().await {
            let line = serde_json::to_string(&op).expect("serializes") + "\n";
            if write.write_all(line.as_bytes()).await.is_err() {
                break;
            }
        }
    });
    odin_tui::run(config, ops_tx, events_rx)
        .await
        .map_err(|error| format!("terminal: {error}"))?;
    Ok(ExitCode::SUCCESS)
}

/// Prints one line per check; fails if any check fails.
async fn doctor(common: Common) -> Result<ExitCode, String> {
    let mut failed = false;
    let mut check = |name: &str, result: Result<String, String>| match &result {
        Ok(text) => println!("ok    {name}: {text}"),
        Err(text) => {
            failed = true;
            println!("FAIL  {name}: {text}");
        }
    };
    check(
        "provider",
        provider(&common).map(|(provider, _)| format!("model {}", provider.model())),
    );
    check(
        "sandbox",
        common.sandbox().map(|on| {
            if on && cfg!(target_os = "linux") {
                "on (bubblewrap; not tested on Linux yet)"
            } else if on {
                "on (Seatbelt)"
            } else {
                "off: shell commands ask before they run"
            }
            .to_owned()
        }),
    );
    let config = odin_core::session::config_dir();
    check(
        "settings",
        Ok(format!(
            "{} allow, {} deny, {} domains, status line {}",
            common.allow.len(),
            common.deny.len(),
            common.allow_domain.len(),
            if common.status_line.is_some() {
                "on"
            } else {
                "off"
            }
        )),
    );
    check(
        "hooks",
        odin_core::hooks::Hooks::load_trusted(
            &config.join("hooks.json"),
            &data_dir().join("hook-trust.json"),
            false,
        )
        .and_then(|(_, warning)| match warning {
            Some(warning) => Err(warning),
            None => Ok("loaded".to_owned()),
        }),
    );
    let cwd = match &common.cd {
        Some(dir) => dir.clone(),
        None => std::env::current_dir().map_err(|error| error.to_string())?,
    };
    let mcp_config = common
        .mcp
        .clone()
        .unwrap_or_else(|| config.join("mcp.json"));
    let trust = data_dir().join("mcp-trust.json");
    check(
        "mcp",
        odin_mcp::start(&mcp_config, &common.extra_mcp, &cwd, &trust, false)
            .await
            .and_then(|started| match started.problems.is_empty() {
                true => Ok(format!("{} tools", started.mcp.tools().len())),
                false => Err(started.problems.join("; ")),
            }),
    );
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let skills = odin_tools::list_skills(&odin_tools::skill_roots(&cwd, home.as_deref()));
    check("skills", Ok(format!("{} found", skills.len())));
    let files = odin_core::instruction_files(&config, &cwd);
    check(
        "instructions",
        Ok(match files.is_empty() {
            true => "none (AGENTS.md, CLAUDE.md)".into(),
            false => files
                .iter()
                .map(|(path, _)| path.display().to_string())
                .collect::<Vec<_>>()
                .join(", "),
        }),
    );
    let data = data_dir();
    check(
        "data",
        std::fs::create_dir_all(&data)
            .and_then(|()| tempfile::tempfile_in(&data))
            .map(|_| format!("{} writable", data.display()))
            .map_err(|error| format!("{}: {error}", data.display())),
    );
    check(
        "git",
        std::process::Command::new("git")
            .arg("--version")
            .output()
            .ok()
            .filter(|output| output.status.success())
            .map(|output| String::from_utf8_lossy(&output.stdout).trim().to_owned())
            .ok_or_else(|| "not found (needed for --worktree)".to_owned()),
    );
    Ok(if failed {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    })
}

async fn eval_command(args: EvalArgs) -> Result<ExitCode, String> {
    let common = &args.common;
    let mode = match Mode::parse(&common.mode) {
        Some(Mode::Ask) => Mode::AcceptEdits,
        Some(mode) => mode,
        None => return Err(format!("unknown mode `{}`", common.mode)),
    };
    let (_, secret_vars) = provider(common)?;
    let settings = eval::Settings {
        trials: args.trials.max(1),
        mode,
        sandbox: common.sandbox()?,
        proxy: common.proxy(common.sandbox()?).await?,
        secret_vars,
        json: args.json,
        bash_only: args.bash_only,
        data: (!common.no_log).then(data_dir),
    };
    let passed = eval::run(&args.paths, || provider(common).map(|(p, _)| p), settings).await?;
    Ok(if passed {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(3)
    })
}

/// The plain chat: read a line, run a turn, print it as text; `/quit` or
/// end of input ends it.
async fn plain(common: Common) -> Result<ExitCode, String> {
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

async fn exec(args: ExecArgs) -> Result<ExitCode, String> {
    let prompt = if args.prompt == "-" {
        let mut text = String::new();
        std::io::stdin()
            .read_to_string(&mut text)
            .map_err(|error| format!("cannot read stdin: {error}"))?;
        text
    } else {
        args.prompt.clone()
    };
    let Setup {
        engine, mut thread, ..
    } = args.common.setup().await?;

    let mut client = ExecClient {
        json: args.json,
        ask: false,
        reasoning: args.reasoning,
        styled: std::io::stderr().is_terminal(),
        line_open: false,
        reasoning_items: Default::default(),
        tool_items: Default::default(),
    };
    let ctrl_c = async {
        if tokio::signal::ctrl_c().await.is_err() {
            std::future::pending::<()>().await;
        }
    };
    let stop = engine
        .run_turn(&mut thread, &prompt, &mut client, ctrl_c)
        .await;
    engine.end_session(&thread, "other").await;
    if !args.json
        && let Some(path) = thread.log_path()
    {
        client.note(&format!(
            "session {} · resume with: odin --resume {}",
            thread.id,
            path.file_stem()
                .and_then(|stem| stem.to_str())
                .unwrap_or("?")
        ));
    }
    Ok(match stop {
        Ok(StopReason::EndTurn) => ExitCode::SUCCESS,
        Ok(StopReason::Interrupted) => ExitCode::from(130),
        Ok(_) => ExitCode::from(3),  // Stopped before a final answer.
        Err(_) => ExitCode::FAILURE, // Already reported as an event.
    })
}

/// Builds the provider and lists the env vars that hold its secret, so tool
/// processes never see them.
/// A session's log file from its id or path.
fn session_path(target: &str) -> PathBuf {
    if target.ends_with(".jsonl") {
        PathBuf::from(target)
    } else {
        data_dir().join("sessions").join(format!("{target}.jsonl"))
    }
}

/// A provider that answers with a logged session's assistant messages, in
/// order. Per-call usage is not logged, so replayed calls report none.
fn replay_provider(target: &str) -> Result<Provider, String> {
    let path = session_path(target);
    let entries =
        SessionLog::read(&path).map_err(|error| format!("{}: {error}", path.display()))?;
    let responses: Vec<odin_llm::Response> = entries
        .into_iter()
        .filter_map(|entry| match entry {
            Entry::Message { message } if message.role == odin_protocol::Role::Assistant => {
                let calls = message
                    .content
                    .iter()
                    .any(|part| matches!(part, odin_protocol::Part::ToolCall { .. }));
                Some(odin_llm::Response {
                    message,
                    stop: if calls {
                        StopReason::ToolUse
                    } else {
                        StopReason::EndTurn
                    },
                    usage: odin_protocol::Usage::default(),
                })
            }
            _ => None,
        })
        .collect();
    if responses.is_empty() {
        return Err(format!("{}: no model answers to replay", path.display()));
    }
    Ok(Provider::Scripted(odin_llm::Scripted::new(responses)))
}

fn provider(args: &Common) -> Result<(Provider, Vec<String>), String> {
    if let Some(target) = &args.replay {
        let secrets = vec!["ANTHROPIC_API_KEY".into(), "OPENAI_API_KEY".into()];
        return Ok((replay_provider(target)?, secrets));
    }
    let env = |name: &str| std::env::var(name).ok().filter(|value| !value.is_empty());
    let name = match args.provider.as_deref() {
        Some(name) => name.to_owned(),
        None if env("ANTHROPIC_API_KEY").is_some() => "anthropic".into(),
        None if env("OPENAI_API_KEY").is_some() => "openai".into(),
        None => {
            return Err(
                "no provider configured. Set ANTHROPIC_API_KEY or OPENAI_API_KEY, or use --provider ollama --model <model>".into(),
            );
        }
    };
    if args.web && name != "anthropic" {
        return Err("--web needs the anthropic provider".into());
    }
    let need_model = || {
        args.model
            .clone()
            .ok_or_else(|| format!("--model is required for provider `{name}`"))
    };
    match name.as_str() {
        "anthropic" => {
            let key = env("ANTHROPIC_API_KEY").ok_or("ANTHROPIC_API_KEY is not set")?;
            let model = args
                .model
                .clone()
                .unwrap_or_else(|| "claude-opus-5-5".into());
            let mut client = Anthropic::new(key, model)
                .with_effort(Some(args.effort.clone()))
                .with_web(args.web);
            if let Some(url) = args.base_url.clone().or_else(|| env("ANTHROPIC_BASE_URL")) {
                client = client.with_base_url(&url);
            }
            Ok((
                Provider::Anthropic(client),
                vec!["ANTHROPIC_API_KEY".into()],
            ))
        }
        "openai" => {
            let url = args
                .base_url
                .clone()
                .or_else(|| env("OPENAI_BASE_URL"))
                .unwrap_or_else(|| "https://api.openai.com/v1".into());
            let client = OpenAiChat::new(&url, env("OPENAI_API_KEY"), need_model()?);
            Ok((Provider::OpenAiChat(client), vec!["OPENAI_API_KEY".into()]))
        }
        "openai-responses" => {
            let url = args
                .base_url
                .clone()
                .or_else(|| env("OPENAI_BASE_URL"))
                .unwrap_or_else(|| "https://api.openai.com/v1".into());
            let client = odin_llm::OpenAiResponses::new(&url, env("OPENAI_API_KEY"), need_model()?)
                .with_effort(Some(args.effort.clone()));
            Ok((
                Provider::OpenAiResponses(client),
                vec!["OPENAI_API_KEY".into()],
            ))
        }
        "ollama" => {
            let url = args
                .base_url
                .clone()
                .unwrap_or_else(|| "http://localhost:11434/v1".into());
            let client = OpenAiChat::new(&url, None, need_model()?);
            Ok((Provider::OpenAiChat(client), Vec::new()))
        }
        other => Err(format!(
            "unknown provider `{other}` (use anthropic, openai, openai-responses, or ollama)"
        )),
    }
}

/// Prints a turn for humans (stdout: the answer; stderr: activity) or as
/// JSON lines. It never asks: actions that need approval are refused.
struct ExecClient {
    json: bool,
    /// Ask approval questions on the terminal (plain chat) instead of refusing.
    ask: bool,
    reasoning: bool,
    styled: bool,
    /// The answer text on stdout does not end with a newline yet.
    line_open: bool,
    reasoning_items: std::collections::HashSet<String>,
    tool_items: std::collections::HashSet<String>,
}

impl ExecClient {
    fn note(&mut self, text: &str) {
        if self.styled {
            eprintln!("\x1b[2m{text}\x1b[0m");
        } else {
            eprintln!("{text}");
        }
    }

    fn end_line(&mut self) {
        if self.line_open {
            println!();
            self.line_open = false;
        }
    }
}

impl Client for ExecClient {
    fn event(&mut self, event: Event) {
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
                            format!("\x1b[2m{delta}\x1b[0m")
                        } else {
                            delta
                        }
                    );
                }
            }
            // Live tool output; the result line comes with the completed item.
            Event::ItemDelta { item_id, .. } if self.tool_items.contains(&item_id) => {}
            Event::ItemDelta { delta, .. } => {
                print!("{delta}");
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
                eprintln!("error: {message}");
            }
            _ => {}
        }
    }

    fn approve(&mut self, request: &ApprovalRequest) -> impl Future<Output = Answer> + Send {
        if self.ask {
            self.end_line();
            println!("Odin asks to run {}: {}", request.tool, request.subject);
            println!("Reason: {}", request.reason);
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
}

fn first_line(text: &str, max: usize) -> String {
    let line = text.lines().next().unwrap_or_default();
    match line.char_indices().nth(max) {
        Some((index, _)) => format!("{}…", &line[..index]),
        None => line.to_owned(),
    }
}

fn stop_label(stop: &StopReason) -> String {
    match stop {
        StopReason::EndTurn => "done".into(),
        StopReason::ToolUse => "tool use".into(),
        StopReason::MaxTokens => "output limit reached".into(),
        StopReason::Refusal => "declined".into(),
        StopReason::Interrupted => "interrupted".into(),
        StopReason::RoundLimit => "round limit reached".into(),
        StopReason::Error => "failed".into(),
        StopReason::Other(other) => other.clone(),
    }
}

/// Lists recent sessions, newest first (ids sort by time).
fn sessions(limit: usize, search: Option<&str>) -> Result<ExitCode, String> {
    let found = recent_sessions(limit, search);
    match (found.is_empty(), search) {
        (true, Some(text)) => println!("No session contains `{text}`."),
        (true, None) => println!(
            "No sessions yet ({}).",
            data_dir().join("sessions").display()
        ),
        _ => {}
    }
    for session in found {
        println!("{}", session.1);
    }
    Ok(ExitCode::SUCCESS)
}

/// Asks which recent session to continue; returns its log path.
fn pick_session() -> Result<PathBuf, String> {
    use std::io::{BufRead, IsTerminal, Write};
    if !std::io::stdin().is_terminal() {
        return Err("--resume without an id needs a terminal; pass a session id".into());
    }
    let found = recent_sessions(20, None);
    if found.is_empty() {
        return Err("no sessions to resume".into());
    }
    for (number, (_, line)) in found.iter().enumerate() {
        eprintln!("{:>2}. {line}", number + 1);
    }
    eprint!("Resume which session? [1-{}] ", found.len());
    let _ = std::io::stderr().flush();
    let mut answer = String::new();
    std::io::stdin()
        .lock()
        .read_line(&mut answer)
        .map_err(|error| error.to_string())?;
    let number: usize = answer
        .trim()
        .parse()
        .map_err(|_| format!("not a number: `{}`", answer.trim()))?;
    found
        .into_iter()
        .nth(number.wrapping_sub(1))
        .map(|(path, _)| path)
        .ok_or_else(|| format!("no session number {number}"))
}

/// Up to `limit` sessions, newest first: (log path, two-line summary).
fn recent_sessions(limit: usize, search: Option<&str>) -> Vec<(PathBuf, String)> {
    let search = search.map(str::to_lowercase);
    let dir = data_dir().join("sessions");
    let mut files: Vec<PathBuf> = match std::fs::read_dir(&dir) {
        Ok(entries) => entries
            .filter_map(Result::ok)
            .map(|entry| entry.path())
            .filter(|path| path.extension().is_some_and(|ext| ext == "jsonl"))
            .collect(),
        Err(_) => Vec::new(),
    };
    files.sort();
    let mut found = Vec::new();
    for path in files.iter().rev() {
        if found.len() >= limit {
            break;
        }
        let Ok(entries) = SessionLog::read(path) else {
            continue;
        };
        if let Some(search) = &search {
            let hit = entries.iter().any(|entry| {
                matches!(entry, Entry::Message { message }
                    if message.text().to_lowercase().contains(search.as_str()))
            });
            if !hit {
                continue;
            }
        }
        let (mut model, mut cwd, mut prompt) = (String::new(), String::new(), String::new());
        let mut parent = None;
        let (mut turns, mut usage, mut stop) = (0u64, odin_protocol::Usage::default(), None);
        for entry in &entries {
            match entry {
                Entry::Header {
                    model: m,
                    cwd: c,
                    parent: p,
                    ..
                } => {
                    parent.clone_from(p);
                    model.clone_from(m);
                    cwd = c.display().to_string();
                }
                Entry::Message { message } if prompt.is_empty() => {
                    prompt = first_line(odin_core::strip_preamble(&message.text()), 60);
                }
                Entry::Turn {
                    stop: s, usage: u, ..
                } => {
                    turns += 1;
                    usage += *u;
                    stop = Some(s.clone());
                }
                _ => {}
            }
        }
        let status = match &stop {
            Some(stop) => format!(
                "{turns} turn{} · last {}{}",
                if turns == 1 { "" } else { "s" },
                stop_label(stop),
                odin_llm::cost(&model, &usage)
                    .map(|cost| format!(" · ${cost:.2}"))
                    .unwrap_or_default()
            ),
            None => "no turns".into(),
        };
        let status = match &parent {
            Some(parent) => format!("{status} · from {parent}"),
            None => status,
        };
        let status = if SessionLog::in_use(path) {
            format!("{status} · running")
        } else {
            status
        };
        let id = path
            .file_stem()
            .and_then(|stem| stem.to_str())
            .unwrap_or("?");
        found.push((
            path.clone(),
            format!("{id}  {model}  {cwd}\n    {prompt}\n    {status}"),
        ));
    }
    found
}
