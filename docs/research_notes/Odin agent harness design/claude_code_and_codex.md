# Claude Code and OpenAI Codex: harness architecture, design decisions, features (state at 2026-11-22)

Reading rules for these notes:
- All sources were fetched on 2026-11-22. Doc pages on `code.claude.com` and `learn.chatgpt.com` show no page date. I treat them as current on 2026-11-22 and label them "docs".
- Posts, discussions, and issues carry their own date. Information dated 2025 or early 2026 is possibly outdated where current docs differ. I mark known conflicts.
- All sources are primary (vendor docs, vendor repositories, vendor blogs, vendor issue trackers). Issue-tracker items are user reports, not vendor statements. I used no secondary sources.
- "Lesson for Odin (analysis)" lines are my analysis. They are not sourced facts.

## 1. Codex: Why did OpenAI rewrite Codex CLI from TypeScript to Rust?

### Takeaway
On 2025-05-30 OpenAI gave four reasons: no Node.js dependency at install, native OS security bindings for sandboxing, lower memory (no garbage collector), and an extensible "wire protocol". The old TypeScript TUI used Ink (React).

### Cited Findings
- Announcement: GitHub discussion "Codex CLI is Going Native", created 2025-05-30 (older source; possibly outdated in detail) — [OpenAI discussion #1174, 2025-05-30](https://github.com/openai/codex/discussions/1174)
- The TypeScript terminal UI was built with "React-based `ink`". OpenAI wrote that the core of the project is an "agentic" harness, "calling the model in a loop". — [discussion #1174](https://github.com/openai/codex/discussions/1174)
- Reason 1, "Zero-dependency Install": Node v22+ was required, "frustrating or a blocker for some users". — [discussion #1174](https://github.com/openai/codex/discussions/1174)
- Reason 2, "Native Security Bindings": OpenAI already shipped Rust for Linux sandboxing "since the bindings were available". — [discussion #1174](https://github.com/openai/codex/discussions/1174)
- Reason 3, "Optimized Performance": "no runtime garbage collection, resulting in lower memory consumption". — [discussion #1174](https://github.com/openai/codex/discussions/1174)
- Reason 4, "Extensible Protocol": a "wire protocol" so developers can extend the agent in other languages (TypeScript/JavaScript, Python) and with MCP. — [discussion #1174](https://github.com/openai/codex/discussions/1174)
- Plan in May 2025: keep bug fixes in TypeScript; reach Rust parity "in the coming weeks"; early install with `npm i -g @openai/codex@native`. — [discussion #1174](https://github.com/openai/codex/discussions/1174)
- Current state: the Rust workspace `codex-rs` has 174 workspace members in `Cargo.toml` (counted 2026-11-22). — [codex-rs/Cargo.toml](https://github.com/openai/codex/blob/main/codex-rs/Cargo.toml)

### Inferences
- The "wire protocol" goal of 2025 appears to have become the App Server JSON-RPC protocol (section 4). The sources do not state this link directly.
- Lesson for Odin (analysis): Copy: Rust core, one static binary, no language runtime at install, direct OS sandbox APIs, protocol-first extensibility. Avoid: a UI stack that needs a JS runtime.

### Gaps
- OpenAI published no memory or startup numbers for TypeScript versus Rust in the sources read. No source, cannot verify.

## 2. Codex: What is the crate layout of codex-rs and the role of each crate?

### Takeaway
`codex-rs` is a large Cargo workspace (174 members), also built with Bazel. The key split is: `core` (agent business logic as a library), front-ends (`tui`, `exec`, `cli` multitool, `app-server`), `protocol` (shared types), and focused crates for sandboxing, exec policy, MCP, persistence, API clients, and tools.

### Cited Findings
Key crates per the official README (version of 2026-05-22; the README was cut to a doc link on 2026-06-04 in PR #26313, so this list is possibly outdated, but all four crates still exist):
- `core/`: "business logic for Codex"; goal: a library crate "generally useful for building other Rust/native applications". — [codex-rs README at 36a71a8, 2026-05-22](https://github.com/openai/codex/blob/36a71a88bf9c647fd039fbb32e64b647817623e6/codex-rs/README.md)
- `exec/`: "headless" CLI for automation. `tui/`: "a fullscreen TUI built with Ratatui". `cli/`: "CLI multitool" that exposes the other CLIs as subcommands. — [README at 36a71a8](https://github.com/openai/codex/blob/36a71a88bf9c647fd039fbb32e64b647817623e6/codex-rs/README.md)
- Current README is only a link to the CLI docs (commit "Simplify Codex CLI README (#26313)", 2026-06-04). — [codex-rs/README.md](https://github.com/openai/codex/blob/main/codex-rs/README.md)

Per-crate READMEs and crate doc comments (current `main`):
- `protocol`: holds "internal types" (core to tui) and "external types" (`codex app-server`). "This crate should have minimal dependencies." Avoid "material business logic"; add behavior with `Ext`-style traits in other crates. — [protocol/README.md](https://github.com/openai/codex/blob/main/codex-rs/protocol/README.md)
- `core`: business logic for the Rust UIs. Its tests run on the local host, in Docker (Linux), and against a Windows exec server under Wine; targets use Bazel (`bazel test //codex-rs/core:...`). — [core/README.md](https://github.com/openai/codex/blob/main/codex-rs/core/README.md)
- `core-api`: "Public facade for thread management APIs built on `codex-core`." — [core-api/src/lib.rs](https://github.com/openai/codex/blob/main/codex-rs/core-api/src/lib.rs)
- `app-server`: JSON-RPC server that hosts core threads (section 4). — [app-server/README.md](https://github.com/openai/codex/blob/main/codex-rs/app-server/README.md)
- `app-server-daemon` (experimental): lifecycle commands for remote clients "such as the desktop and mobile apps", for Codex instances launched over SSH with `remote_control`. — [app-server-daemon/README.md](https://github.com/openai/codex/blob/main/codex-rs/app-server-daemon/README.md)
- `exec-server`: "small JSON-RPC server for spawning and controlling subprocesses" through `codex-utils-pty`; Rust client `ExecServerClient`; `--listen stdio`. — [exec-server/README.md](https://github.com/openai/codex/blob/main/codex-rs/exec-server/README.md)
- `codex-mcp`: "manages Codex's MCP connections, tool calls, and their captured authority". MCP servers that opt in with capability `codex/sandbox-state` get the sandbox policy in `_meta` and can run commands through `codex sandbox --sandbox-state-json`. — [codex-mcp/README.md](https://github.com/openai/codex/blob/main/codex-rs/codex-mcp/README.md)
- `tools` (`codex-tools`): shared crate for "building, adapting, and executing model-visible tools outside `codex-core`": `ToolSpec`, `LoadableToolSpec`, Responses API namespaces, schema sanitization, MCP/dynamic conversion, "code-mode augmentation", and the `ToolExecutor` / `ToolCall` / `ToolOutput` contracts. — [tools/README.md](https://github.com/openai/codex/blob/main/codex-rs/tools/README.md)
- `linux-sandbox`: bubblewrap for filesystem and namespace isolation, seccomp for syscall filtering, `PR_SET_NO_NEW_PRIVS`; keeps the legacy Landlock code. The library exposes `run_main()` so `codex-exec` and `codex` act as `codex-linux-sandbox` when `arg0` matches. — [linux-sandbox/README.md](https://github.com/openai/codex/blob/main/codex-rs/linux-sandbox/README.md)
- `mxc-sandbox`: native Windows sandbox through "Microsoft's public MXC V1 SDK"; needs Windows PSEC; never edits host ACLs, creates sandbox users, or requests elevation; the older Windows sandboxes stay separate backends. — [mxc-sandbox/README.md](https://github.com/openai/codex/blob/main/codex-rs/mxc-sandbox/README.md)
- `execpolicy`: Starlark `prefix_rule(...)` policy engine with decisions `allow` / `prompt` / `forbidden` (section 5). — [execpolicy/README.md](https://github.com/openai/codex/blob/main/codex-rs/execpolicy/README.md)
- `network-proxy`: local HTTP proxy (default `127.0.0.1:3128`) and SOCKS5 proxy (default `127.0.0.1:8081`); allow/deny policy and a "limited" mode for read-only network access. — [network-proxy/README.md](https://github.com/openai/codex/blob/main/codex-rs/network-proxy/README.md)
- `process-hardening`: `pre_main_hardening()` runs before `main()` (`#[ctor::ctor]`): disables core dumps, disables ptrace attach on Linux and macOS, removes `LD_PRELOAD` and `DYLD_*`. — [process-hardening/README.md](https://github.com/openai/codex/blob/main/codex-rs/process-hardening/README.md)
- `rollout`: "Rollout persistence and discovery for Codex session files." — [rollout/src/lib.rs](https://github.com/openai/codex/blob/main/codex-rs/rollout/src/lib.rs)
- `state`: "SQLite-backed state for rollout metadata"; it extracts metadata from JSONL rollouts and mirrors it into a local SQLite database. — [state/src/lib.rs](https://github.com/openai/codex/blob/main/codex-rs/state/src/lib.rs)
- `thread-store`: `ThreadStore` trait with local and in-memory implementations; "Other storage implementations may live outside this repository." `append_items` is the raw canonical history append; `update_thread_metadata` is the only metadata write API; `LiveThread` handles active session persistence. — [thread-store/README.md](https://github.com/openai/codex/blob/main/codex-rs/thread-store/README.md)
- `history`: "Model-history and persisted-rollout domain types." — [history/src/lib.rs](https://github.com/openai/codex/blob/main/codex-rs/history/src/lib.rs)
- `codex-api`: typed clients for the Responses API; provider config, auth headers, retry tuning; parses SSE into `ResponseEvent`; "the wire-level layer consumed by `codex-core`". — [codex-api/README.md](https://github.com/openai/codex/blob/main/codex-rs/codex-api/README.md)
- `codex-client`: retry policy, backoff, SSE framing with idle timeouts; no OpenAI API knowledge; built on `codex-http-client`. — [codex-client/README.md](https://github.com/openai/codex/blob/main/codex-rs/codex-client/README.md)
- `responses-api-proxy`: a proxy that dumps request/response pairs; you register it as a model provider. — [responses-api-proxy/README.md](https://github.com/openai/codex/blob/main/codex-rs/responses-api-proxy/README.md)
- `features`: "Centralized feature flags and metadata"; resolves the effective feature set from config. — [features/src/lib.rs](https://github.com/openai/codex/blob/main/codex-rs/features/src/lib.rs)
- `memories`: `memories/read` (inject memory developer instructions, parse citations) and `memories/write` (Phase 1 and Phase 2 prompts); orchestration stays in `core/src/memories/`. — [memories/README.md](https://github.com/openai/codex/blob/main/codex-rs/memories/README.md)
- `rollout-trace`: opt-in local debug bundles (`CODEX_ROLLOUT_TRACE_ROOT`); "Rollout tracing is not telemetry"; replay into a semantic graph; "Same-binary replay only". — [rollout-trace/README.md](https://github.com/openai/codex/blob/main/codex-rs/rollout-trace/README.md)
- `plugin`: "Shared plugin package models, identifiers, and telemetry summaries." — [plugin/src/lib.rs](https://github.com/openai/codex/blob/main/codex-rs/plugin/src/lib.rs)
- `tui` dependencies: `ratatui`, `ratatui-macros`, `crossterm` (features `bracketed-paste`, `event-stream`), `pulldown-cmark`, `syntect`, `textwrap`, `unicode-*`, `vt100`. — [tui/Cargo.toml](https://github.com/openai/codex/blob/main/codex-rs/tui/Cargo.toml)
- Other members (names only; I did not read their roles): `apply-patch`, `arg0`, `hooks`, `skills`, `config`, `config-schema`, `login`, `ollama`, `lmstudio`, `cloud-tasks`, `windows-sandbox-service`, `bwrap`, `sandboxing`, `code-mode`, `code-mode-host`, `code-mode-runtime`, `code-mode-protocol`, `v8-poc`, `ext/agent`, `ext/mcp`, `ext/memories`, `ext/skills`, `ext/web-search`, `ext/guardian-reviewer`, `ext/guardian-v2`, `ext/guardian-v3`, `ext/goal`, `ext/queue`, `ext/image-generation`, `ext/git-attribution`, `utils/pty`, `utils/output-truncation`, `utils/fuzzy-match`, `utils/stream-parser`. — [codex-rs/Cargo.toml](https://github.com/openai/codex/blob/main/codex-rs/Cargo.toml)
- `codex-rs/` also contains `BUILD.bazel` and a vendored `vendor/bubblewrap`. — [codex-rs tree](https://github.com/openai/codex/tree/main/codex-rs)

### Inferences
- Layering (from the READMEs above): `codex-http-client` → `codex-client` (retry, SSE) → `codex-api` (typed API) → `codex-core` → `core-api` facade → front-ends (`tui`, `exec`, `app-server`).
- `arg0` dispatch lets one binary act as several helpers (sandbox helper, exec server). Based on the linux-sandbox and exec-server READMEs.
- `exec-server` plus the Wine/Docker test targets suggest that core can run tools on a remote executor. Not verified beyond the READMEs.
- `ext/*` and `code-mode*` names suggest an extension API and a V8-based tool-orchestration path. Roles not verified.
- Lesson for Odin (analysis): Copy: a protocol-types crate with no business logic; core as a library; thin front-ends; persistence behind a trait; layered HTTP → retry/SSE → typed API; one crate per OS sandbox; pre-main process hardening; arg0 multi-call binary. Avoid: 174 crates at the start. Begin with about 10 crates and split only at stable boundaries.

### Gaps
- No current official document explains all 174 members. Roles of the "names only" crates: No source, cannot verify.

## 3. Codex: How does the agent loop work (incl. prompt caching and compaction)?

### Takeaway
The loop is: build prompt → stream a Responses API call → run tool calls → append outputs → repeat until the model sends a message with no tool calls. Codex keeps requests stateless, keeps the prompt append-only for prefix-cache hits, and compacts through a server endpoint that returns an opaque encrypted item.

### Cited Findings
All from "Unrolling the Codex agent loop", Michael Bolin, 2026-01-23, unless noted — [OpenAI agent-loop post, 2026-01-23](https://openai.com/index/unrolling-the-codex-agent-loop). Model names in it may be outdated.
- One "Codex harness" gives the loop for Codex CLI, Codex Cloud, and the VS Code extension. — [agent-loop post](https://openai.com/index/unrolling-the-codex-agent-loop)
- Loop: the model returns a final answer or a tool call; Codex runs the tool, appends the output, and calls the model again; an assistant message with no tool calls ends the turn. A conversation is a "thread". One turn can hold hundreds of tool calls, so context management is an agent duty. — [agent-loop post](https://openai.com/index/unrolling-the-codex-agent-loop)
- Endpoints: ChatGPT login → `https://chatgpt.com/backend-api/codex/responses`; API key → `https://api.openai.com/v1/responses`; `--oss` → `http://localhost:11434/v1/responses` (ollama, LM Studio); the endpoint is configurable (for example Azure). — [agent-loop post](https://openai.com/index/unrolling-the-codex-agent-loop)
- Request fields: `instructions` (from `model_instructions_file` in `config.toml`, else model-bundled base instructions such as `gpt-5.2-codex_prompt.md`), `tools`, `input`. — [agent-loop post](https://openai.com/index/unrolling-the-codex-agent-loop)
- Example tools: `shell` (function, `strict: false`), `update_plan`, `web_search` (hosted by the Responses API), MCP tools named `mcp__<server>__<tool>`. — [agent-loop post](https://openai.com/index/unrolling-the-codex-agent-loop)
- Input order before the user message: (1) `developer` message `<permissions instructions>` (sandbox and approval rules, built from snippets such as `workspace_write.md`, `on_request.md`); (2) optional `developer` message with `developer_instructions` from config; (3) optional `user` message with the AGENTS.md chain (32 KiB default) and the skills preamble/metadata; (4) `user` message `<environment_context>` with `<cwd>` and `<shell>`. — [agent-loop post](https://openai.com/index/unrolling-the-codex-agent-loop)
- The sandbox covers only Codex's `shell` tool. MCP tools must enforce their own guardrails. — [agent-loop post](https://openai.com/index/unrolling-the-codex-agent-loop)
- Streaming: SSE events (`response.output_item.added`, `response.output_text.delta`, `response.completed`, reasoning-summary deltas). Codex re-publishes them for UIs. Completed `reasoning` and `function_call` items and `function_call_output` items (matched by `call_id`) are appended. The old prompt is an exact prefix of the new one. — [agent-loop post](https://openai.com/index/unrolling-the-codex-agent-loop)
- Prompt caching needs exact prefix matches. Put static content first, variable content last. Cache breakers: changing `tools`, `model`, sandbox config, approval mode, or cwd. A bug listed MCP tools in an unstable order (PR #2611) and caused misses. Honoring MCP `notifications/tools/list_changed` mid-conversation can cause an expensive miss. — [agent-loop post](https://openai.com/index/unrolling-the-codex-agent-loop)
- Mitigation: append, do not edit. A sandbox or approval change adds a new `developer` message in `<permissions instructions>` format. A cwd change adds a new `user` message in `<environment_context>` format. — [agent-loop post](https://openai.com/index/unrolling-the-codex-agent-loop)
- Codex does not use `previous_response_id`. Reasons: fully stateless requests and Zero Data Retention (ZDR) support. ZDR users still get earlier reasoning through `encrypted_content` that the server decrypts (PRs #642, #1641). — [agent-loop post](https://openai.com/index/unrolling-the-codex-agent-loop)
- Cost: resending the history makes the loop quadratic overall; "When we get cache hits, sampling the model is linear rather than quadratic." — [agent-loop post](https://openai.com/index/unrolling-the-codex-agent-loop)
- Compaction v1: a manual `/compact` with a summary prompt (`SUMMARY.md`). Now: the Responses API `/responses/compact` endpoint returns a smaller item list with a `type=compaction` item that holds opaque `encrypted_content`. Codex calls it automatically above `auto_compact_limit`. — [agent-loop post](https://openai.com/index/unrolling-the-codex-agent-loop)
- Current compaction config keys: `model_auto_compact_token_limit`, `model_auto_compact_token_limit_scope`, `compact_prompt`, `experimental_compact_prompt_file`. — [Codex config reference, docs](https://learn.chatgpt.com/docs/config-file/config-reference)
- The Responses request model includes `parallel_tool_calls`. — [codex-api/README.md](https://github.com/openai/codex/blob/main/codex-rs/codex-api/README.md)

### Inferences
- Prefix stability is a core invariant in Codex. State changes become appended messages, never edits.
- Server-side opaque compaction ties Codex to the Responses API. A multi-provider harness needs a local summary fallback (Codex's v1 method).
- Lesson for Odin (analysis): Copy: stateless requests; append-only history; deterministic tool order (sort tools); state changes as appended "context update" messages; auto-compaction threshold plus a configurable compaction prompt; a test that asserts the request prefix is byte-identical between turns. Avoid: applying MCP tool-list changes mid-turn without a cache-cost check.

### Gaps
- The post promised follow-ups on CLI architecture, tool use, and sandboxing. I did not find them. No source, cannot verify whether they exist.

## 4. Codex: How does the App Server (JSON-RPC) let one core serve CLI, IDE, desktop app, and web?

### Takeaway
The App Server is a long-lived process plus a bidirectional "JSON-RPC lite" protocol (JSONL over stdio, now also WebSocket). It hosts core threads and maps internal events to stable Item/Turn/Thread notifications. The IDE, desktop app, web, and partners are clients. OpenAI removed the older "Codex as MCP server" mode.

### Cited Findings
- Post: "Unlocking the Codex harness: how we built the App Server", Celia Chen, 2026-02-04. — [OpenAI App Server post, 2026-02-04](https://openai.com/index/unlocking-the-codex-harness)
- History: TUI first; the VS Code extension needed the same loop with streaming and diffs; OpenAI first exposed Codex as an MCP server, but MCP semantics did not fit VS Code well; then an unofficial JSON-RPC v1 that mirrored the TUI loop; then JetBrains, Xcode, and the desktop app (many agents in parallel) required a stable, backward-compatible protocol. — [App Server post](https://openai.com/index/unlocking-the-codex-harness)
- Harness scope: thread lifecycle and persistence (create, resume, fork, archive; persisted event history for reconnect); config and auth ("Sign in with ChatGPT"); tool execution and extensions (sandboxed shell/file tools, MCP, skills under one policy model). Codex core is a library and a runtime that runs the loop and persists one thread. — [App Server post](https://openai.com/index/unlocking-the-codex-harness)
- Components: stdio reader; Codex message processor (turns low-level core events into a small set of stable UI-ready notifications); thread manager (one core session per thread); core threads. — [App Server post](https://openai.com/index/unlocking-the-codex-harness)
- Transport: JSON-RPC over stdio, framed as JSONL; "JSON-RPC lite" omits `"jsonrpc": "2.0"`; fully bidirectional; the server can send requests (for example approvals) and pause the turn. — [App Server post](https://openai.com/index/unlocking-the-codex-harness)
- Primitives: Item (user message, agent message, tool execution, approval request, diff) with `item/started` → `item/*/delta` → `item/completed`; Turn (`turn/started`, `turn/completed`); Thread (durable; create/resume/fork/archive; `thread/started`). — [App Server post](https://openai.com/index/unlocking-the-codex-harness)
- Handshake: the client must first send `initialize` with `clientInfo`; the server returns `userAgent`; both agree on versioning, feature flags, and defaults. — [App Server post](https://openai.com/index/unlocking-the-codex-harness)
- Approvals: `item/commandExecution/requestApproval` with a reason. VS Code offers yes, yes-and-don't-ask-again for a command prefix, or no. — [App Server post](https://openai.com/index/unlocking-the-codex-harness)
- Schemas: `codex app-server generate-ts` and `codex app-server generate-json-schema` come from the Rust protocol types. Bindings exist in Go, Python, TypeScript, Swift, Kotlin. — [App Server post](https://openai.com/index/unlocking-the-codex-harness)
- IDE and desktop clients bundle a pinned App Server binary as a child process. Partners (Xcode) can point a stable client to a newer server; older clients talk to newer servers. Codex Web runs the App Server inside a container; the browser uses HTTP and SSE to the backend; state lives on the server so sessions reconnect. — [App Server post](https://openai.com/index/unlocking-the-codex-harness)
- TUI: first in-process with direct Rust core types; OpenAI planned to make it a normal App Server client to allow remote servers. — [App Server post](https://openai.com/index/unlocking-the-codex-harness)
- Current CLI: `codex app-server --listen stdio://` is the default (`--stdio` alias); `--listen ws://IP:PORT` enables WebSocket; the TUI connects to an app server with `--remote ws://host:port`, `wss://`, or `unix://PATH`. — [Codex CLI commands, docs](https://learn.chatgpt.com/docs/developer-commands?surface=cli)
- Conflict: the 2026-02-04 post lists `codex mcp-server` as an option. Current docs say `codex mcp-server` and `codex-mcp-server` "have been removed"; migrate to the App Server. The post is outdated on this point. — [Codex MCP server removal, docs](https://learn.chatgpt.com/docs/mcp-server)
- Other options in the post: Codex Exec (non-interactive, structured output, clear exit status) and the TypeScript Codex SDK (older, smaller surface). — [App Server post](https://openai.com/index/unlocking-the-codex-harness)
- Managed "human command checkpoints": managed `requirements.toml` prefix rules with `decision = "prompt-user"` need a fresh human decision, even with automatic review. Session and persistent approvals do not satisfy them. Clients opt in with `experimentalApi: true` and `requiredHumanApproval: true`. With no capable client connected, the command is rejected. — [app-server/README.md](https://github.com/openai/codex/blob/main/codex-rs/app-server/README.md)

### Inferences
- OpenAI's own lesson: a protocol built for one client became a platform, so backward compatibility became a requirement. Building the TUI as an in-process special case created a second code path that OpenAI then had to remove.
- Lesson for Odin (analysis): Copy: core as a long-lived server from day one; TUI, IDE, desktop, and web as clients of one versioned, bidirectional JSON-RPC protocol over stdio, WebSocket, and Unix socket; Item/Turn/Thread with started/delta/completed events; server-initiated approval requests; client types generated from Rust types; server-side state for reconnect. Avoid: an in-process TUI path; MCP as the UI protocol.

### Gaps
- Protocol versioning and deprecation rules were not read in detail. No source, cannot verify.

## 5. Codex: How do sandboxing and approval policies work?

### Takeaway
Codex uses two separate knobs: a sandbox mode or permission profile (what the OS allows) and an approval policy (when to ask). Exec-policy prefix rules and an optional reviewer agent sit on top. OS backends: macOS Seatbelt, Linux bubblewrap + seccomp, Windows MXC (plus legacy backends).

### Cited Findings
From the security docs page unless noted — [Codex agent approvals & security, docs](https://learn.chatgpt.com/docs/agent-approvals-security)
- Sandbox modes (`sandbox_mode`, `--sandbox`): `read-only`; `workspace-write` (cwd plus temp dirs; network off by default; enable with `[sandbox_workspace_write] network_access = true`); `danger-full-access` (no sandbox, no approvals; `--yolo`; "not recommended"). — [security docs](https://learn.chatgpt.com/docs/agent-approvals-security)
- Approval policies (`approval_policy`, `-a`): `on-request` (sandboxed commands run; ask before leaving the sandbox or using the network); `never`; `untrusted` is "Retired" and can stop the client from starting (replacement: `[projects."<path>"] trust_level = "untrusted"`); granular form `approval_policy = { granular = { ... } }` with `sandbox_approval`, `rules`, `mcp_elicitations`, `request_permissions`, `skill_approval` (categories not set to true are auto-rejected). — [security docs](https://learn.chatgpt.com/docs/agent-approvals-security)
- Auto-review: `approvals_reviewer = "auto_review"` sends eligible approvals to a reviewer agent. Low and medium risk can proceed; critical is denied; high needs user authorization. Build, parse, and review failures "fail closed"; timeouts do not run the action. It adds model usage. — [security docs](https://learn.chatgpt.com/docs/agent-approvals-security)
- Defaults: a version-controlled folder starts in "Auto" (workspace-write + on-request); a non-version-controlled folder starts read-only; Codex may stay read-only until you trust the folder. — [security docs](https://learn.chatgpt.com/docs/agent-approvals-security)
- Network: off by default. `[features.network_proxy]` holds a domain map of `"allow"` / `"deny"` (`*.example.com` = subdomains, `**.example.com` = apex and subdomains); `deny` always wins; local and private addresses are blocked by default; DNS checks are "best-effort". The proxy does not cover web search, MCP connections, connectors, browser, or model traffic. Permission profiles: `default_permissions`, `[permissions.<name>]` with `extends = ":workspace"`. — [security docs](https://learn.chatgpt.com/docs/agent-approvals-security)
- Protected paths (read-only even inside writable roots): `<root>/.git` (and a resolved `gitdir:` target), `<root>/.agents`, `<root>/.codex`, `<root>/.aws`. — [security docs](https://learn.chatgpt.com/docs/agent-approvals-security)
- macOS: Seatbelt through `sandbox-exec -p` with one profile per mode. Linux: `bwrap` + `seccomp` by default; "Landlock" is now only an alias name for `codex sandbox landlock`. Windows: MXC preferred with `[features] prefer_mxc = true`; `elevated` and `unelevated` are legacy fallbacks; WSL2 uses the Linux backend; WSL1 support ended in 0.115. — [security docs](https://learn.chatgpt.com/docs/agent-approvals-security)
- Containers: the Linux sandbox can fail if namespaces, setuid `bwrap`, or seccomp are blocked; the docs suggest `danger-full-access` when the container is the boundary and warn that a malicious project can exfiltrate container contents, including Codex credentials. — [security docs](https://learn.chatgpt.com/docs/agent-approvals-security)
- Apps and MCP: tools with destructive annotations always need approval unless a read annotation applies. — [security docs](https://learn.chatgpt.com/docs/agent-approvals-security)
- Debugging: `codex sandbox macos|linux|windows [--permissions-profile <name>] [--log-denials] [COMMAND]`. — [security docs](https://learn.chatgpt.com/docs/agent-approvals-security)
- Asynchronous safety monitoring (GPT-6 Astra) can pause a task; it "doesn't replace sandboxing or review". — [security docs](https://learn.chatgpt.com/docs/agent-approvals-security)
- Exec-policy rules: Starlark `prefix_rule(pattern=[...], decision?, justification?, match?, not_match?)`; tokens match in order; list elements are alternatives; `decision` defaults to `allow`; a `forbidden` rule should name an alternative in `justification` (example: "Use `jj` instead of `git`."); `match` / `not_match` examples are validated at load time ("think of them as unit tests"). — [execpolicy/README.md](https://github.com/openai/codex/blob/main/codex-rs/execpolicy/README.md)
- `codex execpolicy check --rules <file>` prints the strictest decision and matching rules as JSON. — [Codex CLI commands, docs](https://learn.chatgpt.com/docs/developer-commands?surface=cli)
- Linux helper internals: bubblewrap, seccomp, `PR_SET_NO_NEW_PRIVS`, legacy Landlock kept. — [linux-sandbox/README.md](https://github.com/openai/codex/blob/main/codex-rs/linux-sandbox/README.md)
- User demand: "A way to exclude sensitive files" (issue #2847, 2025-08-28, closed). — [openai/codex#2847](https://github.com/openai/codex/issues/2847)

### Inferences
- Policy names change over time (`untrusted` retired; `on-failure` absent from the current page). This churn costs users config breakage.
- Windows needed three backends (elevated, unelevated, MXC). Windows sandboxing is the most expensive platform.
- Lesson for Odin (analysis): Copy: OS sandbox and approval policy as separate axes; prefix rules with load-time examples and "use X instead" justifications; protected `.git` and agent-config dirs; network off by default through a proxy with deny-wins rules; fail closed; a `sandbox` debug subcommand that logs denials; pre-main hardening. Avoid: many Windows backends at v1. Start with macOS Seatbelt, Linux bwrap + seccomp, and WSL2.

### Gaps
- Current `on-failure` semantics: not on the page. No source, cannot verify.
- Seatbelt profile contents: not read.

## 6. Codex: What is the apply_patch edit format, and why was it chosen?

### Takeaway
`apply_patch` uses a context-anchored, multi-file patch format ("V4A") with explicit add/delete/update/move operations and no line numbers. OpenAI chose it because its models are trained on it and because code context, not line numbers, identifies the edit location.

### Cited Findings
- Grammar (Lark) in the parser: `*** Begin Patch`, optional `*** Environment ID: <name>`, one or more hunks, `*** End Patch`. Hunks: `*** Add File: <path>` with `+` lines; `*** Delete File: <path>`; `*** Update File: <path>` with optional `*** Move to: <path>` and changes. A change block starts with `@@` or `@@ <context text>`; lines start with `+`, `-`, or a space; optional `*** End of File`. The parser is "a little more lenient" about whitespace around markers. — [apply-patch/src/parser.rs](https://github.com/openai/codex/blob/main/codex-rs/apply-patch/src/parser.rs)
- The crate has `streaming_parser.rs` and `seek_sequence.rs`. — [apply-patch/src](https://github.com/openai/codex/tree/main/codex-rs/apply-patch/src)
- Rationale in the GPT-4.1 Prompting Guide (OpenAI Cookbook; publication date not captured; possibly outdated): developers said "accurate and well-formed diff generation is a critical capability to power coding-related tasks"; GPT-4.1 has "substantially improved diff capabilities"; OpenAI open-sourced "one recommended diff format" (V4A); "we do not use line numbers in this diff format, as the context is enough to uniquely identify code". — [GPT-4.1 prompting guide notebook](https://github.com/openai/openai-cookbook/blob/main/examples/gpt4-1_prompting_guide.ipynb)
- The Responses API now has a hosted `apply_patch` tool. The model emits `create_file` (V4A diff of full contents), `update_file` (V4A diff), or `delete_file`; your "patch harness" applies them and returns results. Reference parsers: OpenAI Agents SDK Python (`apply_diff.py`) and TypeScript (`applyDiff.ts`). Examples use `gpt-6.2-astra`. — [OpenAI apply_patch guide, docs](https://developers.openai.com/api/docs/guides/tools-apply-patch)

### Inferences
- The format is model-specific. A harness that serves several model vendors needs one edit tool per model family.
- Lesson for Odin (analysis): Copy: a context-anchored, multi-file patch format without line numbers; a streaming parser; fuzzy sequence seek with lenient whitespace; clear per-hunk errors back to the model. Use V4A `apply_patch` for OpenAI models and a Claude Code-style targeted `Edit` tool for Claude models (section 9). Put both behind one internal "file change" type so checkpoints and diffs work the same.

### Gaps
- Codex's recovery behavior when a hunk does not match: not read. No source, cannot verify.
- Claude Code's exact `Edit` argument schema: not captured. No source, cannot verify.

## 7. Codex: How are AGENTS.md, skills, MCP, hooks, config/profiles, sessions (rollout, resume, fork), memories, and subagents handled?

### Takeaway
Codex now uses the same extension vocabulary as Claude Code: AGENTS.md chains, Agent Skills (`SKILL.md`), MCP client, JSON hooks with similar event names, layered TOML config gated by project trust, JSONL session files indexed in SQLite, and resume/fork/archive commands.

### Cited Findings
AGENTS.md — [Codex AGENTS.md, docs](https://learn.chatgpt.com/docs/agent-configuration/agents-md)
- Codex builds the instruction chain once per run. Global: in `$CODEX_HOME` (default `~/.codex`) it reads `AGENTS.override.md`, else `AGENTS.md` (first non-empty only). Project: from the project root (usually the Git root) down to cwd; each directory: `AGENTS.override.md`, then `AGENTS.md`, then names in `project_doc_fallback_filenames`.
- Files are concatenated root → cwd with blank lines; closer files come later and so override. Codex stops at `project_doc_max_bytes` (32 KiB default) and skips empty files.

Skills — [Codex skills, docs](https://learn.chatgpt.com/docs/build-skills)
- Skills follow the "open agent skills standard" (agentskills.io). A skill is a folder with `SKILL.md` (must have `name` and `description`) plus optional `scripts/`, `references/`, `assets/`, `agents/`.
- Progressive disclosure: Codex starts with name and description and loads the full `SKILL.md` when it picks the skill. The initial list has a budget; with many skills, Codex shortens descriptions first.
- Invocation: explicit (`/skills` or a `$` mention) or implicit (the model matches on `description`).
- Locations: `$CWD/.agents/skills`, parent folders up to `$REPO_ROOT/.agents/skills`, `$HOME/.agents/skills`, `/etc/codex/skills` (admin), plus system skills. Same-name skills are not merged.
- Custom prompts: "Deprecated. Use skills for reusable prompts." — [Codex docs index](https://developers.openai.com/codex/llms.txt)

MCP
- Codex is an MCP client configured with `mcp_servers.<id>.command`, `mcp_servers.<id>.args`, and related keys. — [Codex config reference, docs](https://learn.chatgpt.com/docs/config-file/config-reference)
- MCP tools are named `mcp__<server>__<tool>` and are not sandboxed by Codex. — [agent-loop post, 2026-01-23](https://openai.com/index/unrolling-the-codex-agent-loop)
- MCP support was the 5th issue ever filed (2025-04-16, closed). — [openai/codex#5](https://github.com/openai/codex/issues/5)
- Codex no longer runs as an MCP server. — [Codex MCP server removal, docs](https://learn.chatgpt.com/docs/mcp-server)

Hooks — [Codex hooks, docs](https://learn.chatgpt.com/docs/hooks)
- 14 events: during a turn `PreToolUse`, `PermissionRequest`, `PostToolUse`, `PreCompact`, `PostCompact`, `UserPromptSubmit`, `SubagentStop`, `Stop`; per model request attempt `PreModelRequest`, `PostModelRequest`; on interrupt `Interrupt` (not for subagents); at start `SessionStart`, `SubagentStart`; at main-thread end `SessionEnd` (not for subagents).
- Files: `/etc/codex/hooks.json` (Windows: `%ProgramData%\OpenAI\Codex\hooks.json`), `$CODEX_HOME/hooks.json`, trusted-project `.codex/hooks.json`; plugins use `hooks/hooks.json`.
- "Multiple matching command hooks for the same event are launched concurrently, so one hook can't prevent another matching hook from starting."
- Admins can set `allow_managed_hooks_only = true` in `requirements.toml`. — [docs/config.md in repo](https://github.com/openai/codex/blob/main/docs/config.md)
- "Event Hooks" was a top-voted request (issue #2109, 2025-08-09, closed). — [openai/codex#2109](https://github.com/openai/codex/issues/2109)

Config and profiles — [Codex config basics, docs](https://learn.chatgpt.com/docs/config-file/config-basic)
- User config: `~/.codex/config.toml`. Project config: `.codex/config.toml`, loaded only for trusted projects. Untrusted projects skip project `.codex/` layers, including project hooks and rules.
- Precedence, highest first: CLI flags and `--config`/`-c`; project `.codex/config.toml` files from root to cwd (closest wins); profile file chosen with `--profile name` (`~/.codex/name.config.toml`); user config.
- `requirements.toml` constrains behavior; config gives defaults.
- Profile files sit next to `config.toml` as `$CODEX_HOME/profile-name.config.toml`. — [Codex config reference, docs](https://learn.chatgpt.com/docs/config-file/config-reference)
- Local history keys: `history.persistence`, `history.max_bytes`. — [security docs](https://learn.chatgpt.com/docs/agent-approvals-security)

Sessions — [Codex CLI commands, docs](https://learn.chatgpt.com/docs/developer-commands?surface=cli)
- `codex resume` (by ID or most recent; `--last` is scoped to cwd unless `--all`); `codex fork` (picker, `--last`, `--last --all`); `codex exec fork <SESSION_ID> [PROMPT]`; `codex archive` / `codex unarchive <SESSION>`; `codex exec --worktree`.
- Session files are JSONL "rollouts" (`rollout` crate) with metadata mirrored into SQLite (`state` crate). — [rollout/src/lib.rs](https://github.com/openai/codex/blob/main/codex-rs/rollout/src/lib.rs); [state/src/lib.rs](https://github.com/openai/codex/blob/main/codex-rs/state/src/lib.rs)
- App Server threads support create, resume, fork, archive, with persisted event history. — [App Server post, 2026-02-04](https://openai.com/index/unlocking-the-codex-harness)

Memories — [Codex memories, docs](https://learn.chatgpt.com/docs/customization/memories)
- Local Codex clients use a local memory store, separate from ChatGPT memory. A setting "Enable Codex memories" turns it on per machine; `/memories` controls use per chat in the desktop app. The docs say to treat memories as a recall layer, not the only source of must-follow rules.

Subagents — [Codex subagents, docs](https://learn.chatgpt.com/docs/agent-configuration/subagents)
- "Current Codex releases enable subagent workflows by default." Each subagent does its own model and tool work (more usage). You can open the subagent thread to inspect its work and summary.
- "Subagent Support" was requested in issue #2604 (2025-08-23, closed). — [openai/codex#2604](https://github.com/openai/codex/issues/2604)

Product surface
- The Codex docs index now points to "ChatGPT docs" on `learn.chatgpt.com`. — [Codex docs index](https://developers.openai.com/codex/llms.txt)
- The desktop app page is now "ChatGPT desktop app"; you choose ChatGPT or Codex for a new message. — [ChatGPT desktop app, docs](https://learn.chatgpt.com/docs/app)

### Inferences
- Hook names (PreToolUse, PostToolUse, UserPromptSubmit, Stop, SessionStart, SubagentStop, PreCompact, PermissionRequest), Agent Skills, and AGENTS.md are now shared by Codex and Claude Code. They act as de facto cross-tool standards.
- Lesson for Odin (analysis): Copy: AGENTS.md chain with override files and a byte cap; Agent Skills with progressive disclosure and a startup budget; JSON hooks with Claude/Codex-compatible event names; layered TOML config with trust gating and profile files; JSONL session log as source of truth plus a SQLite index; resume, fork, and archive as first-class commands. Avoid: unbounded local logging (see issue #28224 in section 17).

### Gaps
- Rollout file path layout and JSONL schema: not read. No source, cannot verify.
- Purpose of the skill `agents/` subfolder: not read.

## 8. Codex: Which lessons does OpenAI's "Harness engineering" post give?

### Takeaway
A small team built a product of about 1M lines with zero hand-written code. The work moved from writing code to building the agent's environment: short map-style AGENTS.md, docs as the system of record, per-worktree bootable apps with observability, linters that teach, and recurring cleanup agents.

### Cited Findings
All from "Harness engineering: leveraging Codex in an agent-first world", Ryan Lopopolo, 2026-02-11 — [OpenAI harness-engineering post, 2026-02-11](https://openai.com/index/harness-engineering)
- Five months; "0 lines of manually-written code"; about 1M lines; about 1,500 merged PRs; 3 engineers growing to 7; average 3.5 PRs per engineer per day; about 1/10 of hand-coding time (OpenAI estimate); repository started in late August 2025.
- Early progress was slow because the environment was underspecified. When something failed, engineers asked which capability was missing and how to make it legible and enforceable for the agent.
- Codex reviews its own changes, requests agent reviews locally and in the cloud, and loops until reviewers agree (the team calls it a "Ralph Wiggum Loop").
- The app boots per git worktree. Chrome DevTools Protocol is wired into the agent runtime, with skills for DOM snapshots, screenshots, and navigation. Each worktree gets an ephemeral observability stack; agents query logs with LogQL and metrics with PromQL. Single runs often work more than six hours.
- One big AGENTS.md failed: it crowds out task context, too much "important" guidance means no priority, and it rots. The final AGENTS.md is about 100 lines and works as a table of contents.
- A structured `docs/` directory is the system of record (`design-docs/`, `exec-plans/`, `generated/`, `product-specs/`, `references/`, plus ARCHITECTURE.md and similar files). Linters and CI check docs; a recurring "doc-gardening" agent opens fix-up PRs.
- Knowledge outside the repository (Slack, Google Docs, people's heads) is invisible to the agent.
- Prefer "boring", well-known technologies; sometimes Codex reimplements a small subset instead of using an opaque dependency.
- Enforce invariants, not implementations. Each domain has fixed layers Types → Config → Repo → Service → Runtime → UI; dependencies go only "forward"; cross-cutting concerns enter through Providers. Custom linters (written by Codex) put remediation instructions into the agent's context.
- Minimal blocking merge gates; flaky tests are usually re-run. The authors say this would be irresponsible at low throughput.
- A weekly manual "AI slop" cleanup (20% of the week) did not scale. It was replaced by "golden principles" in the repo plus recurring background Codex tasks that open small refactoring PRs, most reviewable in under a minute.
- Open questions: long-term architectural coherence, where human judgment adds most value, how the system changes as models improve.

### Inferences
- The value of a harness moves from the loop to the environment: tools, docs, linters, observability, and scheduled agents.
- Lesson for Odin (analysis): Build first-class support for: one worktree per task; per-task app boot plus browser/DevTools access; scheduled background agents; lint and test output written for agents (with fix hints); an `/init` that writes a short map-style AGENTS.md. Warn when instruction files exceed a size budget.

### Gaps
- One internal team, no controlled comparison. Generality is not proven by the source.

## 9. Claude Code: Which built-in tools ship, and how do permission modes and the settings hierarchy work?

### Takeaway
Claude Code lists 53 rows in its tools table (one marked removed). Permission rules use a `Tool(specifier)` grammar. Six permission modes range from `default` to `bypassPermissions`, including a classifier-based `auto` mode. Settings resolve managed > command line > project local > project shared > user.

### Cited Findings
Tools — [Claude Code tools reference, docs](https://code.claude.com/docs/en/tools-reference)
- Files and search: `Read` (no permission), `Write` (permission), `Edit` ("targeted edits", permission), `NotebookEdit` (permission), `Glob` and `Grep` ("Absent by default on macOS, Linux, and WSL"), `LSP` (definitions, references, type errors).
- Execution: `Bash` (permission), `PowerShell` (permission), `Monitor` (runs a command in the background and feeds each output line back; can open a WebSocket).
- Web: `WebFetch` (permission), `WebSearch` (permission).
- Agents: `Agent` (subagent with its own context window), `SendMessage`, `ListAgents`, `Workflow` (script that orchestrates many subagents; permission), `SubagentHandback` (auto mode only).
- Plans and tasks: `EnterPlanMode`, `ExitPlanMode` (permission), `TaskCreate` / `TaskGet` / `TaskList` / `TaskUpdate`, `TaskStop`, `TodoWrite` ("Disabled by default"; `CLAUDE_CODE_ENABLE_TASKS=0` re-enables it), `TaskOutput` ("Removed in v2.1.277").
- Scheduling: `CronCreate`, `CronDelete`, `CronList`, `ScheduleWakeup`, `RemoteTrigger`.
- Worktrees: `EnterWorktree`, `ExitWorktree`.
- MCP and tool loading: `ToolSearch`, `WaitForMcpServers`, `ListMcpResourcesTool`, `ReadMcpResourceTool`.
- User interaction: `AskUserQuestion` ("Questions stay open until you answer them by default"), `PushNotification`, `SendUserFile`, `Artifact`, `ReportFindings`, `SendFeedback`, `EndConversation`.
- Skills and plugins: `Skill`, `ListSkills`, `SearchSkills`, `SuggestSkills`, `ListPlugins`, `SearchPlugins`, `SuggestPluginInstall`, `propose_skills`, `ShareOnboardingGuide`.
- Rule examples: `Bash(npm run *)` (also covers Monitor), `PowerShell(Get-ChildItem *)`, `Read(~/secrets/**)` (covers Read, Grep, Glob, LSP), `Edit(/src/**)` (covers Edit, Write, NotebookEdit), `Skill(deploy *)`, `Agent(Explore)`, `WebFetch(domain:example.com)`, `WebSearch`.

Permission modes — [Claude Code permission modes, docs](https://code.claude.com/docs/en/permission-modes)
- Modes: `default`, `acceptEdits`, `plan`, `auto` (a classifier decides; server-side classifier review), `dontAsk` (only pre-approved tools; others denied), `bypassPermissions` (skip checks; "Restricted mode refuses bypassPermissions"). Switch with Shift+Tab.
- `claude -p` and the Agent SDK start in `default`.
- Protected paths: prompted in `default` / `acceptEdits`, sent to the classifier in `auto`, denied in `dontAsk`, allowed in `bypassPermissions`. A separate "Critical paths" section exists.

Settings — [Claude Code settings, docs](https://code.claude.com/docs/en/settings)
- Precedence, highest first: managed settings (`managed-settings.json`, MDM, or server-managed settings from the claude.ai console) > command line `--settings` > `.claude/settings.local.json` > `.claude/settings.json` > `~/.claude/settings.json`.

### Inferences
- Many tools are surface-specific or deferred. A plain local session likely loads far fewer than 53. Not verified.
- Lesson for Odin (analysis): Copy: one `Tool(specifier)` rule grammar for allow/ask/deny; path rules that cover tool families; a mode cycle on one key; a `dontAsk` mode for CI; managed > CLI > local > project > user precedence. Avoid: a long always-loaded tool list. Load about 10 core tools; defer the rest behind tool search.

### Gaps
- Number of tools loaded by default in a plain CLI session: No source, cannot verify.
- Auto-mode classifier internals: not read.

## 10. Claude Code: How do hooks work, and what are all hook events?

### Takeaway
Claude Code has 33 hook events and 5 handler types (`command`, `http`, `mcp_tool`, `prompt`, `agent`). Hooks take JSON input, use exit code 2 to block, and can return JSON decisions, extra context, or rewritten tool input.

### Cited Findings
- 33 events: `SessionStart`, `Setup`, `InstructionsLoaded`, `UserPromptSubmit`, `UserPromptExpansion`, `MessageDisplay`, `PreToolUse`, `PermissionRequest`, `PostToolUse`, `PostToolUseFailure`, `PostToolBatch`, `PermissionDenied`, `Notification`, `SubagentStart`, `SubagentStop`, `TaskCreated`, `TaskCompleted`, `Stop`, `StopFailure`, `TeammateIdle`, `ConfigChange`, `CwdChanged`, `DirectoryAdded`, `FileChanged`, `WorktreeCreate`, `WorktreeRemove`, `PreCompact`, `PostCompact`, `PreModelSwitch`, `PostModelSwitch`, `SessionEnd`, `Elicitation`, `ElicitationResult`. — [Claude Code hooks reference, docs](https://code.claude.com/docs/en/hooks)
- Handler `type`: `"command"`, `"http"`, `"mcp_tool"`, `"prompt"`, or `"agent"`. Prompt hooks use `$ARGUMENTS` to inject the hook's JSON input. — [hooks reference](https://code.claude.com/docs/en/hooks)
- Reference topics: matchers (including MCP tools and Monitor commands); `if` patterns for Bash commands; hooks inside skills and agents (with limits); the `/hooks` menu; exit code 0, exit code 2 (per-event behavior), other codes; timeouts; JSON output for decision control and "Add context for Claude"; `PreToolUse` `updatedInput`, `ask` decisions, and deferring a tool call; `PostToolUse` can annotate a result for the auto-mode classifier. — [hooks reference](https://code.claude.com/docs/en/hooks)
- v2.1.47 added `last_assistant_message` to `Stop` and `SubagentStop` input and made hooks on Windows run with Git Bash instead of cmd.exe. — [Claude Code CHANGELOG](https://github.com/anthropics/claude-code/blob/main/CHANGELOG.md)
- Plugins can carry a JavaScript "hooks module" (a "mod") that can also draw panes and add commands, for example `on('ui.render', { component: 'Pane' }, ...)`; render sites include `Pane`, `AbovePrompt`, `Spinner`. — [plugins overview, docs](https://code.claude.com/docs/en/plugins/overview); [mods interface, docs](https://code.claude.com/docs/en/plugins/mods/interface)

### Inferences
- Claude Code's event set is a superset of Codex's 14 events (section 7). The core names match.
- Lesson for Odin (analysis): Copy: JSON on stdin, exit code 2 = block with stderr sent to the model, JSON output for structured decisions, `updatedInput` rewrites, matchers. Ship `command` and `http` handlers first. Avoid: 33 events at v1. Start with about 10 core events and reserve Claude/Codex-compatible names.

### Gaps
- Default hook timeouts: not captured. No source, cannot verify.

## 11. Claude Code: How do subagents, skills, plugins and marketplaces, slash commands, output styles, and the status line work?

### Takeaway
Subagents give context isolation. Skills (Agent Skills standard) absorbed custom slash commands. Plugins bundle skills, agents, hooks, mods, and MCP servers and are distributed through JSON marketplaces. Output styles and the status line are light, cache-aware customizations.

### Cited Findings
- Subagents run in their own context window with a custom system prompt, specific tool access, and independent permissions; they count toward the same usage limits. If custom subagent descriptions exceed 15,000 tokens in total, Claude Code warns at startup. Built-ins inherit the parent's permission rules and mostly have restricted tools. Explore and Plan start without CLAUDE.md files and the git status snapshot. Explore takes a thoroughness level: quick, medium, very thorough. A user or project subagent named `Explore` overrides the built-in (for example `model: haiku`). — [Claude Code subagents, docs](https://code.claude.com/docs/en/sub-agents)
- Subagent research keeps large file reads out of the main context; only a summary and a metadata trailer come back. — [context window, docs](https://code.claude.com/docs/en/context-window)
- Other parallel-work features (doc titles): agent view, agent teams, cross-session messaging, dynamic workflows, worktrees. — [Claude Code docs index](https://code.claude.com/docs/llms.txt)
- Skills: a `SKILL.md` file; Claude uses it when relevant, or you run `/skill-name`. "Custom commands have been merged into skills"; `.claude/commands/` files keep working; `disable-model-invocation: true` stops automatic use. Claude Code follows the Agent Skills open standard and adds invocation control, subagent execution, and dynamic context injection. Bundled skills (`/doctor`, `/code-review`, `/batch`, `/debug`, `/loop`, `/claude-api`) are prompt-based; "Most built-in commands instead execute fixed logic directly." — [Claude Code skills, docs](https://code.claude.com/docs/en/skills)
- Plugins: "a directory of skills, agents, hooks, MCP servers, or other components" installed as one unit; manifest `.claude-plugin/plugin.json`; a marketplace is "a catalog that lists plugins and where to fetch each one"; `/plugin` has a Discover tab. — [plugins overview, docs](https://code.claude.com/docs/en/plugins/overview)
- Docs also cover plugin dependencies with version ranges (`^1.2`), `claude plugin eval`, code-intelligence (language server) plugins, the `marketplace.json` reference, and org-level plugin control. — [Claude Code docs index](https://code.claude.com/docs/llms.txt)
- Commands (selection): `/compact [instructions]`, `/context` (colored grid of usage), `/clear`, `/resume`, `/fork` (copy the conversation into a new background session), `/rewind` (aliases `/checkpoint`, `/undo`), `/plan`, `/goal`, `/loop`, `/btw` (side question not added to the conversation), `/init` (creates CLAUDE.md; if it finds Codex or Gemini CLI config it offers `/import`), `/memory`, `/mcp`, `/hooks`, `/permissions`, `/plugin`, `/skills` (can sort by token count), `/statusline`, `/tasks` (alias `/bashes`), `/tui`, `/model`, `/config`, `/doctor`, `/review`. — [Claude Code commands, docs](https://code.claude.com/docs/en/commands)
- Output styles set role, tone, and format for every response. Default plus four built-in styles (the page names Concise, Explanatory, Learning); each keeps the default instructions and adds its own; custom styles are allowed. — [output styles, docs](https://code.claude.com/docs/en/output-styles)
- v2.1.73: "Output style is now fixed at session start for better prompt caching" (the `/output-style` command was deprecated then). The current commands page lists `/output-style` again, "Requires Claude Code v2.1.269 or later". — [CHANGELOG](https://github.com/anthropics/claude-code/blob/main/CHANGELOG.md); [commands, docs](https://code.claude.com/docs/en/commands)
- Status line: runs any shell script; the script gets JSON session data on stdin and prints what to show; it has its own row above the footer; `/statusline` generates a script from a plain-language request. — [status line, docs](https://code.claude.com/docs/en/statusline)
- Codex users requested a customizable status line (issue #17827, 2026-04-14, closed). — [openai/codex#17827](https://github.com/openai/codex/issues/17827)

### Inferences
- Merging commands into skills removed a duplicate concept.
- Lesson for Odin (analysis): Copy: one concept for commands and skills; plugin = bundle + manifest + git-hosted JSON marketplace with version ranges; status line as an external command with JSON on stdin (no UI coupling); output styles as additive prompt layers fixed per session; a `/context` usage view; `/btw` side questions. Avoid: separate "commands" and "skills" systems; unbounded subagent descriptions.

### Gaps
- Name of the fourth built-in output style: not captured.

## 12. Claude Code: How do checkpoints/rewind, background tasks, plan mode, the task list, and sessions work?

### Takeaway
Claude Code snapshots files changed by its edit tools and can rewind code, conversation, or both. Background tasks write output to files that Claude reads. Plan mode is a permission mode whose instructions are appended as messages to keep the cache. Tasks (`TaskCreate` and others) replaced `TodoWrite` by default.

### Cited Findings
- Checkpoints track changes made by the file-editing tools. Open the menu with `/rewind` / `/undo` or Esc twice on an empty prompt. Actions include "Restore code and conversation" and "Restore conversation"; `/rewind` can also summarize from a selected message. Snapshots exist for the 100 most recent checkpoints; checkpoints are saved with the conversation (they work after resume); a retention sweep removes snapshots about 30 days after the last one. — [checkpointing, docs](https://code.claude.com/docs/en/checkpointing); [commands, docs](https://code.claude.com/docs/en/commands)
- Limits: "A file that only Bash commands changed isn't tracked." Bash changes to a file that the edit tools already changed are undone. Manual edits and edits from other sessions are normally not captured. — [checkpointing, docs](https://code.claude.com/docs/en/checkpointing)
- Background work: Ctrl+B backgrounds Bash commands and agents (press twice in tmux); `/tasks` lists background work; Claude reads a background task's output file with `Read` (`TaskOutput` removed in v2.1.277); `Monitor` streams output lines back; `TaskStop` stops a task. — [interactive mode, docs](https://code.claude.com/docs/en/interactive-mode); [tools reference, docs](https://code.claude.com/docs/en/tools-reference)
- Plan mode: permission mode `plan`; `/plan [description]`; `ExitPlanMode` presents the plan for approval. Plan mode and skill loading "append their instructions as conversation messages, so the cached prefix stays intact". — [permission modes, docs](https://code.claude.com/docs/en/permission-modes); [commands, docs](https://code.claude.com/docs/en/commands); [prompt caching, docs](https://code.claude.com/docs/en/prompt-caching)
- v2.1.47 fixed "plan mode being lost after context compaction". — [CHANGELOG](https://github.com/anthropics/claude-code/blob/main/CHANGELOG.md)
- Task list: `TaskCreate` / `TaskGet` / `TaskList` / `TaskUpdate` are the default on listed models; `TodoWrite` is disabled by default; Ctrl+T toggles the checklist. — [tools reference, docs](https://code.claude.com/docs/en/tools-reference); [interactive mode, docs](https://code.claude.com/docs/en/interactive-mode)
- Sessions page covers naming, resuming, branching, and switching (`--continue`, `--resume`). — [sessions, docs](https://code.claude.com/docs/en/sessions)
- The Agent SDK has pages for file checkpointing and "Persist sessions to external storage". — [Claude Code docs index](https://code.claude.com/docs/llms.txt)
- Codex comparison: open user requests to bring `/undo` back (issue #9203, 2026-01-14) and for a `/rewind` that reverts chat and code (issue #11626, 2026-02-12). Plan Mode was requested in issue #2101 (closed). Codex has an `update_plan` tool. — [openai/codex#9203](https://github.com/openai/codex/issues/9203); [openai/codex#11626](https://github.com/openai/codex/issues/11626); [openai/codex#2101](https://github.com/openai/codex/issues/2101); [agent-loop post](https://openai.com/index/unrolling-the-codex-agent-loop)

### Inferences
- Rewind of code plus conversation is a feature users miss when it is absent (Codex issues).
- Lesson for Odin (analysis): Copy: snapshot files touched by edit tools; offer restore code, restore conversation, or both; keep snapshots with the session and sweep them on a schedule; background tasks write to files; plan mode as a permission mode with appended instructions. Avoid: implying full undo. Show clearly that shell-made changes are not tracked.

### Gaps
- Claude Code transcript file format and location: not read. No source, cannot verify.

## 13. Claude Code: How do compaction, context editing, prompt caching, and memory files (CLAUDE.md, AGENTS.md, auto memory) work?

### Takeaway
Claude Code orders the prompt by change frequency to keep prefix-cache hits, compacts into a structured summary at a model-dependent threshold, and reloads instruction files after compaction. Memory has two parts: CLAUDE.md (human-written; AGENTS.md read since v2.1.277) and auto memory (Claude-written, indexed by MEMORY.md, load capped at 200 lines or 25KB).

### Cited Findings
- Before you type, context holds CLAUDE.md, auto memory, MCP tool names, and skill descriptions (AGENTS.md can load instead of CLAUDE.md). `/compact` replaces the conversation with a structured summary; most startup content reloads. Illustrative example: 22,225 tokens before `/compact`, 17,095 after. — [context window, docs](https://code.claude.com/docs/en/context-window)
- Automatic compaction runs at a model-dependent threshold; `/autocompact 500k` sets the point. — [context window, docs](https://code.claude.com/docs/en/context-window); [costs, docs](https://code.claude.com/docs/en/costs) (one of these two pages; my grep did not record which)
- Prompt caching: the API matches the request prefix exactly, so a change anywhere recomputes everything after it; Claude Code orders each request so rarely changing content comes first (system prompt, project context such as CLAUDE.md and auto memory, then conversation); a system prompt change invalidates everything; each model has its own cache, so a model switch recomputes the whole request. — [prompt caching, docs](https://code.claude.com/docs/en/prompt-caching)
- User report: cache TTL "silently regressed from 1h to 5m around early March 2026" (issue #46829, 2026-04-12, closed). — [anthropics/claude-code#46829](https://github.com/anthropics/claude-code/issues/46829)
- Compaction in Claude Code keeps architectural decisions, unresolved bugs, implementation details, and the five most recently accessed files; clearing old tool results is "the lightest" form of compaction; other long-horizon methods: structured note-taking (NOTES.md, the memory tool) and subagents that return 1,000–2,000-token summaries (2025-09-29; possibly outdated). — [Anthropic, "Effective context engineering for AI agents", 2025-09-29](https://www.anthropic.com/research/effective-context-engineering-for-ai-agents)
- Claude Code uses a hybrid: CLAUDE.md loaded up front; glob and grep fetch files just in time. — [context engineering post, 2025-09-29](https://www.anthropic.com/research/effective-context-engineering-for-ai-agents)
- CLAUDE.md locations: project `./CLAUDE.md` or `./.claude/CLAUDE.md`, `CLAUDE.local.md`, `~/.claude/CLAUDE.md`, organization-managed CLAUDE.md, `.claude/rules/`, `@path` imports. — [memory, docs](https://code.claude.com/docs/en/memory)
- AGENTS.md: read as project instructions when no `CLAUDE.md`, `.claude/CLAUDE.md`, or `CLAUDE.local.md` exists in cwd or above (requires v2.1.277+); provided by the built-in plugin `cc-plugin-agents-md@builtin`; setting `claude-md-and-agents-md` loads both; a subdirectory AGENTS.md loads when Claude reads a file there. — [memory, docs](https://code.claude.com/docs/en/memory)
- Auto memory: directory `~/.claude/projects/<project>/memory/`; "`MEMORY.md` acts as an index of the memory directory"; first 200 lines or 25KB of MEMORY.md load per session; machine-local; shared by all worktrees of one repository. — [memory, docs](https://code.claude.com/docs/en/memory)
- CHANGELOG v2.1.59: "Claude automatically saves useful context to auto-memory. Manage with /memory". — [CHANGELOG](https://github.com/anthropics/claude-code/blob/main/CHANGELOG.md)
- Users asked for AGENTS.md support for a long time: issue #6235 (2025-08-21, closed, 409 comments) and issue #31005 (2026-03-05, open). — [anthropics/claude-code#6235](https://github.com/anthropics/claude-code/issues/6235); [anthropics/claude-code#31005](https://github.com/anthropics/claude-code/issues/31005)

### Inferences
- Both harnesses converged on the same caching rule: stable prefix, append-only changes, per-model cache.
- Lesson for Odin (analysis): Copy: explicit prompt layers ordered by volatility; append-only state changes; structured compaction that re-injects instruction files and recent files; tool-result clearing as the cheapest step; memory as an index file plus topic files with a load cap; read both AGENTS.md and CLAUDE.md. Avoid: silent changes to cache policy (users notice through cost).

### Gaps
- Whether the Claude Code CLI uses the API "context editing" feature (automatic tool-result clearing) today: not confirmed in the docs read. No source, cannot verify.

## 14. Claude Code: How do sandboxing (sandbox-runtime), MCP, and tool search work?

### Takeaway
The Bash sandbox uses OS primitives (Seatbelt on macOS, bubblewrap on Linux/WSL2) plus a local proxy with a domain allowlist, built on the open-source `@anthropic-ai/sandbox-runtime`. Anthropic reports 84% fewer permission prompts. MCP tools are deferred by default and loaded through `ToolSearch`.

### Cited Findings
- Post "Beyond permission prompts: making Claude Code more secure and autonomous", David Dworken and Oliver Weller-Davies, 2025-10-20 (possibly outdated in detail): approval fatigue makes users approve without care; internal use showed sandboxing reduced permission prompts by 84%; filesystem and network isolation are both needed (without network isolation an agent can exfiltrate SSH keys; without filesystem isolation it can escape and get network access); Linux bubblewrap and macOS Seatbelt; restrictions apply to child processes; network only through a Unix domain socket to a proxy outside the sandbox that enforces domains and asks the user about new ones; sandbox-runtime open-sourced as a beta research preview that can sandbox arbitrary processes, agents, and MCP servers; Claude Code on the web keeps git credentials outside the sandbox and uses a git proxy with a scoped credential that checks, for example, that pushes go only to the configured branch. — [Anthropic sandboxing post, 2025-10-20](https://www.anthropic.com/engineering/claude-code-sandboxing)
- Current docs: the sandbox limits Bash, PowerShell, and Monitor commands and their child processes. It runs on macOS, Linux, and WSL2; "On native Windows, Claude Code runs commands unsandboxed." macOS uses Seatbelt; Linux/WSL2 need `bubblewrap` and `socat`. Network: no direct route out; a local proxy checks hosts against allowed domains, "which start empty". Settings include `excludedCommands` and `allowUnsandboxedCommands`. Modes: auto-allow (sandboxed commands run without prompts) or regular permissions. Built on `@anthropic-ai/sandbox-runtime` (github.com/anthropics/sandbox-runtime). — [Claude Code sandboxing, docs](https://code.claude.com/docs/en/sandboxing)
- MCP and tool search: tool search is on by default; `ToolSearch` loads deferred tools; `ENABLE_TOOL_SEARCH=false` turns it off; without tool search Claude uses `WaitForMcpServers`; servers that connect mid-turn have their tool names announced on the next request; with tool search, failed server connections are reported to Claude; Claude Code handles `list_changed` notifications; it answers `roots/list` with the launch directory plus added directories. — [Claude Code MCP, docs](https://code.claude.com/docs/en/mcp)
- "Introducing advanced tool use on the Claude Developer Platform", Bin Wu, 2025-11-24: Tool Search Tool cut tokens from about 77K to about 8.7K (85%); MCP eval accuracy rose from 49% to 74% (Opus 4) and from 79.5% to 88.1% (Opus 4.5); tools marked `defer_loading: true` stay out of the initial context, which keeps the system prompt and core tools cacheable; recommended when tool definitions exceed about 10K tokens or there are 10+ tools. Programmatic Tool Calling cut average tokens from 43,588 to 27,297 (37%). Tool Use Examples raised complex-parameter accuracy from 72% to 90%. The page does not mention Claude Code. — [Anthropic advanced tool use, 2025-11-24](https://www.anthropic.com/research/advanced-tool-use)
- Claude Code has a doc page "Run tool calls from code with Code Mode". — [Claude Code docs index](https://code.claude.com/docs/llms.txt)
- User request: "Allow MCP tools to be available only to subagent" (issue #6915, 2025-08-31, closed). — [anthropics/claude-code#6915](https://github.com/anthropics/claude-code/issues/6915)

### Inferences
- Claude Code (sandbox-runtime) and Codex (`linux-sandbox`, `network-proxy`) reached the same design: OS sandbox plus a local proxy with domain rules.
- Lesson for Odin (analysis): Copy: Seatbelt / bubblewrap with a proxy reached over a Unix socket; allowed domains start empty; the sandbox covers child processes; auto-allow inside the sandbox to cut prompts. For tools: defer rarely used definitions, keep core tools loaded, announce late MCP servers, and report MCP failures to the model. Avoid: loading every MCP schema at startup.

### Gaps
- I did not read the sandbox-runtime repository README directly. Its current feature list: No source, cannot verify.
- The user named `anthropic-experimental/sandbox-runtime`; current docs link `github.com/anthropics/sandbox-runtime`. I did not verify a move or redirect.

## 15. Claude Code: How does the Claude Agent SDK relate to Claude Code, and which harness lessons does Anthropic publish?

### Takeaway
The Agent SDK is Claude Code as a library: it runs the Claude Code binary and exposes the same tools, loop, sessions, permissions, and hooks to Python and TypeScript. Anthropic renamed it from "Claude Code SDK" in September 2025 because the harness serves non-coding agents too.

### Cited Findings
- "Build production AI agents with Claude Code as a library." The SDK gives "the same tools, agent loop, and context management that power Claude Code". It is "A library that runs the Claude Code binary" with built-in tools, permissions, sessions, and hooks. For other languages, run the CLI with `-p` and `--output-format json`. Managed Agents is the Anthropic-hosted harness option. — [Agent SDK overview, docs](https://code.claude.com/docs/en/agent-sdk/overview)
- SDK topics include the agent loop, sessions and external session storage, streaming input, approvals, structured outputs, custom tools, MCP, tool search, subagents, system-prompt changes, skills, plugins, permissions, hooks, file checkpointing, cost tracking, OpenTelemetry, todo tracking, hosting, secure deployment; one page says "TypeScript SDK V2 session API (removed)". — [Claude Code docs index](https://code.claude.com/docs/llms.txt)
- "Building agents with the Claude Agent SDK", Thariq Shihipar, 2025-09-29: renamed because Claude Code grew beyond coding and "powers most of" Anthropic's major agent loops (paraphrase of the post); principle "give your agents a computer"; loop: gather context → take action → verify work; start with agentic search (grep, tail) before semantic search; subagents for parallel work and isolated context; compaction; code generation is "precise, composable, and infinitely reusable"; verification by rules (lint), visual feedback, and LLM-as-judge, which "is generally not a very robust method". — [Agent SDK post, 2025-09-29](https://claude.com/blog/building-agents-with-the-claude-agent-sdk)
- "Effective harnesses for long-running agents", Justin Young, 2025-11-26: failure modes were doing too much at once, declaring victory early, and marking features done without end-to-end checks. Fix: an initializer agent writes `init.sh`, `claude-progress.txt`, and a first git commit; coding agents do one feature at a time, commit, and update progress; a JSON feature list (200+ features, all failing at start) where agents may change only `passes` ("It is unacceptable to remove or edit tests"); JSON because the model is less likely to overwrite it than Markdown; browser automation (Puppeteer MCP) for end-to-end tests; a fixed session-start routine (pwd, git log, progress file, feature list, `init.sh`, a basic e2e test). — [Anthropic long-running harness post, 2025-11-26](https://www.anthropic.com/research/effective-harnesses-for-long-running-agents)

### Inferences
- Both vendors ship one harness with many front-ends: Anthropic wraps the CLI binary as the SDK; OpenAI wraps core in the App Server.
- Lesson for Odin (analysis): Copy: one harness exposed as CLI, library, and headless JSON mode; never a second loop implementation for the SDK. Offer a built-in "long task" template: progress file, JSON feature list, git commits as checkpoints, init script, e2e check at session start.

### Gaps
- None material for this question.

## 16. TUI rendering: Which approach does Claude Code use, which problems (for example flicker) were reported, and how were they fixed? How does Codex compare?

### Takeaway
Claude Code now has two renderers: "classic" (output goes to the terminal's native scrollback) and "fullscreen" (alternate screen, only visible messages rendered, flat memory, mouse support), added to stop long-standing flicker. Codex uses Ratatui + crossterm; its users push back when changes break native scrolling and copy/paste.

### Cited Findings
- Fullscreen rendering "eliminates flicker, keeps memory usage flat in long conversations, and adds mouse support". It "draws the interface on the terminal's alternate screen buffer, like `vim` or `htop`, and only renders messages that are currently visible." It is a "research preview". Switch with `/tui fullscreen` or `/tui default`; env vars `CLAUDE_CODE_NO_FLICKER=1` (fullscreen) and `CLAUDE_CODE_DISABLE_ALTERNATE_SCREEN=1` or `CLAUDE_CODE_NO_FLICKER=0` (classic). Screen-reader mode uses the classic renderer. — [Claude Code fullscreen rendering, docs](https://code.claude.com/docs/en/fullscreen)
- CHANGELOG timeline (versions, not dates): 2.1.53, 2.1.69 ("terminal flicker caused by animated elements at the scrollback boundary"), 2.1.83, 2.1.84 flicker fixes; 2.1.89 added `CLAUDE_CODE_NO_FLICKER=1` "to opt into flicker-free alt-screen rendering with virtualized scrollback"; 2.1.97 focus view (Ctrl+O); 2.1.101 fixed flicker and "terminal scrollback being wiped during long sessions" in non-fullscreen mode; 2.1.110 added `/tui` and the `tui` setting; 2.1.132 added `CLAUDE_CODE_DISABLE_ALTERNATE_SCREEN=1` "to keep the conversation in the terminal's native scrollback"; 2.1.152 "recycling the renderer's style pool" for very long sessions; 2.1.239 new installs on Bedrock, Vertex, Foundry "now start in fullscreen"; 2.1.292 fixed full-screen clears on resize in iTerm2; 2.1.326–2.1.329 fixed lines lost or repeated in scrollback; 2.1.327 named the non-fullscreen renderer `/tui classic` and fixed scrambled scrollback in Ghostty on resize. — [Claude Code CHANGELOG](https://github.com/anthropics/claude-code/blob/main/CHANGELOG.md)
- User reports: "In-progress Call causes Screen Flickering" (issue #769, 2025-04-12, still open); "Terminal Flickering" (issue #1913, 2025-06-10, closed); "Terminal Scrolling Uncontrollably During Claude Code Interaction" (issue #3648, 2025-07-16, closed); "Console scrolling top of history when claude add text to the console" (issue #826, 2025-04-19, open). — [#769](https://github.com/anthropics/claude-code/issues/769); [#1913](https://github.com/anthropics/claude-code/issues/1913); [#3648](https://github.com/anthropics/claude-code/issues/3648); [#826](https://github.com/anthropics/claude-code/issues/826)
- Codex TUI: "a fullscreen TUI built with Ratatui" (README, 2026-05-22); dependencies `ratatui`, `crossterm`, `vt100`, `syntect`, `pulldown-cmark`. — [README at 36a71a8](https://github.com/openai/codex/blob/36a71a88bf9c647fd039fbb32e64b647817623e6/codex-rs/README.md); [tui/Cargo.toml](https://github.com/openai/codex/blob/main/codex-rs/tui/Cargo.toml)
- Codex user report "Don't mess with the native TUI" (issue #8344, 2025-12-19, codex-cli 0.76.0, closed): "Don't break scrolling, copy/paste"; the user says Codex's value is that it works anywhere a standard terminal works. — [openai/codex#8344](https://github.com/openai/codex/issues/8344)
- Codex on Windows: terminal windows repeatedly pop up during use (issues #48059 and #48074, 2026-09-25, closed). — [#48059](https://github.com/openai/codex/issues/48059); [#48074](https://github.com/openai/codex/issues/48074)
- The Codex TypeScript TUI (2025) used Ink. — [discussion #1174, 2025-05-30](https://github.com/openai/codex/discussions/1174)

### Inferences
- Users split into two groups: one wants native scrollback, copy/paste, and terminal search; the other wants a stable, flicker-free full-screen view. Claude Code kept both renderers for this reason (inference from the env vars and `/tui classic`).
- The long tail of terminal-specific bugs (Ghostty, iTerm2, tmux, Windows Terminal) shows that terminal rendering needs a test matrix.
- Lesson for Odin (analysis): Use ratatui + crossterm (proven by Codex). Offer two modes from v1: inline mode that commits finished messages to native scrollback, and alt-screen mode with a virtualized message list (render only visible rows, flat memory, mouse). Redraw only changed cells; never full-clear on resize; keep animations away from the scrollback boundary; snapshot-test in Ghostty, iTerm2, kitty, tmux, Windows Terminal, and screen-reader mode.

### Gaps
- The UI framework under Claude Code's renderer (for example React/Ink): not stated in any source read. No source, cannot verify.
- How Codex commits output to native scrollback today: not read. No source, cannot verify.

## 17. Both: Which features do users value most, and which weaknesses or complaints recur?

### Takeaway
Top-reacted issues show the same themes on both trackers: usage limits and token cost, model-quality regressions, rendering and scrolling, missing undo or rewind, interoperability (AGENTS.md, skills, ACP, IDEs, Linux), and multi-account support. Requests that both vendors later shipped (hooks, plan mode, subagents, MCP, status line) show what users value.

### Cited Findings
Method: top 30 issues per repository by GitHub "reactions" sort, fetched 2026-11-22. All items are user reports.

Codex (openai/codex):
- Cost and limits: "Burning tokens very fast" (#14593, 2026-03-13, closed, 630 comments); "rate-limit cost per token jumped ~10-20x since June 16" (#28879, 2026-06-18, closed); "Make the temporary removal of the 5-hour usage limit permanent" (#34035, open). — [#14593](https://github.com/openai/codex/issues/14593); [#28879](https://github.com/openai/codex/issues/28879); [#34035](https://github.com/openai/codex/issues/34035)
- Safety: "Told to reboot a server, it destroyed systemd, destroyed containers, ran random scripts, cost me $10,000+" (#59060, 2026-11-03, closed, 440 comments). — [#59060](https://github.com/openai/codex/issues/59060)
- Resource use: "Codex SQLite feedback logs can write ~640 TB/year and rapidly consume SSD endurance" (#28224, 2026-06-14, closed); desktop app triggers `syspolicyd` / `trustd` CPU and memory runaway on macOS (#25719, open). — [#28224](https://github.com/openai/codex/issues/28224); [#25719](https://github.com/openai/codex/issues/25719)
- Visibility: "Codex Desktop no longer shows visible context/token usage indicator" (#23794, 2026-05-21, closed). — [#23794](https://github.com/openai/codex/issues/23794)
- Requests later closed (features shipped or resolved): Event Hooks (#2109), Plan Mode (#2101), Subagent Support (#2604), MCP support (#5), status line (#17827), JetBrains extension (#4313), Linux desktop app (#11023), Remote Development in desktop app (#10450), Remote Control (#9224), exclude sensitive files (#2847), rename threads (#12564), 1M-token context for GPT-5.5 (#19464). — [#2109](https://github.com/openai/codex/issues/2109); [#2101](https://github.com/openai/codex/issues/2101); [#2604](https://github.com/openai/codex/issues/2604); [#5](https://github.com/openai/codex/issues/5); [#17827](https://github.com/openai/codex/issues/17827); [#4313](https://github.com/openai/codex/issues/4313); [#11023](https://github.com/openai/codex/issues/11023); [#10450](https://github.com/openai/codex/issues/10450); [#9224](https://github.com/openai/codex/issues/9224); [#2847](https://github.com/openai/codex/issues/2847); [#12564](https://github.com/openai/codex/issues/12564); [#19464](https://github.com/openai/codex/issues/19464)
- Still open: bring `/undo` back (#9203); `/rewind` of chat and code (#11626); LSP integration (#8745); IDE-integrated diff/approval (#2998); setting to disable "auto-resolve in 60 seconds for questions" (#28969); sound when a task finishes (#3962); standalone Windows installer (#13993). — [#9203](https://github.com/openai/codex/issues/9203); [#11626](https://github.com/openai/codex/issues/11626); [#8745](https://github.com/openai/codex/issues/8745); [#2998](https://github.com/openai/codex/issues/2998); [#28969](https://github.com/openai/codex/issues/28969); [#3962](https://github.com/openai/codex/issues/3962); [#13993](https://github.com/openai/codex/issues/13993)

Claude Code (anthropics/claude-code):
- Cost and limits: "Instantly hitting usage limits with Max subscription" (#16157, 2026-01-03, open, 1,499 comments); "Claude Max plan session limits exhausted abnormally fast since March 23, 2026" (#38335, open, 878 comments); cache TTL regression 1h → 5m (#46829, closed). — [#16157](https://github.com/anthropics/claude-code/issues/16157); [#38335](https://github.com/anthropics/claude-code/issues/38335); [#46829](https://github.com/anthropics/claude-code/issues/46829)
- Model behavior: "Claude Code is unusable for complex engineering tasks with the Feb updates" (#42796, 2026-04-02, closed, 583 comments); "You're absolutely right!" (#3382, closed); repetitive rhetorical tics (#77136, open). — [#42796](https://github.com/anthropics/claude-code/issues/42796); [#3382](https://github.com/anthropics/claude-code/issues/3382); [#77136](https://github.com/anthropics/claude-code/issues/77136)
- Rendering: flicker and scroll issues #769, #1913, #3648, #826 (section 16). — [#769](https://github.com/anthropics/claude-code/issues/769)
- Interoperability: AGENTS.md (#6235, closed; #31005, open); Agent Client Protocol (#6686, closed); XDG Base Directory spec (#1455, 2025-05-31, open); Visual Studio 2026 (#15942, open); official Linux desktop build (#65697, closed). — [#6235](https://github.com/anthropics/claude-code/issues/6235); [#31005](https://github.com/anthropics/claude-code/issues/31005); [#6686](https://github.com/anthropics/claude-code/issues/6686); [#1455](https://github.com/anthropics/claude-code/issues/1455); [#15942](https://github.com/anthropics/claude-code/issues/15942); [#65697](https://github.com/anthropics/claude-code/issues/65697)
- UX: AskUserQuestion "No response after 60s — continued without an answer" (#73125, closed); the current tools reference says questions "stay open until you answer them by default". "Add Option to Always Show Claude's Thinking" (#8477, closed); VS Code diff-review UI (#33932, open). — [#73125](https://github.com/anthropics/claude-code/issues/73125); [tools reference, docs](https://code.claude.com/docs/en/tools-reference); [#8477](https://github.com/anthropics/claude-code/issues/8477); [#33932](https://github.com/anthropics/claude-code/issues/33932)
- Accounts and privacy: multi-account switching (#18435, #36151, #27302, open); phone verification (#34229, open, 742 comments); "Privacy violation in User-Agent header" (#107757, 2026-11-05, open). — [#18435](https://github.com/anthropics/claude-code/issues/18435); [#36151](https://github.com/anthropics/claude-code/issues/36151); [#27302](https://github.com/anthropics/claude-code/issues/27302); [#34229](https://github.com/anthropics/claude-code/issues/34229); [#107757](https://github.com/anthropics/claude-code/issues/107757)
- Vendor-side evidence of value: sandboxing cut permission prompts 84% (approval fatigue is a real cost). — [Anthropic sandboxing post, 2025-10-20](https://www.anthropic.com/engineering/claude-code-sandboxing)

### Inferences
- Reaction counts are a biased proxy (vocal users, billing anger). They still show stable themes across both tools.
- Both tools added a 60-second auto-answer for agent questions, and users disliked it in both. Claude Code changed the default.
- Lesson for Odin (analysis): Copy what users asked for and got: hooks, plan mode, subagents, MCP, status line, rewind, IDE and remote control, AGENTS.md and skills compatibility. Prioritize: (1) always-visible context and token usage plus per-feature cost attribution; (2) safe defaults with protected and critical paths and approvals for destructive commands; (3) rewind of code and conversation; (4) stable rendering with native scrollback as an option; (5) never auto-answer user questions by default; (6) XDG base directories; (7) bounded local logging and disk writes; (8) no personal data in User-Agent headers.

### Gaps
- No official survey or usage ranking of the "most valued" features was found for either tool. No source, cannot verify.

### V4A apply_patch details (fetched 2026-11-22)

Source: https://developers.openai.com/cookbook/examples/gpt4-1_prompting_guide
(redirect target of cookbook.openai.com; marked "archived"). The tool takes
one string parameter `input`. Files: `*** Add File:`, `*** Update File:`,
`*** Delete File:` between `*** Begin Patch` and `*** End Patch`; context
lines start with a space, removed lines with `-`, added with `+`; guidance is
3 lines of context before and after, and `@@ class/function` lines when the
context is not unique. The inline reference parser also accepts
`*** Move to:` and `*** End of File`, and matches context exactly, then
without trailing whitespace, then trimmed.

## Update check, 2026-11-22 (secondary sources only)
- Codex CLI 0.167–0.170 (2026-11-06 to ~11-18): agent command center, unread markers, inline image previews (0.167.0); provider picker, a side-conversation pane, audio attachments (0.168.0); several side-chat tabs, searchable past tasks, collapsible turn details (0.169.0). — [Havoptic: Codex November 2026](https://www.havoptic.com/releases/openai-codex/2026/11), [Releasebot](https://releasebot.io/updates/openai/codex) (secondary; summaries, not GitHub release notes)
- Claude Code 2.1.308–2.1.318 (2026-10-22 to 11-03): about 582 changelog entries, mostly fixes; highlights named include subagent effort and `claude -p` exit codes. — [Claude World](https://claude-world.com/articles/claude-code-november-2026-whats-new/) (secondary). Official changelog: https://code.claude.com/docs/en/changelog (not read in full).
- Lesson for Odin (analysis): Odin already has a side question (`/btw`), session search (`odin sessions --search`), and an attach view for running sessions; no new direction from this check.

- Claude Code CLI limits (print mode only): `--max-budget-usd` stops the run once estimated spend reaches the amount; checked against the client-side estimate; subagent spend counts; spend can pass the cap; totals restored by `--continue`/`--resume` do not count. `--max-turns` limits agentic turns, no limit by default. — [CLI reference](https://code.claude.com/docs/en/cli-reference) (fetched 2026-11-23, verbatim table rows)

## Update 2026-11-23 (changelogs; verbatim unless marked summary)
- Claude Code 2.1.330 (20 Nov): "Changed more `rm` commands aimed at the root, home, a top-level folder or the working folder to ask for approval; where nobody can answer, they're refused". Recurring scheduled tasks and `/loop` run up to 30 days instead of 7. 2.1.327 (17 Nov): `ExitWorktree` asks "before removing a worktree that may hold unsaved work"; arrow keys on most permission prompts stop at No instead of wrapping; auto mode ignores more allow rules that run any package, like `Bash(pnpm dlx *)`. 2.1.325 (13 Nov, summary): `/cost` and `--max-budget-usd` count a mod's model calls. 2.1.323 (12 Nov, summary): a hook progress heartbeat every 30 seconds. — [Claude Code changelog](https://code.claude.com/docs/en/changelog) (first ~80k of 1.4M characters read)
- Codex 0.171.0 (20 Nov): "Preserve active additional context across compaction"; "Add per-item retention policies for injected history"; "Expose thread costs in statusline state"; configurable undo/redo shortcuts in the composer. 0.170.0 (18 Nov, summary): fixed child threads "losing existing sandbox restrictions". — [Codex releases](https://github.com/openai/codex/releases) (page 1; headers show no year)
- Check 2026-11-23 (later): Claude Code changelog top entry still 2.1.330 (20 Nov). Codex releases after 0.171.0 are pre-releases 0.173.0-alpha.1–4 and 0.172.0-alpha.2.1 (20–23 Nov) with no notes. Odin already covers the 0.171.0 items it can: compaction starts a new thread, so folder instructions and the `<mode>` note are sent again; the status line input has `cost.total_cost_usd`. — [Claude Code changelog](https://code.claude.com/docs/en/changelog), [Codex releases](https://github.com/openai/codex/releases) (first 40k characters of each)
- Codex `shell_environment_policy` (summary of the page, not verbatim): options `inherit` (all | core | none), `ignore_default_excludes`, `exclude`, `include_only`, `set`, plus newer `filters`. `ignore_default_excludes` defaults to true: "Keep variables containing KEY, SECRET, or TOKEN before other filters run"; false applies those name exclusions. Odin always removes names with KEY, TOKEN, SECRET, PASSWORD, PASSWD, CREDENTIAL or AUTH (except SSH_AUTH_SOCK, GPG_AGENT_INFO), a superset. — [Codex config reference](https://learn.chatgpt.com/docs/config-file/config-reference) (read 2026-11-23; section from a model summary)
- Codex 0.172.0 (published 2026-11-24; summary of the release body, read 2026-11-27 via https://api.github.com/repos/openai/codex/releases/latest): `codex exec resume` restores the saved sandbox permissions, working directory and workspace roots unless overridden; optional stdio MCP servers with cached tool lists start on their first tool call; an approval reviewer can be set per connected app tool in `config.toml`; Tab completes arguments of some slash commands. Latest pre-release seen: 0.174.0-alpha.8 (2026-11-26), notes not read. Odin: resume keeps the thread's folder (`Thread::resume`) but applies the current `--sandbox`/`--mode` flags, not saved ones, so a resumed session cannot start looser than the flags say (own design, not sourced). Lazy MCP start not built; `--tool-search` already defers tool definitions.
- Claude Code 2.1.332 and 2.1.331 (CHANGELOG, https://raw.githubusercontent.com/anthropics/claude-code/main/CHANGELOG.md, read 2026-11-27; the file shows no dates): after three cut-off summary replies, the last retry asks for a shorter summary; a new `PreSkillShellCommand` hook event can refuse a skill's inline shell commands; MCP servers can supply skills (beta, `server:skill`); the UI warns when part of a session could not be saved or a resumed session's earlier messages were not loaded. Odin: `Engine::summarize` now retries once with a "shorter" request when the first summary hit the output limit, and marks a second cut-off summary (test `a_cut_off_summary_is_asked_again_shorter`). Not built: `PreSkillShellCommand` (Odin skills run no inline shell), MCP-supplied skills.
