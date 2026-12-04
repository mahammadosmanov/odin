//! `odin long-task`: the long-running-agent template from
//! `docs/reports/Odin agent harness design.md` (closing section, after
//! Anthropic's "Effective harnesses for long-running agents"): a JSON
//! feature list in which the agent may change only `passes`, a progress
//! file, an init script, a commit per session, and a fixed start routine.
//! Each session is a fresh context (the "Ralph" loop); state lives in files.
//!
//! The harness, not the model, enforces two rules: a session that edits a
//! feature's other fields has those edits undone, and the harness commits
//! after each session (the sandbox blocks `.git` writes by the agent). That
//! commit takes everything, so a run does not start while the checkout holds
//! other uncommitted work.

use std::path::Path;
use std::process::ExitCode;

use serde_json::Value;

use crate::{Common, ExecClient, Setup};

const FEATURES: &str = "features.json";
const PROGRESS: &str = "progress.md";
const INIT: &str = "init.sh";
const ROUTINE: &str = "LONG_TASK.md";

const ROUTINE_TEXT: &str = "# Long task: start of every session

You are one session in a series. Each session starts with no memory; the
files below are the memory.

1. Read progress.md and `git log --oneline -20` to see what earlier sessions did.
2. Run `sh init.sh` to set up and check the project.
3. Read features.json. Pick the first feature whose `passes` is false.
4. Implement only that feature. Test it end to end.
5. Set its `passes` to true only after the test passes. Never edit any other
   field in features.json, and never remove a feature.
6. Append to progress.md: the feature, what you changed, how you tested it,
   and anything the next session must know.
7. Stop. The harness commits your work and starts the next session.
";

/// Writes the template files that do not exist yet.
pub fn init(dir: &Path) -> Result<ExitCode, String> {
    let files = [
        (
            FEATURES,
            "[\n  {\"id\": \"example\", \"description\": \"Replace this with the first feature, written as a testable behavior.\", \"passes\": false}\n]\n",
        ),
        (PROGRESS, "# Progress\n\n"),
        (
            INIT,
            "#!/bin/sh\n# Set up and smoke-test the project here (install, build, run tests).\necho \"init: nothing to do yet\"\n",
        ),
        (ROUTINE, ROUTINE_TEXT),
    ];
    for (name, text) in files {
        let path = dir.join(name);
        if path.exists() {
            eprintln!("odin: kept existing {name}");
            continue;
        }
        std::fs::write(&path, text).map_err(|error| format!("{name}: {error}"))?;
        eprintln!("odin: wrote {name}");
    }
    eprintln!("Edit {FEATURES}, then run: odin long-task run --worktree");
    Ok(ExitCode::SUCCESS)
}

/// Runs fresh sessions until every feature passes or `sessions` ran.
pub async fn run(
    common: Common,
    sessions: usize,
    max_cost: Option<f64>,
) -> Result<ExitCode, String> {
    let mut common = common;
    let mut budget = match max_cost {
        Some(cap) => Some(crate::text::Budget::new(
            crate::provider(&common)?.0.model(),
            cap,
        )?),
        None => None,
    };
    // Nobody answers questions in this loop.
    if common.mode == "ask" {
        common.mode = "accept-edits".into();
    }
    // One worktree for the whole run, not one per session.
    if common.worktree {
        common.cd = Some(crate::worktree::create(
            &common_dir(&common)?
                .canonicalize()
                .map_err(|e| e.to_string())?,
        )?);
        common.worktree = false;
    }
    let others = uncommitted(&common_dir(&common)?);
    if !others.is_empty() {
        return Err(format!(
            "uncommitted changes would go into the commits long-task makes: {}. Commit or stash them, or use --worktree.",
            others.join(", ")
        ));
    }
    let routine_path = ROUTINE;
    for session in 1..=sessions {
        let Setup {
            engine, mut thread, ..
        } = common.setup().await?;
        let dir = thread.cwd.clone();
        let before = read_features(&dir)?;
        let open = before.iter().filter(|f| f["passes"] != true).count();
        if open == 0 {
            eprintln!("odin: every feature passes");
            return Ok(ExitCode::SUCCESS);
        }
        eprintln!("odin: session {session} of {sessions}; {open} features left");
        let routine = std::fs::read_to_string(dir.join(routine_path))
            .map_err(|error| format!("{ROUTINE}: {error} (run `odin long-task init`)"))?;
        let mut client = ExecClient {
            ask: false,
            json: false,
            reasoning: false,
            styled: false,
            line_open: false,
            reasoning_items: Default::default(),
            tool_items: Default::default(),
            budget: budget.take(),
        };
        let reached = client
            .budget
            .as_ref()
            .map(|budget| std::sync::Arc::clone(&budget.reached));
        let stop_signal = async {
            match reached {
                Some(reached) => reached.notified().await,
                None => std::future::pending().await,
            }
        };
        let stop = engine
            .run_turn(&mut thread, &routine, &mut client, Box::pin(stop_signal))
            .await;
        engine.end_session(&thread, "other").await;
        if let Err(error) = &stop {
            eprintln!("odin: session {session} failed: {error}");
        }
        enforce(&dir, &before)?;
        commit(&dir, session);
        budget = client.budget.take();
        if let Some(budget) = budget.as_ref().filter(|budget| budget.over()) {
            eprintln!(
                "odin: stopped: estimated spend ${:.4} reached --max-cost ${}",
                budget.spent(),
                budget.cap
            );
            return Ok(ExitCode::from(3));
        }
    }
    let left = read_features(&common_dir(&common)?)?
        .iter()
        .filter(|f| f["passes"] != true)
        .count();
    eprintln!("odin: stopped after {sessions} sessions; {left} features left");
    Ok(if left == 0 {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(3)
    })
}

fn common_dir(common: &Common) -> Result<std::path::PathBuf, String> {
    match &common.cd {
        Some(dir) => Ok(dir.clone()),
        None => std::env::current_dir().map_err(|error| error.to_string()),
    }
}

fn read_features(dir: &Path) -> Result<Vec<Value>, String> {
    let text = std::fs::read_to_string(dir.join(FEATURES))
        .map_err(|error| format!("{FEATURES}: {error} (run `odin long-task init`)"))?;
    serde_json::from_str(&text).map_err(|error| format!("{FEATURES}: {error}"))
}

/// Keeps only `passes` changes: the feature list is restored from `before`
/// with each feature's new `passes` value (matched by `id`).
fn enforce(dir: &Path, before: &[Value]) -> Result<(), String> {
    let after = read_features(dir).unwrap_or_default();
    let mut kept: Vec<Value> = before.to_vec();
    for feature in &mut kept {
        let new = after
            .iter()
            .find(|other| other["id"] == feature["id"])
            .map(|other| other["passes"].clone());
        if let Some(passes @ Value::Bool(_)) = new {
            feature["passes"] = passes;
        }
    }
    let changed_other = after.len() != before.len() || after.iter().zip(&kept).any(|(a, k)| a != k);
    if changed_other {
        eprintln!(
            "odin: the session changed more than `passes` in {FEATURES}; only `passes` was kept"
        );
        let text = serde_json::to_string_pretty(&kept).expect("serializes") + "\n";
        std::fs::write(dir.join(FEATURES), text).map_err(|error| format!("{FEATURES}: {error}"))?;
    }
    Ok(())
}

/// Changed and untracked files of the repository holding `dir`, other than
/// the template files `init` writes there. Empty outside a repository.
fn uncommitted(dir: &Path) -> Vec<String> {
    let git = |args: &[&str]| -> String {
        std::process::Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(args)
            .output()
            .ok()
            .filter(|output| output.status.success())
            .map(|output| String::from_utf8_lossy(&output.stdout).into_owned())
            .unwrap_or_default()
    };
    let prefix = git(&["rev-parse", "--show-prefix"]);
    let template: Vec<String> = [FEATURES, PROGRESS, INIT, ROUTINE]
        .iter()
        .map(|name| format!("{}{name}", prefix.trim_end_matches('\n')))
        .collect();
    git(&["status", "--porcelain", "--untracked-files=all"])
        .lines()
        .filter_map(|line| line.get(3..))
        .filter(|path| !template.iter().any(|name| name == path))
        .map(str::to_owned)
        .collect()
}

/// Commits everything after a session, when `dir` is in a git repository.
fn commit(dir: &Path, session: usize) {
    let git = |args: &[&str]| {
        std::process::Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(args)
            .output()
            .is_ok_and(|output| output.status.success())
    };
    if !git(&["rev-parse", "--is-inside-work-tree"]) {
        return;
    }
    let message = format!("long-task: session {session}");
    if git(&["add", "-A"]) && git(&["commit", "-q", "-m", &message]) {
        eprintln!("odin: committed \"{message}\"");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_passes_changes_are_kept() {
        let dir = tempfile::tempdir().unwrap();
        let before: Vec<Value> = serde_json::from_str(
            r#"[{"id": "a", "description": "do a", "passes": false},
                {"id": "b", "description": "do b", "passes": false}]"#,
        )
        .unwrap();
        // The agent passed `a`, rewrote `b`'s description, and added `c`.
        std::fs::write(
            dir.path().join(FEATURES),
            r#"[{"id": "a", "description": "do a", "passes": true},
                {"id": "b", "description": "skip b", "passes": false},
                {"id": "c", "description": "new", "passes": true}]"#,
        )
        .unwrap();
        enforce(dir.path(), &before).unwrap();
        let kept = read_features(dir.path()).unwrap();
        assert_eq!(kept.len(), 2);
        assert_eq!(kept[0]["passes"], true);
        assert_eq!(kept[1]["description"], "do b");
    }
}
