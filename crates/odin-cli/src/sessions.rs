//! `odin sessions`, the `--resume` picker, and `--continue`.

use super::*;

pub(crate) fn sessions(limit: usize, search: Option<&str>, tree: bool) -> Result<ExitCode, String> {
    let found = recent_sessions(limit, search);
    match (found.is_empty(), search) {
        (true, Some(text)) => println!("No session contains `{text}`."),
        (true, None) => println!(
            "No sessions yet ({}).",
            data_dir().join("sessions").display()
        ),
        _ => {}
    }
    if !tree {
        for session in found {
            println!("{}", session.1);
        }
        return Ok(ExitCode::SUCCESS);
    }
    let links: Vec<(String, Option<String>)> = found
        .iter()
        .map(|(path, _, parent)| (session_id(path).to_owned(), parent.clone()))
        .collect();
    for (index, depth) in tree_order(&links) {
        let indent = "    ".repeat(depth);
        for (number, line) in found[index].1.lines().enumerate() {
            let mark = if depth > 0 && number == 0 {
                "└─ "
            } else if depth > 0 {
                "   "
            } else {
                ""
            };
            println!("{indent}{mark}{line}");
        }
    }
    Ok(ExitCode::SUCCESS)
}

fn session_id(path: &std::path::Path) -> &str {
    path.file_stem()
        .and_then(|stem| stem.to_str())
        .unwrap_or("?")
}

/// Yggdrasil (`docs/PLAN.md` §9): each session, then its forks below it,
/// as (index, depth). A session whose parent is not listed is a root.
/// Order within a level follows the input (newest first).
fn tree_order(links: &[(String, Option<String>)]) -> Vec<(usize, usize)> {
    let listed = |id: &str| links.iter().any(|(other, _)| other == id);
    let mut order = Vec::new();
    let mut stack: Vec<(usize, usize)> = links
        .iter()
        .enumerate()
        .rev()
        .filter(|(_, (_, parent))| !parent.as_deref().is_some_and(listed))
        .map(|(index, _)| (index, 0))
        .collect();
    while let Some((index, depth)) = stack.pop() {
        if order.iter().any(|(seen, _)| *seen == index) {
            continue;
        }
        order.push((index, depth));
        let id = &links[index].0;
        stack.extend(
            links
                .iter()
                .enumerate()
                .rev()
                .filter(|(_, (_, parent))| parent.as_ref() == Some(id))
                .map(|(child, _)| (child, depth + 1)),
        );
    }
    order
}

/// Asks which recent session to continue; returns its log path.
pub(crate) fn pick_session() -> Result<PathBuf, String> {
    use std::io::{BufRead, IsTerminal, Write};
    if !std::io::stdin().is_terminal() {
        return Err("--resume without an id needs a terminal; pass a session id".into());
    }
    let found = recent_sessions(20, None);
    if found.is_empty() {
        return Err("no sessions to resume".into());
    }
    for (number, (_, line, _)) in found.iter().enumerate() {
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
        .map(|(path, _, _)| path)
        .ok_or_else(|| format!("no session number {number}"))
}

/// Up to `limit` sessions, newest first: (log path, summary lines, parent id).
pub(crate) fn recent_sessions(
    limit: usize,
    search: Option<&str>,
) -> Vec<(PathBuf, String, Option<String>)> {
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
        let id = session_id(path);
        found.push((
            path.clone(),
            format!("{id}  {model}  {cwd}\n    {prompt}\n    {status}"),
            parent,
        ));
    }
    found
}

/// The newest logged session that ran in `cwd`. Ids sort by time.
pub(crate) fn latest_session(cwd: &std::path::Path) -> Option<PathBuf> {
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

#[cfg(test)]
mod tests {
    use super::tree_order;

    #[test]
    fn forks_follow_their_parent_and_orphans_are_roots() {
        let link = |id: &str, parent: Option<&str>| (id.to_owned(), parent.map(str::to_owned));
        // Newest first: c forks b, b forks a, d is a fork of an unlisted session.
        let links = [
            link("d", Some("gone")),
            link("c", Some("b")),
            link("e", None),
            link("b", Some("a")),
            link("a", None),
        ];
        assert_eq!(
            tree_order(&links),
            vec![(0, 0), (2, 0), (4, 0), (3, 1), (1, 2)]
        );
        // A loop (bad data) still lists nothing twice and ends.
        let cycle = [link("x", Some("y")), link("y", Some("x"))];
        assert!(tree_order(&cycle).is_empty());
    }
}
