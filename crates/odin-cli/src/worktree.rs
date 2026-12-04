//! `--worktree` runs and `odin worktrees`.

use std::path::PathBuf;
use std::process::ExitCode;

use crate::data_dir;

/// Adds a git worktree of the repository holding `cwd`, on a new branch,
/// under the data directory; returns the same subdirectory inside it.
pub(crate) fn create(cwd: &std::path::Path) -> Result<PathBuf, String> {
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
    {
        // Two `git worktree add`s at once can fail: one reads the other's
        // half-written entry ("failed to read .git/worktrees/.../commondir",
        // seen 2026-12-03). Odin runs take turns on a lock in the shared git
        // folder; it is released when the file closes.
        let common = cwd.join(git(&["rev-parse", "--git-common-dir"])?);
        let lock = std::fs::File::create(common.join("odin-worktree.lock"))
            .and_then(|file| file.lock().map(|()| file))
            .map_err(|error| format!("worktree lock: {error}"))?;
        git(&["worktree", "add", "-b", &branch, &target, "HEAD"])?;
        drop(lock);
    }
    eprintln!("odin: working in worktree {target} (branch {branch})");
    let inside = path.join(cwd.strip_prefix(&root).unwrap_or(std::path::Path::new("")));
    inside
        .canonicalize()
        .map_err(|error| format!("worktree: {error}"))
}

/// Lists recent sessions, newest first (ids sort by time).
/// Lists (and with `prune`, removes the clean) worktrees under the data
/// directory. A worktree with changes is never removed: `git worktree
/// remove` without `--force` refuses it, and Odin checks first (lesson:
/// never delete uncommitted work without a warning, notes `ui_ux_patterns.md`).
/// Git does remove, without a word, ignored files and the commits of a
/// detached HEAD (seen with git 2.54.0, 2026-12-04), so those are kept too.
pub(crate) fn list(prune: bool) -> Result<ExitCode, String> {
    let git = |dir: &std::path::Path, args: &[&str]| -> Option<String> {
        let output = std::process::Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(args)
            .output()
            .ok()?;
        output
            .status
            .success()
            .then(|| String::from_utf8_lossy(&output.stdout).trim().to_owned())
    };
    let mut dirs: Vec<PathBuf> = std::fs::read_dir(data_dir().join("worktrees"))
        .map(|entries| {
            entries
                .filter_map(Result::ok)
                .map(|entry| entry.path())
                .collect()
        })
        .unwrap_or_default();
    dirs.sort();
    if dirs.is_empty() {
        println!("No worktrees.");
    }
    for dir in dirs {
        let (Some(status), Some(branch)) = (
            git(&dir, &["status", "--porcelain", "--ignored"]),
            git(&dir, &["branch", "--show-current"]),
        ) else {
            println!("{}  (not a git worktree any more)", dir.display());
            continue;
        };
        let ignored = status.lines().all(|line| line.starts_with("!!"));
        let state = if branch.is_empty() {
            "detached HEAD (its commits may be on no branch)"
        } else if status.is_empty() {
            "clean"
        } else if ignored {
            "has ignored files"
        } else {
            "has uncommitted changes"
        };
        if prune && state == "clean" {
            // Remove it from the main checkout: a worktree cannot remove itself.
            let common = git(
                &dir,
                &["rev-parse", "--path-format=absolute", "--git-common-dir"],
            );
            let main = common
                .map(PathBuf::from)
                .and_then(|common| common.parent().map(PathBuf::from));
            let removed = main.is_some_and(|main| {
                git(&main, &["worktree", "remove", &dir.to_string_lossy()]).is_some()
            });
            if removed {
                println!("{}  removed (branch {branch} kept)", dir.display());
                continue;
            }
        }
        let branch = if branch.is_empty() { "-" } else { &branch };
        println!("{}  {branch}  {state}", dir.display());
    }
    Ok(ExitCode::SUCCESS)
}
