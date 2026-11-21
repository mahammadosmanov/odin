# Current project state

Updated: 2026-11-22
RPS protocol: `.rps/PROTOCOL.md` (starter 0.1.0)
Stage: implementation (M0 + M1 done; M2 terminal UI next)
Profile: P1 (provisional: personal tool, one owner, no external users)

## Product and current objective

Odin: a Rust AI agent harness (agent loop, tools, context, protocol-first
engine, terminal UI). Objective now: M2 terminal UI (see `docs/PLAN.md` §8).

## Canonical document map

- Configuration: `Cargo.toml` (workspace), `.rps/PROJECT.yaml`
- Product/PRD + architecture + decisions + roadmap: `docs/PLAN.md`
- Research: `docs/reports/Odin agent harness design.md`,
  `docs/research_notes/Odin agent harness design/`
- Verification: `cargo fmt --check && cargo clippy --all-targets -- -D warnings && cargo test`

## Important constraints and decisions

- Decisions D1–D12 in `docs/PLAN.md` §10 (Rust, own provider clients,
  protocol-first, ratatui, JSONL + SQLite, functional crate names, subprocess
  extensions first, no A2A, session tree, separate approval/sandbox axes,
  plain-English commands, TUI before eval runner).
- Owner instruction (2026-11-22): work autonomously; do not ask; keep going.
  Local commits are checkpoints; no push, no paid API calls, no secrets read.
- Tests never call real model APIs or the network.

## Active work

- Change: M2 terminal UI (not started).
- Workspace/branch/commit: `main`, local only (no remote).
- Implementation status (M1 done): crates odin-protocol, odin-llm (Anthropic,
  OpenAI-compatible, scripted; SSE), odin-tools (read/write/edit/bash/grep/glob),
  odin-core (engine loop, guard, session log, AGENTS.md chain), odin-cli
  (`odin exec`, `odin sessions`). Release binary 7.2 MB.
- Uncommitted or parallel work: none.

## Verification evidence

- 2026-11-22, commit 8750147: `cargo fmt --check` OK; `cargo clippy --all-targets -- -D warnings` OK;
  `cargo test` 57 passed (protocol 3, llm 22, tools 10, core 16, cli e2e 3, plus
  doc/empty suites). macOS 27.2.1 arm64, rustc 1.98.1.
- End-to-end: `odin exec` against a local fake Anthropic SSE server over HTTP:
  tool loop, thinking replay, request N is a byte prefix of request N+1.
- Not run: any real provider call (no keys used by design). Not run: Linux build.

## Blockers / unknowns / risks

- No local LLM model installed (Ollama present, no models). Real end-to-end
  runs need the owner (API key or `ollama pull`).
- Usage limit hit once on 2026-11-22 during parallel research; keep subagent use small.

## Next safe action

M2 step 1: `odin-tui` crate with an inline renderer (ratatui + crossterm),
input box, streaming agent text, tool lines, approval prompt, footer; `odin`
with no subcommand starts it. Owner check when awake: run
`ANTHROPIC_API_KEY=... odin exec "summarize this repo"` in a test folder.
