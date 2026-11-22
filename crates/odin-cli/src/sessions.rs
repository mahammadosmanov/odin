//! `odin sessions`, the `--resume` picker, and `--continue`.

use super::*;

pub(crate) fn sessions(limit: usize, search: Option<&str>) -> Result<ExitCode, String> {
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
pub(crate) fn pick_session() -> Result<PathBuf, String> {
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
pub(crate) fn recent_sessions(limit: usize, search: Option<&str>) -> Vec<(PathBuf, String)> {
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
