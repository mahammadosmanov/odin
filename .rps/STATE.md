# Current project state

Updated: 2026-11-22
RPS protocol: `.rps/PROTOCOL.md` (starter 0.1.0)
Stage: implementation (M0, M1 done; M2 inline UI usable; M4 safety started)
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

- M2 done so far: in-process protocol server, inline TUI (renderer, editor,
  Markdown, approvals with diffs, steer/queue/interrupt), live tool output,
  cost/context/cache footer, `@` file mentions, unfocused notifications,
  `--resume`/`--continue` with history.
- M2 open: fullscreen mode, session picker.
- M4 done so far: macOS Seatbelt sandbox for bash (sandboxed commands skip
  approval; `outside_sandbox` asks), secret-named env vars removed from tool
  processes, `/undo` for write/edit changes.
- M4 open: Linux bubblewrap, egress proxy with domain allowlist, audit log.
- Workspace: `main`, local only (no remote). Crates: odin-protocol, odin-llm,
  odin-tools, odin-core, odin-tui, odin-cli.

## Verification evidence

- 2026-11-22, after commit c9c628c: `cargo fmt --check` OK; `cargo clippy
  --all-targets -- -D warnings` OK; `cargo test` 97 passed. macOS arm64.
- Sandbox: tool and e2e tests show writes outside the workspace, `.git`
  writes, and network fail inside it; a planted `*_TOKEN` variable never
  reaches the command or the model request.
- TUI smoke test in a real terminal emulator (earlier, commit 18923e9) and
  measured Q2 p95 4.9 ms, Q3 11.5 MB, Q4 7.5 MB, Q5 0 full clears.
- Not run: real provider calls (no keys by design); Linux; iTerm2/Ghostty/
  tmux/Zellij; real-terminal resize.

## Blockers / unknowns / risks

- No local LLM model installed (Ollama present, no models). Real end-to-end
  runs need the owner (API key or `ollama pull`).
- Usage limit hit once on 2026-11-22 during parallel research; keep subagent use small.

## Next safe action

Next: M3 eval runner on scripted tasks (task format, repeated trials,
pass@k / pass^k) so the owner can run a real baseline; or M5 skills index.
Owner check when awake: `cargo build --release`, then run
`target/release/odin` in a test folder with `ANTHROPIC_API_KEY` set.
