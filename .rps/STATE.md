# Current project state

Updated: 2026-11-22
RPS protocol: `.rps/PROTOCOL.md` (starter 0.1.0)
Stage: implementation (M0 done except report; M1 next)
Profile: P1 (provisional: personal tool, one owner, no external users)

## Product and current objective

Odin: a Rust AI agent harness (agent loop, tools, context, protocol-first
engine, terminal UI). Objective now: M1 headless core (see `docs/PLAN.md` §8).

## Canonical document map

- Configuration: `Cargo.toml` (workspace), `.rps/PROJECT.yaml`
- Product/PRD + architecture + decisions + roadmap: `docs/PLAN.md`
- Research: `docs/reports/Odin agent harness design.md`,
  `docs/research_notes/Odin agent harness design/`
- Verification: `cargo fmt --check && cargo clippy --all-targets -- -D warnings && cargo test`

## Important constraints and decisions

- Decisions D1–D10 in `docs/PLAN.md` §10 (Rust, own provider clients,
  protocol-first, ratatui, JSONL + SQLite, functional crate names, subprocess
  extensions first, no A2A, session tree, separate approval/sandbox axes).
- Owner instruction (2026-11-22): work autonomously; do not ask; keep going.
  Local commits are checkpoints; no push, no paid API calls, no secrets read.
- Tests never call real model APIs or the network.

## Active work

- Change: M1 headless core (not started).
- Workspace/branch/commit: `main`, local only (no remote).
- Implementation status: workspace + `odin-cli` stub + `odin-llm` SSE parser (13 tests).
- Uncommitted or parallel work: research report being written by a background agent.

## Verification evidence

- 2026-11-22, commit 588a429: `cargo fmt --check` OK; `cargo clippy --all-targets -- -D warnings` OK;
  `cargo test` 13 passed (odin-llm SSE). macOS 27.2.1 arm64, rustc 1.98.1.
- Not run: any real provider call (no keys used by design).

## Blockers / unknowns / risks

- No local LLM model installed (Ollama present, no models). Real end-to-end
  runs need the owner (API key or `ollama pull`).
- Usage limit hit once on 2026-11-22 during parallel research; keep subagent use small.

## Next safe action

Implement M1 step 1: `odin-protocol` types + `odin-llm` Anthropic stream
normalization with fixture tests.
