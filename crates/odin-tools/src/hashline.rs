//! Hashline edits (opt-in): `read` and `grep` tag each line `N#tag|`, where `tag` is
//! a short hash of the line's text, and `hashline_edit` changes lines by
//! those tags. A tag that no longer matches the file rejects the whole edit
//! before anything is written. Format from Can Bölük's single-author
//! benchmark (notes `harness_engineering_principles.md` §3.5): it helped
//! most models, little for GPT-5.2 Codex, and hurt DeepSeek V3.2, so it is
//! a choice per model, not a default.

use serde::Deserialize;

use crate::{Context, Output, display, resolve_path};

/// Three hex digits of FNV-1a over the line (with the line number, enough
/// to catch a changed line; not a security hash).
pub(crate) fn tag(line: &str) -> String {
    let mut hash: u32 = 0x811c_9dc5;
    for byte in line.bytes() {
        hash ^= u32::from(byte);
        hash = hash.wrapping_mul(0x0100_0193);
    }
    format!("{:03x}", hash & 0xfff)
}

#[derive(Deserialize)]
pub(crate) struct Input {
    path: String,
    edits: Vec<Edit>,
}

#[derive(Deserialize)]
struct Edit {
    /// `N#tag` of the first line to replace (or the line to insert after).
    start: String,
    /// `N#tag` of the last line to replace; default: `start`.
    end: Option<String>,
    /// The new lines (empty: delete).
    text: String,
    #[serde(default)]
    insert_after: bool,
}

/// `N#tag` checked against `lines`; returns the 0-based index.
fn resolve(anchor: &str, lines: &[&str]) -> Result<usize, String> {
    let (number, expected) = anchor
        .split('|')
        .next()
        .and_then(|anchor| anchor.trim().split_once('#'))
        .ok_or_else(|| format!("`{anchor}` is not a line tag like `12#a3f`."))?;
    let number: usize = number
        .parse()
        .map_err(|_| format!("`{anchor}` is not a line tag like `12#a3f`."))?;
    let line = number
        .checked_sub(1)
        .and_then(|index| lines.get(index))
        .ok_or_else(|| format!("Line {number} does not exist ({} lines).", lines.len()))?;
    if tag(line) != expected {
        return Err(format!(
            "Line {number} changed since you read it (tag {expected}, now {}). Read the file again.",
            tag(line)
        ));
    }
    Ok(number - 1)
}

pub(crate) async fn run(input: Input, ctx: &Context) -> Output {
    // The tags are the freshness check: they prove the model saw the lines
    // it changes (from read or grep), so no earlier read is required.
    let path = resolve_path(&ctx.cwd, &input.path);
    if let Err(error) = crate::check_readable(&path) {
        return Output::error(format!("Cannot read {}: {error}", input.path));
    }
    let text = match tokio::fs::read_to_string(&path).await {
        Ok(text) => text,
        Err(error) => return Output::error(format!("Cannot read {}: {error}", input.path)),
    };
    if input.edits.is_empty() {
        return Output::error("edits is empty.");
    }
    let lines: Vec<&str> = text.lines().collect();
    // Check every tag first: nothing is written if one is stale.
    let mut ranges = Vec::new();
    for edit in &input.edits {
        let start = match resolve(&edit.start, &lines) {
            Ok(index) => index,
            Err(message) => return Output::error(message),
        };
        let end = match &edit.end {
            Some(end) if !edit.insert_after => match resolve(end, &lines) {
                Ok(index) if index >= start => index,
                Ok(_) => return Output::error("end is before start."),
                Err(message) => return Output::error(message),
            },
            _ => start,
        };
        // Inserting after line i replaces the empty range after it.
        let range = if edit.insert_after {
            start + 1..start + 1
        } else {
            start..end + 1
        };
        ranges.push((range, edit.text.as_str()));
    }
    ranges.sort_by_key(|(range, _)| (range.start, range.end));
    if ranges
        .windows(2)
        .any(|pair| pair[1].0.start < pair[0].0.end)
    {
        return Output::error("Edits overlap. Combine them into one edit.");
    }
    let mut out: Vec<&str> = Vec::with_capacity(lines.len());
    let mut at = 0;
    for (range, new) in &ranges {
        out.extend(&lines[at..range.start]);
        out.extend(new.lines());
        at = range.end;
    }
    out.extend(&lines[at..]);
    let mut updated = out.join("\n");
    if text.ends_with('\n') && !updated.is_empty() {
        updated.push('\n');
    }
    ctx.record(&path);
    if let Err(error) = tokio::fs::write(&path, &updated).await {
        return Output::error(format!("Cannot write {}: {error}", input.path));
    }
    ctx.wrote(&path);
    ctx.remember(&path);
    Output::ok(format!(
        "Edited {} ({} change{}). Line numbers after the edit may differ; read again before more edits.",
        display(&ctx.cwd, &path),
        ranges.len(),
        if ranges.len() == 1 { "" } else { "s" }
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn context(dir: &std::path::Path) -> Context {
        Context::new(dir.to_owned(), dir.join("spill"))
    }

    async fn edit(ctx: &Context, edits: serde_json::Value) -> Output {
        let input: Input =
            serde_json::from_value(serde_json::json!({"path": "a.txt", "edits": edits})).unwrap();
        run(input, ctx).await
    }

    #[tokio::test]
    async fn grep_shows_tags_that_edit_without_a_read() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().canonicalize().unwrap();
        std::fs::write(dir.join("a.txt"), "keep\nfix me\n").unwrap();
        let mut ctx = context(&dir);
        ctx.hashline = true;
        let found = crate::Tool::Grep
            .run(r#"{"pattern": "fix"}"#, "c1", &ctx, None)
            .await;
        let anchor = format!("2#{}", tag("fix me"));
        assert_eq!(found.content, format!("a.txt:{anchor}|fix me"));
        let done = edit(
            &ctx,
            serde_json::json!([{"start": anchor, "text": "fixed"}]),
        )
        .await;
        assert!(!done.is_error, "{}", done.content);
        assert_eq!(
            std::fs::read_to_string(dir.join("a.txt")).unwrap(),
            "keep\nfixed\n"
        );
    }

    #[tokio::test]
    async fn edits_by_tag_and_rejects_stale_tags() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().canonicalize().unwrap();
        let path = dir.join("a.txt");
        std::fs::write(&path, "one\ntwo\nthree\n").unwrap();
        let ctx = context(&dir);
        let t = |n: usize, line: &str| format!("{n}#{}", tag(line));
        let done = edit(
            &ctx,
            serde_json::json!([
                {"start": t(1, "one"), "text": "ONE"},
                {"start": t(2, "two"), "insert_after": true, "text": "two-and-a-half"},
                {"start": t(3, "three") + "|three", "text": ""}
            ]),
        )
        .await;
        assert!(!done.is_error, "{}", done.content);
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "ONE\ntwo\ntwo-and-a-half\n"
        );
        // A tag from before the edit no longer matches line 1.
        let stale = edit(
            &ctx,
            serde_json::json!([{"start": t(1, "one"), "text": "x"}]),
        )
        .await;
        assert!(stale.is_error && stale.content.contains("changed since you read it"));
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "ONE\ntwo\ntwo-and-a-half\n"
        );
        let range = edit(
            &ctx,
            serde_json::json!([{"start": t(1, "ONE"), "end": t(2, "two"), "text": "a\nb\nc"}]),
        )
        .await;
        assert!(!range.is_error, "{}", range.content);
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "a\nb\nc\ntwo-and-a-half\n"
        );
        let overlap = edit(
            &ctx,
            serde_json::json!([
                {"start": t(1, "a"), "end": t(2, "b"), "text": "x"},
                {"start": t(2, "b"), "text": "y"}
            ]),
        )
        .await;
        assert!(overlap.is_error && overlap.content.contains("overlap"));
    }
}
