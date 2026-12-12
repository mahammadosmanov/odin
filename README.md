# Odin

A fast, small AI agent harness in Rust: an agent loop with ten tools (read,
write, edit, bash, grep, glob, skill, plan, question, and raven, a read-only
helper agent), a
permission guard, an OS sandbox, append-only session logs, MCP, hooks, a
headless mode, and an inline terminal UI. Status: early (milestones M2-M5 in
progress, M7 started; see `docs/PLAN.md`). Local use only; nothing is published.

## Build and run

```bash
cargo build --release
```

Check the setup (no model call):

```bash
target/release/odin doctor
```

Then run it, with an API key or a local Ollama model:

```bash
ANTHROPIC_API_KEY=... target/release/odin
```

```bash
target/release/odin --provider ollama --model <model>
```

- `odin` starts the terminal UI in the current directory. The first time it
  sees an API key in the environment it asks once whether to use it (only
  a SHA-256 fingerprint is saved, in `~/.config/odin/approved-keys.json`).
- `odin --plain` (also when `TERM=dumb`) is a line-by-line chat for screen
  readers and simple terminals: no redraws, approvals as numbered choices
  with a bell, `/quit` to end.
- `odin exec "prompt"` runs one turn without a UI (`--json` for events).
  `--max-cost 0.50` stops it once its estimated spend reaches $0.50 (ravens
  count; the call in flight can pass it; exit code 3), as Claude Code's
  `--max-budget-usd`. `--max-rounds N` (every surface; default 100) stops a
  turn after N model calls.
  Exit codes: 0 answered, 1 error, 3 stopped before a final answer (for
  example a step or token limit), 130 interrupted.
- `odin doctor` checks the setup (provider, sandbox, settings, hooks, MCP
  servers, skills, instruction files, data directory, git) without calling a
  model; run it first. It warns about allow rules that run any package
  (`bash(npx *)`, `bash(pnpm dlx *)`, …), since they allow any code.
  With `--provider ollama` it also lists the pulled models and fails if
  Ollama is not running or the `--model` is not pulled.
- `--worktree` (any mode) works in a new git worktree on branch `odin/<id>`
  under the data directory, so parallel runs do not touch your checkout or
  each other. Uncommitted changes are not copied; the worktree stays for
  review. `odin worktrees` lists them (clean or with uncommitted changes);
  `odin worktrees --prune` removes the clean ones and keeps their branches.
  A worktree with ignored files or a detached HEAD is kept.
- `odin run recipe.json --param name=value` runs a recipe: `{"prompt":
  "Update {{crate}}.", "params": {"crate": null}, "check": "cargo test -q",
  "retries": 2}`. `{{name}}` takes the parameter (a `null` default makes it
  required); while `check` fails, its output goes back to the agent. Exit 0
  when done. The check runs as you, outside the sandbox: run only recipes
  you trust.
- `odin long-task init` writes a template (features.json, progress.md,
  init.sh, LONG_TASK.md); `odin long-task run --worktree` then runs fresh
  sessions until every feature passes. Odin keeps only `passes` changes in
  features.json and commits after each session, so without `--worktree` it
  does not start while other changes are uncommitted. `--sessions N` (default 10)
  and `--max-cost USD` (all sessions together) bound it.
- `odin serve` runs the engine for another program: one JSON op per line
  on stdin (`{"op": "send", "text": "..."}`, `interrupt`, `aside`, `unqueue`, `approve`
  with `call_id` and `answer`, `answer` with `call_id` and `text` (the reply
  to a `question` event; `null` if no one can answer), `set_mode`,
  `new_thread`, `compact`, `undo`),
  one JSON event per line on stdout. Types: `crates/odin-protocol/src/lib.rs`;
  `odin schema` prints their JSON Schema for generating client types.
  `odin serve --socket PATH` serves on a Unix socket (mode 0600; only your
  own user's processes are accepted) instead:
  several clients can attach to the same session and detach; a client that
  attaches later first gets the session so far (every event but deltas).
  `--websocket PORT` (0: any free port) also serves WebSocket clients on
  127.0.0.1; the URL with its random token is printed, and connections
  without the token are refused (browsers can reach local ports).
  A client is trusted like you: it can approve actions and run `shell` ops. Ctrl+C ends it.
  `odin attach PATH` opens the terminal UI on such a session (for example a
  background run in a worktree): watch, steer, approve; `/quit` detaches and
  the session goes on. Its header shows no mode or sandbox state (the
  protocol does not carry the sandbox setting); the footer shows the mode.
- `odin acp` runs Odin as an Agent Client Protocol agent on stdio, for
  editors such as Zed (several sessions per process). The editor's MCP servers
  (stdio and HTTP) join Odin's own; Odin's config wins on a name clash.
  The editor can reopen a logged session (`session/load`, not with
  `--no-log`): Odin replays the conversation, then continues it.
- `odin --continue` resumes the newest session in this directory;
  `odin --resume <id>` resumes a given one; `odin --resume` alone shows a
  numbered list to pick from; `odin sessions` lists them
  (`--search TEXT` keeps sessions whose messages contain it; a session that
  an Odin process has open shows `running`). A running session cannot be
  resumed by a second process (its log is locked); add `--fork` to
  `--resume`/`--continue` to go on in a copy with a new id instead. Forks
  and compaction handoffs record their parent; `odin sessions` shows `from <id>`;
  `odin sessions --tree` shows forks below their parent (Yggdrasil); `--limit N`
  (default 20) sets how many are listed.
- Logs and saved tool output are never removed on their own. `odin prune 30`
  lists the sessions not changed for 30 days; `odin prune 30 --delete`
  removes them and their saved output (running sessions stay).
- `odin eval evals -k 3` runs the eval tasks in `evals/` three times each
  and prints pass@1, pass@k, and pass^k (calls the model; costs money).
  `--trials N` is the long form of `-k`; `--bash-only` is a control run
  with only the bash tool, to measure what the other tools add.
- `--replay SESSION` (any mode) answers with the model messages logged in
  that session instead of calling a model; tools run for real; costs
  nothing. `odin exec --reasoning` also prints reasoning summaries to stderr.
  `-C DIR` (`--cd`) works in DIR instead of the current directory.
- Providers: `--provider anthropic` (default when `ANTHROPIC_API_KEY` is
  set), `openai` (Chat Completions; any OpenAI-compatible API),
  `openai-responses` (OpenAI's Responses API: reasoning carries over between
  calls; `--model` needed), `ollama` (`--model` needed). OpenAI-family
  providers also get `apply_patch` (the V4A patch format OpenAI models know).
  `--base-url URL` points a provider at another endpoint (for example
  `http://localhost:11434/v1`).

Scheduled runs: Odin has no daemon; use the OS scheduler with `odin exec`.
For example, a crontab line for every weekday at 09:00:

```
0 9 * * 1-5  cd ~/code/app && odin exec --worktree --allow 'bash(cargo test*)' "Run the tests and fix what fails" >> ~/odin-cron.log 2>&1
```

`exec` cannot ask, so anything not allowed by the mode or a rule is refused;
`--worktree` keeps the run off your checkout. cron starts with a minimal
environment, so the API key must come from somewhere cron can read (for
example a wrapper script that reads it from the macOS keychain with
`security find-generic-password -w`), not from your shell profile.

Skills (Agent Skills `SKILL.md` folders) are read from the project's
`.odin/skills`, `.agents/skills`, `.claude/skills` and the same folders in
your home (plus `~/.codex/skills`). The model sees their names and loads a
skill with the `skill` tool when it needs one. In the terminal UI,
`/skill-name [text]` asks the agent to load that skill and follow it (Tab
completes skill names; built-in commands win on a name clash).

Network for commands: the sandbox blocks it. `--allow-domain crates.io`
(repeatable) lets sandboxed commands reach that domain and its subdomains
over HTTPS through a local proxy (`HTTPS_PROXY` is set for them). Private
and local addresses stay blocked. Programs that ignore `HTTPS_PROXY` get no
network. Each request and its verdict is appended to `egress.jsonl` in the
data directory (not with `--no-log`).

Web: `--web` (Anthropic only) offers Anthropic's server-side `web_search`
and `web_fetch` tools. They run on Anthropic's servers, so Odin's approvals
and sandbox do not cover them, and a fetched page can try to make the model
send your data out in a URL. Off by default; searches are billed by Anthropic.

Instruction files: `AGENTS.md` (or `CLAUDE.md`) in `~/.config/odin/` and in
each folder from the repository root down to the working directory go into
the first message (32 KiB in all). Files in folders below the working
directory are added to the result of the first read, write, edit, grep, or
glob there, once per folder, so the cached prompt prefix does not change.
Characters that hide text (zero-width, bidi controls, Unicode tag
characters) reach the model as `<U+XXXX>`, in instruction files, skills, and MCP
tool definitions; an MCP tool with them always asks.
An instruction file that is a link must resolve to a regular file of at most
1 MB, outside credential stores (`~/.ssh` and the like); in a project it must
also stay inside the repository (your own `~/.config/odin/` may link anywhere
else). Otherwise Odin skips it (`odin doctor` names such files), so a
repository cannot make Odin send a key file to the model.

MCP servers: put `{"mcpServers": {"name": {"command": "...", "args": [],
"env": {}}}}` in `~/.config/odin/mcp.json` (or pass `--mcp FILE`). Their tools
appear as `mcp__<server>__<tool>`. Tools marked read-only by the server run
freely; others ask (allow-for-session covers that tool). Stdio servers get
only `PATH`, `HOME`, `USER`, `LANG`, `LC_ALL`, `TERM`, `SHELL`, `TMPDIR` and
`XDG_*` from your environment (Hermes Agent's list), plus their `env`, where
`"${VAR}"` or `"${VAR:-default}"` reads a variable (so `"GITHUB_TOKEN":
"${GITHUB_TOKEN}"` passes a key without writing it in the file; an unset
variable stops that server). They are not sandboxed unless their entry has
`"sandbox": true` (macOS: no network, writes only to the workspace; a
server that needs the network will fail). A remote server (MCP streamable
HTTP) uses `"url"` instead of `"command"`, with optional `"headers"` (the
same `${VAR}` forms work in `url` and header values) and
`"bearer_token_env": "VAR"` (the token is read from that variable). With `--tool-search` (Anthropic), MCP tool definitions load through
Anthropic's server-side tool search instead of being sent on every request
(worth it past roughly 10K tokens of MCP schemas; not yet tried against the
real API). Odin records a hash of each
server's tool list; if the list changes later, its tools always ask until you
check them and run with `--mcp-retrust`.

Hooks: `~/.config/odin/hooks.json` uses Claude Code's hook format (event →
matcher → `{"type": "command", "command": ...}`), so existing scripts can be
reused. Supported events: `SessionStart` (source and matcher `startup`,
`resume`, `fork`, or `compact`; it runs before the first turn of a new,
resumed, forked, or compacted session), `SessionEnd`, `UserPromptSubmit`,
`PreToolUse` (with `updatedInput`), `PostToolUse` (with `updatedToolOutput`,
cut to 40,000 bytes like tool output),
`PostToolUseFailure`, `PermissionRequest` (answers a question for you with
`decision.behavior` allow or deny; allow may rewrite the call with
`updatedInput`, which deny rules still judge; deny may give a `message` and
`interrupt` the turn; never for a Rule of Two question), `SubagentStart` (`additionalContext` goes to the raven) and
`SubagentStop` (block with a reason to send the raven back; agent type
`raven`), `Notification`, `PreCompact`, `PostCompact`, `Stop`.
Hooks see Claude-style tool names (`Bash`, `Edit`) and `file_path`. Odin
records a hash of hooks.json on first use; if the file changes later, its
hooks are off (with a warning) until you check it and run with
`--hooks-retrust`. A handler's `"if": "Bash(git *)"` (one permission rule)
runs it only when the tool call fits, checking each part of a compound
command; on non-tool events a handler with `if` never runs. A project's
`.odin/hooks.json` runs after your own hooks, but only once you trust it:
it comes from the repository, so it is off (with a warning) until you
check it and run with `--project-hooks-retrust`, and off again after any
change. (`--hooks-retrust` covers only your own file.)
The agent cannot write `.odin`. A PreToolUse hook may answer
`"permissionDecision": "defer"` in headless runs (`odin exec`) when the turn
has one tool call: the run ends with stop `tool_deferred` and a notice naming
the call; `odin exec --resume SESSION ""` later runs the call's hooks and
permission check again (the hook can then allow, deny, or defer again).
Interactive sessions ignore `defer` with a notice (as Claude Code does).
A hook can answer the model's `question` tool by allowing it with
`updatedInput` that adds `"answer": "..."`, so a deferred question can be
answered from outside a headless run. A hook that runs longer than 30 s shows a notice every 30 s
(Claude Code's hook progress heartbeat).
A hook gets 600 s by default (its `timeout`, in seconds, covers its input, output,
and exit); Odin reads at most 1 MB from each of its stdout and stderr.

## Terminal UI keys

The UI is inline by default: output goes into your terminal's scrollback.
`--fullscreen` uses the alternate screen instead, with the transcript in a
view you scroll with PgUp/PgDn (`/fullscreen` switches either way during a
session, keeping the transcript); it is gone from the terminal when Odin quits
(the session log keeps it). A non-empty `NO_COLOR` turns off color (bold
and dim stay), per no-color.org.

| Key | Action |
|---|---|
| Enter | send; while a turn runs, the text joins it at the next tool boundary |
| Tab | queue the text for after the current turn; after `@name`, complete a file path; after `/na`, complete a command |
| Esc | stop the turn (finished tool results are kept) |
| Esc Esc | on an empty input between turns: `/rewind`, and the last prompt comes back for editing; on typed text: clear it (Up brings it back) |
| Ctrl+J (also Shift+Enter or Alt+Enter where the terminal sends them) | new line |
| paste | a paste over 800 characters or 3 lines shows as `[Pasted text #N +L lines]` and is sent whole; invisible characters are dropped |
| PgUp / PgDn | with `--fullscreen`: scroll the transcript |
| Ctrl+O | with `--fullscreen`: scroll to the nearest earlier line that contains the input text (again: older); with an empty input, back to the end |
| Up | while a turn runs, with an empty input: take back the newest queued or steering text not yet used |
| Up / Down | older / newer prompts (kept across runs in the data directory's `history.jsonl`; not with `--no-log`) |
| Ctrl+G (or Ctrl+X Ctrl+E) | edit the input in `$VISUAL` or `$EDITOR` (run by `sh`, so `code -w` works); saving loads it back |
| Ctrl+A / E / B / F, Alt+B / F | line start / end, char back / forward, word back / forward |
| Ctrl+W / U / K / D / H | delete word back / to line start / to line end / char forward / char back |
| Ctrl+Z | undo the last change to the input (typed words undo together) |
| Ctrl+S | put the input aside and clear it; on an empty input, bring it back; with text and a stash, swap them |
| Ctrl+Y, then Alt+Y | paste back the text Ctrl+W, Ctrl+U, or Ctrl+K deleted last; Alt+Y swaps it for older deletions (last 10) |
| Ctrl+R | replace the input with the newest older prompt that contains it; again for older |
| Shift+Tab | approval mode: ask → accept-edits → read-only (your next message tells the model the new mode) |
| Enter (after `? question`) | answer the model's question; a number picks a suggested answer. The turn waits for you with no time limit |
| y / a / n | approve once / approve this exact action for the session / deny |
| Ctrl+C | stop, then clear the input (Up brings it back), then quit |
| Ctrl+D | quit when the input is empty and no turn runs |

`edit` needs an exact match; when there is none, it accepts the one place
where the lines match apart from trailing spaces and one shared extra
indent, and indents the new text the same way (Aider's tolerant matching,
narrowed; the tool result says so). If nothing matches, the error shows the
file's closest lines, numbered (as OpenCode does).

Ravens (read-only helper agents) use `--effort` unless `--raven-effort
LEVEL` sets their own (lower effort suits subagents, per Claude's effort
docs). A report over 40,000 bytes goes to a file, like other long tool
output.

Tool limits: `read`, `edit` and `grep` skip pipes, devices and files over
10 MB. `bash` keeps at most 32 MB of a command's output in memory and drops
the rest with a note; output over 40,000 bytes goes to a file in the spill
folder. A model call gets 30 s to connect and 300 s to answer; an MCP call
gets 600 s.

Edit format: `--hashline` makes `read` and `grep` show each line as `N#tag|text` and
replaces `edit` with `hashline_edit`, which changes lines by tag and writes
nothing if a tagged line changed since. In one author's benchmark it
helped most models but hurt some; compare with `odin eval --hashline`.

Long sessions (Anthropic): `--clear-tool-results` lets the server drop old
tool results once the prompt grows (beta context editing, at least 20,000
tokens at a time); your session log keeps everything. Each clearing rewrites
the cached prefix. Not yet tried against the real API.

Debugging: `ODIN_LOG_REQUESTS=FILE` appends every model request body and
every streamed event to FILE as JSON lines (mode 0600; headers, which carry
API keys, are never written). It holds your conversation, so delete it when
done.

Tracing: `ODIN_OTEL_FILE=FILE` appends one OpenTelemetry span per line to FILE
(OTLP JSON, the file exporter format; mode 0600; no network). Spans: one
`invoke_agent` per turn, one `chat` per model call, one `execute_tool` per tool
run. They hold names, token counts, and errors, never prompts, tool input or
output, or paths. The GenAI span conventions are still in "Development" status.

Images: `@shot.png` (also .jpg, .jpeg, .gif, .webp; up to 7.5 MB, which is
10 MB as base64) attaches the image to your message. Anthropic and
`openai-responses` models get images; other providers are told an image was
left out (Chat Completions tool messages take text only).

`!command` runs your own shell command in the session's directory (no
approval and no sandbox: you typed it; secret-named variables are still
removed). The agent sees its output with your next message.

Commands: `/help`, `/fullscreen`, `/mode [name]`, `/new`, `/undo` (restore files that write/edit changed in the last turn that changed any; a file changed since Odin wrote it is kept and named; shell commands are not undone, so in a git repository a turn that ran shell commands ends with the list of files changed during it), `/rewind` (remove the last turn from the conversation and restore its write/edit changes; the session log keeps the cut), `/export [file]` (the conversation as plain text, default `odin-<id>.txt` in the working directory; never replaces a file), `/transcript` (open the transcript as plain text in `$VISUAL` or `$EDITOR`; edits are dropped), `/context` (what the next request holds: system prompt, tools, environment and instructions, conversation; estimated as bytes / 4), `/btw <question>` (a side question: the same model answers from the session so far, on the same cached prompt prefix; the answer is shown, not kept in the conversation), `/mimir <question>` (a second opinion from `--oracle-model`, another model of the same provider; it reads a text transcript, and its answer goes to the agent with your next message), `/compact` (continue in a new session that starts from a summary; also automatic at 85% of the context window; with `--server-compact`, the provider's own compaction is tried first (Anthropic's on-demand compaction, beta; OpenAI's `/responses/compact` with `--provider openai-responses`), falling back to the summary; not yet tried against the real APIs), `/quit`.

## Safety defaults

Mode `ask`: reads inside the working directory run freely; edits, shell
commands, and anything outside the directory need approval. `--allow` and
`--deny` take rules such as `bash(cargo test*)` or `edit(src/**)` (a deny
rule may end with `: reason`, for example `bash(npm *): use pnpm instead`;
the model sees the reason). `--ask RULE` (or `"ask"` in settings)
makes a matching call always need your approval, whatever the mode, an allow
rule, or a hook says; `odin exec` refuses it, since it cannot ask. Deny wins over both,
and allow patterns never cover chained shell commands. A deny rule for
`edit` also covers `write`, `hashline_edit`, and `apply_patch`. A deny rule
for `read` covers all of these too, and `grep` and `glob`, which leave
matching files out of their results. As in Claude Code, a deny pattern that
is a bare name (`.env`, `*.pem`) or one folder with `/**` (`secrets/**`)
matches at any depth; write `./.env` for the top-level file only. `~/path`
is under your home folder and `//path` (or `/path`) is a filesystem path; a
deny `/path` also matches under the working directory. Shell commands are
matched only by `bash` rules. MCP tools take name rules without `(...)`:
`mcp__server`, `mcp__server__tool`, or `mcp__server__get_*`; a deny rule may
also use `*` for the server. A `bash` deny rule also looks past leading
assignments, shell keywords, and wrappers such as `timeout`, but it matches
command text and is not a security boundary: `/bin/rm`, `bash -c`, or a
quoted `"rm"` get past `bash(rm *)`; the sandbox is the boundary. `odin check bash
"cargo test"` (or `edit PATH`, `read PATH`, ...) prints what the guard
decides with your mode and rules. API key variables are
removed from tool processes. Session logs are created mode 0600 in folders
Odin creates as 0700; `odin doctor` warns if the data folder is open to
other users. `odin serve --socket` accepts only your own user's processes. Rules for every run go in
`~/.config/odin/settings.json`: `{"allow": [...], "deny": [...],
"allowDomains": [...]}` (added to the command line's; unknown keys are an
error; there is no project-level file, so a repository cannot allow itself
anything). `ODIN_PROVIDER` and `ODIN_MODEL` set the default provider and model.
A status line uses Claude Code's setting, `"statusLine": {"type": "command",
"command": "...", "padding": 0}`: the command runs in `sh` with session JSON on
stdin (a subset of Claude Code's fields: `session_id`, `transcript_path`,
`model`, `workspace`, `cost.total_cost_usd`, `context_window`; plus
`odin.mode`) and `COLUMNS` set; up to 5 printed rows show above the footer.
It runs at start, after each model call, on mode changes, and every
`"refreshInterval"` seconds if set, 300 ms after the last change; a newer run
stops an older one. Colors are removed. The command gets 10 s, and Odin reads
at most 64 KB of its output.

Rule of Two: once a session holds content from outside (an MCP tool's result
or a `--web` search or fetch result), any action that can send data out asks,
in every mode and despite allow rules: a shell command without the sandbox,
outside it, or with `--allow-domain`; an MCP tool not marked read-only.
(`exec` cannot ask, so it refuses them.) A page or tool result could carry
instructions to leak your files; this keeps a person in that loop.

A recursive `rm` aimed at `/`, a top-level folder, your home, `..`, or the
working folder (or all of its contents) always asks, in every mode and
despite allow rules; `odin exec` refuses it (Claude Code 2.1.330 rule). Deny
rules still win.

On macOS, shell commands run in the OS sandbox (Seatbelt) by default: no
network, and writes only inside the working directory (not `.git`) and temp
directories. Sandboxed commands run without asking. A command the sandbox
blocks can be retried outside it, which always asks. `odin sandbox -- CMD`
runs a command in that same sandbox, to see what it allows
(`--allow-domain D` adds the proxy). Sandboxed
commands cannot read credential stores in your home folder (`~/.ssh`,
`~/.aws`, `~/.gnupg`, `~/.kube`, `~/.netrc`, `~/.git-credentials`, `~/.npmrc`,
Claude Code's and Codex's login files, Odin's own session logs, and similar);
a command that needs them must run outside the sandbox, which asks.
`--sandbox off` turns the sandbox off. With `--sandbox on`, Odin first runs
`true` in it and stops with the launcher's error if that fails. `read`, `grep`, `glob`, `write`,
`edit`, `hashline_edit` and `apply_patch` run outside the sandbox, so they ask before touching those paths in
every mode, even `full` (with the sandbox on or off). Linux: `--sandbox on` uses bubblewrap (`/usr/bin/bwrap`):
no network, read-only root, private `/tmp` and an empty `/run`, writable
working directory except `.git` and the agent folders. It is not on by default
there. `--allow-domain` works through a Unix socket and a relay (`odin`
itself) inside the sandbox. A seccomp filter refuses Unix sockets (a host
service's socket file would otherwise be reachable); `socketpair` stays,
except datagram pairs, and io_uring is refused. Tested on x86_64 only. A command can create a protected folder that
did not exist; Odin warns when it does.

## Docs

`docs/PLAN.md` (plan and decisions), `docs/reports/` (research with
sources), `docs/GLOSSARY.md` (themed names), `AGENTS.md` (agent rules).
