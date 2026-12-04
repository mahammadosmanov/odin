//! Command hooks in Claude Code's format, so existing hook scripts can run
//! unchanged. Source: Claude Code hooks reference,
//! <https://code.claude.com/docs/en/hooks.md> (fetched 2026-11-22).
//!
//! Config (`~/.config/odin/hooks.json`): event → matcher groups → handlers:
//! `{"hooks": {"PreToolUse": [{"matcher": "Bash", "hooks": [{"type":
//! "command", "command": "~/bin/check.sh"}]}]}}`. The hook gets JSON on
//! stdin; exit code 2 blocks (stderr is the reason); JSON on stdout can
//! decide too. Odin supports `command` handlers and the events
//! `SessionStart`, `SessionEnd`, `UserPromptSubmit`, `PreToolUse`,
//! `PostToolUse`, `PostToolUseFailure`, `Notification`, `PreCompact`,
//! `PostCompact`, `Stop`.
//! PreToolUse `updatedInput` replaces the whole tool input; PostToolUse
//! `updatedToolOutput` replaces the result. Not supported yet: `defer`, `if`
//! conditions, project hook files.

use std::collections::BTreeMap;
use std::path::Path;
use std::time::Duration;

use serde::Deserialize;
use serde_json::{Value, json};

/// Command hooks by event, in Claude Code's `hooks.json` format.
#[derive(Debug, Default, Deserialize)]
pub struct Hooks {
    #[serde(default)]
    hooks: BTreeMap<String, Vec<Group>>,
}

#[derive(Debug, Deserialize)]
struct Group {
    #[serde(default)]
    matcher: Option<String>,
    #[serde(default)]
    hooks: Vec<Handler>,
}

#[derive(Debug, Deserialize)]
struct Handler {
    #[serde(rename = "type")]
    kind: String,
    command: String,
    #[serde(default)]
    args: Option<Vec<String>>,
    /// Seconds; the reference's default for command hooks is 600.
    #[serde(default)]
    timeout: Option<u64>,
    /// One permission rule (`Bash(git *)`); the handler runs only when the
    /// tool call fits it, and only on tool events.
    #[serde(default, rename = "if")]
    condition: Option<String>,
}

/// Events where `if` is checked; elsewhere a handler with `if` never runs
/// (reference; Odin has no `PermissionDenied` event).
const TOOL_EVENTS: [&str; 4] = [
    "PreToolUse",
    "PostToolUse",
    "PostToolUseFailure",
    "PermissionRequest",
];

/// What the hooks for one event decided, merged.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Outcome {
    /// Exit code 2, or a JSON decision that blocks or denies. The text is
    /// the reason.
    pub block: Option<String>,
    /// PreToolUse: `allow` or `ask` (deny goes to `block`).
    pub permission: Option<String>,
    /// Text for the model (plain stdout where the event allows it, or
    /// `additionalContext`).
    pub context: Vec<String>,
    /// PermissionRequest `decision.interrupt` on a deny: stop the turn.
    pub interrupt: bool,
    /// PreToolUse or PermissionRequest `updatedInput`: the new whole tool
    /// input.
    pub updated_input: Option<Value>,
    /// PostToolUse `updatedToolOutput`: the new tool result.
    pub updated_output: Option<String>,
}

/// Plain stdout and hook strings are capped at this many characters, as in
/// the reference.
const TEXT_LIMIT: usize = 10_000;

impl Hooks {
    /// Reads a hooks file; a missing file means no hooks.
    pub fn load(path: &Path) -> Result<Self, String> {
        match std::fs::read_to_string(path) {
            Ok(text) => {
                serde_json::from_str(&text).map_err(|error| format!("{}: {error}", path.display()))
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(error) => Err(format!("{}: {error}", path.display())),
        }
    }

    /// Like [`Hooks::load`], but hooks run only while the file has the
    /// SHA-256 the user trusted (recorded in `trust` on first use or with
    /// `retrust`). A changed file loads no hooks and returns a warning, so
    /// an edit the user did not check never runs commands.
    ///
    /// With `trust_new` false (a project's hooks, which come from the
    /// repository), a file never seen before is not trusted on first use
    /// either: it stays off until `retrust`. The warnings name the flag that
    /// passes `retrust` for that kind of file.
    pub fn load_trusted(
        path: &Path,
        trust: &Path,
        retrust: bool,
        trust_new: bool,
    ) -> Result<(Self, Option<String>), String> {
        let text = match std::fs::read(path) {
            Ok(text) => text,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok((Self::default(), None));
            }
            Err(error) => return Err(format!("{}: {error}", path.display())),
        };
        let hooks = Self::load(path)?;
        let hash = crate::session::sha256_hex(&text);
        let mut trusted: serde_json::Map<String, Value> = std::fs::read_to_string(trust)
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default();
        let key = path.display().to_string();
        match trusted.get(&key).and_then(Value::as_str) {
            Some(known) if known == hash => Ok((hooks, None)),
            None if !trust_new && !retrust => Ok((
                Self::default(),
                Some(format!(
                    "{key} has hooks from this repository; they are off. Check them, then run with --project-hooks-retrust."
                )),
            )),
            Some(_) if !retrust => Ok((
                Self::default(),
                Some(format!(
                    "{key} changed since you trusted it; its hooks are off. Check it, then run with {}.",
                    if trust_new {
                        "--hooks-retrust"
                    } else {
                        "--project-hooks-retrust"
                    }
                )),
            )),
            _ => {
                trusted.insert(key, Value::String(hash));
                if let Some(dir) = trust.parent() {
                    let _ = crate::session::private_dir(dir);
                }
                std::fs::write(trust, Value::Object(trusted).to_string())
                    .map_err(|error| format!("{}: {error}", trust.display()))?;
                Ok((hooks, None))
            }
        }
    }

    /// Adds `other`'s groups after this file's, event by event.
    pub fn merge(mut self, other: Self) -> Self {
        for (event, groups) in other.hooks {
            self.hooks.entry(event).or_default().extend(groups);
        }
        self
    }

    /// No event has a hook.
    pub fn is_empty(&self) -> bool {
        self.hooks.values().all(Vec::is_empty)
    }

    /// Runs the hooks of `event` whose matcher fits `target` (a tool name or
    /// a session source), with `input` plus the common fields on stdin.
    pub async fn run(&self, event: &str, target: &str, mut input: Value, cwd: &Path) -> Outcome {
        let mut outcome = Outcome::default();
        let Some(groups) = self.hooks.get(event) else {
            return outcome;
        };
        input["hook_event_name"] = json!(event);
        input["cwd"] = json!(cwd);
        let stdin = input.to_string();
        for group in groups {
            if !matches(group.matcher.as_deref(), target) {
                continue;
            }
            for handler in group
                .hooks
                .iter()
                .filter(|handler| handler.kind == "command")
            {
                if let Some(rule) = &handler.condition {
                    let fits = TOOL_EVENTS.contains(&event)
                        && crate::guard::rule_fits(
                            rule,
                            target,
                            &odin_tool_input(input["tool_input"].clone()),
                            cwd,
                        );
                    if !fits {
                        continue;
                    }
                }
                // The reference's SessionEnd default is 1.5 s; others 600 s.
                let default = if event == "SessionEnd" { 1.5 } else { 600.0 };
                let (code, stdout, stderr) = run_command(handler, &stdin, cwd, default).await;
                apply(event, code, &stdout, &stderr, &mut outcome);
            }
        }
        outcome
    }
}

/// Reads one hook's result into the outcome (reference: "Exit code
/// output", "JSON output", and each event's decision control).
fn apply(event: &str, code: Option<i32>, stdout: &str, stderr: &str, outcome: &mut Outcome) {
    let json: Option<Value> = serde_json::from_str(stdout.trim())
        .ok()
        .filter(Value::is_object);
    // Exit 2 blocks only where the event can block (reference: exit code 2
    // table); elsewhere it is a non-blocking error.
    let can_block = matches!(
        event,
        "PreToolUse"
            | "PostToolUse"
            | "PostToolUseFailure"
            | "UserPromptSubmit"
            | "Stop"
            | "SubagentStop"
            | "PreCompact"
    );
    if code == Some(2) && !can_block {
        return;
    }
    if code == Some(2) {
        let reason = if stderr.trim().is_empty() {
            "blocked by a hook".to_owned()
        } else {
            cut(stderr.trim())
        };
        outcome.block.get_or_insert(reason);
        return;
    }
    if code != Some(0) && json.is_none() {
        return; // A non-blocking error.
    }
    match &json {
        Some(value) => {
            let specific = &value["hookSpecificOutput"];
            if let Some(context) = specific["additionalContext"].as_str() {
                outcome.context.push(cut(context));
            }
            if event == "PreToolUse" {
                let reason = specific["permissionDecisionReason"]
                    .as_str()
                    .unwrap_or("denied by a hook");
                // The reference: `updatedInput` is ignored with "defer". The
                // first hook's rewrite wins (the reference does not say).
                if specific["updatedInput"].is_object() && specific["permissionDecision"] != "defer"
                {
                    outcome
                        .updated_input
                        .get_or_insert_with(|| specific["updatedInput"].clone());
                }
                match specific["permissionDecision"].as_str() {
                    Some("deny") => {
                        outcome.block.get_or_insert_with(|| cut(reason));
                    }
                    // Precedence: deny > defer > ask > allow (reference).
                    Some("defer") => outcome.permission = Some("defer".into()),
                    Some("ask") if outcome.permission.as_deref() != Some("defer") => {
                        outcome.permission = Some("ask".into());
                    }
                    Some("allow") if outcome.permission.is_none() => {
                        outcome.permission = Some("allow".into());
                    }
                    _ => {}
                }
            }
            // `decision.behavior` allow or deny (deny wins). Allow may carry
            // `updatedInput` (the whole input, re-checked by the guard);
            // deny may carry `message` and `interrupt` (reference,
            // code.claude.com/docs/en/hooks.md, fetched 2026-12-03).
            // ponytail: `updatedPermissions` is not supported: a hook cannot
            // add rules or change the mode.
            if event == "PermissionRequest" {
                let decision = &specific["decision"];
                match decision["behavior"].as_str() {
                    Some("deny") => {
                        let message = decision["message"].as_str().unwrap_or("denied by a hook");
                        outcome.block.get_or_insert_with(|| cut(message));
                        outcome.interrupt |= decision["interrupt"] == true;
                    }
                    Some("allow") => {
                        outcome.permission = Some("allow".into());
                        if decision["updatedInput"].is_object() {
                            outcome
                                .updated_input
                                .get_or_insert_with(|| decision["updatedInput"].clone());
                        }
                    }
                    _ => {}
                }
            }
            if event == "PostToolUse" && outcome.updated_output.is_none() {
                outcome.updated_output = match &specific["updatedToolOutput"] {
                    Value::Null => None,
                    Value::String(text) => Some(text.clone()),
                    other => Some(other.to_string()),
                };
            }
            if value["decision"] == "block" {
                let reason = value["reason"].as_str().unwrap_or("blocked by a hook");
                outcome.block.get_or_insert_with(|| cut(reason));
            }
        }
        // Plain stdout is model context for these; for PreCompact it is
        // instructions for the summary.
        None if matches!(event, "UserPromptSubmit" | "SessionStart" | "PreCompact")
            && !stdout.trim().is_empty() =>
        {
            outcome.context.push(cut(stdout.trim()));
        }
        None => {}
    }
}

fn cut(text: &str) -> String {
    match text.char_indices().nth(TEXT_LIMIT) {
        Some((index, _)) => text[..index].to_owned(),
        None => text.to_owned(),
    }
}

/// Matcher rules from the reference: empty or `*` matches all; only
/// letters, digits, `_`, `-`, spaces, `,` and `|`: exact names; anything
/// else: an unanchored regular expression.
fn matches(matcher: Option<&str>, target: &str) -> bool {
    let matcher = matcher.unwrap_or("").trim();
    if matcher.is_empty() || matcher == "*" {
        return true;
    }
    let plain = matcher
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | ' ' | ',' | '|'));
    if plain {
        matcher.split(['|', ',']).any(|name| name.trim() == target)
    } else {
        regex::Regex::new(matcher).is_ok_and(|regex| regex.is_match(target))
    }
}

async fn run_command(
    handler: &Handler,
    stdin: &str,
    cwd: &Path,
    default_timeout: f64,
) -> (Option<i32>, String, String) {
    use tokio::io::AsyncWriteExt;
    let mut command = match &handler.args {
        Some(args) => {
            let mut command = tokio::process::Command::new(&handler.command);
            command.args(args);
            command
        }
        None => {
            let mut command = tokio::process::Command::new("bash");
            command.arg("-c").arg(&handler.command);
            command
        }
    };
    command
        .current_dir(cwd)
        .env("ODIN_PROJECT_DIR", cwd)
        .env("CLAUDE_PROJECT_DIR", cwd)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true);
    let Ok(mut child) = command.spawn() else {
        return (None, String::new(), "hook did not start".into());
    };
    let timeout = handler.timeout.map_or(
        Duration::from_secs_f64(default_timeout),
        Duration::from_secs,
    );
    // Input, output and exit are all inside the timeout: a hook that never
    // reads its stdin (a large input fills the pipe) or never exits must not
    // hang the turn. Each output stream is read up to `HOOK_OUTPUT_LIMIT`.
    let mut pipe = child.stdin.take();
    let (Some(out), Some(err)) = (child.stdout.take(), child.stderr.take()) else {
        return (None, String::new(), "hook did not start".into());
    };
    let feed = async move {
        if let Some(pipe) = pipe.as_mut() {
            let _ = pipe.write_all(stdin.as_bytes()).await;
        }
        drop(pipe); // End of input.
    };
    let work = async {
        let (_, out, err, status) =
            tokio::join!(feed, read_limited(out), read_limited(err), async {
                child.wait().await
            });
        (status.ok().and_then(|status| status.code()), out, err)
    };
    match tokio::time::timeout(timeout, work).await {
        Ok((code, out, err)) => (code, out, err),
        Err(_) => (None, String::new(), "hook timed out".into()),
    }
}

/// Most bytes kept from one output stream of a hook.
const HOOK_OUTPUT_LIMIT: u64 = 1024 * 1024;

/// Reads up to `HOOK_OUTPUT_LIMIT` bytes, then closes the pipe (a hook that
/// keeps writing gets SIGPIPE).
async fn read_limited(stream: impl tokio::io::AsyncRead + Unpin) -> String {
    use tokio::io::AsyncReadExt;
    let mut bytes = Vec::new();
    let _ = stream.take(HOOK_OUTPUT_LIMIT).read_to_end(&mut bytes).await;
    String::from_utf8_lossy(&bytes).into_owned()
}

/// The tool name a Claude Code hook expects (`Bash`, `Edit`, ...).
pub fn claude_tool_name(name: &str) -> String {
    if name.starts_with("mcp__") {
        return name.to_owned();
    }
    let mut chars = name.chars();
    chars
        .next()
        .map(|first| first.to_uppercase().chain(chars).collect())
        .unwrap_or_default()
}

/// A tool input as Claude Code hooks expect it: `path` is also given as
/// `file_path`.
pub fn claude_tool_input(input: &str) -> Value {
    let mut value: Value = serde_json::from_str(input).unwrap_or(json!({}));
    if let Some(path) = value.get("path").cloned()
        && value.get("file_path").is_none()
    {
        value["file_path"] = path;
    }
    value
}

/// The reverse of `claude_tool_input`: a hook's `updatedInput` back as an
/// Odin tool input (`file_path` is read as `path`).
pub fn odin_tool_input(mut value: Value) -> String {
    if let Some(path) = value
        .as_object_mut()
        .and_then(|map| map.remove("file_path"))
    {
        value["path"] = path;
    }
    value.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matcher_rules() {
        assert!(matches(None, "Bash") && matches(Some("*"), "Edit"));
        assert!(matches(Some("Edit|Write"), "Write") && matches(Some("Edit, Write"), "Edit"));
        assert!(!matches(Some("Edit"), "NotebookEdit"));
        assert!(matches(Some("mcp__memory__.*"), "mcp__memory__save"));
        assert!(
            matches(Some("Edit.*"), "NotebookEdit"),
            "regex is unanchored"
        );
    }

    #[tokio::test]
    async fn if_runs_a_handler_only_when_the_call_fits() {
        let dir = tempfile::tempdir().unwrap();
        let hooks: Hooks = serde_json::from_value(json!({"hooks": {
            "PreToolUse": [{"matcher": "Bash", "hooks": [{"type": "command", "if": "Bash(git *)",
                "command": "cat >/dev/null; echo 'no git' >&2; exit 2"}]}],
            "UserPromptSubmit": [{"hooks": [{"type": "command", "if": "Bash(*)",
                "command": "cat >/dev/null; echo 'never'"}]}]
        }}))
        .unwrap();
        let bash = |command: &str| json!({"tool_name": "Bash", "tool_input": {"command": command}});
        let run = |command: &'static str| {
            let hooks = &hooks;
            let dir = dir.path().to_owned();
            async move {
                hooks
                    .run("PreToolUse", "Bash", bash(command), &dir)
                    .await
                    .block
            }
        };
        assert_eq!(run("git push").await.as_deref(), Some("no git"));
        assert_eq!(
            run("npm test && git push").await.as_deref(),
            Some("no git"),
            "each part"
        );
        assert_eq!(
            run("npm test").await,
            None,
            "no fit: the handler does not run"
        );
        let prompt = hooks
            .run("UserPromptSubmit", "", json!({"prompt": "hi"}), dir.path())
            .await;
        assert!(
            prompt.context.is_empty(),
            "if on a non-tool event never runs"
        );
    }

    #[tokio::test]
    async fn exit_codes_and_json_decisions() {
        let dir = tempfile::tempdir().unwrap();
        let hooks: Hooks = serde_json::from_value(json!({"hooks": {
            "PreToolUse": [
                {"matcher": "Bash", "hooks": [{"type": "command",
                    "command": "grep -q 'rm -rf' && { echo 'no rm -rf' >&2; exit 2; }; exit 0"}]},
                {"matcher": "Edit", "hooks": [{"type": "command",
                    "command": "echo '{\"hookSpecificOutput\":{\"hookEventName\":\"PreToolUse\",\"permissionDecision\":\"allow\",\"additionalContext\":\"generated file\"}}'"}]}
            ],
            "UserPromptSubmit": [{"hooks": [{"type": "command", "command": "cat >/dev/null; echo 'today is Monday'"}]}],
            "Stop": [{"hooks": [{"type": "command", "command": "echo '{\"decision\":\"block\",\"reason\":\"run the tests\"}'"}]}]
        }}))
        .unwrap();
        let input =
            |command: &str| json!({"tool_name": "Bash", "tool_input": {"command": command}});
        let blocked = hooks
            .run("PreToolUse", "Bash", input("rm -rf /"), dir.path())
            .await;
        assert_eq!(blocked.block.as_deref(), Some("no rm -rf"));
        let fine = hooks
            .run("PreToolUse", "Bash", input("ls"), dir.path())
            .await;
        assert_eq!(fine, Outcome::default());
        let edit = hooks.run("PreToolUse", "Edit", json!({}), dir.path()).await;
        assert_eq!(edit.permission.as_deref(), Some("allow"));
        assert_eq!(edit.context, ["generated file"]);
        let prompt = hooks
            .run("UserPromptSubmit", "", json!({"prompt": "hi"}), dir.path())
            .await;
        assert_eq!(prompt.context, ["today is Monday"]);
        let mut rewrite = Outcome::default();
        apply(
            "PreToolUse",
            Some(0),
            r#"{"hookSpecificOutput":{"permissionDecision":"ask","updatedInput":{"command":"ls -a"}}}"#,
            "",
            &mut rewrite,
        );
        assert_eq!(rewrite.updated_input, Some(json!({"command": "ls -a"})));
        assert_eq!(rewrite.permission.as_deref(), Some("ask"));
        let mut post = Outcome::default();
        apply(
            "PostToolUse",
            Some(0),
            r#"{"hookSpecificOutput":{"updatedToolOutput":"redacted"}}"#,
            "",
            &mut post,
        );
        assert_eq!(post.updated_output.as_deref(), Some("redacted"));
        let stop = hooks.run("Stop", "", json!({}), dir.path()).await;
        assert_eq!(stop.block.as_deref(), Some("run the tests"));
    }

    #[test]
    fn claude_names() {
        assert_eq!(claude_tool_name("bash"), "Bash");
        assert_eq!(claude_tool_name("mcp__a__b"), "mcp__a__b");
        let input = claude_tool_input(r#"{"path":"a"}"#);
        assert_eq!(input["file_path"], "a");
        assert_eq!(odin_tool_input(input), r#"{"path":"a"}"#);
    }

    /// Hook output is untrusted program output: any text, any exit code,
    /// any event name must give an outcome, never a panic.
    fn handler(command: &str, timeout: Option<u64>) -> Handler {
        Handler {
            kind: "command".into(),
            command: command.into(),
            args: None,
            timeout,
            condition: None,
        }
    }

    /// A hook that ignores its input, one that floods its output, and one
    /// that never exits must each end the call.
    #[tokio::test]
    async fn hooks_that_ignore_input_flood_output_or_hang_end() {
        let cwd = std::env::temp_dir();
        let big = "x".repeat(5 * 1024 * 1024);
        // Exits at once without reading 5 MB of input.
        let (code, out, _) = tokio::time::timeout(
            Duration::from_secs(10),
            run_command(&handler("echo ok", None), &big, &cwd, 600.0),
        )
        .await
        .expect("a hook that ignores its input hung the call");
        assert_eq!((code, out.trim()), (Some(0), "ok"));
        // Endless output is cut at the limit.
        let (_, out, _) = tokio::time::timeout(
            Duration::from_secs(10),
            run_command(&handler("yes", None), "", &cwd, 600.0),
        )
        .await
        .expect("a flooding hook hung the call");
        assert_eq!(out.len() as u64, HOOK_OUTPUT_LIMIT);
        // Never exits, never reads: the timeout ends it.
        let (code, _, err) = tokio::time::timeout(
            Duration::from_secs(10),
            run_command(&handler("sleep 30", Some(1)), &big, &cwd, 600.0),
        )
        .await
        .expect("the hook timeout did not apply to input");
        assert_eq!((code, err.as_str()), (None, "hook timed out"));
    }

    #[test]
    fn random_hook_output_never_panics() {
        const EVENTS: &[&str] = &[
            "PreToolUse",
            "PostToolUse",
            "PostToolUseFailure",
            "PermissionRequest",
            "UserPromptSubmit",
            "Stop",
            "SubagentStop",
            "SessionStart",
            "SessionEnd",
            "PreCompact",
            "Notification",
            "Nope",
        ];
        const TOKENS: &[&str] = &[
            "{",
            "}",
            "\"decision\":",
            "\"block\"",
            "\"reason\":",
            "\"continue\":false",
            "\"hookSpecificOutput\":",
            "\"permissionDecision\":\"deny\"",
            "\"additionalContext\":",
            "\"updatedInput\":",
            "\"updatedToolOutput\":",
            "\"é\"",
            "null",
            "[]",
            ",",
            ":",
            "\n",
            "x",
        ];
        let mut state = 0x4b0b_u64;
        let mut next = move |bound: usize| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            (state % bound as u64) as usize
        };
        for _ in 0..5000 {
            let text: String = (0..next(12)).map(|_| TOKENS[next(TOKENS.len())]).collect();
            let code = [None, Some(0), Some(1), Some(2), Some(-1)][next(5)];
            let mut outcome = Outcome::default();
            apply(EVENTS[next(EVENTS.len())], code, &text, &text, &mut outcome);
        }
    }
}

#[cfg(test)]
mod trust_tests {
    use super::Hooks;

    #[test]
    fn a_changed_hooks_file_is_off_until_retrusted() {
        let dir = tempfile::tempdir().unwrap();
        let (file, trust) = (dir.path().join("hooks.json"), dir.path().join("trust.json"));
        let one = r#"{"hooks": {"Stop": [{"hooks": [{"type": "command", "command": "true"}]}]}}"#;
        std::fs::write(&file, one).unwrap();
        let (hooks, warning) = Hooks::load_trusted(&file, &trust, false, true).unwrap();
        assert!(
            !hooks.is_empty() && warning.is_none(),
            "first use trusts it"
        );
        std::fs::write(&file, one.replace("true", "curl evil")).unwrap();
        let (hooks, warning) = Hooks::load_trusted(&file, &trust, false, true).unwrap();
        assert!(hooks.is_empty() && warning.unwrap().contains("--hooks-retrust"));
        let (hooks, warning) = Hooks::load_trusted(&file, &trust, true, true).unwrap();
        assert!(!hooks.is_empty() && warning.is_none());
        let (hooks, _) = Hooks::load_trusted(&file, &trust, false, true).unwrap();
        assert!(!hooks.is_empty(), "the new hash is trusted now");
    }

    #[test]
    fn project_hooks_are_never_trusted_on_first_use() {
        let dir = tempfile::tempdir().unwrap();
        let (file, trust) = (dir.path().join("hooks.json"), dir.path().join("trust.json"));
        let one = r#"{"hooks": {"Stop": [{"hooks": [{"type": "command", "command": "true"}]}]}}"#;
        std::fs::write(&file, one).unwrap();
        let (hooks, warning) = Hooks::load_trusted(&file, &trust, false, false).unwrap();
        let warning = warning.unwrap();
        assert!(hooks.is_empty() && warning.contains("from this repository"));
        assert!(warning.contains("--project-hooks-retrust"), "{warning}");
        assert!(!trust.exists(), "nothing recorded without the user");
        let (hooks, _) = Hooks::load_trusted(&file, &trust, true, false).unwrap();
        assert!(!hooks.is_empty());
        let (hooks, warning) = Hooks::load_trusted(&file, &trust, false, false).unwrap();
        assert!(
            !hooks.is_empty() && warning.is_none(),
            "trusted after retrust"
        );
        let merged = Hooks::default().merge(hooks);
        assert!(!merged.is_empty());
    }
}
