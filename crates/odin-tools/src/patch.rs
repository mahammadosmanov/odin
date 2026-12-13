//! `apply_patch`: OpenAI's V4A patch format, for models trained on it.
//! Source: OpenAI's GPT-4.1 prompting guide and the reference parser inline
//! in it (developers.openai.com/cookbook/examples/gpt4-1_prompting_guide,
//! fetched 2026-11-22); notes `claude_code_and_codex.md` §6.
//!
//! ```text
//! *** Begin Patch
//! *** Update File: src/app.py
//! @@ def main():
//!      print("a")
//! -    print("b")
//! +    print("c")
//! *** Add File: notes.txt
//! +hello
//! *** Delete File: old.txt
//! *** End Patch
//! ```
//!
//! Context is found as in the reference: exact lines, then lines without
//! trailing spaces, then lines trimmed on both ends. `@@` lines name a
//! nearby line (a class or function) to search from. No line numbers.

use std::path::PathBuf;

use crate::{Context, Output, display, resolve_path};

#[derive(Debug, PartialEq, Eq)]
enum Action {
    Add {
        path: String,
        content: String,
    },
    Delete {
        path: String,
    },
    Update {
        path: String,
        move_to: Option<String>,
        sections: Vec<Section>,
    },
}

#[derive(Debug, Default, PartialEq, Eq)]
struct Section {
    /// `@@` anchors, searched in order before the context.
    anchors: Vec<String>,
    /// Lines with their mark: ' ' context, '-' removed, '+' added.
    lines: Vec<(char, String)>,
    /// The section ends with `*** End of File`.
    end_of_file: bool,
}

/// Each path the patch touches, and whether the change creates a file
/// (add, or a move target) rather than changing or deleting one.
pub fn paths(input: &str) -> Result<Vec<(String, bool)>, String> {
    Ok(parse(&patch_text(input)?)?
        .into_iter()
        .flat_map(|action| match action {
            Action::Add { path, .. } => vec![(path, true)],
            Action::Delete { path } => vec![(path, false)],
            Action::Update { path, move_to, .. } => {
                let mut all = vec![(path, false)];
                all.extend(move_to.map(|to| (to, true)));
                all
            }
        })
        .collect())
}

/// The patch text from the tool input `{"input": "..."}`. A heredoc
/// wrapper (`apply_patch <<"EOF" … EOF`) around it is accepted.
fn patch_text(input: &str) -> Result<String, String> {
    let value: serde_json::Value =
        serde_json::from_str(input).map_err(|error| format!("Invalid input: {error}"))?;
    let text = value["input"]
        .as_str()
        .ok_or("`input` must be the patch text.")?;
    let start = text
        .find("*** Begin Patch")
        .ok_or("The patch must start with `*** Begin Patch`.")?;
    let end = text
        .rfind("*** End Patch")
        .ok_or("The patch must end with `*** End Patch`.")?;
    if end < start {
        return Err("`*** End Patch` comes before `*** Begin Patch`.".into());
    }
    Ok(text[start..end + "*** End Patch".len()].to_owned())
}

fn parse(text: &str) -> Result<Vec<Action>, String> {
    let lines: Vec<&str> = text
        .lines()
        .map(|line| line.trim_end_matches('\r'))
        .collect();
    let mut actions = Vec::new();
    let mut index = 1; // After `*** Begin Patch`.
    while index < lines.len() {
        let line = lines[index];
        if line == "*** End Patch" {
            // A second `*** Begin Patch` block would be dropped without a
            // word: refuse it, so the model sends one patch with all files
            // (found in the first real-model eval run, 2026-12-13).
            if lines[index + 1..]
                .iter()
                .any(|rest| !rest.trim().is_empty())
            {
                return Err(
                    "Text after the first `*** End Patch`. Put every file in one patch: one `*** Begin Patch`, then all `*** Update File`, `*** Add File`, and `*** Delete File` sections, then one `*** End Patch`.".into(),
                );
            }
            return Ok(actions);
        }
        if let Some(path) = line.strip_prefix("*** Add File: ") {
            index += 1;
            let mut content = Vec::new();
            while index < lines.len() && !lines[index].starts_with("***") {
                let body = lines[index].strip_prefix('+').ok_or_else(|| {
                    format!("In the new file {path}, every line must start with `+`.")
                })?;
                content.push(body);
                index += 1;
            }
            let mut content = content.join("\n");
            content.push('\n');
            actions.push(Action::Add {
                path: path.trim().to_owned(),
                content,
            });
        } else if let Some(path) = line.strip_prefix("*** Delete File: ") {
            actions.push(Action::Delete {
                path: path.trim().to_owned(),
            });
            index += 1;
        } else if let Some(path) = line.strip_prefix("*** Update File: ") {
            index += 1;
            let mut move_to = None;
            if let Some(to) = lines
                .get(index)
                .and_then(|l| l.strip_prefix("*** Move to: "))
            {
                move_to = Some(to.trim().to_owned());
                index += 1;
            }
            let mut sections = Vec::new();
            let mut section = Section::default();
            while index < lines.len() {
                let line = lines[index];
                if line == "*** End of File" {
                    section.end_of_file = true;
                    index += 1;
                    continue;
                }
                if line.starts_with("***") {
                    break;
                }
                if let Some(anchor) = line.strip_prefix("@@") {
                    if !section.lines.is_empty() {
                        sections.push(std::mem::take(&mut section));
                    }
                    let anchor = anchor.trim_start_matches(' ');
                    if !anchor.is_empty() {
                        section.anchors.push(anchor.to_owned());
                    }
                } else {
                    let (mark, body) = match line.chars().next() {
                        None => (' ', ""), // An empty line is empty context.
                        Some(mark @ (' ' | '-' | '+')) => (mark, &line[1..]),
                        Some(_) => {
                            return Err(format!(
                                "In {path}, a changed line must start with a space, `-`, or `+`: `{line}`"
                            ));
                        }
                    };
                    section.lines.push((mark, body.to_owned()));
                }
                index += 1;
            }
            if !section.lines.is_empty() {
                sections.push(section);
            }
            actions.push(Action::Update {
                path: path.trim().to_owned(),
                move_to,
                sections,
            });
        } else if line.trim().is_empty() {
            index += 1;
        } else {
            return Err(format!("Unexpected line: `{line}`"));
        }
    }
    Err("The patch must end with `*** End Patch`.".into())
}

/// Finds `block` in `lines` at or after `from`: exact, then without
/// trailing spaces, then trimmed.
fn find(lines: &[String], block: &[&str], from: usize) -> Option<usize> {
    if block.is_empty() {
        return Some(from);
    }
    let passes: [fn(&str) -> &str; 3] = [|s| s, str::trim_end, str::trim];
    passes.iter().find_map(|norm| {
        (from..=lines.len().saturating_sub(block.len())).find(|&start| {
            block.iter().enumerate().all(|(offset, want)| {
                lines
                    .get(start + offset)
                    .is_some_and(|have| norm(have) == norm(want))
            })
        })
    })
}

fn apply_sections(text: &str, sections: &[Section], path: &str) -> Result<String, String> {
    let trailing_newline = text.ends_with('\n') || text.is_empty();
    let mut lines: Vec<String> = text.lines().map(str::to_owned).collect();
    let mut cursor = 0;
    for section in sections {
        for anchor in &section.anchors {
            let found = (cursor..lines.len())
                .find(|&i| lines[i] == *anchor)
                .or_else(|| (cursor..lines.len()).find(|&i| lines[i].trim() == anchor.trim()));
            if let Some(i) = found {
                cursor = i + 1;
            }
        }
        let old: Vec<&str> = section
            .lines
            .iter()
            .filter(|(mark, _)| *mark != '+')
            .map(|(_, line)| line.as_str())
            .collect();
        let new: Vec<String> = section
            .lines
            .iter()
            .filter(|(mark, _)| *mark != '-')
            .map(|(_, line)| line.clone())
            .collect();
        let at_end = section
            .end_of_file
            .then(|| find(&lines, &old, lines.len().saturating_sub(old.len())))
            .flatten();
        let start = at_end.or_else(|| find(&lines, &old, cursor)).ok_or_else(|| {
            format!(
                "In {path}, these lines were not found:\n{}\nRead the file again and resend the patch.",
                old.join("\n")
            )
        })?;
        let added = new.len();
        lines.splice(start..start + old.len(), new);
        cursor = start + added;
    }
    let mut out = lines.join("\n");
    if trailing_newline && !out.is_empty() {
        out.push('\n');
    }
    Ok(out)
}

/// Both names lead to one existing file.
fn same_file(a: &std::path::Path, b: &std::path::Path) -> bool {
    a == b || matches!((a.canonicalize(), b.canonicalize()), (Ok(a), Ok(b)) if a == b)
}

/// Applies the patch: every file is computed first, so a bad section
/// changes nothing. Changes go to the undo journal like write and edit.
pub(crate) async fn run(input: &str, ctx: &Context) -> Output {
    let actions = match patch_text(input).and_then(|text| parse(&text)) {
        Ok(actions) => actions,
        Err(error) => return Output::error(error),
    };
    // (path, new content or None to delete)
    let mut writes: Vec<(PathBuf, Option<String>)> = Vec::new();
    let mut done = Vec::new();
    for action in &actions {
        match action {
            Action::Add { path, content } => {
                let full = resolve_path(&ctx.cwd, path);
                if full.exists() {
                    return Output::error(format!("{path} already exists; use Update File."));
                }
                writes.push((full, Some(content.clone())));
                done.push(format!("added {path}"));
            }
            Action::Delete { path } => {
                let full = resolve_path(&ctx.cwd, path);
                if !full.is_file() {
                    return Output::error(format!("{path} does not exist."));
                }
                writes.push((full, None));
                done.push(format!("deleted {path}"));
            }
            Action::Update {
                path,
                move_to,
                sections,
            } => {
                let full = resolve_path(&ctx.cwd, path);
                if let Err(error) = crate::check_readable(&full) {
                    return Output::error(format!("Cannot read {path}: {error}"));
                }
                let text = match tokio::fs::read_to_string(&full).await {
                    Ok(text) => text,
                    Err(error) => return Output::error(format!("Cannot read {path}: {error}")),
                };
                let updated = match apply_sections(&text, sections, path) {
                    Ok(updated) => updated,
                    Err(error) => return Output::error(error),
                };
                let target = move_to.as_ref().map(|to| (to, resolve_path(&ctx.cwd, to)));
                match target {
                    Some((to, target)) if !same_file(&target, &full) => {
                        // A move replaces nothing, as Add File does not.
                        if target.symlink_metadata().is_ok() {
                            return Output::error(format!(
                                "{to} already exists; delete it first or choose another name."
                            ));
                        }
                        writes.push((target, Some(updated)));
                        writes.push((full, None));
                        done.push(format!("moved {path} to {to}"));
                    }
                    _ => {
                        writes.push((full, Some(updated)));
                        done.push(format!("updated {path}"));
                    }
                }
            }
        }
    }
    // Each change is computed from the file as it is now, so a second one
    // for the same file would silently discard the first.
    for (index, (path, _)) in writes.iter().enumerate() {
        if writes[..index].iter().any(|(earlier, _)| earlier == path) {
            return Output::error(format!(
                "The patch changes {} twice; put all its changes in one section.",
                display(&ctx.cwd, path)
            ));
        }
    }
    for (path, content) in &writes {
        ctx.record(path);
        let result = match content {
            Some(text) => match path.parent() {
                Some(dir) => tokio::fs::create_dir_all(dir)
                    .await
                    .and(tokio::fs::write(path, text).await),
                None => tokio::fs::write(path, text).await,
            },
            None => tokio::fs::remove_file(path).await,
        };
        if let Err(error) = result {
            return Output::error(format!(
                "Cannot change {}: {error}",
                display(&ctx.cwd, path)
            ));
        }
        ctx.wrote(path);
        if content.is_some() {
            ctx.remember(path);
        }
    }
    Output::ok(format!("Done: {}.", done.join(", ")))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn input(patch: &str) -> String {
        serde_json::json!({ "input": patch }).to_string()
    }

    #[tokio::test]
    async fn applies_updates_adds_moves_and_deletes() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = Context::new(dir.path().to_owned(), dir.path().join("spill"));
        std::fs::write(
            dir.path().join("app.py"),
            "class A:\n    def run(self):\n        print('a')\n        print('b')\n\nclass B:\n    def run(self):\n        print('b')\n",
        )
        .unwrap();
        std::fs::write(dir.path().join("old.txt"), "bye\n").unwrap();
        std::fs::write(dir.path().join("mv.txt"), "one\ntwo\n").unwrap();
        let patch = "*** Begin Patch\n*** Update File: app.py\n@@ class B:\n     def run(self):\n-        print('b')\n+        print('B')  \n*** Add File: new/notes.txt\n+hello\n+world\n*** Delete File: old.txt\n*** Update File: mv.txt\n*** Move to: moved.txt\n@@\n one\n-two\n+2\n*** End Patch";
        let out = run(&input(patch), &ctx).await;
        assert!(!out.is_error, "{}", out.content);
        let app = std::fs::read_to_string(dir.path().join("app.py")).unwrap();
        assert!(
            app.contains("print('a')\n        print('b')\n\nclass B"),
            "class A is untouched: {app}"
        );
        assert!(app.ends_with("print('B')  \n"));
        assert_eq!(
            std::fs::read_to_string(dir.path().join("new/notes.txt")).unwrap(),
            "hello\nworld\n"
        );
        assert!(!dir.path().join("old.txt").exists());
        assert_eq!(
            std::fs::read_to_string(dir.path().join("moved.txt")).unwrap(),
            "one\n2\n"
        );
        assert!(!dir.path().join("mv.txt").exists());
        // Undo restores everything the patch changed.
        let restored = ctx.undo().unwrap();
        assert_eq!(restored.len(), 5);
        assert!(dir.path().join("old.txt").exists() && dir.path().join("mv.txt").exists());
    }

    #[tokio::test]
    async fn a_move_never_overwrites_or_deletes_by_accident() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = Context::new(dir.path().to_owned(), dir.path().join("spill"));
        std::fs::write(dir.path().join("a.txt"), "one\n").unwrap();
        std::fs::write(dir.path().join("b.txt"), "precious\n").unwrap();
        let patch = |to: &str| {
            input(&format!(
                "*** Begin Patch\n*** Update File: a.txt\n*** Move to: {to}\n@@\n-one\n+two\n*** End Patch"
            ))
        };
        // Onto another file: refused, nothing changes.
        let out = run(&patch("b.txt"), &ctx).await;
        assert!(out.is_error, "{}", out.content);
        let read = |name: &str| std::fs::read_to_string(dir.path().join(name)).unwrap();
        assert_eq!(
            (read("a.txt"), read("b.txt")),
            ("one\n".into(), "precious\n".into())
        );
        // The same file twice in one patch: refused.
        let twice = input(
            "*** Begin Patch\n*** Update File: a.txt\n@@\n-one\n+x\n*** Update File: a.txt\n@@\n-one\n+y\n*** End Patch",
        );
        let out = run(&twice, &ctx).await;
        assert!(out.is_error, "{}", out.content);
        assert_eq!(read("a.txt"), "one\n");
        // Two blocks in one input: refused, not half applied.
        let blocks = input(
            "*** Begin Patch\n*** Update File: a.txt\n@@\n-one\n+x\n*** End Patch\n*** Begin Patch\n*** Add File: c.txt\n+c\n*** End Patch",
        );
        let out = run(&blocks, &ctx).await;
        assert!(
            out.is_error && out.content.contains("one patch"),
            "{}",
            out.content
        );
        assert_eq!(read("a.txt"), "one\n");
        assert!(!dir.path().join("c.txt").exists());
        // Onto itself: an ordinary update, not a delete.
        let out = run(&patch("./a.txt"), &ctx).await;
        assert!(!out.is_error, "{}", out.content);
        assert_eq!(read("a.txt"), "two\n");
    }

    #[tokio::test]
    async fn a_bad_section_changes_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = Context::new(dir.path().to_owned(), dir.path().join("spill"));
        std::fs::write(dir.path().join("a.txt"), "x\n").unwrap();
        let patch = "*** Begin Patch\n*** Add File: b.txt\n+b\n*** Update File: a.txt\n@@\n-missing\n+y\n*** End Patch";
        let out = run(&input(patch), &ctx).await;
        assert!(
            out.is_error && out.content.contains("not found"),
            "{}",
            out.content
        );
        assert!(!dir.path().join("b.txt").exists());
    }

    #[test]
    fn fuzzy_context_and_paths() {
        let text = "def f():\n    return 1   \n";
        let sections = vec![Section {
            anchors: vec![],
            lines: vec![
                (' ', "def f():".into()),
                ('-', "    return 1".into()),
                ('+', "    return 2".into()),
            ],
            end_of_file: false,
        }];
        assert_eq!(
            apply_sections(text, &sections, "f.py").unwrap(),
            "def f():\n    return 2\n"
        );
        let wrapped = "apply_patch <<\"EOF\"\n*** Begin Patch\n*** Add File: a\n+x\n*** Update File: b\n*** Move to: c\n@@\n-y\n+z\n*** End Patch\nEOF";
        assert_eq!(
            paths(&input(wrapped)).unwrap(),
            [("a".into(), true), ("b".into(), false), ("c".into(), true)]
        );
    }
}
