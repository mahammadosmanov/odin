//! The `edit` tool: exact replace, then a whitespace-tolerant match.

use super::*;

#[derive(Deserialize)]
pub(crate) struct EditInput {
    path: String,
    old_string: String,
    new_string: String,
    #[serde(default)]
    replace_all: bool,
}

pub(crate) async fn edit(input: EditInput, ctx: &Context) -> Output {
    let path = resolve_path(&ctx.cwd, &input.path);
    if let Err(message) = ctx.check_fresh(&path) {
        return Output::error(message);
    }
    if input.old_string.is_empty() {
        return Output::error("old_string is empty. Use write to create a file.");
    }
    if input.old_string == input.new_string {
        return Output::error("old_string and new_string are the same.");
    }
    if let Err(error) = crate::check_readable(&path) {
        return Output::error(format!("Cannot read {}: {error}", input.path));
    }
    let text = match tokio::fs::read_to_string(&path).await {
        Ok(text) => text,
        Err(error) => return Output::error(format!("Cannot read {}: {error}", input.path)),
    };
    let count = text.matches(&input.old_string).count();
    let mut loose = false;
    let updated = match count {
        0 if !input.replace_all
            && let Some(updated) = loose_replace(&text, &input.old_string, &input.new_string) =>
        {
            loose = true;
            updated
        }
        0 => {
            return Output::error(format!(
                "old_string was not found in {}. Check whitespace and indentation, or read the file again.{}",
                input.path,
                closest_lines(&text, &input.old_string)
            ));
        }
        1 => text.replacen(&input.old_string, &input.new_string, 1),
        _ if input.replace_all => text.replace(&input.old_string, &input.new_string),
        _ => {
            return Output::error(format!(
                "old_string occurs {count} times in {}. Add more context to make it unique, or set replace_all.",
                input.path
            ));
        }
    };
    ctx.record(&path);
    if let Err(error) = tokio::fs::write(&path, &updated).await {
        return Output::error(format!("Cannot write {}: {error}", input.path));
    }
    ctx.wrote(&path);
    ctx.remember(&path);
    if loose {
        return Output::ok(format!(
            "Edited {} (1 replacement; old_string matched only after ignoring trailing spaces and a shared indent, which new_string was given too).",
            display(&ctx.cwd, &path)
        ));
    }
    Output::ok(format!(
        "Edited {} ({count} replacement{}).",
        display(&ctx.cwd, &path),
        if count == 1 { "" } else { "s" }
    ))
}

/// Aider's flexible matching, narrowly (notes
/// `harness_engineering_principles.md` §3.2: without it, 9x more edit
/// errors): when `old` is not in `text` exactly, finds the one place where
/// its lines match apart from trailing spaces and one extra indent shared by
/// every non-blank line, and replaces it with `new` indented the same way.
/// `None` if there is no such place or more than one.
pub(crate) fn loose_replace(text: &str, old: &str, new: &str) -> Option<String> {
    let lines: Vec<&str> = text.split('\n').collect();
    let want: Vec<&str> = old.trim_end_matches('\n').split('\n').collect();
    if want.iter().all(|line| line.trim().is_empty()) || want.len() > lines.len() {
        return None;
    }
    let mut found = None;
    for start in 0..=lines.len() - want.len() {
        if let Some(extra) = shared_indent(&lines[start..start + want.len()], &want) {
            if found.is_some() {
                return None; // Ambiguous: keep the exact-match error.
            }
            found = Some((start, extra));
        }
    }
    let (start, extra) = found?;
    let crlf = if lines[start].ends_with('\r') {
        "\r"
    } else {
        ""
    };
    let mut out: Vec<String> = lines[..start]
        .iter()
        .map(|line| (*line).to_owned())
        .collect();
    for line in new.trim_end_matches('\n').split('\n') {
        let line = line.trim_end_matches('\r');
        out.push(if line.trim().is_empty() {
            format!("{line}{crlf}")
        } else {
            format!("{extra}{line}{crlf}")
        });
    }
    out.extend(
        lines[start + want.len()..]
            .iter()
            .map(|line| (*line).to_owned()),
    );
    Some(out.join("\n"))
}

/// The file lines that look most like the start of `old` (most shared
/// words with its first non-blank line), numbered, to help the model retry
/// (OpenCode shows "the file's closest lines"; notes `alternative_harnesses.md`).
pub(crate) fn closest_lines(text: &str, old: &str) -> String {
    let words = |line: &str| -> std::collections::HashSet<String> {
        line.split(|c: char| !c.is_alphanumeric() && c != '_')
            .filter(|word| !word.is_empty())
            .map(str::to_owned)
            .collect()
    };
    let Some(first) = old.lines().find(|line| !line.trim().is_empty()) else {
        return String::new();
    };
    let want = words(first);
    let lines: Vec<&str> = text.lines().collect();
    let best = lines
        .iter()
        .enumerate()
        .map(|(index, line)| (words(line).intersection(&want).count(), index))
        .filter(|(score, _)| *score > 0)
        .max_by_key(|(score, index)| (*score, std::cmp::Reverse(*index)));
    let Some((_, index)) = best else {
        return String::new();
    };
    let start = index.saturating_sub(2);
    let end = (index + old.lines().count() + 2).min(lines.len());
    let mut out = String::from("\nClosest lines in the file:\n");
    for (number, line) in lines.iter().enumerate().take(end).skip(start) {
        out.push_str(&format!(
            "{:>6}\t{}\n",
            number + 1,
            truncate_chars(line, LINE_CHARS)
        ));
    }
    out
}

/// The indent that `have` adds to every non-blank line of `want`, if their
/// text (without trailing spaces) is the same.
fn shared_indent(have: &[&str], want: &[&str]) -> Option<String> {
    let mut extra: Option<&str> = None;
    for (have, want) in have.iter().zip(want) {
        let (have, want) = (have.trim_end(), want.trim_end());
        if have.trim().is_empty() && want.trim().is_empty() {
            continue;
        }
        if have.trim_start() != want.trim_start() {
            return None;
        }
        let have_indent = &have[..have.len() - have.trim_start().len()];
        let want_indent = &want[..want.len() - want.trim_start().len()];
        let this = have_indent.strip_suffix(want_indent)?;
        match extra {
            None => extra = Some(this),
            Some(earlier) if earlier == this => {}
            Some(_) => return None,
        }
    }
    Some(extra.unwrap_or_default().to_owned())
}
