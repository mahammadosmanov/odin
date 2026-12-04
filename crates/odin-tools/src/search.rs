//! `grep` and `glob`: file search with ripgrep's `ignore` walker, so results
//! respect `.gitignore` and skip hidden files, like `rg`.

use std::path::{Path, PathBuf};
use std::time::SystemTime;

use serde::Deserialize;

use crate::{Context, Hidden, Output, display, is_binary, resolve_path, truncate_chars};

const GREP_DEFAULT_RESULTS: usize = 200;
const GLOB_RESULTS: usize = 200;
const MATCH_LINE_CHARS: usize = 300;

#[derive(Deserialize)]
pub(crate) struct GrepInput {
    pattern: String,
    path: Option<String>,
    glob: Option<String>,
    #[serde(default)]
    ignore_case: bool,
    max_results: Option<usize>,
}

pub(crate) async fn grep(input: GrepInput, ctx: &Context) -> Output {
    let regex = match regex::RegexBuilder::new(&input.pattern)
        .case_insensitive(input.ignore_case)
        .build()
    {
        Ok(regex) => regex,
        Err(error) => return Output::error(format!("Invalid pattern: {error}")),
    };
    let filter = match input.glob.as_deref().map(file_filter).transpose() {
        Ok(filter) => filter,
        Err(error) => return Output::error(error),
    };
    let root = resolve_path(&ctx.cwd, input.path.as_deref().unwrap_or("."));
    let cwd = ctx.cwd.clone();
    let max = input.max_results.unwrap_or(GREP_DEFAULT_RESULTS).max(1);
    let hashline = ctx.hashline;
    let hidden = ctx.hidden.get().cloned();
    let task = tokio::task::spawn_blocking(move || {
        let mut lines = Vec::new();
        let mut truncated = false;
        'files: for path in walk(&root, hidden) {
            if let Some(filter) = &filter
                && !filter.is_match(relative(&root, &path))
            {
                continue;
            }
            // Pipes, devices and huge files are skipped before any read.
            if crate::check_readable(&path).is_err() {
                continue;
            }
            let Ok(bytes) = std::fs::read(&path) else {
                continue;
            };
            if is_binary(&bytes) {
                continue;
            }
            let text = String::from_utf8_lossy(&bytes);
            for (number, line) in text.lines().enumerate() {
                if regex.is_match(line) {
                    if lines.len() == max {
                        truncated = true;
                        break 'files;
                    }
                    let shown = truncate_chars(line, MATCH_LINE_CHARS);
                    lines.push(if hashline {
                        let tag = crate::hashline::tag(line);
                        format!("{}:{}#{tag}|{shown}", display(&cwd, &path), number + 1)
                    } else {
                        format!("{}:{}:{shown}", display(&cwd, &path), number + 1)
                    });
                }
            }
        }
        (lines, truncated)
    });
    match task.await {
        Ok((lines, _)) if lines.is_empty() => Output::ok("No matches."),
        Ok((lines, truncated)) => {
            let mut out = lines.join("\n");
            if truncated {
                out.push_str(&format!(
                    "\n[stopped at {max} matches; narrow the pattern or path]"
                ));
            }
            Output::ok(out)
        }
        Err(error) => Output::error(format!("Search failed: {error}")),
    }
}

#[derive(Deserialize)]
pub(crate) struct GlobInput {
    pattern: String,
    path: Option<String>,
}

pub(crate) async fn glob(input: GlobInput, ctx: &Context) -> Output {
    let matcher = match globset::GlobBuilder::new(&input.pattern)
        .literal_separator(true)
        .build()
    {
        Ok(glob) => glob.compile_matcher(),
        Err(error) => return Output::error(format!("Invalid glob: {error}")),
    };
    let root = resolve_path(&ctx.cwd, input.path.as_deref().unwrap_or("."));
    let cwd = ctx.cwd.clone();
    let hidden = ctx.hidden.get().cloned();
    let task = tokio::task::spawn_blocking(move || {
        let mut found: Vec<(SystemTime, PathBuf)> = walk(&root, hidden)
            .filter(|path| matcher.is_match(relative(&root, path)))
            .map(|path| {
                let modified = std::fs::metadata(&path)
                    .and_then(|meta| meta.modified())
                    .unwrap_or(SystemTime::UNIX_EPOCH);
                (modified, path)
            })
            .collect();
        // Newest first; ties by path, so output is stable.
        found.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
        let total = found.len();
        let mut out: Vec<String> = found
            .into_iter()
            .take(GLOB_RESULTS)
            .map(|(_, path)| display(&cwd, &path))
            .collect();
        if total > GLOB_RESULTS {
            out.push(format!(
                "[{} more files; use a narrower pattern]",
                total - GLOB_RESULTS
            ));
        }
        out
    });
    match task.await {
        Ok(lines) if lines.is_empty() && !input.pattern.contains('/') => Output::ok(format!(
            "No files found. Patterns match from the search folder; try **/{}",
            input.pattern
        )),
        Ok(lines) if lines.is_empty() => Output::ok("No files found."),
        Ok(lines) => Output::ok(lines.join("\n")),
        Err(error) => Output::error(format!("Search failed: {error}")),
    }
}

/// Files under `root` (or `root` itself if it is a file), sorted by name.
fn walk(root: &Path, hidden: Option<Hidden>) -> impl Iterator<Item = PathBuf> {
    ignore::WalkBuilder::new(root)
        .sort_by_file_name(|a, b| a.cmp(b))
        .build()
        .filter_map(Result::ok)
        .filter(|entry| entry.file_type().is_some_and(|kind| kind.is_file()))
        .map(ignore::DirEntry::into_path)
        .filter(move |path| !hidden.as_ref().is_some_and(|hidden| (hidden.0)(path)))
}

fn relative<'a>(root: &Path, path: &'a Path) -> &'a Path {
    path.strip_prefix(root).unwrap_or(path)
}

/// A glob without `/` matches file names at any depth (`*.rs`); one with `/`
/// matches the path relative to the search root.
fn file_filter(pattern: &str) -> Result<globset::GlobMatcher, String> {
    let pattern = if pattern.contains('/') {
        pattern.to_owned()
    } else {
        format!("**/{pattern}")
    };
    globset::GlobBuilder::new(&pattern)
        .literal_separator(true)
        .build()
        .map(|glob| glob.compile_matcher())
        .map_err(|error| format!("Invalid glob: {error}"))
}
