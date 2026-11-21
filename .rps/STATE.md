# Current project state

Updated: 2026-11-22
RPS protocol: `.rps/PROTOCOL.md` (starter 0.1.0)
Stage: implementation (M0 + M1 done; M2 terminal UI in progress, inline UI working)
Profile: P1 (provisional: personal tool, one owner, no external users)

## Product and current objective

Odin: a Rust AI agent harness (agent loop, tools, context, protocol-first
engine, terminal UI). Objective now: finish M2 terminal UI (see `docs/PLAN.md` §8).

## Canonical document map

- Configuration: `Cargo.toml` (workspace), `.rps/PROJECT.yaml`
- Product/PRD + architecture + decisions + roadmap: `docs/PLAN.md`
- Research: `docs/reports/Odin agent harness design.md`,
  `docs/research_notes/Odin agent harness design/`
- Verification: `cargo fmt --check && cargo clippy --all-targets -- -D warnings && cargo test`

## Important constraints and decisions

- Decisions D1–D13 in `docs/PLAN.md` §10 (Rust, own provider clients,
  protocol-first, JSONL + SQLite, functional crate names, subprocess
  extensions first, no A2A, session tree, separate approval/sandbox axes,
  plain-English commands, TUI before eval runner, own inline renderer on
  crossterm instead of ratatui).
- Owner instruction (2026-11-22): work autonomously; do not ask; keep going.
  Local commits are checkpoints; no push, no paid API calls, no secrets read.
- Tests never call real model APIs or the network.

## Active work

- Change: M2 terminal UI. Done: engine interrupt/steer/queue, session
  approvals, live mode changes, in-process protocol server (`serve`),
  `odin-tui` inline renderer + editor + app, `odin` starts the TUI,
  `--resume`/`--continue` with history replay.
- Open in M2: fullscreen mode, cost in footer (needs a price table with a
  source), session picker, `@` file mentions, notifications, owner check.
- Workspace/branch/commit: `main`, local only (no remote).
- Crates: odin-protocol, odin-llm, odin-tools, odin-core, odin-tui, odin-cli.
- Uncommitted or parallel work: see `git status`.

## Verification evidence

- 2026-11-22, after commit a73d129: `cargo fmt --check` OK; `cargo clippy
  --all-targets -- -D warnings` OK; `cargo test` 87 passed (protocol 4,
  llm 22, tools 10, core 23, tui 24, cli e2e 4). macOS arm64, rustc 1.98.1.
- TUI smoke test in the app's terminal panel (real terminal emulator) through
  a PTY driver and a local fake Anthropic server (scratch files in
  `/tmp/odin-bench/tui/`, not in the repo): streaming, steer delivered after
  tool results, bash approval, edit diff + deny (file unchanged), Esc
  interrupt (turn logged as `interrupted`), `/quit` with resume hint. Request N
  stayed a byte prefix of request N+1.
- Quality targets measured (release, 120×40 PTY): Q2 p95 4.9 ms; Q3 11.5 MB;
  Q4 7.5 MB; Q5 0 full clears; Q9 round-trip test. Details: `docs/PLAN.md` §7.
- Not run: any real provider call (no keys used by design); Linux build;
  iTerm2/Ghostty/tmux/Zellij; resize in a real terminal (unit-tested only).

## Blockers / unknowns / risks

- No local LLM model installed (Ollama present, no models). Real end-to-end
  runs need the owner (API key or `ollama pull`).
- Usage limit hit once on 2026-11-22 during parallel research; keep subagent use small.

## Next safe action

M2 next step: fullscreen mode behind the same app state (alternate screen,
own scrolling, in-app search), or first `@` file mentions and the session
picker. Owner check when awake: build (`cargo build --release`), then run
`target/release/odin` in a test folder with `ANTHROPIC_API_KEY` set, and
report anything that feels wrong (keys, colors, scrollback, approvals).
