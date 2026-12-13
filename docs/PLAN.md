# Odin — build plan

Status (2026-12-12): M0 and M1 done. M2–M7 built and tested against the
scripted provider and fake servers; CI passes on macOS and Ubuntu. Since
2026-12-03 a security audit fixed data-loss and permission-rule bugs (pull
requests 15 and 19–35; details in the M4 and M5 rows). First real runs 2026-12-13 with local `qwen3:8b` (owner approved the free
download): one tool-using task works; the eval suite scored 0 of 11 at one
trial each (§7). Not done: Q8 and the paid-API runs (the owner is not spending
on API keys for now), the owner's daily-use check (M2), Zed over `odin acp` (not tried), and the optional M8.
Toad 0.6.20 (installed with `uv tool install batrachian-toad`) drove `odin acp` on 2026-12-13. OTel spans to a file are done (2026-12-12).

This is the canonical plan. It says what Odin is, which ideas it takes from
which harness, how it is built, and in which order. Agents read it before any
design or code change. Change it only with a reason, and record the reason in
section 10.

Evidence rules:
- Facts about other tools cite a source. Most sources are in
  `docs/research_notes/Odin agent harness design/` (each note cites URLs) and the
  synthesis report `docs/reports/Odin agent harness design.md`.
- **[Notes: file §n]** points to a section of a research note.
- **(analysis)** marks a design decision or inference by the planner.
- **(estimate)** marks a time or size estimate. Estimates are not facts.

---

## 1. Product brief

**Owner and first user.** One developer on macOS (arm64) who uses Claude Code,
Codex, Gemini CLI, OpenCode, Pi, and Hermes, with 286 Claude skills, 200
`~/.agents` skills, custom hooks, and the RPS workflow [Notes: local_baseline].

**Problem.** Each harness has strong parts; none has all of them. Each has its
own config, skill paths, and hook format. Several are slow or heavy: Node-based
CLIs measured 130–530 ms and 120–229 MB for `--version` alone; a live Claude Code
session used 225 MB [Notes: local_baseline].

**Goal.** Odin is a fast, simple, modular agent harness in Rust that:
1. runs a high-quality agent loop on any major model provider;
2. uses the owner's existing assets with no migration (AGENTS.md / CLAUDE.md,
   Agent Skills, MCP servers, Claude/Codex-style hooks);
3. gives a best-in-class terminal experience;
4. exposes the same engine to every surface: headless `exec`, editors (ACP),
   and a JSON-RPC app server for future desktop, web, and phone clients;
5. is safe by default (OS sandbox, deny-first permissions, audit log).

**Non-goals for now.** Hosted cloud service. Own model training. An editor or
IDE fork. A web UI before the protocol is stable. A public plugin marketplace.

**Success measures.**
- The owner uses Odin for at least half of coding sessions after M3 (self-report).
- Quality scenarios in section 7 pass in CI.
- On Odin's own eval suite, Odin + model X scores at least as high as model X in
  its vendor harness, within the confidence interval (from M6).

**Stop or pivot conditions.**
- After M2, if the owner still prefers another harness for daily work and the
  gap cannot be closed in two weeks of focused work: pivot Odin to a "layer"
  (shared config, skills, and sessions manager plus an ACP client) instead of a
  full harness.
- If a provider forbids API use by third-party harnesses for the owner's
  plan, keep that provider out (no login scraping). Claude use must go through
  API keys, not claude.ai login [Notes: general_agents_and_security Q3].

---

## 2. Principles

Each principle comes from the research. Section 3 shows how the code obeys it.

1. **Small, explicit loop. No agent framework.** A plain loop over direct
   provider APIs; state, approvals, and control flow live in code
   [Notes: harness_engineering_principles §1.1; claude_code_and_codex §3].
2. **Append-only history and a deterministic prompt.** Never edit sent
   messages. State changes are new appended messages. Tools are sorted. JSON is
   deterministic. This protects the prompt cache and is required by Anthropic's
   preserved-thinking check [Notes: anthropic_api_constraints; claude_code_and_codex §3].
3. **Protocol first.** The core is a server with one versioned protocol. The
   TUI, `exec`, ACP, desktop, and web are clients. No private side door for the
   TUI [Notes: claude_code_and_codex §4].
4. **Few, general tools; load the rest on demand.** About six core tools
   always loaded; MCP and rare tools deferred behind search
   [Notes: alternative_harnesses (Pi: 4 tools); harness_engineering_principles §1.6, §1.8].
5. **Edit format per model family, one change model inside.** `str_replace`
   edits for Claude, `apply_patch` for OpenAI models, optional hashline; all
   produce one internal `FileChange` [Notes: harness_engineering_principles §3; claude_code_and_codex §6].
6. **Safety by architecture, not by prompts.** OS sandbox plus a deny-first
   policy engine. Users approve 93–97% of per-action prompts, so prompts are not
   the main defense [Notes: ui_ux_patterns §2; general_agents_and_security Q5].
7. **Zero-migration compatibility.** Read AGENTS.md and CLAUDE.md, Agent Skills,
   MCP config, and Claude/Codex hook formats as they are [Notes: protocols_and_extensibility §3, §5].
8. **Make cost and context visible.** Always show model, mode, context %, cost,
   and cache hit rate [Notes: ui_ux_patterns §2; harness_engineering_principles §5].
9. **Plain files as the system of record.** One JSONL event log per session,
   sessions as a tree, a SQLite index for search; memory as Markdown
   [Notes: claude_code_and_codex §7; general_agents_and_security Q4].
10. **Evals from day one.** Every run is a replayable transcript. A scripted
    mock provider makes tests deterministic. Prompt, tool, and default changes
    need an eval result [Notes: harness_engineering_principles §4].
11. **Budgets in CI.** Startup time, memory, binary size, and frame time are
    tested numbers, not hopes (section 7).
12. **Grow only on evidence.** Add a planner, evaluator, or subagent type only
    when an eval shows a gain; remove parts that newer models do not need
    [Notes: harness_engineering_principles §2].

---

## 3. Borrow map — the best idea from each harness

| Source | Idea Odin takes | Odin feature | Milestone |
|---|---|---|---|
| Codex | Rust core, single binary, protocol crate with no logic, core as library | crate layout (§4.1) | M0 ✓ |
| Codex | Thread / Turn / Item events with started → delta → completed; server-initiated approvals; JSON-RPC over stdio / WebSocket | Odin protocol (§4.3) | M1 ✓ – M6 |
| Codex | Stateless requests, append-only prompt, context changes as appended messages, byte-identical prefix test | request assembly (§4.5) | M1 ✓ |
| Codex | Sandbox mode and approval policy as two separate axes; prefix rules; network proxy; pre-main hardening | Heimdall guard (§4.8) | M1 ✓ (rules) / M4 (sandbox) |
| Codex | `apply_patch` (V4A) context-anchored multi-file patches | edit tool for OpenAI models | M5 |
| Claude Code | `Tool(specifier)` rule grammar; mode cycle on one key; settings precedence managed > CLI > local > project > user | permissions + config | M1 ✓ – M2 |
| Claude Code | Hooks: JSON on stdin, exit 2 blocks, JSON decisions, `updatedInput` | hooks (10 events) | M5 |
| Claude Code | Checkpoints: restore code, conversation, or both | rewind | M4 |
| Claude Code | Skills absorb slash commands; plugins as bundles; status line as external command | skills, commands, status line | M5 |
| Claude Code | Classic (scrollback) and fullscreen renderers | TUI modes (§5) | M2 |
| Pi | 4 core tools and a system prompt under 1,000 tokens | small default tool set and prompt | M1 ✓ |
| Pi | Session tree (fork, branch) | Yggdrasil session tree | M2 |
| mini-swe-agent | A bash-only agent class of about 100 lines reports over 74% on SWE-bench Verified (self-reported) | keep the loop tiny | M1 ✓ |
| Aider | Repo map with graph ranking under a token budget; architect/editor split | optional repo-map tool; Mímir oracle | M7 |
| Amp | Handoff instead of lossy compaction: draft a new thread from a goal | `/handoff` (step 3 of the compaction ladder) | M5 |
| OpenCode / Crush | Client/server split; `serve` mode shared by several clients | `odin serve` | M6 |
| Goose | Declarative, shareable, schedulable recipes; ACP mode used by its desktop app | recipes + Draupnir schedules; ACP | M6, M7 |
| OpenHands | Event-sourced state; pluggable workspaces (local, Docker, Kubernetes) | event log + executor trait | M1 ✓, M4 |
| Hermes | One core for CLI, gateway, cron, ACP; bounded Markdown memory; FTS5 session search | memory + search + gateway | M7–M8 |
| OpenClaw | Typed WebSocket protocol with handshake and idempotency keys; device pairing; secrets swapped in by a host proxy | app-server security; secret proxy | M6, M4 |
| Letta | Labeled, size-capped memory blocks | memory index limits | M7 |
| Manus / Anthropic | KV-cache hit rate as the key metric; file system as memory; keep errors in context | metrics + spill-to-file | M1 ✓ (spill) – M3 (metrics) |
| Toad / pi-tui | Diff-based frame rendering with synchronized output (DEC 2026) | renderer | M2 |
| Zed / ACP | Agent Client Protocol: any ACP editor can drive Odin | `odin acp` | M6 |

Sources: rows summarize [Notes: claude_code_and_codex; alternative_harnesses;
general_agents_and_security; ui_ux_patterns; harness_engineering_principles;
protocols_and_extensibility]. Unverified items in those notes (for example Amp
oracle details, Goose recipe internals, OpenCode LSP defaults) are marked there.

---

## 4. Architecture

### 4.1 Crates

Start small: 6 crates now, about 10 at M5. Split a crate only at a stable
boundary or when compile time hurts (analysis; Codex has 174 members, which is
the thing to avoid at the start [Notes: claude_code_and_codex §2]).

Status 2026-12-12: only 7 crates exist (`ls crates`). `odin-sandbox`,
`odin-server`, and `odin-eval` below are not split out: the sandbox and egress
proxy are `sandbox.rs` and `proxy.rs` in `odin-tools`; the in-process server is
`server.rs` in `odin-core`, and the JSON-RPC, socket, WebSocket, and ACP
transports are `shared.rs` and `acp.rs` in `odin-cli`; the eval runner is
`eval.rs` in `odin-cli`. Split them when compile time or a second user of the
code needs it (decision D15).

| Crate | Role | Depends on | When |
|---|---|---|---|
| `odin-protocol` | Shared types: messages, items, events, requests. Serde only. No I/O, no logic. | — | M1 |
| `odin-llm` | Provider clients: HTTP, SSE, retries, stream normalization, model metadata. | protocol | M0–M1 |
| `odin-tools` | Built-in tools and the `Tool` trait; output truncation and spill-to-file. | protocol | M1 |
| `odin-core` | Engine: threads, agent loop, request assembly, permissions, context, hooks. | protocol, llm, tools | M1 |
| `odin-tui` | Terminal client (ratatui + crossterm). Talks only protocol. | protocol | M2 |
| `odin-cli` | The `odin` binary: argument parsing and surface selection. | all | M0 |
| `odin-sandbox` | Seatbelt (macOS), bubblewrap + seccomp (Linux), network proxy. | — | M4 |
| `odin-mcp` | MCP client on `rmcp`, pinned exactly. | protocol | M3 |
| `odin-server` | JSON-RPC transports (stdio, WebSocket, Unix socket) and the ACP adapter. | protocol, core | M5 |
| `odin-eval` | Eval runner, record/replay, reports. | core | M6 |

Rule: UI crates depend on `odin-protocol` only, never on `odin-core` internals.

### 4.2 Process model

```
 odin (TUI) ──┐                       ┌── odin-llm ──► Anthropic / OpenAI-compatible / ...
 odin exec ───┤   Odin protocol       │
 odin acp ────┼──(in-process channel ─┤   odin-core: Engine
 odin serve ──┘   or JSON-RPC stdio,  │     ├─ threads (append-only event log)
 desktop/web      WebSocket, socket)  │     ├─ agent loop + request assembly
                                      │     ├─ Heimdall guard (policy → sandbox)
                                      │     └─ tools / MCP / skills / hooks / ravens
                                      └── odin-tools, odin-sandbox, odin-mcp
```

One protocol, two transports: an in-process channel (default for the TUI and
`exec`, lowest latency) and JSON-RPC (for `serve`, ACP, and remote clients).
Every protocol message must survive a JSON round trip in tests, so both
transports carry the same thing (analysis; this removes the risk Codex had with
an in-process TUI path [Notes: claude_code_and_codex §4]).

### 4.3 Odin protocol (v0, JSON-RPC 2.0)

Modeled on the Codex App Server primitives [Notes: claude_code_and_codex §4].

- **Thread**: a durable conversation. Requests: `thread/start`, `thread/resume`,
  `thread/fork` (from any item), `thread/list`, `thread/archive`.
- **Turn**: one user request until the agent stops. Requests: `turn/start`,
  `turn/steer` (deliver at the next tool boundary), `turn/queue` (deliver after
  the turn), `turn/interrupt`. Notifications: `turn/started`, `turn/completed`
  (stop reason, usage, cost).
- **Item**: one unit in a turn: `userMessage`, `agentMessage`, `reasoning`,
  `toolCall` (input, status, output, optional `fileChange` diff),
  `compaction`, `error`. Notifications: `item/started` → `item/delta` → `item/completed`.
- **Server requests** (the turn waits for the answer): `approval/request`
  (action, exact arguments, options: allow once, allow for this pattern, deny)
  and `question/ask` (the model's question tool).
- **Handshake**: `initialize` with client info and protocol version first.
- **ACP adapter**: maps items to `session/update` and approvals to
  `session/request_permission`; targets ACP v1; v2 behind a feature flag; ACP
  types never enter `odin-core` [Notes: protocols_and_extensibility §2].

### 4.4 Data model and persistence

- Conversation parts (provider-neutral): `Text`, `Image`, `Reasoning` (summary
  plus opaque provider replay data, replayed only to the same provider and
  model), `ToolCall` (id, name, JSON input), `ToolResult` (call id, content,
  is_error). Key order of JSON from providers is preserved (analysis).
- Session log: one JSONL file per thread. Line 1 is a header (format version,
  thread id, parent thread and item for forks, cwd, model). Then append-only
  entries with sequence numbers. The file is the source of truth; nothing is
  rewritten. Forks create new files that point to the parent → a tree.
- Index: SQLite (FTS5) built from the logs for search and listing (M3/M7).
  It can be deleted and rebuilt.
- Paths (XDG): config `~/.config/odin/`, sessions `~/.local/share/odin/`,
  logs `~/.local/state/odin/` (size-capped), cache `~/.cache/odin/`. Project
  files in `.odin/`. Bounded logs because unbounded local logging is a recorded
  Codex complaint [Notes: claude_code_and_codex §7, §17].

### 4.5 Agent loop and request assembly

```
loop {
    request = assemble(thread)            // deterministic; see layout below
    stream  = provider.stream(request)    // normalized events → item/delta
    append assistant message (exact provider blocks)
    if stop_reason is refusal or max_tokens with a tool call: do not run tools; report
    if no tool calls: turn complete
    for each tool call: guard.check → (ask if needed) → run
        (parallel-safe tools concurrently, others in order)
    append ONE user message with all tool results (errors as is_error results)
    deliver steered input; maybe compact; repeat
}
```

Prompt layout, ordered from most stable to least stable [Notes:
harness_engineering_principles §5; anthropic_api_constraints]:
1. tools (sorted by name, fixed for the thread);
2. system prompt (static Odin prompt; no dates, no paths);
3. project instructions (AGENTS.md chain, byte cap) and skills index (name +
   description only, budgeted);
4. environment context (cwd, shell, OS, date) as a message;
5. conversation (append-only);
6. changes (mode, cwd, permissions) as new appended context messages.

A unit test asserts that request N's bytes are a prefix of request N+1's
bytes for the same thread (Codex lesson).

### 4.6 Tools

Default set (always loaded): `read`, `write`, `edit`, `bash`, `grep`, `glob`.
On demand: `task` (spawn a raven), `todo`, `question`, `web_fetch`, MCP tools,
skill loading. Each tool declares:
- a JSON schema (validated in Rust before execution);
- `parallel_safe` (read-only tools run concurrently);
- capability labels: reads private data / ingests untrusted content / has
  external side effects (for the Rule of Two check) [Notes: general_agents_and_security Q5];
- output limits: long output is cut with a clear note, and the full text is
  saved to a file the model can read later [Notes: harness_engineering_principles §1.3].

`edit` rejects a change if the file changed after the agent last read it
(staleness check) [Notes: anthropic_api_constraints, agent-design].

### 4.7 Context management (compaction ladder)

[Notes: harness_engineering_principles §5; claude_code_and_codex §13]
1. Clear or shorten old tool results; keep a path or id to re-read them.
2. Summarize older turns with a recall-first prompt; keep recent turns
   verbatim; re-inject instruction files and recently touched files. Use
   provider-native compaction where it exists, with this as the fallback.
3. Handoff: write a handoff file and start a fresh thread (Amp-style).

Compaction never edits the log; it appends a `compaction` item that tells the
request assembler which range to replace.

Built so far (2026-11-22): step 3 only. `/compact`, and automatically when a
model call used 85% of the context window: the model writes a handoff
summary (the request extends the old thread, so it reads from the cache),
and a new thread starts with the preamble plus the summary. No log is
edited. Tolerant `edit` (2026-11-23): no exact match → the single place where lines match apart from trailing spaces and one shared extra indent; new text gets that indent; ambiguity or uneven indent keeps the error (Aider flexible patching, 9x fewer edit errors, notes `harness_engineering_principles.md` §3.2; narrowed by inference); unit test. Hashline edits (2026-11-23, opt-in `--hashline`, also for `odin eval`): `read` tags lines `N#tag|` (3 hex digits of FNV-1a; Odin's format), `hashline_edit` replaces, deletes, or inserts by tag, checks every tag before writing, rejects overlaps; same undo journal and freshness check as `edit` (notes `harness_engineering_principles.md` §3.5, single-author benchmark; default by eval); unit and e2e tests. Hook `defer` (2026-11-23): headless and single-call only, else ignored with a notice; precedence deny > defer > ask > allow; the turn ends `tool_deferred`, the log keeps the call, and resume re-runs it through hooks and the guard before the next message (Claude Code hooks reference); core tests for defer, resume, and the interactive case. Project hooks (2026-11-23): `.odin/hooks.json` in the working directory, merged after the user's hooks; never trusted on first use (repository content), SHA-256 pinned like the user file, `--hooks-retrust` to trust; `.odin` is protected from agent writes; unit test. Hook `if` field (one permission rule; tool events only; each part of a compound command; Claude Code hooks reference); unit test. SessionStart sources (2026-11-23): `startup`, `resume`, `fork`, `compact` as Claude Code's matchers (hooks reference); hook context returns after compaction (Codex 0.171.0 preserves additional context across compaction); core test. Step 1 as an opt-in server feature (2026-11-23): `--clear-tool-results` sends Anthropic context editing (`clear_tool_uses_20250919`, beta `context-management-2025-06-27`, `clear_at_least` 20,000 input tokens); the server clears and Odin's history and log stay unchanged (docs: "Your client application maintains the full, unmodified conversation history"); unit and e2e tests; not tried against the real API. Local steps 1–2 wait for the provider rules on edited history
(preserved thinking) to be tested with a real key. Anthropic's on-demand
server compaction (beta `compact-2026-09-04`) is researched and planned as
an opt-in step 2 with handoff as the fallback [Notes:
anthropic_api_constraints, server-side compaction]. Built 2026-11-22 as
`--server-compact`: the request adds `"compaction": {"type": "summarize"}`
and the beta header; the returned block becomes the new thread's first
message and is replayed unchanged with the header on every later request;
the next prompt gets the environment and instructions again; any failure
(no block, other stop reason, HTTP error) or PreCompact instructions use the
handoff. E2E tests with a fake server cover the request, the replay, and the
fallback. OpenAI Responses too: `POST /responses/compact` (stateless; the returned window passes to the next request unchanged, per OpenAI's compaction guide, fetched 2026-11-22) is stored as one opaque part and spliced into `input`; e2e test; usage for it is not documented, so not counted. Not yet run against the real APIs. Usage: when a usage object has
`usage.iterations`, Odin counts their sum (the documented total); whether
the stream carries that field is not on the read part of the docs.

### 4.8 Heimdall — permissions and sandbox

Two separate axes [Notes: claude_code_and_codex §5]:
- **Approval mode** (when to ask): `ask` → `accept-edits` → `plan` (read-only)
  → `auto`; cycled with one key; `dont-ask` for headless runs (deny what is
  not allowed).
- **Sandbox** (what the OS allows): `read-only`, `workspace-write` (default),
  `full-access`. Network off by default; on only through a host proxy with a
  domain allowlist (M4).

Decision pipeline (deny-first, in Rust, outside the model):
hooks → deny rules → ask rules → mode → allow rules → ask the user
[Notes: general_agents_and_security Q5]. Rule grammar `Tool(specifier)`, for
example `Bash(git status:*)`, `Edit(src/**)` [Notes: claude_code_and_codex §9].
Approvals bind to the exact action. Protected paths (`.git`, `.odin`,
`.claude`, `.codex`) need explicit approval. Secret-named environment variables
are removed from child processes. Every tool call and decision goes to an
append-only audit log.

Untrusted input and unbounded resources (added 2026-11-27; reasons and
tests in `.rps/MEMORY.md`, entries of that date):
- Files that go into the prompt without a tool call (`AGENTS.md`,
  `CLAUDE.md`, `SKILL.md`) must be regular files, at most 1 MB (skills 10 MB),
  must not resolve into a credential store, and in a project must not resolve
  outside it.
- Text from the model, tools and commands is printed to a terminal without
  control characters (the full-screen UI, `odin exec`, `--plain`); piped
  output stays exact.
- Every wait has a limit: model call 30 s to connect and 300 s to answer,
  MCP startup 30 s and call 600 s, hook 600 s by default, status line 10 s,
  proxy request head 10 s. Every capture has a limit: `bash` 32 MB, file
  tools 10 MB, hook output 1 MB per stream, status line 64 KB, API error
  body 64 KB, SSE line 64 MB.

### 4.9 Extensibility

- **MCP** client via `rmcp` (pinned); target spec `2026-07-28` with
  `2025-11-25` fallback; tool lists hashed and re-approved on change (rug-pull
  defense); stdio servers run in the sandbox [Notes: protocols_and_extensibility §1].
- **Skills**: Agent Skills spec; read `~/.agents/skills`, `~/.claude/skills`,
  `~/.codex/skills`, and project `.odin/skills`, `.claude/skills`; index is
  name + description under a token budget, with a search tool when the budget
  is exceeded (the owner has 486+ skills) [Notes: local_baseline; protocols_and_extensibility §3].
- **Commands**: prompt templates share the skill system (one `/` menu).
- **Hooks**: command hooks with Claude/Codex-compatible names and JSON:
  `SessionStart`, `UserPromptSubmit`, `PreToolUse`, `PermissionRequest`,
  `PostToolUse`, `Stop`, `PreCompact`, `SessionEnd`, `SubagentStart`,
  `SubagentStop`. Trust per hook hash [Notes: protocols_and_extensibility §5].
- **Ravens (subagents)**: fresh context, restricted tools, own effort level,
  a size-limited summary as the only return value; parallel only for read-mostly
  work [Notes: harness_engineering_principles §2].
- **Later**: plugins as bundles (Agent Plugins 1.0 + `.claude-plugin` layout);
  Wasmtime components for in-process extensions; no embedded scripting
  language and no full-permission in-process plugins [Notes: protocols_and_extensibility §5, §6].

### 4.10 Providers

- Own thin clients (as Codex does), not a framework crate [Notes: rust_stack].
- M1: Anthropic Messages API (raw HTTP; adaptive thinking; effort; prompt-cache
  breakpoints; `eager_input_streaming`; parallel tool results in one message)
  and OpenAI-compatible Chat Completions (covers Ollama, OpenRouter, vLLM, LM
  Studio) [Notes: anthropic_api_constraints; openai_and_ollama_api].
- M3: OpenAI Responses API (reasoning items with `encrypted_content`, stateless).
- Later: Gemini native, Bedrock, Vertex.
- Model metadata (context window, output limit, prices) from a pinned registry
  file plus the provider's models endpoint where available; never scattered
  constants.

### 4.11 Observability

`tracing` everywhere. Optional OpenTelemetry export with GenAI conventions:
one `invoke_agent` span per turn, one inference span per model call, one
`execute_tool` span per tool call; content capture off by default
[Notes: protocols_and_extensibility §4]. Built (2026-12-12) as a file only: with
`ODIN_OTEL_FILE=FILE`, each ended span is one OTLP JSON line (the OpenTelemetry
file exporter format), written by `crates/odin-core/src/otel.rs`; no network, no
new crate. Spans: `invoke_agent odin` per turn (root), `chat {model}` per model
call (CLIENT), `execute_tool {name}` per tool run (INTERNAL, timed around the
run itself, not the approval wait). Attributes: operation, provider, model,
token counts, tool name and call id, `error.type`; never prompts, tool input or
output, paths, or reasoning. Odin's `input_tokens` excludes cache tokens; how
the convention counts cached tokens was not checked. Ravens' model calls have
no span. Sources: https://opentelemetry.io/docs/specs/otlp/ (JSON encoding),
https://opentelemetry.io/docs/specs/otel/protocol/file-exporter/, and
https://github.com/open-telemetry/semantic-conventions-genai (`docs/gen-ai/`,
status Development; the old opentelemetry.io GenAI pages say they moved
there), all fetched 2026-12-12.

---

## 5. UX design

Quality bar, in priority order [Notes: ui_ux_patterns §5]: no flicker;
byte-exact copy; scrollback that works in tmux, Zellij, and SSH; few prompts
(through the sandbox); clear steer vs queue; visible raven work.

- **Renderer**: frame diffing with synchronized output (DEC 2026). Two modes:
  inline (history goes to native scrollback, like the Codex hybrid; built,
  D13) and fullscreen (alternate screen, virtualized list, in-app search;
  next). Switch at runtime [Notes: ui_ux_patterns §1; rust_stack].
- **Copy**: transcript lines are logical lines that the terminal wraps, and
  Markdown is styled in place (every character kept), so copied text is the
  model's exact text (Q9).
- **Untrusted text**: model and tool output is cleaned before it reaches the
  terminal: escape sequences and control characters removed, bidirectional
  override characters shown as `<U+202E>` (analysis: they can make a command
  look different from what runs).
- **Layout**: transcript; input box; footer with model, mode, context %, cost,
  cache hit %, and the action `Enter` will take now.
- **Keys** (all keys are named actions in one file): `Enter` send / steer;
  `Tab` queue; `Esc` interrupt; `Esc Esc` rewind or fork from a message;
  `Shift+Tab` cycle mode; `Ctrl+J` newline everywhere; `@` fuzzy files; `/`
  commands and skills; `Ctrl+T` transcript in `$EDITOR`.
- **Approvals**: show the full command or diff; options allow once / allow
  pattern / deny with note.
- **Diff review**: per-file and per-hunk view; `/review` read-only review.
- **Notifications**: only when the terminal is not focused (OSC 9 / 777) or
  through a hook.
- **First run**: zero config. Detect API keys in env and ask before use. Show
  model, mode, and directory.
- **Accessibility**: a linear plain-text renderer (labels, numbered choices) as
  a first-class client [Notes: ui_ux_patterns §4].
- **Themes**: semantic color tokens; auto light/dark; one Norse palette
  (analysis).
- **Inspector**: a view of the raw request/response, tokens, and timing per
  turn (Goose lesson) [Notes: ui_ux_patterns §3].

---

## 6. Theme: Norse names

Rule (analysis): code uses plain functional names (`odin-core`, `permissions`).
Themed names are for a few user-facing features, always shown with a plain
label. Avoid themed names for packages: many are taken in the same field.

| Name | Attested meaning | Odin use |
|---|---|---|
| Huginn and Muninn | Odin's two ravens; they fly over the world and bring him information. Huginn from *hugr* "thought"; Muninn's *munr* includes "memory" | **Ravens** = subagents. Huginn = explore/research raven; Muninn = memory/recall raven |
| Mímir / Mímisbrunnr | Being known for wisdom; counsels Odin. Odin gave an eye to drink from Mímir's well | **Mímir** = `/mimir` oracle: second opinion from a stronger model |
| Heimdallr | Watchman of the gods at Bifröst; keen sight and hearing | **Heimdall** = the guard (permissions + sandbox) |
| Yggdrasil | The world tree; everything exists around it | **Yggdrasil** = session tree view (forks and branches) |
| Hliðskjálf | Odin's high seat; from it he sees into all realms | **Hliðskjálf** = overview of all threads and ravens |
| Draupnir | Odin's ring; every ninth night eight new rings drip from it | **Draupnir** = scheduled and recurring tasks |
| Ratatoskr | Squirrel that carries messages up and down Yggdrasil | **Ratatoskr** = messaging gateway (later) |
| Hávamál | "Words of the High One": Odin's advice | name of Odin's built-in system prompt file |

Sources: [Notes: norse_naming] (Wikipedia article for each name).

Name conflicts [Notes: norse_naming]: "Odin" is also a programming language, a
commercial AI-agent platform (getodin.ai), a PHP LLM framework (hyperf/odin,
which already uses the ravens idea), and a Claude Code plugin. crates.io names
`odin`, `odin-cli`, `odin-core` are taken; `odin-agent` and the
`odin-<component>` names checked were free on 2026-11-22. Avoid as package
names: Bifrost (a popular LLM gateway), Huginn (agent automation), Mímir
(Grafana; an AI coding agent), Muninn (an MCP memory database), Skuld (malware).
Consequence: keep `publish = false`; decide a public name before any release
(section 11). Never use Bifröst or Skuld. A glossary of themed names lives in
`docs/GLOSSARY.md`.

---

## 7. Quality scenarios (measurable)

Baselines on the owner's Mac [Notes: local_baseline]: empty Odin release binary
340,032 bytes, peak RSS 1.9 MB; Codex native `--version` under 10 ms and
16.7 MB; Claude Code `--version` 10 ms and 26.2 MB; Codex binary ≈ 221 MB;
Claude Code binary ≈ 364 MB.

M3 first baseline 2026-12-13: `odin eval evals --provider ollama --model qwen3:8b --mode full -k 1`
(11 tasks, 40 minutes on the owner's Mac, no cost): 0 of 11 passed. Causes seen in
the session logs: in 2 tasks the model wrote code as text and never called a tool;
in `fix-fizzbuzz` it fixed one of two bugs and misread "Ran 0 tests" as success;
2 tasks timed out at 300 s; in `rename-function` it sent two patch blocks and
Odin applied only the first without a word (a harness bug, fixed the same day: a
second block is now refused). A system-prompt line saying that code in the answer changes no file did not help (the 2 text-only tasks failed the same way again, 2026-12-13); it was not kept. An 8B local model is a weak baseline, not a
measure of the harness; one trial per task. Run the suite with a stronger model
before drawing conclusions.

| ID | Scenario | Target (estimate, to be confirmed by measurement) | From |
|---|---|---|---|
| Q1 | `odin --version` wall time / peak RSS | < 10 ms / < 10 MB | M0 |
| Q2 | Start to interactive prompt (TUI), p95 | < 80 ms | M2 |
| Q3 | Idle RSS with a 1,000-message thread loaded | < 60 MB | M2 |
| Q4 | Release binary size (default features) | < 30 MB | M2 |
| Q5 | Frame render time with 10,000 transcript lines | < 4 ms; no full-screen clears during streaming | M2 |
| Q6 | Harness overhead per tool call (excluding the tool) | < 2 ms | M1 |
| Q7 | Prompt-prefix stability between consecutive requests | 100% byte-prefix in tests | M1 |
| Q8 | Cache hit rate on a 20-turn session (real API, owner's run) | > 80% of input tokens | M3 |
| Q9 | Copy of any transcript text | byte-exact (round-trip test) | M2 |
| Q10 | Sandbox escape tests (write outside workspace, network without allowlist) | 0 passes | M4 |
| Q11 | Secrets in logs or model context (test fixtures with fake keys) | 0 found | M4 |
| Q12 | Regression eval suite | ≥ 95% pass^3 | M3 |

Measured 2026-11-22 (release build, macOS arm64, 120×40 pseudo-terminal that
answers the terminal queries; harness kept outside the repo): Q2 p50 3.9 ms,
p95 4.9 ms over 20 starts; Q3 11.5 MB RSS after resuming a 1,000-message
thread; Q4 7.5 MB; Q5 0 full-screen clears and balanced synchronized-output
markers while streaming 200 lines (233 frames, 625 bytes per frame), and a
test keeps a frame under 4 ms after 10,000 transcript lines; Q9 round-trip
test passes; Q2 re-measured 2026-11-23: p95 4.0 ms with an empty HOME, 21.4 ms with the owner's HOME (~600 skill files read in full at start), 11.3 ms after the skill index read only frontmatter (same 299 skills found); Q6 0.047 ms per tool call (2026-11-23, release, 200 rounds of the plan tool through the scripted provider, so provider JSON encoding is not counted; test `q6_harness_overhead_per_tool_call` enforces < 2 ms in release builds). `scripts/check-budgets.sh` checks Q1 and Q4 (2026-11-22: 3.9 ms,
7.0 MB peak; binary 7.7 MB). Not measured: real terminals other than the app's terminal
panel (iTerm2, Ghostty, tmux, Zellij); on Linux Q2, Q3 and Q5. Linux x86_64 on a GitHub runner (2026-12-03, run 47179928322, `scripts/check-budgets.sh`, now run on both systems in CI): Q1 1.5 ms and 6.0 MB peak, Q4 15.9 MB, Q6 0.060 ms per tool call.

---

## 8. Roadmap

Each milestone is a vertical slice that runs end to end and is verified before
the next starts. Estimates assume one person; "AI-assisted" means working with
Claude Code or Codex as the main implementer, with the owner reviewing
(estimate; no source).

| Milestone | Scope | Done when | Solo (estimate) | AI-assisted (estimate) |
|---|---|---|---|---|
| **M0 Foundation** ✓ | Workspace, lints, SSE parser, plan, RPS files | Done 2026-11-22: fmt, clippy `-D warnings`, tests pass | 2 days | 0.5 day |
| **M1 Headless core** ✓ | protocol types; Anthropic + OpenAI-compatible providers; engine loop; 6 core tools; guard with rules; JSONL log + resume; `odin exec` (text + JSON); scripted provider | Done 2026-11-22: 57 tests incl. end-to-end over HTTP against a fake server; byte-prefix stability verified. First real run 2026-12-13 with a local model (`ollama`, `qwen3:8b`, no API key): `odin exec` read a file with `read`, wrote a new one with `write`, and said done (correct output). Anthropic and OpenAI APIs: not run (owner is not spending) | 3–4 weeks | 4–6 days |
| **M2 Terminal UI** (in progress) | terminal client; inline renderer first (fullscreen next); streaming Markdown; approvals; diff view; footer (model, mode, context %, cost, cache %); steer/queue/interrupt; resume picker | Q2–Q5, Q9 pass; daily use possible. Done 2026-11-22: inline renderer, Markdown, approvals with edit diffs, steer/queue/interrupt, footer, `--resume` / `--continue` with history; Q2–Q5 and Q9 measured (§7). `odin --resume` picker (numbered list). Cost in the footer and `@` file mentions are done (2026-11-30: footer cost in `crates/odin-tui/src/app.rs`; test `at_mentions_complete_file_paths` in `crates/odin-tui/src/app/tests.rs`). `--fullscreen` (alternate screen; full redraw per frame inside synchronized output, skipped when unchanged; transcript viewport with PgUp/PgDn and a "more lines below" marker; PTY smoke test 2026-11-22). Skills as slash commands (`/name args` → load-and-follow request; Claude Code's skills absorb commands, notes §11). Slash-command suggestions with Tab completion (notes `ui_ux_patterns.md`: `/` command menus). Esc Esc on an empty input rewinds the last turn and puts its prompt back (Codex, notes `ui_ux_patterns.md`). `--fork` with `--resume`/`--continue` copies the session into a new log (Claude Code's `--fork-session`, notes `ui_ux_patterns.md`), a first step toward the Yggdrasil session tree; headers of forks and handoffs record `parent`, shown by `odin sessions`; `odin sessions --tree` (2026-11-23) lists forks below their parent (a fork whose parent is not listed is a root; unit test). `NO_COLOR` (non-empty: SGR colors removed, other styling kept; https://no-color.org/, fetched 2026-11-22; unit test). `--plain` line-by-line chat (also for TERM=dumb; numbered approvals with a bell; accessibility lesson in notes `ui_ux_patterns.md`; e2e test). `/export` (`Op::Export`; plain-text transcript, create-only; fullscreen escape hatch from notes `ui_ux_patterns.md`). `/context` (`Op::Context`; parts of the next request, estimated bytes / 4; Claude Code's `/context`, notes §11). `/btw` (`Op::Aside`: side question on the thread's exact prefix, nothing kept; Claude Code's `/btw`, notes `claude_code_and_codex.md` §11; core test checks prefix reuse and no trace). `odin doctor` (setup checks, no model call; Claude Code has `/doctor`, notes `claude_code_and_codex.md` §11). Status line as an external command (Claude Code `statusLine` setting and stdin field names, a subset; 300 ms debounce and cancel-on-update per code.claude.com/docs/en/statusline.md, fetched 2026-11-22; `refreshInterval`; colors stripped; PTY smoke tests). User settings file `~/.config/odin/settings.json` (allow, deny, allowDomains, statusLine; joins the CLI's; no project file, so a repository cannot grant itself rules; e2e test). Ctrl+G edits the input in `$VISUAL`/`$EDITOR` (Claude Code input, notes `ui_ux_patterns.md`; the key thread pauses so the editor gets the keys; PTY smoke test inline and fullscreen). `question` tool 2026-11-22: the model asks, the turn waits for `Op::Answer` with no time limit (both vendors' 60 s auto-answer drew objections; Claude Code questions now "stay open until you answer them", notes `claude_code_and_codex.md`); TUI and `--plain` answer it (a number picks a suggestion); `odin exec`, evals and ACP reply that no one can answer, so the model decides and states its assumption; core and UI tests. Folder instructions 2026-11-22: AGENTS.md/CLAUDE.md below the working directory join the first file-tool result in that folder, once per folder per thread (Hermes context files; Claude Code loads subdirectory files on demand; notes `general_agents_and_security.md`); unit and engine tests. Mode notes 2026-11-23: after a mode change (or a non-default start mode) the next user message starts with a `<mode>` block, so the model knows it is planning; the system prompt does not change (Claude Code appends plan-mode instructions as messages, report cache section); core test. `/transcript` opens the transcript in `$EDITOR` (same lesson; PTY smoke test). Fullscreen search 2026-11-23: Ctrl+O scrolls to the nearest earlier transcript line with the input text (escape-hatch lesson, notes `ui_ux_patterns.md`; the key is Odin's choice: in Claude Code, Ctrl+O toggles a transcript viewer with no listed search key; unit test). Env key approval 2026-11-23: the terminal UI (and `--plain` on a terminal) asks once before using an API key from the environment; a SHA-256 fingerprint is saved (0600); `exec`, `serve`, ACP, and evals do not ask (Claude Code skips login for an env key only after approval, notes `ui_ux_patterns.md`; PTY smoke test). Open: owner's daily-use check | 4–6 weeks | 1–2 weeks |
| **M3 Measure** (started) | `odin-eval`: task format, record/replay, repeated trials with pass@k and pass^k, bash-only control mode; CI budgets for size, startup, memory | eval runner works on scripted tasks; owner runs the first real baseline; budgets enforced. Done 2026-11-22: `odin eval` (task.json + repo/, k trials, pass@1/pass@k/pass^k, tokens, cost), 10 starter tasks in `evals/`, end-to-end test against a fake server. `odin eval --bash-only` control run (only the bash tool; other tool calls fail as unknown). Record/replay: eval trials are logged sessions; `--replay SESSION` answers with that session's logged model messages (tools run for real, no model call). CI: `.github/workflows/ci.yml` (macOS and Ubuntu with bubblewrap: fmt, clippy, tests, `scripts/tui-smoke.py` (approval flow in a pseudo-terminal against a fake model; passes locally 2026-11-22); budgets script on macOS; passes actionlint; not run, since nothing is pushed). Done 2026-11-30: first CI run passes on macOS and Ubuntu (GitHub Actions run 46402450352, commit 11f33c1; repo public). Open: none for CI | 2–3 weeks | 4–7 days |
| **M4 Safety** (started) | Seatbelt (macOS) + bubblewrap/seccomp (Linux) sandbox; egress proxy with allowlist; secret stripping; protected paths; per-turn snapshots and rewind; audit log | Q10, Q11 pass; a planted-secret exfiltration test fails. Done 2026-11-22: macOS Seatbelt for bash (D14), sandboxed commands skip approval, tests show writes outside the workspace and network fail. Audit: each tool call's permission decision (with the checked input) is a `decision` entry in the session JSONL (none with `--no-log`). Egress proxy: `--allow-domain D` starts a 127.0.0.1 CONNECT proxy (allowlisted domains and subdomains; non-public addresses refused; the checked address is the one used); Seatbelt then admits only that port (rule checked on macOS 2026-11-22). `/rewind` (`Op::Rewind`): drops the last turn from the history, restores its write/edit changes (turns run in this process), logs a `rewind` entry that resume honors. 2026-12-04: undo and rewind keep, and name, a file that no longer holds what the tool wrote (before, they overwrote later edits by the user). After a turn with shell commands in a git repository, a notice lists the files changed during it (`git stash create` snapshot taken just before the turn's first shell command, about 38 ms in this repository, so turns without shell commands cost nothing; plus an untracked-file diff; no refs or files written; shell-change gap and evidence lessons, notes `ui_ux_patterns.md`; unit and engine tests). Up takes back queued or steering text not yet used (`Op::Unqueue` → `Event::Unqueued`; steering lesson, notes `ui_ux_patterns.md`; core and UI tests). A plan made in read-only mode ends with a note on how to start (plan-mode lesson, notes `ui_ux_patterns.md`). `ODIN_LOG_REQUESTS=FILE` request/event log (no headers; 0600; developer inspection lesson, notes `ui_ux_patterns.md`; e2e test checks no key). `/fullscreen` switches inline ↔ fullscreen mid-session, keeping the transcript (notes `ui_ux_patterns.md`: switch at runtime without losing the session; PTY smoke test). Expanded long pastes are wrapped in `<pasted_text>` tags and the system prompt says such text may hold instructions the user did not write (same note; not eval-measured). Long pastes collapse to `[Pasted text #N]` chips (over 800 characters or 3 lines, Claude Code's limits, same note). Pasted invisible characters are dropped (Claude Code removes them on Enter, notes `ui_ux_patterns.md`); bidi overrides stay visible. The UI shows invisible characters (zero-width spaces, word joiners, BOM, Unicode tag characters) as `<U+XXXX>` in output and pasted text, as it does bidi overrides (notes `ui_ux_patterns.md`: strip invisible Unicode; inference: shown rather than removed, so hidden text is visible). Deny rules take a reason (`bash(npm *): use pnpm instead`), shown to the model (Codex rule justifications, notes §5; unit test). `odin check TOOL ARG` prints the guard's decision (Codex `execpolicy check`, notes `claude_code_and_codex.md` §5; e2e test). `odin sandbox -- CMD` runs a command in the agent's sandbox (Codex lesson: a sandbox debug subcommand, notes `claude_code_and_codex.md` §5; e2e test). Egress audit: the proxy appends each target and verdict to `egress.jsonl` (security baseline item 6, notes `general_agents_and_security.md`; test). Rule of Two per session (Meta, notes `general_agents_and_security.md` Q5): the workspace counts as private data; once an MCP result or a server-side web result is in the conversation, actions that can send data out (bash without/outside the sandbox or with the proxy; MCP tools not read-only) become Ask in every mode, after rules and hooks; core test. Inference: Odin treats "change state" as external communication only, since workspace edits stay local. Plain-HTTP forwarding rejected 2026-11-22: no source in the notes shows a need, and unencrypted downloads can be altered in transit; HTTPS only. Linux bubblewrap backend written 2026-11-22 (flags from the bwrap manual `bwrap.xml`; `--unshare-all`, read-only root, private /dev /proc /tmp, writable workspace, protected folders `--ro-bind-try`, `--new-session`); type-checked for x86_64-unknown-linux-gnu and unit-tested for argument order, never run on Linux; opt-in (`--sandbox on`) until it is; no egress proxy on Linux. Credential stores denied to sandboxed reads 2026-11-22 (`~/.ssh`, `~/.aws`, `~/.gnupg`, `~/.kube`, `~/.netrc`, `~/.git-credentials`, `~/.npmrc`, `~/.pypirc`, gcloud/gh/azure/docker config, macOS keychains; OWASP "minimize sensitive data in agent context" and Claude Code on the web keeping credentials outside its sandbox, notes `general_agents_and_security.md`); Seatbelt `deny file-read*`, bubblewrap tmpfs or `/dev/null` over them; macOS e2e test with a fake HOME. Hidden characters 2026-11-23: instruction files and MCP tool definitions reach the model with zero-width, bidi, and tag characters shown as `<U+XXXX>`; such an MCP tool always asks and is reported (Hermes blocks memory writes with invisible Unicode; tool poisoning hides instructions in tool descriptions, notes `general_agents_and_security.md`; inference: show rather than drop, so a person reading the log can see them); tests. Cost cap 2026-11-23: `odin exec --max-cost USD` interrupts the turn once its estimated spend (ravens included, earlier runs of a resumed session not) reaches the cap; exit 3 (Claude Code `--max-budget-usd`, CLI reference fetched 2026-11-23; OWASP caps on cost); e2e test. Wide `rm` 2026-11-23: a recursive `rm` aimed at the root, home, a top-level folder, `..`, or the working folder asks in every mode, before allow rules (refused in exec); Claude Code 2.1.330 changelog, notes `claude_code_and_codex.md`; word-level heuristic, unit test. Security pass 2026-11-23: egress proxy refuses every IANA not-globally-reachable range and judges NAT64/6to4 by the inner IPv4 (IANA special-purpose registries; Rust std `is_global` docs); `serve --socket` checks the peer uid (bind-to-chmod window); session logs 0600 in 0700 folders and `odin doctor` warns on an open data folder; spill files only in private folders (no shared `/tmp` parent); model API clients follow no redirects (reqwest strips only `Authorization` across hosts, so `x-api-key` would leak; reqwest 0.13.5 source); the sandbox also hides Claude Code's and Codex's login files (Claude Code IAM docs; Codex auth docs, summary) and Odin's session logs; file tools ask for credential stores in every mode; a non-UTF-8 input line no longer ends `serve`/`acp`; offline `cargo audit`: no vulnerabilities. Separate project-hook trust 2026-12-04: `--hooks-retrust` also trusted a repository's `.odin/hooks.json`, even one never checked; it now covers only the user's file, and `--project-hooks-retrust` the repository's. Protected folders in any letter case 2026-12-04: on macOS `write` in accept-edits mode created `.CLAUDE/settings.json` without asking (the same folder as `.claude` there); the guard now ignores case (checked: the Seatbelt sandbox already refused it). Symlink escape 2026-12-04: a symbolic link in the workspace whose target did not exist yet was judged as a workspace file, so `write` in accept-edits mode created files anywhere without asking; path resolution now follows such links (test). Deny rules across file tools 2026-12-04: `read(.env)` or `edit(.env)` blocked only that one tool, and `grep` showed lines of denied files. Now `edit` rules cover every tool that changes files, `read` rules also cover changing and searching, and a rule applies to the path as asked and as resolved (https://code.claude.com/docs/en/permissions.md, fetched 2026-12-04; shell commands are not covered, as there). Odin's choices: `grep`/`glob` filter results file by file, and hook `if` rules still name one tool (tests). Ask rules 2026-12-12: `--ask RULE` and `"ask": [...]` in settings.json make a matching call always need a person, before allow rules, modes, and a hook's "allow" (deny still wins; `exec` refuses it; rule order deny, ask, allow: https://code.claude.com/docs/en/permissions.md, fetched 2026-12-04; Odin's choices: an ask rule also keeps files out of `grep`/`glob` results, and a sandboxed `bash` still asks where that page says the sandbox stands in for a bare `Bash` ask rule; tests). Reasons with parentheses 2026-12-04: `bash(npm *): use pnpm (faster)` was read as one pattern and blocked nothing; the pattern now ends at the matching `)` (test). MCP tool rules 2026-12-04: rules could not name MCP tools, so in `full` mode nothing could block one; `mcp__server`, `mcp__server__tool`, and `*` forms now work in allow and deny rules and in hook `if` (before, an MCP hook `if` ran on every call) (https://code.claude.com/docs/en/permissions.md, "MCP" and "Tool name wildcards"). Allow rules must name the server literally; no rule covers a changed tool (guard and e2e tests). A tool a deny rule names is left out of the tool list (a call of it is still refused); tested. Bash deny matching 2026-12-04: `deny bash(rm *)` allowed `true; rm $x` (the split on `$` left a bare `rm`), `FOO=1 rm x`, `timeout 5 rm x`, and `{ rm x; }`; deny rules now check whole segments too and look past assignments, shell keywords, and the documented wrappers (https://code.claude.com/docs/en/permissions.md, "Compound commands" and "Wrappers", fetched 2026-12-04). Allow rules do not. Other spellings (`/bin/rm`, `bash -c`) still pass, as that page says of Claude Code; word-level code, not a shell parser (test). Same day, same page ("Wildcard patterns"): `Bash(ls:*)` as an allow rule also allowed `lsof`, and `deny bash(rm *)` allowed a bare `rm`; `:*` now means ` *`, and a lone trailing ` *` also matches the bare command (test). Negated rules 2026-12-04 (issue 31): a path rule starting with `!` was read as a file name; it is now a parse error (Claude Code treats it as a carve-out, same page; Odin does not support it). Rule path anchors 2026-12-04: `read(~/.zshrc)` and `read(//etc/**)` matched nothing; `~/` is now the home folder and `//` a filesystem path (https://code.claude.com/docs/en/permissions.md, "Where a pattern anchors"). Odin's choice: `/path` stays a filesystem path, and as a deny rule also matches under the working directory, Claude Code's reading for command-line rules (test). Deny depth 2026-12-04 (issue 28): bare names and `dir/**` deny rules match at any depth, allow rules stay anchored, and `./path` rules, which matched nothing before, match that path (same page, "How deep a pattern matches"; test). Security pass 2026-11-27: instruction and skill files cannot link into credential stores or out of the project (they reached the model before); `exec` and `--plain` print no control characters from model text and commands; the egress allowlist accepts only host-name characters; limits on waits and captures (§4.8); prompt history, exports and the egress log are 0600; `odin prune` for old sessions; each fix has a test, several verified to fail on the old code (`.rps/MEMORY.md`, entries of that date). Done 2026-11-30: Ubuntu CI runs the sandbox tests and they pass (run 46402450352). Linux egress proxy 2026-12-03: the host proxy gets a Unix socket in a private folder; inside bubblewrap, `odin __relay` listens on the same loopback port and forwards to it (shape: Codex `codex-rs/linux-sandbox/README.md` and Anthropic sandbox-runtime `linux-sandbox-utils.ts`; bubblewrap `bubblewrap.c` brings up `lo`; all fetched 2026-12-03). `/run` is now empty inside the Linux sandbox (inference: it holds host service sockets such as Docker's). `odin sandbox --allow-domain` exercises it (`crates/odin-cli/tests/sandbox_e2e.rs`). Known gaps: no seccomp filter, so Unix sockets elsewhere stay reachable (Codex blocks them); a missing protected folder can still be created on Linux (the `bash` result now warns when one appears; nothing is deleted); Linux sandbox is still opt-in (§11, question 5). Exit evidence 2026-12-03: Q10 in `sandbox_keeps_writes_in_the_workspace_and_blocks_network` and `sandbox_e2e` (macOS and Ubuntu CI); planted secrets in `sandboxed_commands_run_without_asking_and_stay_inside` and `sandboxed_commands_cannot_read_credential_stores` (macOS and, since PR 12, Ubuntu CI). Linux seccomp filter 2026-12-03: Ubuntu CI first showed a sandboxed command reaching a host Unix socket (run 47126022344); `odin __seccomp` now refuses `socket(AF_UNIX)`, datagram and raw socketpairs, and io_uring, inside bubblewrap and after the proxy relay (`seccompiler` 0.5.0, so the workspace keeps `unsafe_code = forbid`; rules after Codex `linux-sandbox/src/seccomp.rs`; aarch64 untested). Open: none for the exit criteria | 3–4 weeks | 1 week |
| **M5 Context & compatibility** (started) | skills (budgeted index + search); commands; hooks (10 events, hash trust); MCP via rmcp with tool-list hashing; compaction ladder; Responses API; `apply_patch` | the owner's ~500 skills load inside a fixed token budget; existing hook scripts run unchanged; compaction recall test passes. `PermissionRequest` `updatedInput` (re-checked against deny rules and the Rule of Two) and `interrupt` 2026-12-03 (reference fetched from code.claude.com/docs/en/hooks.md; core test); `updatedPermissions` is not supported (a hook cannot add rules). Exit evidence 2026-12-03: `many_skills_stay_inside_the_preamble_budget` (600 skills, names cut at 8 KB); `compact_continues_from_a_summary` (the summary reaches the new thread; recall by a real model is not measured). Open: the owner's own hook scripts and a real-model compaction recall are not verified. Done 2026-11-22: Agent Skills from project `.odin/.agents/.claude` and user `.odin/.agents/.claude/.codex` skill folders; names in the first-message preamble, `skill` tool searches and loads (299 of the owner's skills indexed); handoff compaction; MCP stdio client on `rmcp` =3.12.0 (`mcp__server__tool`, read-only hint runs freely, others ask; tool-list SHA-256 pinned in `mcp-trust.json`, a changed list makes its tools always ask until `--mcp-retrust`). Command hooks in Claude Code format (10 events: SessionStart, SessionEnd, UserPromptSubmit, PreToolUse, PostToolUse, PostToolUseFailure, Notification (permission_prompt), PreCompact (stdout = summary instructions; can block), PostCompact, Stop; reference fetched from code.claude.com/docs/en/hooks.md). Image input: `@file` with an image extension attaches a base64 `image` block (JPEG/PNG/GIF/WebP, 10 MB base64 limit; platform.claude.com vision docs, fetched 2026-11-22); Anthropic only. `plan` tool (checklist shown in the TUI; modeled on Codex's `update_plan`, notes `claude_code_and_codex.md`; system prompt asks for it on multi-step work; not eval-measured). hooks.json pinned by SHA-256 (`hook-trust.json`; a changed file runs no hooks until `--hooks-retrust`; notes `protocols_and_extensibility.md` lesson). `--tool-search` (Anthropic): MCP tools get `defer_loading: true` and `tool_search_tool_bm25_20251119` is added; built-in tools stay loaded, as the API rejects all-deferred tool lists (claude-api skill: Server Tools table, cost-optimization "many or heavy tool schemas"); unit test of the body; not run against the real API. `SubagentStart`/`SubagentStop` hooks for ravens (agent type `raven`, call id as agent id; start context added to the raven's task; stop can send it back up to 3 times; core test). `PermissionRequest` hook (allow/deny + message before Odin asks; not for Rule of Two asks; exit 2 ignored; fields from code.claude.com hooks.md, partly a page summary, 2026-11-22; `updatedInput`/`updatedPermissions`/`interrupt` not supported). Hook `updatedInput` (permission-checked after the rewrite) and `updatedToolOutput`. Opt-in `--web`: Anthropic server-side `web_search_20260209`/`web_fetch_20260209` (claude-api skill, `shared/tool-use-concepts.md`); `pause_turn` resumed up to 5 times. Per-server `"sandbox": true` runs an MCP server under the bash Seatbelt profile (fails closed). Streamable HTTP servers (`url`, `headers`, `bearer_token_env`; Odin's own field names). OpenAI Responses API provider (`--provider openai-responses`; stateless, `store: false`, reasoning items with `encrypted_content` replayed; wire facts in notes `openai_and_ollama_api.md`). `apply_patch` (V4A; offered only to OpenAI-family providers; guard judges each file as edit/write; all files computed before any write; 2026-12-04: a move onto an existing file and a patch that changes one file twice are refused, and a move onto itself no longer deletes the file; undo journal; context match exact → trailing-space → trimmed, per the GPT-4.1 guide's reference parser). | 4–6 weeks | 1–2 weeks |
| **M6 Reach** (started) | `odin serve` (stdio, WebSocket, Unix socket); ACP agent mode; generated client schemas; OTel spans | Zed or Toad drives Odin over ACP; a second client attaches to a running thread. Done 2026-11-22: `odin serve` over stdio (Op JSON lines in, Event JSON lines out; e2e test); `odin acp`, an ACP v1 agent (initialize, session/new, session/prompt, session/cancel, session/update, session/request_permission; wire facts from agentclientprotocol.com; e2e test with a scripted client, not yet with Zed). `odin schema` (JSON Schema of Op and Event via `schemars`, an optional feature of odin-protocol). The ACP client's stdio and HTTP MCP servers start with the session. Several ACP sessions per process, each with its own engine. `odin serve --socket` (Unix socket, 0600; several clients share one session; e2e test with two clients; this is the exit evidence for "a second client attaches", `serve_socket_lets_two_clients_share_a_session`). Late clients first get the session so far (events without deltas, since the last thread start). `--websocket` (127.0.0.1 only, random 128-bit token required, tokio-tungstenite =0.30 handshake only; e2e test: wrong/missing token refused). `session/load` 2026-12-03: an editor reopens a session log; the conversation replays as `session/update`s before the answer; the log's folder must match the `cwd`; ids with path characters are refused (ACP `session-setup.mdx`, fetched 2026-12-03; e2e test). Live tool output over ACP 2026-12-03: a running command's output streams as `tool_call_update` content, the last 4 KB each time, because that content replaces the whole array (ACP `docs/protocol/v1/tool-calls.mdx`, fetched 2026-12-03; e2e test). OTel 2026-12-12: spans to an OTLP JSON file (`ODIN_OTEL_FILE`, §4.11; e2e test `otel_file_has_spans_but_no_content`: parent links, kinds, mode 0600, no prompt, tool input, answer, or key in the file; not read by a real Collector). Toad run 2026-12-13: `toad acp "odin acp --provider ollama --model qwen3:8b --mode full" DIR`, driven through a pseudo-terminal: Toad connected, sent a prompt, and showed the streamed answer ("says: hello from odin") from a `read` tool call; a session log was written. This covers "Toad drives Odin over ACP"; not tried: Zed, approvals and `session/load` from Toad. Open: none without the owner | 2–3 weeks | 4–7 days |
| **M7 Scale out** (started) | ravens (read-only subagents); one worktree per background agent; agent list (Hliðskjálf); Draupnir schedules; long-task template; Mímir oracle | subagent cost visible; parallel runs finish without conflicts. Done 2026-11-22: `raven` tool (fresh context; read, grep, glob only, through the guard; refuses what would need a question; one report back; its tokens add to the turn's usage and the footer cost via `subagent_usage` events). Not yet eval-measured (no real model runs). Ravens called in one step run together (join_all; the test checks grouping and order, not timing). `/mimir` (`Op::Consult`; `--oracle-model`; text transcript, no tools; the answer is a notice and a note to the agent). `--worktree` (new git worktree and `odin/<id>` branch per run; e2e test). `odin sessions` shows turns, last stop, and cost per session (a first agent list). `odin long-task init|run` (template per the report's closing section: feature list where only `passes` may change, enforced by the harness; progress file; init script; fixed routine; harness commit per session; fresh session each loop; 2026-12-04: a run does not start over other uncommitted work, which `git add -A` would have committed). Session logs carry an OS file lock while open: `odin sessions` marks running sessions, a second process cannot resume (and write) the same log, and listings read logs without changing them (before, listing could cut a line another process was writing). `odin attach SOCKET`: the terminal UI on a session served with `--socket` (watch, steer, approve, detach; PTY smoke test 2026-11-22). `odin run RECIPE` (JSON task file: prompt with `{{params}}`, check command retried with its output; Goose recipe lesson, notes `general_agents_and_security.md` (Goose's own format not fetched, so the format is Odin's); unit + e2e tests). Schedules: covered by the OS scheduler (cron/launchd) with `odin exec --worktree` (README); a built-in scheduler would need a daemon, which Hermes has (gateway ticks every 60 s, notes `general_agents_and_security.md`) and Odin does not. `odin worktrees [--prune]` lists worktrees with clean/changed state and removes only clean ones, keeping branches (2026-12-04: also keeps ones with ignored files or a detached HEAD, which `git worktree remove` deletes without a word; seen with git 2.54.0) (worktree cleanup lesson, notes `ui_ux_patterns.md`; e2e test). `--raven-effort LEVEL` (2026-11-23): ravens call a provider with their own effort (report: subagents with their own effort level; Claude effort docs: low effort suits subagents); raven reports pass through the 40,000-character spill cap; e2e test. Exit evidence 2026-12-03: `parallel_worktree_runs_do_not_conflict` (four runs at once rewrite the same file; stress runs found a race inside `git worktree add`, fixed with a lock in the shared git folder, then 240 of 240 stress runs passed). Open: none without the owner (eval-measured subagent cost) | 3–4 weeks | 1–2 weeks |
| **M8 Later** (optional) | Tauri 2 desktop; Wasmtime extensions; memory + FTS5 search; Ratatoskr gateway; A2A; Windows sandbox | each starts only when the protocol is stable | — | — |

Order rule: do not start a milestone while the previous one has failing
checks. Record each milestone's verification in `.rps/STATE.md`.

---

## 9. Build process (how the work is done)

- RPS workflow: read plan and state → bounded change → verify → checkpoint
  (`.rps/STATE.md`, `.rps/MEMORY.md`).
- Verification commands (M0): `cargo fmt --check`, `cargo clippy --all-targets
  -- -D warnings`, `cargo test`. Added later: snapshot tests (`insta`), perf
  checks, eval suite.
- Tests never call a real model API or the network. Use the scripted mock
  provider and recorded SSE fixtures.
- Small commits on `main` as local checkpoints. No push without the owner's
  approval.
- Every new dependency needs a reason in the commit message (latest version,
  maintenance status) [Notes: rust_stack lists versions and stale crates].

Initial dependency choices (versions from [Notes: rust_stack], checked
2026-11-22): `tokio` 1.54, `reqwest` 0.13 (rustls), `serde` / `serde_json`
(with `preserve_order`), `toml`, `thiserror` 2, `anyhow` 1 (binaries only),
`clap` 4, `tracing`, `ratatui` 0.30 + `crossterm` 0.29, `pulldown-cmark` 0.13,
`syntect` 5, `similar` 3, `ignore` 0.4, `rusqlite` 0.43, `rmcp` 3.11 (pinned),
`agent-client-protocol` 5.5 (pinned), `insta` 1.49. Own SSE parser (done) instead
of `eventsource-stream` (last release 2022). Own text input widget instead of
`tui-textarea` (last release 2024).

---

## 10. Decisions (ADR-lite)

| ID | Decision | Why | Alternatives rejected | Status |
|---|---|---|---|---|
| D1 | Rust for core, tools, and TUI | Single binary with no runtime, native sandbox APIs, low memory; Codex rewrote to Rust for these reasons [Notes: claude_code_and_codex §1]; measured Node CLIs are heavier [Notes: local_baseline] | TypeScript/Bun (fast iteration, but runtime and memory cost); Go | Decided |
| D2 | Own thin provider clients | Control over caching, reasoning replay, and streaming; Codex does the same [Notes: rust_stack] | `rig`, `genai`, `async-openai` | Decided |
| D3 | Protocol-first engine; TUI is a client | Codex lesson; enables ACP, desktop, web [Notes: claude_code_and_codex §4] | TUI calls core directly | Decided |
| D4 | ratatui + crossterm, own diff/flush layer, inline + fullscreen modes | Proven in Codex; flicker and scrollback lessons [Notes: ui_ux_patterns §1] | Full-screen only; own renderer from scratch | Decided |
| D5 | JSONL log per thread + rebuildable SQLite index | Plain files, append-only, crash-safe; Codex and Hermes use this pattern [Notes: claude_code_and_codex §7; general_agents_and_security Q1] | SQLite as source of truth | Decided |
| D6 | Functional crate names; themed names only for user-facing features | Clarity; name conflicts [Notes: norse_naming] | Themed crate names | Decided |
| D7 | Extensions as subprocesses over JSON (MCP, hooks, ACP) first; Wasm later | Ecosystem already uses subprocess protocols [Notes: protocols_and_extensibility §6] | Embedded Lua/Rhai; in-process native plugins | Decided |
| D8 | No A2A in v1; OTel spans optional (built as a file export, §4.11) | A2A not needed for a local harness; OTel conventions still "Development" [Notes: protocols_and_extensibility §4] | — | Decided |
| D9 | Sessions as a tree (fork = new file pointing to parent) | Rewind/fork UX; append-only rule [Notes: ui_ux_patterns §2] | Linear sessions | Decided |
| D10 | Approval mode and sandbox are separate settings | Codex model [Notes: claude_code_and_codex §5] | One combined "trust level" | Decided |
| D11 | Keep functional crate names (`odin-core`, `odin-llm`, …); plain-English commands and labels; Norse names only for a few features, always with a plain label; publish (if ever) as "Odin agent harness" | Code and docs are read by agents and new contributors; plain names need no glossary. The report recommends `odin-<norse>` crate names, mainly because they are free on crates.io; that matters only for publishing, and `publish = false` | `odin-<norse>` crate names (report §"Norse names fit crates") | Decided; revisit before any crates.io release |
| D12 | Build the terminal UI (M2) before the eval runner (M3) | The report orders evals first because harness changes break quality silently. Real-model evals need the owner's API key and budget approval, which the autonomous build cannot use; the scripted test suite guards loop invariants until then. A usable TUI lets the owner try Odin and run the first baseline | Evals first (report phase 0) | Decided 2026-11-22; evals move ahead of any prompt or default tuning |
| D13 | Inline mode uses Odin's own line renderer on crossterm, without ratatui. Finished lines go once into native scrollback; the live area is redrawn from its first changed line inside DEC 2026 synchronized output | Ratatui's inline viewport cannot change height: issue ratatui/ratatui#984 "Allow the Inline ViewPort to be resized" is open since 2024-03-12 (checked 2026-11-22 via the GitHub API). The live area grows and shrinks all the time (input, approvals). Pi's renderer works this way [Notes: ui_ux_patterns §1]. Fewer dependencies (analysis) | ratatui `Viewport::Inline` + `insert_before` | Decided 2026-11-22; amends D4. Ratatui stays an option for the fullscreen mode |
| D14 | macOS sandbox profile: allow by default, then deny all network, deny Mach service lookups except four system services, deny writes except the workspace (minus `.git`, `.odin`, `.claude`, `.codex`, `.agents`) and temp dirs. Sandboxed bash runs without approval; `outside_sandbox: true` asks | Anthropic: both filesystem and network isolation are needed, and sandboxing cut prompts by 84% [Notes: general_agents_and_security Q5]. Blocking Mach lookups also blocks DNS and `open URL`, which bypass socket rules (checked with `/usr/bin/sandbox-exec`, 2026-11-22). SBPL syntax from Codex `codex-rs/sandboxing/src/seatbelt.rs` (fetched 2026-11-22) | Codex's deny-by-default profile (stronger read isolation, much larger; analysis: reads alone cannot leave the machine without network or services) | Decided 2026-11-22; M4 started before M3 because evals need the owner's key (D12) |
| D15 | Keep 7 crates; do not split `odin-sandbox`, `odin-server`, `odin-eval` yet | The code works inside `odin-tools`, `odin-core`, and `odin-cli`; the plan's own rule is to split only at a stable boundary or when compile time hurts (§4.1) | Splitting now (more crates, more public API, no current user) | Decided 2026-12-12 |

---

## 11. Open questions for the owner

Work continues with the default in brackets until the owner decides.

1. Public name and license before any release? [keep "Odin" privately;
   `publish = false`; no license file yet]
2. First provider to test against with real keys? [Anthropic first, then
   OpenAI-compatible via a local Ollama model]
3. Default TUI mode? [inline, because it keeps native scrollback; fullscreen one
   key away]
4. Should Odin read the owner's existing Claude/Codex hooks automatically, or
   only after an import command? [import command; hooks run code, so explicit
   trust is safer]
5. Turn the Linux sandbox on by default? Sandboxed commands then run without
   asking, but bubblewrap cannot stop a command from creating a missing
   `.git` or agent folder (Odin only warns). [keep opt-in (`--sandbox on`)]

---

## 12. Risks

| Risk | Effect | Mitigation |
|---|---|---|
| Scope is very large | Nothing reaches daily use | Vertical slices; M1 and M2 first; optional milestones stay optional |
| Provider APIs change (thinking, caching, tool shapes) | Broken requests | Provider code isolated in `odin-llm`; recorded fixtures; check docs before each provider change |
| ACP and rmcp churn fast (ACP crate 3.6 → 5.5 in four weeks) | Build breaks | Pin exact versions; adapters at the edge [Notes: protocols_and_extensibility §2] |
| Terminal rendering bugs (flicker, copy) | Main user complaint class | Snapshot tests of frames; copy round-trip tests; test matrix of terminals |
| Sandbox gaps | Real damage | Fail closed; escape tests in CI; network off by default |
| Prompt injection | Data loss or exfiltration | Rule of Two per session; sandbox; approvals bound to exact actions [Notes: general_agents_and_security Q5] |
| Usage limits during development | Work stops | Mock provider for all tests; small real-API smoke runs only by the owner |
