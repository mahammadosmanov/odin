//! Heimdall, the guard: decides whether a tool call may run.
//!
//! Order (deny first, decided in code, outside the model): deny rules →
//! read-only mode → allow rules → full mode → per-tool defaults.
//! Rule grammar follows Claude Code's `Tool(specifier)` form, for example
//! `bash(git status*)`, `edit(src/**)`, or `read`. See `docs/PLAN.md` §4.8.
//!
//! Shell commands: an allow pattern applies only to a simple command, so
//! `bash(cargo test*)` never allows `cargo test && rm -rf ~`. Deny patterns
//! are also checked against each part of a compound command. Deny rules over
//! shell text stay best effort; the OS sandbox (M4) is the boundary.

use std::path::{Path, PathBuf};

use odin_tools::{PROTECTED, Tool, resolve_path};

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
    /// A mode by name (`plan` is another name for `read-only`).
    pub fn parse(name: &str) -> Option<Self> {
        match name {
            "read-only" | "plan" => Some(Self::ReadOnly),
            "ask" => Some(Self::Ask),
            "accept-edits" => Some(Self::AcceptEdits),
            "full" => Some(Self::Full),
            _ => None,
        }
    }

    /// The mode's name, as `parse` takes it.
    pub fn name(self) -> &'static str {
        match self {
            Self::ReadOnly => "read-only",
            Self::Ask => "ask",
            Self::AcceptEdits => "accept-edits",
            Self::Full => "full",
        }
    }
}

/// What the guard says about one tool call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Decision {
    /// Run it.
    Allow,
    /// Needs a human decision; the text says why.
    Ask(String),
    /// Do not run it; the text says why.
    Deny(String),
}

/// One `tool(pattern)` rule, or an MCP tool name rule (`mcp__server__*`).
#[derive(Debug, Clone)]
pub struct Rule {
    text: String,
    /// `None`: the pattern is over MCP tool names.
    tool: Option<Tool>,
    pattern: Pattern,
    /// Text after the rule (`bash(npm *): use pnpm instead`), shown to the
    /// model when a deny rule blocks it (Codex rule justifications).
    reason: Option<String>,
    /// Written as `./path`: matches only there, never deeper.
    anchored: bool,
    /// Written as `/path`: Claude Code reads it from the project folder.
    rooted: bool,
}

#[derive(Debug, Clone)]
enum Pattern {
    Any,
    Glob(globset::GlobMatcher),
    /// One exact command or absolute path (from "allow for this session").
    Exact(String),
}

/// Characters that chain, redirect, or substitute shell commands.
const SHELL_OPERATORS: &[char] = &[';', '&', '|', '<', '>', '`', '$', '(', ')', '\n', '\r'];

impl Rule {
    /// Parses `read`, `bash(git status*)`, `edit(src/**)`. Claude Code forms
    /// such as `Bash(npm run test:*)` are accepted too.
    pub fn parse(text: &str) -> Result<Self, String> {
        let text = text.trim();
        // A reason follows the rule after `:` (after the closing `)`, if any).
        let end = rule_end(text);
        let (text, reason) = match text[end..].split_once(':') {
            Some((_, reason)) => (
                text[..end + text[end..].find(':').unwrap_or(0)].trim(),
                Some(reason.trim().to_owned()).filter(|reason| !reason.is_empty()),
            ),
            None => (text, None),
        };
        if text.starts_with("mcp__") {
            return Self::mcp(text, reason);
        }
        let (name, pattern) = match text.split_once('(') {
            Some((name, rest)) => {
                let pattern = rest
                    .strip_suffix(')')
                    .ok_or_else(|| format!("rule `{text}`: missing `)`"))?;
                // `ls:*` is `ls *` for commands (Claude Code permission docs).
                let space = if name.eq_ignore_ascii_case("bash") {
                    " "
                } else {
                    ""
                };
                let pattern = pattern.strip_suffix(":*").map_or_else(
                    || pattern.to_owned(),
                    |prefix| match prefix {
                        "" => "*".to_owned(),
                        _ => format!("{prefix}{space}*"),
                    },
                );
                (name, Some(pattern))
            }
            None => (text, None),
        };
        let tool = Tool::from_name(&name.to_lowercase())
            .ok_or_else(|| format!("rule `{text}`: unknown tool `{name}`"))?;
        // Decided on the pattern as written: `./*` is not "any path".
        let mut pattern = pattern.filter(|pattern| !pattern.is_empty() && pattern != "*");
        let (mut anchored, mut rooted) = (false, false);
        if tool != Tool::Bash
            && let Some(written) = pattern.as_deref()
        {
            if written.starts_with('!') {
                return Err(format!(
                    "rule `{text}`: `!` carve-outs are not supported; narrow the deny rule"
                ));
            }
            if let Some(rest) = written.strip_prefix("./") {
                if rest.is_empty() {
                    return Err(format!("rule `{text}`: nothing after `./`"));
                }
                anchored = true;
                pattern = Some(rest.to_owned());
            } else if let Some(rest) = written.strip_prefix("~/") {
                if rest.is_empty() {
                    return Err(format!("rule `{text}`: nothing after `~/`"));
                }
                let home = std::env::var_os("HOME")
                    .map(PathBuf::from)
                    .ok_or_else(|| format!("rule `{text}`: `~/` needs HOME"))?;
                let home = globset::escape(home.to_string_lossy().trim_end_matches('/'));
                pattern = Some(format!("{home}/{rest}"));
            } else if written.starts_with("//") {
                // Claude Code's form for a filesystem path.
                pattern = Some(written[1..].to_owned());
            } else {
                rooted = written.starts_with('/');
            }
        }
        let pattern = match pattern {
            None => Pattern::Any,
            Some(pattern) => Pattern::Glob(
                globset::GlobBuilder::new(&pattern)
                    // Paths: `*` stays inside one directory; commands: `*` matches anything.
                    .literal_separator(tool != Tool::Bash)
                    .build()
                    .map_err(|error| format!("rule `{text}`: {error}"))?
                    .compile_matcher(),
            ),
        };
        Ok(Self {
            text: text.to_owned(),
            tool: Some(tool),
            pattern,
            reason,
            anchored,
            rooted,
        })
    }

    /// `mcp__server`, `mcp__server__tool`, or a name with `*` (Claude Code
    /// permission docs, "MCP" and "Tool name wildcards").
    fn mcp(text: &str, reason: Option<String>) -> Result<Self, String> {
        if text.contains(['(', ')']) {
            return Err(format!("rule `{text}`: MCP rules take no `(...)`"));
        }
        let pattern = if text.contains('*') {
            Pattern::Glob(
                globset::Glob::new(text)
                    .map_err(|error| format!("rule `{text}`: {error}"))?
                    .compile_matcher(),
            )
        } else {
            Pattern::Exact(text.to_owned())
        };
        Ok(Self {
            text: text.to_owned(),
            tool: None,
            pattern,
            reason,
            anchored: false,
            rooted: false,
        })
    }

    /// As a deny rule: a name without `*` also covers everything under it.
    fn denies_mcp(&self, name: &str) -> bool {
        match (&self.tool, &self.pattern) {
            (None, Pattern::Glob(glob)) => glob.is_match(name),
            (None, Pattern::Exact(rule)) => name
                .strip_prefix(rule.as_str())
                .is_some_and(|rest| rest.is_empty() || rest.starts_with("__")),
            _ => false,
        }
    }

    /// As an allow rule it must name the server literally: `mcp__*` and the
    /// like approve nothing.
    fn allows_mcp(&self, name: &str, server: &str) -> bool {
        let server = format!("mcp__{server}");
        match (&self.tool, &self.pattern) {
            (None, Pattern::Glob(glob)) => {
                self.text.starts_with(&format!("{server}__")) && glob.is_match(name)
            }
            (None, Pattern::Exact(rule)) => {
                // `mcp__a__b` is tool `b` of `a`, never all of a server `a__b`.
                rule == name || (*rule == server && !server[5..].contains("__"))
            }
            _ => false,
        }
    }

    fn matches(&self, tool: Tool, subject: &Subject) -> bool {
        if self.tool != Some(tool) {
            return false;
        }
        match (&self.pattern, subject) {
            (_, Subject::Invalid) => false,
            (Pattern::Any, _) => true,
            (Pattern::Exact(exact), Subject::Command(command)) => command.trim() == exact,
            (Pattern::Exact(exact), Subject::Path { absolute, .. }) => absolute == Path::new(exact),
            // A lone trailing ` *` also matches the bare command (same docs).
            (Pattern::Glob(glob), Subject::Command(command)) => {
                let command = command.trim();
                glob.is_match(command)
                    || glob
                        .glob()
                        .glob()
                        .strip_suffix(" *")
                        .is_some_and(|bare| !bare.contains('*') && command == bare)
            }
            (Pattern::Glob(glob), Subject::Path { relative, absolute }) => {
                relative.as_deref().is_some_and(|path| glob.is_match(path))
                    || (!self.anchored && glob.is_match(absolute))
            }
        }
    }

    /// Allow rules with a pattern cover only simple shell commands; an exact
    /// rule covers the one command the user approved.
    fn allows(&self, tool: Tool, subject: &Subject) -> bool {
        let compound =
            matches!(subject, Subject::Command(command) if command.contains(SHELL_OPERATORS));
        self.matches(tool, subject)
            && (!compound || matches!(self.pattern, Pattern::Any | Pattern::Exact(_)))
    }

    /// Deny rules also check each part of a compound command, with and
    /// without what stands in front of the program.
    fn denies(&self, tool: Tool, subject: &Subject) -> bool {
        match subject {
            // Two splits: whole segments keep their arguments (`rm $x`),
            // and the finer one reaches into `$(…)` and `(…)`.
            Subject::Command(command) => command
                .split([';', '&', '|', '\n', '\r'])
                .chain(command.split(SHELL_OPERATORS))
                .chain([command.as_str()])
                .flat_map(|part| [part, bare_command(part)])
                .any(|part| self.matches(tool, &Subject::Command(part.to_owned()))),
            Subject::Path {
                relative: Some(relative),
                ..
            } => {
                self.matches(tool, subject)
                    || (self.tool == Some(tool) && self.matches_deeper(relative))
            }
            _ => self.matches(tool, subject),
        }
    }

    /// Claude Code's depth for deny rules (permission docs): a bare name
    /// matches at any depth, as in gitignore, and so does `dir/**` with one
    /// directory; every other pattern matches only where it is written.
    fn matches_deeper(&self, relative: &Path) -> bool {
        let Pattern::Glob(glob) = &self.pattern else {
            return false;
        };
        if self.anchored {
            return false;
        }
        // Odin reads `/path` from the filesystem root; a deny rule also
        // takes Claude Code's reading, so a copied rule is not silent.
        if self.rooted && glob.is_match(Path::new("/").join(relative)) {
            return true;
        }
        let pattern = glob.glob().glob();
        let mut parts = relative.components();
        if !pattern.contains('/') {
            parts.any(|part| glob.is_match(part.as_os_str()))
        } else if pattern
            .strip_suffix("/**")
            .is_some_and(|dir| !dir.contains('/') && dir != "**")
        {
            std::iter::from_fn(|| {
                let rest = parts.as_path();
                parts.next().map(|_| rest)
            })
            .any(|rest| glob.is_match(rest))
        } else {
            false
        }
    }
}

fn blocked_by(rule: &Rule) -> String {
    match &rule.reason {
        Some(reason) => format!("blocked by deny rule `{}`: {reason}", rule.text),
        None => format!("blocked by deny rule `{}`", rule.text),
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

/// The permission check every tool call goes through: deny rules first,
/// then fixed checks, allow rules, and the mode.
#[derive(Debug, Clone)]
pub struct Guard {
    /// The approval mode.
    pub mode: Mode,
    /// Shell commands run in the OS sandbox, so in `ask` and `accept-edits`
    /// they run without asking unless they opt out of it.
    pub sandbox: bool,
    workspace: PathBuf,
    allow: Vec<Rule>,
    deny: Vec<Rule>,
    /// Calls that always need a person, whatever the mode or allow rules.
    ask: Vec<Rule>,
}

impl Guard {
    /// A guard for `workspace` (canonical path) with these rules; the
    /// sandbox starts off.
    pub fn new(workspace: PathBuf, mode: Mode, allow: Vec<Rule>, deny: Vec<Rule>) -> Self {
        Self {
            mode,
            sandbox: false,
            workspace,
            allow,
            deny,
            ask: Vec::new(),
        }
    }

    /// Adds ask rules: a call they match always needs a person (Claude
    /// Code's `ask` rules); deny rules still win, and a hook's "allow" or
    /// a mode does not answer them.
    pub fn with_ask(mut self, ask: Vec<Rule>) -> Self {
        self.ask = ask;
        self
    }

    /// Allows this exact action (same command, or same file) from now on.
    pub fn allow_exactly(&mut self, tool: Tool, input: &str) {
        let exact = match self.subject(tool, input) {
            Subject::Command(command) => command.trim().to_owned(),
            Subject::Path { absolute, .. } => absolute.display().to_string(),
            Subject::Invalid => return,
        };
        self.allow.push(Rule {
            text: format!("{}({exact})", tool.name()),
            tool: Some(tool),
            pattern: Pattern::Exact(exact),
            reason: None,
            anchored: false,
            rooted: false,
        });
    }

    /// Why this call needs a person whatever the mode, the allow rules, or a
    /// hook's "allow" say: a recursive `rm` aimed wide, or a file tool on a
    /// credential store. `None` for other calls.
    pub fn always_asks(&self, tool: Tool, input: &str) -> Option<String> {
        if tool == Tool::ApplyPatch {
            let paths = odin_tools::patch_paths(input).ok()?;
            return paths.into_iter().find_map(|(path, creates)| {
                let input = serde_json::json!({ "path": path }).to_string();
                let as_tool = if creates { Tool::Write } else { Tool::Edit };
                let reason = self.always_asks(as_tool, &input)?;
                Some(format!("{path}: {reason}"))
            });
        }
        let subject = self.subject(tool, input);
        if let Some(rule) = self.find_rule(&self.ask, tool, input, &subject) {
            return Some(format!("matches ask rule `{}`", rule.text));
        }
        match subject {
            // Claude Code 2.1.330 makes `rm` aimed at the root, home, a
            // top-level folder or the working folder ask, and refuses it
            // where nobody can answer (notes `claude_code_and_codex.md`).
            // The sandbox allows workspace writes, so it does not stop
            // `rm -rf .`.
            Subject::Command(command) if wide_rm(&command, &self.workspace) => {
                Some("removes the root, home, a top-level folder, or the working folder".into())
            }
            // The sandbox hides credential stores from commands; file tools
            // run outside it, so they ask for those paths (Odin's choice, as
            // for wide `rm`). Search tools skip hidden folders, so a search
            // of a parent folder does not enter them.
            Subject::Path { absolute, .. }
                if odin_tools::secret_paths()
                    .iter()
                    .any(|secret| absolute.starts_with(secret)) =>
            {
                Some("touches a credential store".into())
            }
            _ => None,
        }
    }

    /// Why this MCP tool always needs a person (an ask rule names it), as
    /// `always_asks` does for built-in tools.
    pub fn mcp_asks(&self, name: &str) -> Option<String> {
        let rule = self.ask.iter().find(|rule| rule.denies_mcp(name))?;
        Some(format!("matches ask rule `{}`", rule.text))
    }

    /// Whether a deny rule names this MCP tool, so the model need not see it.
    pub(crate) fn hides_mcp(&self, name: &str) -> bool {
        self.deny.iter().any(|rule| rule.denies_mcp(name))
    }

    /// The decision for one call of an MCP tool. `approved`: the user
    /// allowed it for this session. `changed`: its definition is not the
    /// trusted one, so no allow rule covers it.
    pub fn check_mcp(
        &self,
        name: &str,
        server: &str,
        read_only: bool,
        changed: bool,
        approved: bool,
    ) -> Decision {
        if let Some(rule) = self.deny.iter().find(|rule| rule.denies_mcp(name)) {
            return Decision::Deny(blocked_by(rule));
        }
        if self.mode == Mode::ReadOnly && !read_only {
            return Decision::Deny("read-only mode allows only tools that only read".into());
        }
        if let Some(reason) = self.mcp_asks(name) {
            return Decision::Ask(reason);
        }
        match self.mode {
            Mode::ReadOnly => Decision::Allow,
            _ if changed => {
                Decision::Ask("its MCP server changed its tools since you trusted it".into())
            }
            Mode::Full => Decision::Allow,
            _ if read_only
                || approved
                || self.allow.iter().any(|rule| rule.allows_mcp(name, server)) =>
            {
                Decision::Allow
            }
            _ => Decision::Ask("calls a tool of an MCP server".into()),
        }
    }

    /// The decision for one call of `tool` with its raw JSON input.
    pub fn check(&self, tool: Tool, input: &str) -> Decision {
        // A patch is judged file by file, as edit (or write for new files);
        // the strictest answer wins.
        if tool == Tool::ApplyPatch {
            let Ok(paths) = odin_tools::patch_paths(input) else {
                return Decision::Allow; // The tool reports the patch error.
            };
            let mut asks = Vec::new();
            for (path, creates) in paths {
                let as_tool = if creates { Tool::Write } else { Tool::Edit };
                match self.check(as_tool, &serde_json::json!({ "path": path }).to_string()) {
                    Decision::Deny(reason) => return Decision::Deny(format!("{path}: {reason}")),
                    Decision::Ask(reason) => asks.push(format!("{path}: {reason}")),
                    Decision::Allow => {}
                }
            }
            return if asks.is_empty() {
                Decision::Allow
            } else {
                Decision::Ask(asks.join("; "))
            };
        }
        let subject = self.subject(tool, input);
        if let Some(rule) = self.find_rule(&self.deny, tool, input, &subject) {
            return Decision::Deny(blocked_by(rule));
        }
        if self.mode == Mode::ReadOnly && !tool.read_only() {
            return Decision::Deny("read-only mode allows only read, grep, and glob".into());
        }
        // Before allow rules and full mode.
        if let Some(reason) = self.always_asks(tool, input) {
            return Decision::Ask(reason);
        }
        if self.allow.iter().any(|rule| rule.allows(tool, &subject)) {
            return Decision::Allow;
        }
        if self.mode == Mode::Full {
            return Decision::Allow;
        }
        match (tool, &subject) {
            // Reads only the configured skill folders.
            (Tool::Skill | Tool::Plan, _) => Decision::Allow,
            (_, Subject::Invalid) => Decision::Allow, // The tool reports the input error.
            (Tool::Bash, _) if self.sandbox && !outside_sandbox(input) => Decision::Allow,
            (Tool::Bash, _) if self.sandbox => {
                Decision::Ask("runs a shell command outside the sandbox".into())
            }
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

    /// The deny rule that blocks this call. As in Claude Code's permission
    /// docs, an `edit` rule covers every tool that changes files and a
    /// `read` rule also covers searching and changing them; a path rule
    /// applies to the path as asked for and as resolved.
    fn find_rule<'a>(
        &self,
        rules: &'a [Rule],
        tool: Tool,
        input: &str,
        subject: &Subject,
    ) -> Option<&'a Rule> {
        let wider: &[Tool] = match tool {
            Tool::Edit | Tool::Grep | Tool::Glob => &[Tool::Read],
            Tool::Write | Tool::HashlineEdit => &[Tool::Edit, Tool::Read],
            _ => &[],
        };
        let asked = match subject {
            Subject::Path { .. } => serde_json::from_str::<serde_json::Value>(input)
                .ok()
                .and_then(|value| value["path"].as_str().map(|raw| self.workspace.join(raw)))
                .map(|absolute| Subject::Path {
                    relative: absolute
                        .strip_prefix(&self.workspace)
                        .ok()
                        .map(Path::to_path_buf),
                    absolute,
                }),
            _ => None,
        };
        rules.iter().find(|rule| {
            std::iter::once(tool)
                .chain(wider.iter().copied())
                .any(|as_tool| {
                    rule.denies(as_tool, subject)
                        || asked
                            .as_ref()
                            .is_some_and(|path| rule.denies(as_tool, path))
                })
        })
    }

    /// Whether a deny rule keeps search results from showing this file
    /// (an absolute path). `None` when there are no deny rules.
    pub(crate) fn search_filter(&self) -> Option<odin_tools::Hidden> {
        if self.deny.is_empty() && self.ask.is_empty() {
            return None;
        }
        let guard = self.clone();
        Some(odin_tools::Hidden(std::sync::Arc::new(
            move |path: &Path| {
                let input = serde_json::json!({ "path": path }).to_string();
                let subject = guard.subject(Tool::Read, &input);
                // Search cannot ask, so a file an ask rule covers stays out
                // of its results too; `read` of it still asks.
                [&guard.deny, &guard.ask].into_iter().any(|rules| {
                    guard
                        .find_rule(rules, Tool::Read, &input, &subject)
                        .is_some()
                })
            },
        )))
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

/// Where the `(pattern)` of a rule ends, 0 when it has none: at the `)` that
/// matches the first `(`, so a reason may hold parentheses; at the last `)`
/// when a quoted parenthesis upsets the count.
fn rule_end(text: &str) -> usize {
    let last = || text.rfind(')').map_or(0, |at| at + 1);
    let Some(open) = text.find('(') else {
        return last();
    };
    if text[..open].contains(':') {
        return 0;
    }
    let mut depth = 0usize;
    for (at, c) in text.char_indices().skip_while(|(at, _)| *at < open) {
        match c {
            '(' => depth += 1,
            ')' => depth -= 1,
            _ => continue,
        }
        if depth == 0 {
            let rest = text[at + 1..].trim_start();
            return if rest.is_empty() || rest.starts_with(':') {
                at + 1
            } else {
                last()
            };
        }
    }
    last()
}

/// A command without leading assignments, control-flow words, and the
/// wrappers Claude Code strips before matching (permission docs, "Wrappers").
/// ponytail: works on words, is not a shell parser; the sandbox is the
/// boundary.
fn bare_command(mut text: &str) -> &str {
    loop {
        let (word, rest) = first_word(text);
        if rest.is_empty() {
            return text.trim();
        }
        let assignment = word.split_once('=').is_some_and(|(name, _)| {
            let name = name.strip_suffix('+').unwrap_or(name);
            !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
        });
        let keyword = [
            "!", "{", "if", "then", "elif", "else", "while", "until", "do",
        ]
        .contains(&word);
        text = if assignment || keyword {
            rest
        } else {
            match word {
                "command" if rest.starts_with("-v") || rest.starts_with("-V") => {
                    return text.trim();
                }
                "xargs" if rest.starts_with('-') => return text.trim(),
                "xargs" | "nohup" | "noglob" => rest,
                "command" | "builtin" | "time" | "nice" | "stdbuf" => skip_flags(rest),
                // Then the duration.
                "timeout" => first_word(skip_flags(rest)).1,
                _ => return text.trim(),
            }
        };
    }
}

fn skip_flags(mut text: &str) -> &str {
    loop {
        let (word, rest) = first_word(text);
        if !word.starts_with('-') {
            return text;
        }
        let takes_value = [
            "-s",
            "-k",
            "-n",
            "-i",
            "-o",
            "-e",
            "--signal",
            "--kill-after",
            "--adjustment",
        ];
        text = if takes_value.contains(&word) {
            first_word(rest).1
        } else {
            rest
        };
    }
}

/// The first shell word (quotes keep spaces in it) and what follows.
fn first_word(text: &str) -> (&str, &str) {
    let text = text.trim();
    let mut quote = None;
    let mut escaped = false;
    for (at, c) in text.char_indices() {
        match c {
            _ if escaped => escaped = false,
            '\\' if quote != Some('\'') => escaped = true,
            '"' | '\'' if quote.is_none() => quote = Some(c),
            _ if quote == Some(c) => quote = None,
            _ if quote.is_none() && c.is_whitespace() => {
                return (&text[..at], text[at..].trim_start());
            }
            _ => {}
        }
    }
    (text, "")
}

pub(crate) fn outside_sandbox(input: &str) -> bool {
    serde_json::from_str::<serde_json::Value>(input)
        .is_ok_and(|value| value["outside_sandbox"] == true)
}

fn is_protected(relative: &Path) -> bool {
    relative
        .components()
        .next()
        .and_then(|first| first.as_os_str().to_str())
        // Any letter case: on macOS's usual file system `.CLAUDE` is
        // `.claude`, also when neither exists yet.
        .is_some_and(|first| {
            PROTECTED
                .iter()
                .any(|name| name.eq_ignore_ascii_case(first))
        })
}

/// Hook `if` (Claude Code hooks reference): whether one permission rule
/// fits a tool call; every part of a compound command is checked, as for
/// deny rules. A rule Odin cannot parse fits, so the hook still runs (the
/// reference runs the hook when it cannot split the command).
pub(crate) fn rule_fits(rule: &str, tool_name: &str, input: &str, workspace: &Path) -> bool {
    let Ok(rule) = Rule::parse(rule) else {
        return true;
    };
    if tool_name.starts_with("mcp__") {
        return rule.denies_mcp(tool_name);
    }
    let Some(tool) = Tool::from_name(&tool_name.to_lowercase()) else {
        return false;
    };
    let guard = Guard::new(workspace.to_owned(), Mode::Ask, Vec::new(), Vec::new());
    rule.denies(tool, &guard.subject(tool, input))
}

/// A recursive `rm` whose target is `/`, a top-level folder, home, `..`,
/// the working folder, or all of its contents. ponytail: a word-level
/// heuristic, not a shell parser (variables other than HOME, `find
/// -delete`, and scripts are not seen); the OS sandbox is the boundary.
fn wide_rm(command: &str, workspace: &Path) -> bool {
    let workspace = workspace.to_string_lossy();
    let workspace = workspace.trim_end_matches('/');
    command
        .split([';', '&', '|', '\n', '(', ')'])
        .any(|segment| {
            let words: Vec<String> = segment
                .split_whitespace()
                .map(|word| word.trim_matches(|c| c == '"' || c == '\'').to_owned())
                .collect();
            let Some(at) = words
                .iter()
                .position(|word| word == "rm" || word.ends_with("/rm"))
            else {
                return false;
            };
            let args = &words[at + 1..];
            let recursive = args.iter().any(|arg| {
                arg == "--recursive"
                    || (arg.starts_with('-') && !arg.starts_with("--") && arg.contains(['r', 'R']))
            });
            recursive
                && args
                    .iter()
                    .filter(|arg| !arg.starts_with('-'))
                    .any(|target| {
                        let target = target.trim_end_matches('/');
                        let target = target.strip_suffix("/*").unwrap_or(target);
                        let home = ["~", "$HOME", "${HOME}"];
                        target.is_empty()
                            || home.contains(&target)
                            || [".", "..", "*", workspace].contains(&target)
                            || (target.starts_with('/') && target[1..].split('/').count() == 1)
                            || home.iter().any(|h| target.strip_prefix(h) == Some("/*"))
                    })
        })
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
    fn deny_rules_cover_the_other_file_tools() {
        let edits = guard(Mode::Full, &[], &["edit(secret)"]);
        let reads = guard(Mode::Full, &[], &["read(secret)"]);
        let path = input("path", "secret");
        for tool in [Tool::Edit, Tool::Write, Tool::HashlineEdit] {
            for g in [&edits, &reads] {
                assert!(
                    matches!(g.check(tool, &path), Decision::Deny(_)),
                    "{tool:?}"
                );
            }
        }
        for tool in [Tool::Read, Tool::Grep, Tool::Glob] {
            assert!(
                matches!(reads.check(tool, &path), Decision::Deny(_)),
                "{tool:?}"
            );
            assert_eq!(edits.check(tool, &path), Decision::Allow, "{tool:?}");
        }
        for verb in ["Add", "Update"] {
            let body = if verb == "Add" { "+x" } else { "@@\n-a\n+b" };
            let patch = format!("*** Begin Patch\n*** {verb} File: secret\n{body}\n*** End Patch");
            let patch = serde_json::json!({ "input": patch }).to_string();
            assert!(
                matches!(edits.check(Tool::ApplyPatch, &patch), Decision::Deny(_)),
                "{verb}"
            );
        }
        // The narrow rules stay narrow, and allow rules are not widened.
        let writes = guard(Mode::Full, &[], &["write(secret)"]);
        assert!(matches!(
            writes.check(Tool::Write, &path),
            Decision::Deny(_)
        ));
        assert_eq!(writes.check(Tool::Edit, &path), Decision::Allow);
        let allowed = guard(Mode::Ask, &["read(secret)"], &[]);
        assert!(matches!(allowed.check(Tool::Edit, &path), Decision::Ask(_)));
        // Hook `if` rules keep naming one tool.
        assert!(!rule_fits(
            "Read(secret)",
            "edit",
            &path,
            Path::new("/work")
        ));
    }

    #[test]
    fn deny_patterns_reach_any_depth() {
        let denied = |rule: &str, path: &str| {
            let g = guard(Mode::Full, &[], &[rule]);
            matches!(g.check(Tool::Read, &input("path", path)), Decision::Deny(_))
        };
        for (rule, path) in [
            ("read(.env)", ".env"),
            ("read(.env)", "a/b/.env"),
            ("read(*.pem)", "keys/x.pem"),
            ("read(secrets)", "a/secrets/key"),
            ("read(secrets/**)", "secrets/key"),
            ("read(secrets/**)", "vendor/secrets/a/key"),
            ("read(./.env)", ".env"),
        ] {
            assert!(denied(rule, path), "{rule} {path}");
        }
        for (rule, path) in [
            ("read(.env)", "/elsewhere/.env"),
            ("read(.env)", "a/.envrc"),
            ("read(./.env)", "a/.env"),
            ("read(src/lib/**)", "vendor/src/lib/x"),
            ("read(secrets/*)", "vendor/secrets/key"),
        ] {
            assert!(!denied(rule, path), "{rule} {path}");
        }
        // Allow rules stay where they are written.
        let g = guard(Mode::Ask, &["edit(src/**)", "edit(notes)"], &[]);
        for path in ["vendor/src/x", "vendor/notes"] {
            assert!(
                matches!(g.check(Tool::Edit, &input("path", path)), Decision::Ask(_)),
                "{path}"
            );
        }
    }

    #[test]
    fn dot_slash_rules_stay_in_the_workspace_top() {
        let g = guard(Mode::Ask, &["edit(./*)"], &[]);
        let check = |path| g.check(Tool::Edit, &input("path", path));
        assert_eq!(check("a.rs"), Decision::Allow);
        for path in ["sub/a.rs", "/tmp/x", ".git/config/x"] {
            assert!(matches!(check(path), Decision::Ask(_)), "{path}");
        }
        assert!(Rule::parse("edit(./)").is_err());
    }

    #[test]
    fn bash_deny_rules_see_past_prefixes() {
        let g = guard(Mode::Full, &[], &["bash(rm *)", "bash(curl *)"]);
        let denied = |command| {
            let decision = g.check(Tool::Bash, &input("command", command));
            matches!(decision, Decision::Deny(_))
        };
        for command in [
            "true; rm $x",
            "cd x && curl $U",
            "FOO=1 rm x",
            "FOO='a b' BAR+=2 rm x",
            "timeout 5 rm x",
            "timeout -s KILL 5 rm x",
            "nice -n 5 rm x",
            "nohup rm x",
            "stdbuf -oL curl x",
            "command rm x",
            "command -p rm x",
            "xargs rm x",
            "echo a | xargs rm -f",
            "{ rm x; }",
            "! rm x",
            "if true; then rm x; fi",
            "for f in a; do rm $f; done",
            "echo $(timeout 1 curl x)",
            "rm",
            "echo x | xargs rm",
        ] {
            assert!(denied(command), "{command}");
        }
        for command in ["echo rm x", "command -v rm", "xargs -n1 rm x", "FOO=1 ls"] {
            assert!(!denied(command), "{command}");
        }
        // Allow rules do not look past anything.
        let g = guard(Mode::Ask, &["bash(npm test*)"], &[]);
        for command in ["FOO=1 npm test", "timeout 5 npm test"] {
            let decision = g.check(Tool::Bash, &input("command", command));
            assert!(matches!(decision, Decision::Ask(_)), "{command}");
        }
    }

    #[test]
    fn trailing_wildcards_follow_the_documented_forms() {
        let allowed = |rule: &str, command| {
            let g = guard(Mode::Ask, &[rule], &[]);
            g.check(Tool::Bash, &input("command", command)) == Decision::Allow
        };
        for rule in ["bash(ls *)", "Bash(ls:*)"] {
            assert!(allowed(rule, "ls"), "{rule}");
            assert!(allowed(rule, "ls -la"), "{rule}");
            assert!(!allowed(rule, "lsof"), "{rule}");
        }
        assert!(allowed("bash(ls*)", "lsof"));
        assert!(!allowed("bash(* --help *)", "npm --help"));
    }

    #[test]
    fn mcp_rules_match_tool_names() {
        let decide = |mode, allow: &[&str], deny: &[&str], name: &str, server: &str| {
            guard(mode, allow, deny).check_mcp(name, server, false, false, false)
        };
        for rule in [
            "mcp__gh",
            "mcp__gh__*",
            "mcp__gh__delete",
            "mcp__*",
            "mcp__*__delete",
        ] {
            let d = decide(Mode::Full, &[], &[rule], "mcp__gh__delete", "gh");
            assert!(matches!(d, Decision::Deny(_)), "deny {rule}");
        }
        for rule in ["mcp__g", "mcp__gh__del", "mcp__other__*", "bash"] {
            let d = decide(Mode::Full, &[], &[rule], "mcp__gh__delete", "gh");
            assert_eq!(d, Decision::Allow, "deny {rule}");
        }
        let d = decide(Mode::Full, &[], &["mcp__a"], "mcp__a__b__t", "a__b");
        assert!(matches!(d, Decision::Deny(_)));
        for rule in ["mcp__gh", "mcp__gh__*", "mcp__gh__delete", "mcp__gh__del*"] {
            let d = decide(Mode::Ask, &[rule], &[], "mcp__gh__delete", "gh");
            assert_eq!(d, Decision::Allow, "allow {rule}");
        }
        for rule in ["mcp__*", "mcp__g*__delete", "mcp__gh*", "mcp__other"] {
            let d = decide(Mode::Ask, &[rule], &[], "mcp__gh__delete", "gh");
            assert!(matches!(d, Decision::Ask(_)), "allow {rule}");
        }
        for rule in ["mcp__a", "mcp__a__b", "mcp__a__*"] {
            let d = decide(Mode::Ask, &[rule], &[], "mcp__a__b__t", "a__b");
            assert!(matches!(d, Decision::Ask(_)), "allow {rule}");
        }
        // No allow rule covers a changed tool; read-only mode stays.
        let g = guard(Mode::Ask, &["mcp__gh"], &[]);
        let changed = g.check_mcp("mcp__gh__x", "gh", false, true, true);
        assert!(matches!(changed, Decision::Ask(_)));
        let g = guard(Mode::ReadOnly, &["mcp__gh"], &[]);
        let write = g.check_mcp("mcp__gh__x", "gh", false, false, false);
        assert!(matches!(write, Decision::Deny(_)));
        assert!(Rule::parse("mcp__gh__x(a)").is_err());
        let reasoned = Rule::parse("mcp__gh: use the CLI").unwrap();
        assert!(reasoned.denies_mcp("mcp__gh__x"));
        let work = Path::new("/work");
        assert!(rule_fits("mcp__echo__*", "mcp__echo__echo", "{}", work));
        assert!(!rule_fits("mcp__other__*", "mcp__echo__echo", "{}", work));
        assert!(!rule_fits("Bash", "mcp__echo__echo", "{}", work));
    }

    #[test]
    fn a_reason_may_hold_parentheses() {
        for (rule, command, reason) in [
            (
                "bash(npm *): use pnpm (faster)",
                "npm i",
                "use pnpm (faster)",
            ),
            ("bash(echo (a) *): no", "echo (a) b", "no"),
            ("bash(echo ) *) : why", "echo ) b", "why"),
            ("bash: not here (see docs)", "ls", "not here (see docs)"),
        ] {
            let g = guard(Mode::Full, &[], &[rule]);
            let Decision::Deny(why) = g.check(Tool::Bash, &input("command", command)) else {
                panic!("{rule}");
            };
            assert!(why.ends_with(reason), "{rule}: {why}");
        }
        let g = guard(Mode::Full, &[], &["edit(Finance (2024)/**)"]);
        let edit = g.check(Tool::Edit, &input("path", "Finance (2024)/a"));
        assert!(matches!(edit, Decision::Deny(_)));
    }

    #[test]
    fn ask_rules_beat_modes_and_allow_rules_but_not_deny_rules() {
        let with = |mode, allow: &[&str], ask: &[&str], deny: &[&str]| {
            let parse = |rules: &[&str]| rules.iter().map(|r| Rule::parse(r).unwrap()).collect();
            guard(mode, allow, deny).with_ask(parse(ask))
        };
        let push = input("command", "FOO=1 git push origin");
        for mode in [Mode::Full, Mode::AcceptEdits] {
            let g = with(mode, &["bash(git push*)"], &["bash(git push *)"], &[]);
            let decision = g.check(Tool::Bash, &push);
            assert!(matches!(decision, Decision::Ask(_)), "{mode:?}");
            // So a hook's "allow" does not answer it either.
            assert!(g.always_asks(Tool::Bash, &push).is_some());
        }
        let g = with(Mode::Full, &[], &["bash(git push *)"], &["bash(git *)"]);
        assert!(matches!(g.check(Tool::Bash, &push), Decision::Deny(_)));
        let g = with(Mode::Full, &[], &["read(.env)", "mcp__gh"], &[]);
        let env = g.check(Tool::Grep, &input("path", "a/.env"));
        assert!(matches!(env, Decision::Ask(_)), "same tools as a deny rule");
        assert!(matches!(
            g.check(Tool::Read, &input("path", "a/.env")),
            Decision::Ask(_)
        ));
        assert!(matches!(
            g.check(Tool::Write, &input("path", ".env")),
            Decision::Ask(_)
        ));
        assert!(matches!(
            g.check_mcp("mcp__gh__x", "gh", false, false, false),
            Decision::Ask(_)
        ));
        assert_eq!(
            g.check_mcp("mcp__other__x", "other", false, false, false),
            Decision::Allow
        );
        assert!(g.mcp_asks("mcp__gh__x").is_some() && g.mcp_asks("mcp__other__x").is_none());
        // Read-only mode: a tool that reads still asks when a rule says so.
        let ro = with(Mode::ReadOnly, &[], &["mcp__gh"], &[]);
        assert!(matches!(
            ro.check_mcp("mcp__gh__x", "gh", true, false, false),
            Decision::Ask(_)
        ));
        assert!(matches!(
            ro.check_mcp("mcp__gh__x", "gh", false, false, false),
            Decision::Deny(_)
        ));
        // A patch that creates a file is judged as `write`.
        let w = with(Mode::Full, &[], &["write(new.txt)"], &[]);
        let patch = "*** Begin Patch\n*** Add File: new.txt\n+x\n*** End Patch";
        let patch = serde_json::json!({ "input": patch }).to_string();
        assert!(w.always_asks(Tool::ApplyPatch, &patch).is_some());
        // Search leaves out a file an ask rule covers.
        let hidden = with(Mode::Full, &[], &["read(notes.txt)"], &[])
            .search_filter()
            .unwrap();
        assert!((hidden.0)(Path::new("/work/notes.txt")) && !(hidden.0)(Path::new("/work/a.txt")));
        let plain = with(Mode::Full, &[], &[], &[]);
        assert_eq!(plain.check(Tool::Bash, &push), Decision::Allow);
    }

    #[test]
    fn negated_path_patterns_are_refused() {
        assert!(Rule::parse("read(!sample.env)").is_err());
        assert!(Rule::parse("bash(! grep -q x f)").is_ok());
    }

    #[cfg(unix)]
    #[test]
    fn claude_code_path_anchors() {
        let denied = |rule: &str, path: &str| {
            let g = guard(Mode::Full, &[], &[rule]);
            matches!(g.check(Tool::Read, &input("path", path)), Decision::Deny(_))
        };
        let home = PathBuf::from(std::env::var_os("HOME").unwrap());
        let rc = home.join(".odin-test-rc");
        assert!(denied("read(~/.odin-test-rc)", rc.to_str().unwrap()));
        assert!(!denied("read(~/.odin-test-rc)", ".odin-test-rc"));
        assert!(Rule::parse("read(~/)").is_err());
        assert!(denied("read(//nowhere/**)", "/nowhere/x"));
        assert!(!denied("read(//nowhere/**)", "nowhere/x"));
        assert!(denied("read(/secrets/**)", "secrets/x"));
        assert!(denied("read(/secrets/**)", "/secrets/x"));
        assert!(!denied("read(/secrets/**)", "a/secrets/x"));
        // An allow rule keeps one reading.
        let g = guard(Mode::Ask, &["edit(/secrets/**)"], &[]);
        let edit = g.check(Tool::Edit, &input("path", "secrets/x"));
        assert!(matches!(edit, Decision::Ask(_)));
    }

    #[cfg(unix)]
    #[test]
    fn deny_rules_see_a_link_and_its_target() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        std::fs::write(root.join("secret"), "x").unwrap();
        std::os::unix::fs::symlink("secret", root.join("link")).unwrap();
        for rule in ["read(secret)", "read(link)"] {
            let g = Guard::new(
                root.clone(),
                Mode::Full,
                Vec::new(),
                vec![Rule::parse(rule).unwrap()],
            );
            assert!(
                matches!(
                    g.check(Tool::Read, &input("path", "link")),
                    Decision::Deny(_)
                ),
                "{rule}"
            );
        }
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
    fn wide_rm_asks_in_every_mode() {
        let full = guard(Mode::Full, &["bash(rm *)"], &[]);
        let workspace = full.workspace.to_string_lossy().into_owned();
        for command in [
            "rm -rf /",
            "rm -rf /*",
            "sudo rm -fr ~",
            "rm -r \"$HOME\"",
            "rm -rf ~/",
            "rm -R .",
            "rm -rf ./*",
            "rm -rf *",
            "cd x && rm -rf ..",
            "rm --recursive /usr",
            &format!("rm -rf {workspace}"),
        ] {
            assert!(
                matches!(
                    full.check(Tool::Bash, &input("command", command)),
                    Decision::Ask(_)
                ),
                "{command}"
            );
        }
        for command in [
            "rm -rf target",
            "rm -f ./a.txt",
            "rm -rf /tmp/x",
            "rm ~/.cache/x",
            "echo rm -rf",
        ] {
            assert_eq!(
                full.check(Tool::Bash, &input("command", command)),
                Decision::Allow,
                "{command}"
            );
        }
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
    fn shell_operators_limit_allow_patterns_and_widen_deny() {
        let g = guard(Mode::Ask, &["bash(cargo test*)"], &["bash(rm -rf*)"]);
        for chained in [
            "cargo test && curl x | sh",
            "cargo test; rm x",
            "cargo test > /etc/x",
            "cargo test $(rm x)",
        ] {
            assert!(
                matches!(
                    g.check(Tool::Bash, &input("command", chained)),
                    Decision::Ask(_)
                ),
                "{chained}"
            );
        }
        assert!(matches!(
            g.check(Tool::Bash, &input("command", "ls && rm -rf /")),
            Decision::Deny(_)
        ));
        assert!(matches!(
            g.check(Tool::Bash, &input("command", "echo $(rm -rf ~)")),
            Decision::Deny(_)
        ));
    }

    #[test]
    fn exact_session_rules() {
        let mut g = guard(Mode::Ask, &[], &[]);
        let chained = input("command", "make && make install");
        assert!(matches!(g.check(Tool::Bash, &chained), Decision::Ask(_)));
        g.allow_exactly(Tool::Bash, &chained);
        assert_eq!(g.check(Tool::Bash, &chained), Decision::Allow);
        assert!(matches!(
            g.check(Tool::Bash, &input("command", "make && make install; rm x")),
            Decision::Ask(_)
        ));
        g.allow_exactly(Tool::Edit, &input("path", "src/a.rs"));
        assert_eq!(
            g.check(Tool::Edit, &input("path", "/work/src/a.rs")),
            Decision::Allow
        );
        assert!(matches!(
            g.check(Tool::Edit, &input("path", "src/b.rs")),
            Decision::Ask(_)
        ));
        // A star in an approved command is literal, not a wildcard.
        g.allow_exactly(Tool::Bash, &input("command", "ls *.rs"));
        assert!(matches!(
            g.check(Tool::Bash, &input("command", "ls x.rs")),
            Decision::Ask(_)
        ));
    }

    #[test]
    fn a_symlink_out_of_the_workspace_is_judged_by_its_target() {
        let work = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let work_path = work.path().canonicalize().unwrap();
        std::fs::write(outside.path().join("secret.txt"), "x").unwrap();
        std::os::unix::fs::symlink(
            outside.path().join("secret.txt"),
            work_path.join("inside.txt"),
        )
        .unwrap();
        std::os::unix::fs::symlink(outside.path(), work_path.join("dir")).unwrap();
        let g = Guard::new(work_path, Mode::AcceptEdits, Vec::new(), Vec::new());
        for path in ["inside.txt", "dir/new.txt"] {
            let input = serde_json::json!({"path": path}).to_string();
            assert!(
                matches!(g.check(Tool::Edit, &input), Decision::Ask(reason) if reason.contains("outside the workspace")),
                "{path}"
            );
            assert!(
                matches!(g.check(Tool::Read, &input), Decision::Ask(_)),
                "{path}"
            );
        }
    }

    /// A link whose target does not exist yet still decides where a write
    /// goes.
    #[test]
    fn a_dangling_symlink_out_of_the_workspace_is_judged_by_its_target() {
        let work = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let work_path = work.path().canonicalize().unwrap();
        let target = outside.path().join("not-yet.txt");
        std::os::unix::fs::symlink(&target, work_path.join("link.txt")).unwrap();
        std::os::unix::fs::symlink(outside.path().join("gone"), work_path.join("dir")).unwrap();
        // A relative chain: a -> b -> outside.
        std::os::unix::fs::symlink("b.txt", work_path.join("a.txt")).unwrap();
        std::os::unix::fs::symlink(&target, work_path.join("b.txt")).unwrap();
        let g = Guard::new(work_path, Mode::AcceptEdits, Vec::new(), Vec::new());
        for path in ["link.txt", "dir/new.txt", "a.txt"] {
            let input = serde_json::json!({"path": path, "content": "x"}).to_string();
            let decision = g.check(Tool::Write, &input);
            assert!(
                matches!(&decision, Decision::Ask(reason) if reason.contains("outside the workspace")),
                "{path}: {decision:?}"
            );
        }
    }

    #[test]
    fn protected_folders_are_recognized_in_any_letter_case() {
        let work = tempfile::tempdir().unwrap();
        let g = Guard::new(
            work.path().canonicalize().unwrap(),
            Mode::AcceptEdits,
            Vec::new(),
            Vec::new(),
        );
        for path in [
            ".CLAUDE/settings.json",
            ".Codex/config.toml",
            ".Git/hooks/x",
        ] {
            let input = serde_json::json!({"path": path, "content": "x"}).to_string();
            let decision = g.check(Tool::Write, &input);
            assert!(
                matches!(&decision, Decision::Ask(reason) if reason.contains("protected")),
                "{path}: {decision:?}"
            );
        }
    }

    #[test]
    fn deny_rules_can_say_what_to_use_instead() {
        let rule = Rule::parse("bash(npm *): use pnpm instead").unwrap();
        let g = Guard::new("/w".into(), Mode::Full, Vec::new(), vec![rule]);
        let input = serde_json::json!({"command": "npm install"}).to_string();
        assert_eq!(
            g.check(Tool::Bash, &input),
            Decision::Deny("blocked by deny rule `bash(npm *)`: use pnpm instead".into())
        );
        // A rule without a reason, and a colon inside the pattern, still parse.
        assert!(Rule::parse("edit(src/**)").unwrap().reason.is_none());
        let colon = Rule::parse("bash(git push origin:main)").unwrap();
        assert!(colon.reason.is_none() && colon.text == "bash(git push origin:main)");
        assert_eq!(
            Rule::parse("write: no new files")
                .unwrap()
                .reason
                .as_deref(),
            Some("no new files")
        );
    }

    #[test]
    fn sandboxed_commands_run_without_asking() {
        let mut g = guard(Mode::Ask, &[], &["bash(rm -rf*)"]);
        g.sandbox = true;
        assert_eq!(
            g.check(Tool::Bash, &input("command", "cargo test")),
            Decision::Allow
        );
        let out =
            serde_json::json!({"command": "cargo fetch", "outside_sandbox": true}).to_string();
        assert!(matches!(g.check(Tool::Bash, &out), Decision::Ask(_)));
        assert!(matches!(
            g.check(Tool::Bash, &input("command", "rm -rf x")),
            Decision::Deny(_)
        ));
        g.mode = Mode::ReadOnly;
        assert!(matches!(
            g.check(Tool::Bash, &input("command", "ls")),
            Decision::Deny(_)
        ));
    }

    #[test]
    fn bad_rules_are_rejected() {
        assert!(Rule::parse("fly(away)").is_err());
        assert!(Rule::parse("bash(unclosed").is_err());
        assert!(Rule::parse("read").is_ok());
    }

    #[test]
    fn patches_are_judged_file_by_file() {
        let patch = |files: &str| {
            serde_json::json!({ "input": format!("*** Begin Patch\n{files}*** End Patch") })
                .to_string()
        };
        let update = patch("*** Update File: src/a.rs\n@@\n-x\n+y\n");
        assert!(matches!(
            guard(Mode::Ask, &[], &[]).check(Tool::ApplyPatch, &update),
            Decision::Ask(_)
        ));
        assert_eq!(
            guard(Mode::AcceptEdits, &[], &[]).check(Tool::ApplyPatch, &update),
            Decision::Allow
        );
        let two =
            patch("*** Update File: src/a.rs\n@@\n-x\n+y\n*** Add File: secret/key.txt\n+k\n");
        assert!(matches!(
            guard(Mode::Full, &[], &["write(secret/**)"]).check(Tool::ApplyPatch, &two),
            Decision::Deny(reason) if reason.starts_with("secret/key.txt")
        ));
        let git = patch("*** Update File: .git/config\n@@\n-x\n+y\n");
        assert!(matches!(
            guard(Mode::AcceptEdits, &[], &[]).check(Tool::ApplyPatch, &git),
            Decision::Ask(_)
        ));
    }

    /// Seeded random text from tokens that the parsers care about, plus
    /// multi-byte characters, so slicing bugs show up as panics.
    fn random_texts(seed: u64, count: usize) -> Vec<String> {
        const TOKENS: &[&str] = &[
            "*** Begin Patch\n",
            "*** End Patch",
            "*** Update File: ",
            "*** Add File: ",
            "*** Delete File: ",
            "*** Move to: ",
            "@@",
            "@@ fn x",
            "\n",
            "\r\n",
            "\r",
            "+",
            "-",
            " ",
            "---",
            "---\n",
            "name:",
            "description:",
            " |",
            "\t",
            "a",
            "é",
            "😀",
            "\u{200b}",
            "\u{e0041}",
            "(",
            ")",
            ":",
            "*",
            "**",
            "~",
            "/",
            "..",
            ".",
            "rm -rf ",
            "&&",
            ";",
            "|",
            "$HOME",
            "\"",
            "'",
            "data:",
            "event:",
            "id:",
            "{",
            "}",
            "1#abc|",
            "x",
        ];
        let mut state = seed | 1;
        let mut next = move || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state
        };
        (0..count)
            .map(|_| {
                let len = (next() % 40) as usize;
                (0..len)
                    .map(|_| TOKENS[(next() % TOKENS.len() as u64) as usize])
                    .collect()
            })
            .collect()
    }

    #[test]
    fn rules_and_checks_never_panic_on_random_input() {
        let guard = guard(Mode::Ask, &["bash(cargo *)"], &["read(**/.env)"]);
        for text in random_texts(0x9a7d, 3000) {
            let _ = Rule::parse(&text);
            let command = serde_json::json!({"command": text}).to_string();
            let _ = guard.check(Tool::Bash, &command);
            let path = serde_json::json!({"path": text}).to_string();
            for tool in [Tool::Read, Tool::Edit, Tool::Grep] {
                let _ = guard.check(tool, &path);
            }
            let _ = guard.check(Tool::Edit, &text);
        }
    }
}
