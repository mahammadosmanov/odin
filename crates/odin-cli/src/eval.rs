//! `odin eval`: runs tasks several times and reports how often they pass
//! (`docs/PLAN.md` M3). A task is a folder with `task.json` and an optional
//! `repo/` folder of starting files:
//!
//! ```json
//! {"prompt": "Fix the failing test.", "check": "cargo test -q", "timeout_s": 600}
//! ```
//!
//! Each trial copies `repo/` to a new temp folder, runs one turn there, then
//! runs `check` in that folder; exit code 0 is a pass. pass@k: at least one
//! of k trials passed. pass^k: all k passed (the reliability measure).

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use odin_core::{Answer, ApprovalRequest, Client, Engine, Guard, Mode, Thread};
use odin_protocol::{Event, StopReason, Usage};
use serde::Deserialize;

#[derive(Deserialize)]
struct Task {
    prompt: String,
    check: String,
    #[serde(default = "default_timeout")]
    timeout_s: u64,
}

fn default_timeout() -> u64 {
    600
}

/// One trial's result, printed as a JSON line.
#[derive(serde::Serialize)]
struct Trial {
    task: String,
    trial: usize,
    passed: bool,
    stop: String,
    seconds: f64,
    usage: Usage,
    cost: Option<f64>,
    /// The end of the check's output, to see why it failed.
    check_output: String,
    /// The trial's session id (none with `--no-log`); `--replay` it to run
    /// the same model answers again for free.
    session: Option<String>,
}

/// An eval run never asks: what needs approval is refused.
struct Quiet;

impl Client for Quiet {
    fn event(&mut self, _event: Event) {}

    async fn approve(&mut self, _request: &ApprovalRequest) -> Answer {
        Answer::Deny
    }
}

pub struct Settings {
    pub trials: usize,
    pub mode: Mode,
    pub sandbox: bool,
    /// Egress proxy port for sandboxed commands.
    pub proxy: Option<u16>,
    pub secret_vars: Vec<String>,
    pub json: bool,
    /// Give the model only bash (the control run).
    pub bash_only: bool,
    /// Where session logs go (none: no logs).
    pub data: Option<PathBuf>,
    /// No new trial starts once the estimated spend reaches this (USD).
    pub max_cost: Option<f64>,
    /// Hashline edits instead of `edit`.
    pub hashline: bool,
}

/// Runs every task under `paths` (a task folder, or a folder of them).
pub async fn run(
    paths: &[PathBuf],
    make_provider: impl Fn() -> Result<odin_llm::Provider, String>,
    settings: Settings,
) -> Result<bool, String> {
    let tasks = find_tasks(paths)?;
    if tasks.is_empty() {
        return Err("no tasks found (a task is a folder with task.json)".into());
    }
    if let Some(cap) = settings.max_cost {
        crate::text::Budget::new(make_provider()?.model(), cap)?;
    }
    let mut spent = 0.0;
    let mut all_passed = true;
    let mut summary = Vec::new();
    for dir in &tasks {
        let name = dir.file_name().map_or_else(
            || dir.display().to_string(),
            |n| n.to_string_lossy().into_owned(),
        );
        let task: Task = serde_json::from_str(
            &std::fs::read_to_string(dir.join("task.json"))
                .map_err(|error| format!("{}: {error}", dir.display()))?,
        )
        .map_err(|error| format!("{}/task.json: {error}", dir.display()))?;
        let mut passes = 0;
        for trial in 1..=settings.trials {
            if let Some(cap) = settings.max_cost.filter(|cap| spent >= *cap) {
                return Err(format!(
                    "stopped: estimated spend ${spent:.4} reached --max-cost ${cap}; results are incomplete"
                ));
            }
            let result = trial_run(dir, &name, trial, &task, &make_provider, &settings).await?;
            spent += result.cost.unwrap_or(0.0);
            passes += usize::from(result.passed);
            if settings.json {
                println!("{}", serde_json::to_string(&result).expect("serializes"));
            } else {
                eprintln!(
                    "{name} #{trial}: {} ({}, {:.1}s{}{})",
                    if result.passed { "pass" } else { "FAIL" },
                    result.stop,
                    result.seconds,
                    result
                        .cost
                        .map(|cost| format!(", ${cost:.3}"))
                        .unwrap_or_default(),
                    result
                        .session
                        .as_ref()
                        .map(|id| format!(", session {id}"))
                        .unwrap_or_default()
                );
            }
        }
        all_passed &= passes == settings.trials;
        summary.push((name, passes));
    }
    if !settings.json {
        let k = settings.trials;
        let at_k = summary.iter().filter(|(_, passes)| *passes > 0).count();
        let all_k = summary.iter().filter(|(_, passes)| *passes == k).count();
        let trials: usize = summary.iter().map(|(_, passes)| passes).sum();
        println!(
            "{} tasks × {k} trials: pass@1 {:.0}% · pass@{k} {:.0}% · pass^{k} {:.0}%",
            summary.len(),
            100.0 * trials as f64 / (summary.len() * k) as f64,
            100.0 * at_k as f64 / summary.len() as f64,
            100.0 * all_k as f64 / summary.len() as f64,
        );
    }
    Ok(all_passed)
}

async fn trial_run(
    dir: &Path,
    name: &str,
    trial: usize,
    task: &Task,
    make_provider: &impl Fn() -> Result<odin_llm::Provider, String>,
    settings: &Settings,
) -> Result<Trial, String> {
    let work = tempfile::tempdir().map_err(|error| error.to_string())?;
    let root = work
        .path()
        .canonicalize()
        .map_err(|error| error.to_string())?;
    if dir.join("repo").is_dir() {
        copy_dir(&dir.join("repo"), &root).map_err(|error| format!("copy repo: {error}"))?;
    }
    let provider = make_provider()?;
    let model = provider.model().to_owned();
    let mut guard = Guard::new(root.clone(), settings.mode, Vec::new(), Vec::new());
    guard.sandbox = settings.sandbox;
    let mut engine = Engine::new(provider, guard);
    if settings.bash_only {
        engine = engine.bash_only();
    } else if settings.hashline {
        engine = engine.with_hashline();
    }
    let mut thread = Thread::new(root.clone(), &model, settings.data.as_deref())
        .map_err(|error| error.to_string())?;
    thread.scrub_env(settings.secret_vars.clone());
    thread.set_sandbox(settings.sandbox);
    thread.set_hashline(settings.hashline);
    thread.set_proxy(settings.proxy);

    let start = Instant::now();
    let mut client = Quiet;
    let turn = engine.run_turn(
        &mut thread,
        &task.prompt,
        &mut client,
        std::future::pending(),
    );
    let stop = match tokio::time::timeout(Duration::from_secs(task.timeout_s), turn).await {
        Ok(Ok(stop)) => stop,
        Ok(Err(error)) => StopReason::Other(format!("error: {error}")),
        Err(_) => StopReason::Other("timeout".into()),
    };
    let seconds = start.elapsed().as_secs_f64();
    let (passed, check_output) = check(&task.check, &root).await;
    let usage = thread.usage;
    let cost = odin_llm::cost(&model, &usage);
    Ok(Trial {
        task: name.to_owned(),
        trial,
        passed,
        stop: match stop {
            StopReason::Other(text) => text,
            other => serde_json::to_value(&other)
                .ok()
                .and_then(|value| value.as_str().map(str::to_owned))
                .unwrap_or_default(),
        },
        seconds,
        usage,
        cost,
        check_output,
        session: settings.data.as_ref().map(|_| thread.id.clone()),
    })
}

/// Runs the task's check command; returns (passed, end of its output).
pub(crate) async fn check(command: &str, dir: &Path) -> (bool, String) {
    let output = tokio::time::timeout(
        Duration::from_secs(600),
        tokio::process::Command::new("bash")
            .arg("-c")
            .arg(command)
            .current_dir(dir)
            .stdin(std::process::Stdio::null())
            .kill_on_drop(true)
            .output(),
    )
    .await;
    match output {
        Ok(Ok(output)) => {
            let mut text = String::from_utf8_lossy(&output.stdout).into_owned();
            text.push_str(&String::from_utf8_lossy(&output.stderr));
            let tail: String = text
                .chars()
                .rev()
                .take(2000)
                .collect::<Vec<_>>()
                .into_iter()
                .rev()
                .collect();
            (output.status.success(), tail)
        }
        Ok(Err(error)) => (false, format!("cannot run check: {error}")),
        Err(_) => (false, "check timed out".into()),
    }
}

fn find_tasks(paths: &[PathBuf]) -> Result<Vec<PathBuf>, String> {
    let mut tasks = Vec::new();
    for path in paths {
        if path.join("task.json").is_file() {
            tasks.push(path.clone());
            continue;
        }
        let entries =
            std::fs::read_dir(path).map_err(|error| format!("{}: {error}", path.display()))?;
        let mut found: Vec<PathBuf> = entries
            .filter_map(Result::ok)
            .map(|entry| entry.path())
            .filter(|dir| dir.join("task.json").is_file())
            .collect();
        found.sort();
        tasks.extend(found);
    }
    Ok(tasks)
}

fn copy_dir(from: &Path, to: &Path) -> std::io::Result<()> {
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let target = to.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            std::fs::create_dir_all(&target)?;
            copy_dir(&entry.path(), &target)?;
        } else {
            std::fs::copy(entry.path(), &target)?;
        }
    }
    Ok(())
}
