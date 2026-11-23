//! Turning events into styled lines: tool calls, diffs, approvals.

use super::*;

pub(super) fn mode_label(mode: &str) -> String {
    let color = match mode {
        "full" => ERROR,
        "accept-edits" => OK,
        "read-only" => ACCENT,
        _ => "",
    };
    format!("{color}{mode}{RESET}")
}

pub(super) fn first_line(text: &str) -> &str {
    text.lines().next().unwrap_or_default()
}

/// Styles one line of Markdown and keeps every character, so copied text
/// is exactly what the model wrote.
pub(super) fn style_line(line: &str, code: &mut bool, reasoning: bool) -> String {
    let text = clean(line);
    if reasoning {
        return format!("{DIM}{ITALIC}{text}");
    }
    let trimmed = text.trim_start();
    if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
        *code = !*code;
        return format!("{DIM}{text}");
    }
    if *code {
        return format!("{CODE}{text}");
    }
    if trimmed.starts_with('#') && trimmed.trim_start_matches('#').starts_with(' ') {
        return format!("{BOLD}{ACCENT}{text}");
    }
    let mut out = String::with_capacity(text.len());
    let (mut bold, mut span) = (false, false);
    let style = |bold: bool, span: bool| {
        format!(
            "{RESET}{}{}",
            if bold { BOLD } else { "" },
            if span { CODE } else { "" }
        )
    };
    let mut rest = text.as_str();
    while let Some(c) = rest.chars().next() {
        if c == '`' {
            span = !span;
            if span {
                out.push_str(&style(bold, span));
                out.push('`');
            } else {
                out.push('`');
                out.push_str(&style(bold, span));
            }
            rest = &rest[1..];
        } else if !span && rest.starts_with("**") {
            bold = !bold;
            if bold {
                out.push_str(&style(bold, span));
                out.push_str("**");
            } else {
                out.push_str("**");
                out.push_str(&style(bold, span));
            }
            rest = &rest[2..];
        } else {
            out.push(c);
            rest = &rest[c.len_utf8()..];
        }
    }
    out
}

/// A finished tool call: a status line and a short preview.
pub(super) fn tool_lines(
    name: &str,
    subject: &str,
    input: &str,
    output: &str,
    is_error: bool,
    width: usize,
) -> Vec<String> {
    let mark = if is_error {
        format!("{ERROR}✗{RESET}")
    } else {
        format!("{OK}✓{RESET}")
    };
    let subject = clean(subject);
    let mut lines = vec![format!(
        "{mark} {BOLD}{name}{RESET} {}",
        fit(first_line(&subject), width.saturating_sub(name.len() + 4))
    )];
    let input: serde_json::Value = serde_json::from_str(input).unwrap_or_default();
    let output = clean(output);
    let body: Vec<String> = if is_error {
        head(&output, 6)
            .into_iter()
            .map(|line| format!("{ERROR}{line}"))
            .collect()
    } else {
        match name {
            "edit" => diff(
                input["old_string"].as_str().unwrap_or_default(),
                input["new_string"].as_str().unwrap_or_default(),
            ),
            "plan" => input["steps"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|step| {
                    let mark = match step["status"].as_str() {
                        Some("completed") => format!("{OK}✓{RESET}"),
                        Some("in_progress") => format!("{ACCENT}▶{RESET}"),
                        _ => format!("{DIM}○{RESET}"),
                    };
                    let text = clean(step["step"].as_str().unwrap_or_default());
                    format!("{mark} {}", fit(first_line(&text), width.saturating_sub(4)))
                })
                .collect(),
            "write" => {
                let content = input["content"].as_str().unwrap_or_default();
                vec![format!("{DIM}{} lines", content.lines().count())]
            }
            "bash" => {
                let all: Vec<&str> = output.lines().collect();
                let tail = &all[all.len().saturating_sub(5)..];
                let mut lines: Vec<String> = Vec::new();
                if all.len() > tail.len() {
                    lines.push(format!("{DIM}… {} lines above", all.len() - tail.len()));
                }
                lines.extend(tail.iter().map(|line| format!("{DIM}{line}")));
                lines
            }
            _ if output.lines().count() <= 1 => vec![format!("{DIM}{output}")],
            _ => vec![format!("{DIM}{} lines", output.lines().count())],
        }
    };
    let room = width.saturating_sub(5);
    lines.extend(
        body.into_iter()
            .map(|line| format!("  {DIM}│{RESET} {}", fit_styled(&line, room))),
    );
    lines
}

/// The changed lines of an edit: common leading and trailing lines dropped.
pub(super) fn diff(old: &str, new: &str) -> Vec<String> {
    let old: Vec<&str> = old.lines().collect();
    let new: Vec<&str> = new.lines().collect();
    let prefix = old.iter().zip(&new).take_while(|(a, b)| a == b).count();
    let suffix = old[prefix..]
        .iter()
        .rev()
        .zip(new[prefix..].iter().rev())
        .take_while(|(a, b)| a == b)
        .count();
    let removed = &old[prefix..old.len() - suffix];
    let added = &new[prefix..new.len() - suffix];
    let mut lines: Vec<String> = removed
        .iter()
        .map(|line| format!("{ERROR}- {}", clean(line)))
        .chain(added.iter().map(|line| format!("{OK}+ {}", clean(line))))
        .collect();
    if lines.len() > PREVIEW_LINES {
        let more = lines.len() - PREVIEW_LINES;
        lines.truncate(PREVIEW_LINES);
        lines.push(format!("{DIM}… {more} more lines"));
    }
    lines
}

pub(super) fn head(text: &str, count: usize) -> Vec<String> {
    let all: Vec<&str> = text.lines().collect();
    let mut lines: Vec<String> = all
        .iter()
        .take(count)
        .map(|line| (*line).to_owned())
        .collect();
    if all.len() > count {
        lines.push(format!("… {} more lines", all.len() - count));
    }
    lines
}

/// `fit` for a line that starts with one style code.
pub(super) fn fit_styled(line: &str, max: usize) -> String {
    match line.strip_prefix('\x1b').and_then(|rest| rest.find('m')) {
        Some(end) => {
            let (style, text) = line.split_at(end + 2);
            format!("{style}{}{RESET}", fit(text, max))
        }
        None => fit(line, max),
    }
}

/// The question for an approval, with the full command or change.
pub(super) fn approval_lines(
    request: &ApprovalRequest,
    width: usize,
    height: usize,
) -> Vec<String> {
    let mut lines = vec![format!(
        "{WARN}{BOLD}Allow {}?{RESET} {DIM}{}{RESET}",
        request.tool,
        clean(&request.reason)
    )];
    let input: serde_json::Value = serde_json::from_str(&request.input).unwrap_or_default();
    let mut body: Vec<String> = clean(&request.subject).lines().map(str::to_owned).collect();
    match request.tool.as_str() {
        "edit" => body.extend(diff(
            input["old_string"].as_str().unwrap_or_default(),
            input["new_string"].as_str().unwrap_or_default(),
        )),
        "write" => body.extend(
            clean(input["content"].as_str().unwrap_or_default())
                .lines()
                .map(|line| format!("{OK}+ {line}")),
        ),
        // The patch is already a diff: color its lines.
        "apply_patch" => body.extend(
            clean(input["input"].as_str().unwrap_or_default())
                .lines()
                .map(|line| match line.chars().next() {
                    Some('+') if !line.starts_with("+++") => format!("{OK}{line}"),
                    Some('-') if !line.starts_with("---") => format!("{ERROR}{line}"),
                    _ => format!("{DIM}{line}"),
                }),
        ),
        // Lines by tag, then the new text.
        "hashline_edit" => {
            for edit in input["edits"].as_array().into_iter().flatten() {
                let start = edit["start"].as_str().unwrap_or_default();
                let place = match (edit["insert_after"].as_bool(), edit["end"].as_str()) {
                    (Some(true), _) => format!("after {start}"),
                    (_, Some(end)) => format!("{start} to {end}"),
                    _ => start.to_owned(),
                };
                body.push(format!("{DIM}@ {}", clean(&place)));
                body.extend(
                    clean(edit["text"].as_str().unwrap_or_default())
                        .lines()
                        .map(|line| format!("{OK}+ {line}")),
                );
            }
        }
        _ => {}
    }
    // Budget terminal rows (long lines wrap), leaving room for the footer.
    let inner = width.saturating_sub(2).max(1);
    let budget = height.saturating_sub(6).max(3);
    let total = body.len();
    let mut used = 0;
    for (index, line) in body.into_iter().enumerate() {
        let need = rows(&line, inner);
        if used + need > budget {
            if index == 0 {
                // One huge line: show its start.
                let cut = fit_styled(&line, (budget - 1) * inner);
                lines.push(format!("{WARN}│{RESET} {cut}{RESET}"));
            }
            lines.push(format!(
                "{WARN}│ … more not shown ({total} lines in all){RESET}"
            ));
            break;
        }
        used += need;
        lines.push(format!("{WARN}│{RESET} {line}{RESET}"));
    }
    lines.push(format!(
        "{WARN}╰{RESET} {BOLD}y{RESET} allow once · {BOLD}a{RESET} allow for this session · {BOLD}n{RESET} deny · {BOLD}esc{RESET} stop"
    ));
    lines
}
