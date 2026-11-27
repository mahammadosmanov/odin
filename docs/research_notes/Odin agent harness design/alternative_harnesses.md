# Alternative coding-agent harnesses (state as of 2026-11-22)

Note: pages were read through a summarizing fetch tool, not raw. Items marked "page does not say" were not on the fetched page. Lessons are analysis, not sourced fact.

## Per-harness facts and design decisions

### Takeaway
Pi and mini-swe-agent bet on a tiny core. Aider, Amp, OpenCode, Goose, OpenHands add one distinctive mechanism each. Several projects changed owner, name, or language by Nov 2026.

### Cited Findings

**Pi (pi-mono)**
- Blog dated 2025-11-30. TypeScript on Node.js (inferred by the fetch tool, not stated). Default tools: read, write, edit, bash. grep/find/ls exist but are off by default. System prompt plus tool definitions under 1,000 tokens. — [Zechner blog](https://mariozechner.at/posts/2025-11-30-pi-coding-agent/)
- Built on provider APIs directly, not the Vercel AI SDK. Tool args are TypeBox schemas validated with AJV. Custom retained-mode TUI with differential rendering. — [Zechner blog](https://mariozechner.at/posts/2025-11-30-pi-coding-agent/)
- Deliberate omissions: no MCP (cites Playwright MCP ~13.7k and DevTools MCP ~18k tokens per session; prefers CLI tools plus README, progressive disclosure), no sub-agents, no built-in todos or plan mode, no background bash (use tmux), no permission prompts (YOLO). — [Zechner blog](https://mariozechner.at/posts/2025-11-30-pi-coding-agent/)
- Customization: AGENTS.md hierarchy, markdown slash-command templates, JSON custom models/providers, themes, custom tools, JSON streaming and RPC headless modes. Sessions: continue, resume, branching, HTML export, cost tracking. — [Zechner blog](https://mariozechner.at/posts/2025-11-30-pi-coding-agent/)
- Benchmark: Terminal-Bench 2.0 with Claude Opus 4.5, 5 trials per task; scores only in images, so no numbers. Author notes minimal tmux-only Terminus 2 ranks well. — [Zechner blog](https://mariozechner.at/posts/2025-11-30-pi-coding-agent/)
- Repo (now under `earendil-works` org, MIT, 241 open issues, date not shown): packages chord, pi-telemetry, pi-ai, pi-durable, pi-agent-core, pi-coding-agent, pi-tui. Extensions, skills, prompt templates, themes bundled as packages shared by npm/git. New contributors' issues and PRs are auto-closed by default. — [pi-mono](https://github.com/badlogic/pi-mono)
- The `/tree` session tree was not on the fetched pages: No source, cannot verify.
- Lesson for Odin (analysis): copy tiny tool set plus tiny prompt, and a layered crate split (ai / agent-core / tui). Keep MCP optional, not core. Keep permissions as an opt-in layer.

**mini-swe-agent**
- Python. Agent class about 100 lines. Bash only, no tool-calling interface needed. Each action runs via subprocess.run (independent, stateless shell). Linear message history. "Scores >74%" on SWE-bench Verified (README claim; page undated). Rationale: models improved, so the SWE-agent tools are no longer needed; linear history and independent actions ease debugging, sandboxing, scaling. — [repo](https://github.com/SWE-agent/mini-swe-agent)
- Lesson (analysis): the loop is a clean base for Odin. Stateless per-command exec makes sandboxing trivial. Keep a bash-only mode as a benchmark baseline.

**Aider**
- Repo map: whole-repo map of files with key classes/functions and signatures. Graph ranking over files (nodes) and dependencies (edges) picks the most referenced identifiers. Budget `--map-tokens`, default 1k, dynamic. Page does not mention tree-sitter (No source, cannot verify here). Related blog dated about 2023-10-22 (from URL; may be outdated). — [repomap docs](https://aider.chat/docs/repomap.html)
- Architect/editor mode, published 2024-09-26: architect proposes in free text, editor turns it into edits. o1-preview + o1-mini/DeepSeek editor (whole) 85.0%; o1-preview solo 79.7%; Sonnet 3.5 self-pair 80.5% vs 77.4%. Possibly outdated (old models). — [architect post](https://aider.chat/2024/09/26/architect.html)
- Edit formats: whole, diff (search/replace blocks), diff-fenced (for Gemini), udiff (reduces GPT-4 Turbo lazy coding), editor-diff/editor-whole. — [edit formats](https://aider.chat/docs/more/edit-formats.html)
- Lesson (analysis): pick the edit format per model, keep it swappable. A ranked, budgeted repo map is a cheap context tool. Treat architect/editor as an optional two-model pipeline.

**OpenCode**
- Repo now `anomalyco/opencode` (MIT, ~2.7k open issues, ~1.3k PRs). Docs show a "v2": npm `@opencode/cli`, brew `opencode-v2`, installer `opencode.ai/v2/install`, `specs/v2` dir; older mise versions install OpenCode 1. Surfaces: TUI/CLI, desktop (mac/Win/Linux), web (`opencode pair` one-time link, 5 min expiry), Docker. Agents: build (full access), plan (read-only, edits denied), general subagent via `@general`; Tab switches build/plan. Plugins, MCP, custom commands exist. — [docs](https://opencode.ai/docs/), [repo](https://github.com/sst/opencode)
- Client/server design, LSP integration, models.dev: not on fetched pages. No source, cannot verify.
- Lesson (analysis): separate agent core from UIs (same core for TUI, desktop, web). Plan/build as two permission profiles is a simple pattern.

**Goose (Block)**
- Now part of the Agentic AI Foundation at the Linux Foundation, Apache-2.0. Core is Rust, with Python and Kotlin bindings. Repo has `oi-kit` (alpha; state machine, operations, tools, providers, context management; native, server, or WebAssembly) and `goose` built on it. Over 85 providers, in-process local models. UIs: desktop app, CLI, `goose acp` (Agent Client Protocol) used by Desktop to reach its backend. MCP for extensions. — [repo](https://github.com/block/goose) (undated; 2026 footer)
- Recipes: not described on the fetched page. No source, cannot verify.
- Lesson (analysis): a reusable Rust agent kit plus a thin app is close to Odin's goal. ACP as the UI-to-backend protocol is worth studying.

**Gemini CLI**
- Apache-2.0, npm/TypeScript (inferred). Tools: filesystem, shell, web fetch/search. GEMINI.md context, MCP via settings.json, checkpointing, sandbox, extensions and custom commands. Free individual access moved to Antigravity CLI (`agy`) on 2026-06-18. Gemini CLI now kept for enterprise Code Assist; not optimized for Gemini 4+. — [repo](https://github.com/google-gemini/gemini-cli)
- Lesson (analysis): product-level risk. Vendor-owned harnesses can be re-scoped, so Odin should stay model-neutral.

**Amp (Sourcegraph/Amp)**
- Multi-model, "opinionated", drops unused features; cloud "orbs" per thread; shared threads; same agent in web, apps, CLI. Oracle, Modes, Subagents, Toolboxes are listed but not detailed on the fetched page. — [manual](https://ampcode.com/manual)
- Handoff (2025-10-23): replaced compaction because it is lossy and encourages long meandering threads. User states a goal; Amp drafts a new-thread prompt and file list; user edits it. `/handoff <goal>`. — [Handoff post](https://ampcode.com/news/handoff)
- Oracle details: No source, cannot verify.
- Lesson (analysis): goal-directed handoff to a fresh thread, with an editable draft, beats silent summarization. Consider it as Odin's primary context reset.

**OpenHands Software Agent SDK**
- Paper arXiv 2511.03690, submitted 2025-11-05, revised 2026-04-22, MLSys 2026. V1 claims fewer system failures than V0, negligible event-sourcing overhead, sandboxed execution, built-in security analysis, local-to-remote execution via REST/WebSocket. — [arXiv](https://arxiv.org/abs/2511.03690)
- Repo packages: openhands-sdk, -tools, -agent-server, -workspace. Python core plus TypeScript client. Tools: TerminalTool, FileEditorTool, TaskTrackerTool. Workspaces: local, Docker, Kubernetes. Skills from a public extensions marketplace. Badge score 77.6 (benchmark unnamed). — [repo](https://github.com/OpenHands/software-agent-sdk)
- Lesson (analysis): event-sourced state makes replay, remote run, and UI sync simple. Workspace as a swappable trait (local / container).

**Crush (Charm)**
- Go (inferred). License FSL-1.1-MIT. ~29.2k stars, 305 open issues (snapshot ~2026-11-21). Providers from Catwalk database, auto-updated (can disable). Tools: bash, view, ls, grep, edit, sourcegraph. LSP via `lsp add`. MCP: stdio/http/sse, OAuth, experimental channels. `crush serve` shares a workspace (sessions, permissions, LSP, MCP) across clients. Permissions ask by default, allow/deny rules, `--yolo`; read-only bash auto-runs. Hooks "preliminary". Config `crushrc` is treated as trusted code. — [repo](https://github.com/charmbracelet/crush)
- Lesson (analysis): shared model catalog as data is good. Allow-list read-only commands for fewer prompts. Server mode for multi-client.

## Minimal-core evidence
- Pi: sub-1,000-token prompt, 4 tools, Terminal-Bench 2.0 run; numbers not readable. — [blog](https://mariozechner.at/posts/2025-11-30-pi-coding-agent/)
- mini-swe-agent: bash only, >74% SWE-bench Verified (self-reported). — [repo](https://github.com/SWE-agent/mini-swe-agent)

## Weaknesses and complaints
- Only structural signals found: OpenCode ~2.7k open issues; Crush 305 open issues and preliminary hooks; Pi no permissions by design; Gemini CLI free tier ended; Goose oi-kit alpha. User complaints from forums: No source, cannot verify (not searched).

### Gaps
- Not fetched: Goose recipes docs, Amp oracle/subagents/modes pages, OpenCode LSP/server docs and models.dev usage, Pi extension and session-tree docs, Aider tree-sitter source, Gemini CLI compaction/subagents, OpenHands condenser docs, mini-swe-agent docs detail.
- No secondary-source reviews gathered.

## Update 2026-11-23 (changelogs; verbatim unless marked summary)
- pi 1.6.0 (2026-11-20): Esc gives interrupted tool calls an "Operation aborted" result, so every tool call gets a result. 1.5.1 (2026-11-09): idle prompt-cache warming "for up to 30 minutes between runs", default `"idle"`, shown as a "Cache warmed: $<total>" line; grep "now takes context lines from ripgrep". 1.3.0 (2026-10-15, summary): "tools added mid-conversation no longer invalidate the prompt cache". — [pi CHANGELOG](https://raw.githubusercontent.com/earendil-works/pi/refs/heads/main/packages/coding-agent/CHANGELOG.md) (first ~40k of 733k characters verbatim)
- pi 1.5.2 (2026-11-10): when a session's folder is gone, interactive mode offers "`Continue`, `Fork`, or `Cancel`". 1.6.0: the resume command on exit is on its own line, for triple-click. 1.5.1: `pi auth login <provider>` signs in from the shell. — [pi CHANGELOG](https://raw.githubusercontent.com/badlogic/pi-mono/main/packages/coding-agent/CHANGELOG.md) (read 2026-11-25). Odin: `--resume` now refuses a missing folder with one clear error (no prompt); the exit resume line was already its own line (`crates/odin-cli/src/ui.rs`); keys stay in env vars.
- pi 1.6.0 (2026-11-20): find path patterns are relative to the search directory; use "`**/src/*.ts`" for any depth. — same changelog. Odin's `glob` already matches relative to its root (`crates/odin-tools/src/search.rs`); it now adds a `try **/<pattern>` hint when a slash-free pattern finds nothing.
- pi [Unreleased] (read 2026-11-25): bash tool output gains `full_output_error`, the reason truncated output could not be saved; pi no longer crashes when that save fails. `after_provider_response` now also fires on HTTP 4xx/5xx and each retry. A session with about 120k entries after compaction failed to load (stack overflow). — same changelog. Odin: `cap` now says why a save failed (`full output not saved: <error>`). Odin has no `after_provider_response` hook event; not built (no owner need recorded). Odin's `SessionLog::read` loads 200,000 entries in about 0.6 s (test `a_log_of_200k_entries_loads`, run 2026-11-27); `Thread::resume` loads 100,000 messages in about 0.3 s (test `resume_handles_a_very_long_log`). pi also fixed bash returning "(no output)" when output ended with a line over 50KB then an empty line; Odin keeps it (test `output_ending_in_a_huge_line_then_a_blank_line_is_kept`).
- OpenCode v2.3.1 (18 Nov): shell commands still running at their timeout "now move to the background instead of being killed"; "Background compaction is now on by default". v1.19.6 (17 Nov): an oversized request body "now starts compaction and a retry instead of failing the turn". v2.3.0 (13 Nov): subagents always run in the background; "Agents are now told when their session is a fork." v2.2.7 (summary): "Shell results end with `Exit code: N`." v2.2.5 (summary): when `oldString` is not found, the error shows "the file's closest lines". — [OpenCode releases](https://github.com/anomalyco/opencode/releases) (first ~40k characters verbatim)
- OpenCode v1.19.6 (published 2026-11-17; repository now `anomalyco/opencode`; summary of the release body, read 2026-11-27 via https://api.github.com/repos/sst/opencode/releases/latest): when a session's image history passes 25 MiB, the oldest images are replaced with a placeholder; a provider "request body too large" error now starts compaction and a retry. Odin: images stay in history (append-only, for the prompt cache and preserved thinking); on HTTP 413 the error says to `/rewind` or `/new` (`.rps/MEMORY.md`, 2026-11-23: compact-and-retry rejected because the summary request carries the same oversized history). Not built; an image-trimming summarizer would need an owner decision on rewriting history.
- Gemini CLI v0.71.0 and v0.71.1 (2026-11-24; https://raw.githubusercontent.com/google-gemini/gemini-cli/main/docs/changelogs/latest.md and the releases API, read 2026-11-27): PowerShell command parsing runs off the UI loop (no spinner freeze), and shell parse results are cached across policy evaluation, confirmation and execution. Odin parses a command once per guard check and spends 0.054 ms per tool call (`scripts/check-budgets.sh`, Q6), so no change; Odin has no PowerShell path.
- Goose v1.61.1 (2026-11-26; repository now `aaif-goose/goose`; body only partly read, from a model summary, via https://api.github.com/repos/block/goose/releases/latest): imported sessions no longer carry over tool approval state, so tools do not auto-run on load; imports keep local extensions and the mode but drop recipe retry settings, values and provider session ids. Odin: `Thread::resume` ignores `Decision` entries (`crates/odin-core/src/thread.rs`), so allow-for-session answers are never restored; a resumed session starts with the mode and rules of the new command line.
