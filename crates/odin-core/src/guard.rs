//! Heimdall, the guard: decides whether a tool call may run.
//!
//! Order (deny first, decided in code, outside the model): deny rules →
//! read-only mode → allow rules → full mode → per-tool defaults.
//! Rule grammar follows Claude Code's `Tool(specifier)` form, for example
//! `bash(git status*)`, `edit(src/**)`, or `read`. See `docs/PLAN.md` §4.8.

use std::path::{Path, PathBuf};

use odin_tools::{Tool, resolve_path};

/// When to ask the user. The OS sandbox (M4) is a separate setting.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Mode {
    /// Read-only tools only (plan mode).
    ReadOnly,
    /// Ask for edits, shell commands, and anything outside the workspace.
    #[default]
    Ask,
    /// Like `Ask`, but edits inside the workspace run without asking.
    AcceptEdits,
    /// Everything runs without asking, except deny rules.
    Full,
}

impl Mode {
    pub fn parse(name: &str) -> Option<Self> {
        match name {
            "read-only" | "plan" => Some(Self::ReadOnly),
            "ask" => Some(Self::Ask),
            "accept-edits" => Some(Self::AcceptEdits),
            "full" => Some(Self::Full),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::ReadOnly => "read-only",
            Self::Ask => "ask",
            Self::AcceptEdits => "accept-edits",
            Self::Full => "full",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Decision {
    Allow,
    /// Needs a human decision; the text says why.
    Ask(String),
    Deny(String),
}

/// One `tool(pattern)` rule.
#[derive(Debug, Clone)]
pub struct Rule {
    text: String,
    tool: Tool,
    pattern: Option<globset::GlobMatcher>,
}

impl Rule {
    /// Parses `read`, `bash(git status*)`, `edit(src/**)`. Claude Code forms
    /// such as `Bash(npm run test:*)` are accepted too.
    pub fn parse(text: &str) -> Result<Self, String> {
        let text = text.trim();
        let (name, pattern) = match text.split_once('(') {
            Some((name, rest)) => {
                let pattern = rest
                    .strip_suffix(')')
                    .ok_or_else(|| format!("rule `{text}`: missing `)`"))?;
                let pattern = pattern
                    .strip_suffix(":*")
                    .map_or_else(|| pattern.to_owned(), |prefix| format!("{prefix}*"));
                (name, Some(pattern))
            }
            None => (text, None),
        };
        let tool = Tool::from_name(&name.to_lowercase())
            .ok_or_else(|| format!("rule `{text}`: unknown tool `{name}`"))?;
        let pattern = pattern
            .filter(|pattern| !pattern.is_empty() && pattern != "*")
            .map(|pattern| {
                globset::GlobBuilder::new(&pattern)
                    // Paths: `*` stays inside one directory; commands: `*` matches anything.
                    .literal_separator(tool != Tool::Bash)
                    .build()
                    .map(|glob| glob.compile_matcher())
                    .map_err(|error| format!("rule `{text}`: {error}"))
            })
            .transpose()?;
        Ok(Self {
            text: text.to_owned(),
            tool,
            pattern,
        })
    }

    fn matches(&self, tool: Tool, subject: &Subject) -> bool {
        if tool != self.tool {
            return false;
        }
        let Some(pattern) = &self.pattern else {
            return true;
        };
        match subject {
            Subject::Command(command) => pattern.is_match(command.trim()),
            Subject::Path { relative, absolute } => {
                relative
                    .as_deref()
                    .is_some_and(|path| pattern.is_match(path))
                    || pattern.is_match(absolute)
            }
            Subject::Invalid => false,
        }
    }
}

enum Subject {
    Command(String),
    Path {
        /// Relative to the workspace, when inside it.
        relative: Option<PathBuf>,
        absolute: PathBuf,
    },
    Invalid,
}

/// Directories inside a workspace that hold history or agent settings.
/// Changes to them always need approval.
const PROTECTED: &[&str] = &[".git", ".odin", ".claude", ".codex", ".agents"];

#[derive(Debug, Clone)]
pub struct Guard {
    pub mode: Mode,
    workspace: PathBuf,
    allow: Vec<Rule>,
    deny: Vec<Rule>,
}

impl Guard {
    pub fn new(workspace: PathBuf, mode: Mode, allow: Vec<Rule>, deny: Vec<Rule>) -> Self {
        Self {
            mode,
            workspace,
            allow,
            deny,
        }
    }

    pub fn check(&self, tool: Tool, input: &str) -> Decision {
        let subject = self.subject(tool, input);
        if let Some(rule) = self.deny.iter().find(|rule| rule.matches(tool, &subject)) {
            return Decision::Deny(format!("blocked by deny rule `{}`", rule.text));
        }
        if self.mode == Mode::ReadOnly && !tool.read_only() {
            return Decision::Deny("read-only mode allows only read, grep, and glob".into());
        }
        if self.allow.iter().any(|rule| rule.matches(tool, &subject)) {
            return Decision::Allow;
        }
        if self.mode == Mode::Full {
            return Decision::Allow;
        }
        match (tool, &subject) {
            (_, Subject::Invalid) => Decision::Allow, // The tool reports the input error.
            (Tool::Bash, _) => Decision::Ask("runs a shell command".into()),
            (_, Subject::Command(_)) => Decision::Ask("unexpected input".into()),
            (_, Subject::Path { relative: None, .. }) => Decision::Ask(format!(
                "{} outside the workspace",
                if tool.read_only() { "reads" } else { "writes" }
            )),
            (_, Subject::Path { .. }) if tool.read_only() => Decision::Allow,
            (
                _,
                Subject::Path {
                    relative: Some(relative),
                    ..
                },
            ) if is_protected(relative) => Decision::Ask("changes a protected directory".into()),
            _ if self.mode == Mode::AcceptEdits => Decision::Allow,
            _ => Decision::Ask("changes a file".into()),
        }
    }

    fn subject(&self, tool: Tool, input: &str) -> Subject {
        let Ok(value) = serde_json::from_str::<serde_json::Value>(input) else {
            return Subject::Invalid;
        };
        if tool == Tool::Bash {
            return value["command"]
                .as_str()
                .map_or(Subject::Invalid, |command| {
                    Subject::Command(command.to_owned())
                });
        }
        let raw = match value["path"].as_str() {
            Some(path) => path,
            None if matches!(tool, Tool::Grep | Tool::Glob) => ".",
            None => return Subject::Invalid,
        };
        let absolute = resolve_path(&self.workspace, raw);
        Subject::Path {
            relative: absolute
                .strip_prefix(&self.workspace)
                .ok()
                .map(Path::to_path_buf),
            absolute,
        }
    }
}

fn is_protected(relative: &Path) -> bool {
    relative
        .components()
        .next()
        .and_then(|first| first.as_os_str().to_str())
        .is_some_and(|first| PROTECTED.contains(&first))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn guard(mode: Mode, allow: &[&str], deny: &[&str]) -> Guard {
        let parse = |rules: &[&str]| {
            rules
                .iter()
                .map(|rule| Rule::parse(rule).unwrap())
                .collect()
        };
        Guard::new(PathBuf::from("/work"), mode, parse(allow), parse(deny))
    }

    fn input(field: &str, value: &str) -> String {
        serde_json::json!({ field: value }).to_string()
    }

    #[test]
    fn defaults_by_tool_and_location() {
        let g = guard(Mode::Ask, &[], &[]);
        assert_eq!(
            g.check(Tool::Read, &input("path", "src/a.rs")),
            Decision::Allow
        );
        assert_eq!(g.check(Tool::Grep, "{\"pattern\":\"x\"}"), Decision::Allow);
        assert!(matches!(
            g.check(Tool::Read, &input("path", "/etc/hosts")),
            Decision::Ask(_)
        ));
        assert!(matches!(
            g.check(Tool::Read, &input("path", "../x")),
            Decision::Ask(_)
        ));
        assert!(matches!(
            g.check(Tool::Edit, &input("path", "a.rs")),
            Decision::Ask(_)
        ));
        assert!(matches!(
            g.check(Tool::Bash, &input("command", "ls")),
            Decision::Ask(_)
        ));
        assert_eq!(g.check(Tool::Read, "not json"), Decision::Allow);
    }

    #[test]
    fn modes() {
        let edits = guard(Mode::AcceptEdits, &[], &[]);
        assert_eq!(
            edits.check(Tool::Edit, &input("path", "a.rs")),
            Decision::Allow
        );
        assert!(matches!(
            edits.check(Tool::Write, &input("path", ".git/config")),
            Decision::Ask(_)
        ));
        assert!(matches!(
            edits.check(Tool::Write, &input("path", "/tmp/x")),
            Decision::Ask(_)
        ));

        let plan = guard(Mode::ReadOnly, &["bash"], &[]);
        assert!(matches!(
            plan.check(Tool::Bash, &input("command", "ls")),
            Decision::Deny(_)
        ));
        assert_eq!(plan.check(Tool::Read, &input("path", "a")), Decision::Allow);

        let full = guard(Mode::Full, &[], &["bash(rm -rf*)"]);
        assert_eq!(
            full.check(Tool::Bash, &input("command", "cargo test")),
            Decision::Allow
        );
        assert!(matches!(
            full.check(Tool::Bash, &input("command", "rm -rf /")),
            Decision::Deny(_)
        ));
    }

    #[test]
    fn rules_match_commands_and_paths() {
        let g = guard(
            Mode::Ask,
            &["Bash(git status:*)", "bash(cargo test*)", "edit(src/**)"],
            &["read(**/.env)"],
        );
        assert_eq!(
            g.check(Tool::Bash, &input("command", "git status --short")),
            Decision::Allow
        );
        assert_eq!(
            g.check(Tool::Bash, &input("command", "cargo test -p x")),
            Decision::Allow
        );
        assert!(matches!(
            g.check(Tool::Bash, &input("command", "git push")),
            Decision::Ask(_)
        ));
        assert_eq!(
            g.check(Tool::Edit, &input("path", "src/deep/a.rs")),
            Decision::Allow
        );
        assert!(matches!(
            g.check(Tool::Edit, &input("path", "docs/a.md")),
            Decision::Ask(_)
        ));
        assert!(matches!(
            g.check(Tool::Read, &input("path", "app/.env")),
            Decision::Deny(_)
        ));
    }

    #[test]
    fn bad_rules_are_rejected() {
        assert!(Rule::parse("fly(away)").is_err());
        assert!(Rule::parse("bash(unclosed").is_err());
        assert!(Rule::parse("read").is_ok());
    }
}
