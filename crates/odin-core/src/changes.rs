//! Files changed during a turn, seen through git, so changes made by shell
//! commands (which `/undo` does not restore) are shown too. The notes call
//! shell changes a known checkpoint gap and ask for evidence by default
//! (`ui_ux_patterns.md`). Read-only: git writes objects for the snapshot
//! (`git stash create`) but no refs, index entries, or files.

use std::collections::BTreeSet;
use std::path::Path;
use std::process::{Command, Stdio};

/// The working tree before a turn's first shell command.
#[derive(Debug)]
pub(crate) struct Baseline {
    /// A commit with the tracked changes (or HEAD when there are none).
    commit: String,
    untracked: BTreeSet<String>,
}

fn git(cwd: &Path, args: &[&str]) -> Option<String> {
    let output = Command::new("git")
        .args(args)
        .current_dir(cwd)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    output
        .status
        .success()
        .then(|| String::from_utf8_lossy(&output.stdout).into_owned())
}

fn untracked(cwd: &Path) -> Option<BTreeSet<String>> {
    let text = git(
        cwd,
        &["ls-files", "--others", "--exclude-standard", "--full-name"],
    )?;
    Some(text.lines().map(str::to_owned).collect())
}

/// `None` outside a git repository or without a first commit.
pub(crate) fn baseline(cwd: &Path) -> Option<Baseline> {
    crate::context::git_root(cwd)?;
    let stash = git(cwd, &["stash", "create"])?;
    let commit = match stash.trim() {
        "" => git(cwd, &["rev-parse", "HEAD"])?.trim().to_owned(),
        commit => commit.to_owned(),
    };
    Some(Baseline {
        commit,
        untracked: untracked(cwd)?,
    })
}

/// Paths (from the repository root) whose content differs from the
/// baseline, plus untracked files that are new since it.
pub(crate) fn since(cwd: &Path, baseline: &Baseline) -> Vec<String> {
    let mut changed: BTreeSet<String> = git(cwd, &["diff", "--name-only", &baseline.commit])
        .map(|text| text.lines().map(str::to_owned).collect())
        .unwrap_or_default();
    if let Some(now) = untracked(cwd) {
        changed.extend(now.difference(&baseline.untracked).cloned());
    }
    changed.into_iter().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shell_changes_to_tracked_and_new_files_are_found() {
        let dir = tempfile::tempdir().unwrap();
        let run = |args: &[&str]| {
            assert!(
                Command::new("git")
                    .args(args)
                    .current_dir(dir.path())
                    .output()
                    .unwrap()
                    .status
                    .success(),
                "{args:?}"
            );
        };
        run(&["init", "-q"]);
        std::fs::write(dir.path().join("a.txt"), "1").unwrap();
        std::fs::write(dir.path().join("dirty.txt"), "1").unwrap();
        run(&["add", "."]);
        run(&[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "commit",
            "-qm",
            "x",
        ]);
        // Already changed before the turn: not reported unless it changes again.
        std::fs::write(dir.path().join("dirty.txt"), "2").unwrap();
        std::fs::write(dir.path().join("old-new.txt"), "x").unwrap();
        let base = baseline(dir.path()).unwrap();
        assert!(since(dir.path(), &base).is_empty());
        std::fs::write(dir.path().join("a.txt"), "changed").unwrap();
        std::fs::write(dir.path().join("made.txt"), "new").unwrap();
        assert_eq!(since(dir.path(), &base), ["a.txt", "made.txt"]);
        // git status is unchanged by the snapshot.
        let status = git(dir.path(), &["status", "--porcelain"]).unwrap();
        assert!(
            status.contains(" M a.txt") && status.contains("?? made.txt"),
            "{status}"
        );
    }
}
