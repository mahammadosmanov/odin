# Current project state

Updated: 2026-11-27
RPS protocol: `.rps/PROTOCOL.md` (starter 0.1.0)
Stage: implementation (M0, M1 done; M2 inline UI usable; M3, M4, M5 started)
Profile: P1 (provisional: personal tool, one owner, no external users)

## Review first (changes of 2026-11-27, all local commits, none pushed)

- Security: `AGENTS.md`/`CLAUDE.md`/`SKILL.md` links into credential stores or
  out of the project are no longer read (they used to reach the model);
  `odin exec` and `--plain` no longer print control characters from model
  text and commands; the egress allowlist rejects odd host names.
- Limits added (details: `docs/PLAN.md` §4.8): timeouts for model calls, MCP,
  hooks, the status line and the proxy; size limits for `bash` output, file
  reads, SSE lines and API error bodies.
- New: `odin prune DAYS [--delete]` (nothing removes old sessions on its
  own); `odin doctor` names unread instruction files and warns at 1 GiB of
  data.
- Behavior to know: a slow local model needing over 300 s to start answering
  now fails (retried twice); `read` refuses files over 10 MB.
- Bugs found by new fuzz-style tests and fixed: a full-screen renderer panic
  in a tiny terminal, and an overflow in `read` with a huge `limit`. New
  files for prompt history, exports and the egress log are mode 0600.
  300 tests at commit 26d6d98.
- Prompt and tool definitions are frozen by hash tests: change them on
  purpose, then update the hash.
- Your data folder `~/.local/share/odin` is mode 755; `odin doctor` suggests
  `chmod 700` (not done: your folder, your call).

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

- M2 done so far: in-process protocol server, inline TUI, live tool output,
  cost/context/cache footer, `@` mentions, notifications, resume/continue.
  `odin --resume` picker, `--fullscreen` mode, `--fork`, `odin doctor`,
  user `settings.json` (allow, deny, allowDomains, statusLine), `--plain`
  chat, `/export`, `/fullscreen` toggle, Esc Esc, `/` completion, paste
  chips with `<pasted_text>`, invisible-Unicode handling, `NO_COLOR`,
  Ctrl+G external editor, Ctrl+S stash, Ctrl+Y, Ctrl+O fullscreen search,
  `/transcript`, one-time approval of env API keys (fingerprint only),
  `question` tool (waits, never auto-answers),
  subfolder instruction files in tool results. `odin worktrees [--prune]`. `odin sessions --tree` (Yggdrasil).
  E2E test: request prefix byte-identical across turns (cache rule).
  Mode changes reach the model as a `<mode>` block in the next message.
  `--max-cost USD` on `exec`, `long-task run`, and `eval` (Claude Code
  `--max-budget-usd`); `--max-rounds N`. Hidden characters shown as
  `<U+XXXX>` in instruction files, skills, MCP definitions (such MCP tools ask).
  Recursive `rm` of root/home/top-level/working folder always asks.
  `--hashline` edit format (opt-in; eval it against `edit`).
  Hooks: `if` field, SessionStart sources (startup/resume/fork/compact),
  project `.odin/hooks.json` (off until `--hooks-retrust`). `defer` (headless,
  one call; resume re-runs it). Not built: `PermissionDenied` (no classifier). Tolerant `edit`,
  closest-lines errors, `--raven-effort`, Ctrl+Z input undo.
  Review 2026-11-23: no `unwrap`/`expect` outside tests reachable from
  user input (left: poisoned locks, checked invariants).
- M3: `odin eval` (pass@k, pass^k), 11 starter tasks in `evals/` (a test
  checks each fails untouched),
  `scripts/check-budgets.sh`. `--bash-only` control run, `--replay SESSION` (logged answers, no
  model call; eval trials log sessions).
- M4: macOS Seatbelt for bash, secret-env scrubbing, `/undo`, audit
  `decision` entries in the session log. Open: Linux
  bubblewrap written, opt-in, not run on Linux. Egress proxy done (`--allow-domain`, HTTPS CONNECT only;
  `egress.jsonl` audit). Rule of Two: after web/MCP results, actions that
  can send data out ask in every mode. `odin check`, `odin sandbox`,
  deny-rule reasons. Sandboxed commands cannot read credential stores
  (`~/.ssh`, `~/.aws`, `~/.netrc`, …; macOS e2e test).
  Security pass 2026-11-23: proxy refuses all IANA not-globally-reachable
  ranges (NAT64/6to4 judged by inner IPv4); `serve --socket` checks peer
  uid; session logs 0600 in 0700 folders (doctor warns on an open data
  folder); spill files private, no shared /tmp parent; model API clients
  follow no redirects (x-api-key); sandbox also hides Claude Code/Codex
  login files and Odin's session logs; file tools ask for credential
  stores in every mode.
  2026-11-24: non-UTF-8 input no longer ends `serve`/`acp`; PostToolUse
  `updatedToolOutput` capped like tool output; hook heartbeat notice every
  30 s; `openai-responses` sends attached images; `odin attach` header
  claims no mode or sandbox.
  2026-11-25: every public item in the six library crates is documented
  and `#![warn(missing_docs)]` is on (CI's clippy `-D warnings` enforces
  it); protocol docs feed `odin schema` (103 descriptions). Doctor checks
  Ollama models and unknown Claude ids; error hints for 401, connect,
  missing model; model table: Fable 5.2, Haiku 5.5, Sonnet 5.5 cache fix.
  Compatibility tests (2026-11-25): golden wire format of every event and
  op (`odin-protocol/src/wire_format.jsonl`), golden v1 session log
  (`odin-core/src/session_v1.jsonl`; `ODIN_BLESS=1` rewrites both after a
  deliberate change), stdin fields of all 13 hook events, and every
  status line field.
- MCP stdio servers inherit only a safe variable list (Hermes, Gemini CLI);
  `env`, `url` and header values expand `${VAR}` / `${VAR:-default}` (Claude Code forms).
- M5: Agent Skills (index + `skill` tool), handoff compaction (`/compact`,
  auto at 85%), MCP stdio client (rmcp =3.11.0) with tool-list hash
  pinning (`--mcp-retrust`), command hooks in Claude Code format (13 events,
  `updatedInput` re-checked by the guard, `updatedToolOutput`). `--web` server tools
  (pause_turn resumed), opt-in sandbox per MCP server. OpenAI Responses
  provider, `apply_patch` for OpenAI models. MCP streamable HTTP client
  done. Status line command (Claude Code format), `/btw`, `/context`.
  Hooks: PermissionRequest, SubagentStart/Stop, hooks.json hash pinning.
- M6: `odin serve` (stdio JSON lines; `--socket` and `--websocket` with a
  token, several clients, late clients get the session so far), `odin acp` (ACP v1 agent, several
  sessions, editor MCP servers; not yet tried with a real editor),
  `odin schema`, `odin attach SOCKET`, `mode_changed` event.
- M7: `raven` read-only subagent tool (parallel in one step), `/mimir`
  oracle (`--oracle-model`), `--worktree` runs, `odin long-task`, locked session logs with a
  `running` marker; schedules via cron + `odin exec` (documented). M4: `/rewind`. Not eval-measured.
- Code layout (2026-11-22): odin-cli split into ui.rs, text.rs,
  diagnostics.rs; odin-core Thread in thread.rs; TUI slash commands in
  app/commands.rs. Up takes back queued text (`Op::Unqueue`).
  `odin run` recipes; after a turn with shell commands in a git repo, a
  notice lists changed files (snapshot before the first shell command).
- Workspace: `main`, local only. Crates: odin-protocol, odin-llm,
  odin-tools, odin-core, odin-mcp, odin-tui, odin-cli.

## Verification evidence

- 2026-11-25, commit 2c52ed8: `cargo check` and `cargo clippy -D warnings`
  for `odin-tools` (sandbox and bwrap code) and `cargo check` for
  `odin-protocol` pass with `--target x86_64-unknown-linux-gnu`. Other
  crates still need a Linux C cross-compiler for `aws-lc-sys` (not
  installed; CI on Linux covers them once pushed).

- 2026-11-27: 262 tests. New: damaged-stream no-panic tests for the three
  provider decoders (3000 seeded mutations each); a 200k-entry log read and
  100k-message resume; resume refuses a missing session folder; glob hint;
  save-failure reason in the cut-output note. Source: pi changelog
  (research note `alternative_harnesses.md`).
  Later the same day: 267 tests (random-input tests for hook output, MCP
  `${VAR}` expansion, TUI keys and events, and `serve` ops order). Release
  binary 12,688,768 bytes; `--version` 0.00 s (first cold run 0.51 s).
  269 tests after: cut-off handoff summary asked again shorter (commit
  bf98add); `strip_preamble` suffix property test.
  278 tests at commit 507a4f5 (limits on bash output, file reads, proxy head,
  SSE lines, API bodies and head wait, MCP calls, status line, hooks). TUI
  smoke 27/27 on the release build of commit 382aa63; release binary
  12,705,328 bytes (budget Q4: under 30 MB).
  `--version` peak memory 7.7 MB; 0.00 s warm (0.34 s on the first run after a
  rebuild, as before).
  282 tests at commit 5e83f63. Security fix 337f432: instruction files that
  link to credential stores or out of the project are no longer sent to the
  model (see MEMORY); skills got the same check (634c773); MCP startup and
  tool-list timeouts (5e83f63).
  288 tests at commit 48a9f0c: terminal-safe printing in `exec`/`--plain`
  (e03ec2d), WebSocket token compare and handshake timeout (f4a1654),
  `odin prune` (756285e). Linux cross-check of `odin-tools` and
  `odin-protocol` passes; other crates need CI.
  Budgets at commit 8b3c880 (`scripts/check-budgets.sh`): binary 12,738,528
  bytes, `--version` 3.24 ms, peak memory 7.77 MB, Q6 0.054 ms per tool call
  (was 0.045 before the file-type checks). Per-crate `cargo check`, rustdoc
  and fmt pass.
  `cargo audit --no-fetch`: no findings in 280 crates against the local
  advisory database dated 2026-10-27 (not refreshed: a fetch needs network
  permission; CI fetches a fresh one).
- 2026-11-29, commit c8e9615: `cargo test --workspace` 301 passed, 0 failed
  (per-crate counts 8+1+48+1+90+38+10+5+41+59). Two more runs: 301 passed,
  0 failed each (no flake seen in 3 runs).

- 2026-11-24, commit b23dcc7: 244 tests (new: seeded random-input
  no-panic tests for patch, skills, rules, guard, SSE, hashline and patch
  apply; malformed JSON-RPC and non-UTF-8 lines for `acp` and `serve`,
  which failed before the fix; hook rewrite cap; hook heartbeat). TUI
  smoke 27/27 alone and under parallel `cargo test` (fixed sleeps replaced
  by condition waits). Q6 0.045 ms per tool call.

- 2026-11-23: strict lint review (`clippy::string_slice`,
  `cast_possible_truncation`, `cast_sign_loss`, `cast_possible_wrap`) on
  library and binary code: 47 string slices all take indexes from `find`,
  `char_indices`, checked ASCII markers, or `floor_char`/`ceil_char`; the 6
  casts are bounded date math. `indexing_slicing` (161 sites): JSON key
  access returns null, the rest are bounded by loop conditions, own
  indexes, existing map keys, or non-empty checks (kill ring, Tab
  completion). No change needed.

- 2026-11-23: `cargo audit --no-fetch` with the local RustSec copy of
  2026-11-20 (1555 advisories, 280 crates): no vulnerabilities; one
  unmaintained notice, `chrono` 0.4.45 via `rmcp` only (RUSTSEC-2026-0543,
  no patched version). Revisit when rmcp drops it.

- 2026-11-23, commit 1b1e167 (after module splits and `sessions --tree`):
  fmt, clippy, rustdoc OK; 227 tests; TUI smoke 27/27; budgets: binary
  12.7 MB, `--version` 3.14 ms best of 20, peak memory 7.7 MB, Q6 0.051 ms
  per tool call.

- 2026-11-22, after commit b88b194: `cargo fmt --check` OK; `cargo clippy
  --all-targets -- -D warnings` OK; `cargo test` 184 passed. macOS arm64.
  Budgets (2026-11-22, commit 2fe886a): binary 12.4 MB, peak memory
  7.6 MB; `--version` 2.9-3.1 ms best of 20 in a run interleaved with commit
  2b5bd3f (3.0-3.4 ms), so no regression (budgets 30 MB, 10 ms, 10 MB).
  One earlier single run read 8 ms; repeated runs show that was noise. Under load average 8 earlier the
  same binary measured 7-8 ms; the load, not the code, made the difference.
- 2026-11-22: a sandboxed `ln` of a file outside into the workspace fails
  (`Operation not permitted`), so a hard link cannot route a later
  workspace edit to an outside file; symlinks out are judged by their target
  (guard test).
- Sandbox: tool and e2e tests show writes outside the workspace, `.git`
  writes, and network fail inside it; a planted `*_TOKEN` variable never
  reaches the command or the model request.
- TUI smoke test in a real terminal emulator (earlier, commit 18923e9) and
  measured Q2 p95 4.9 ms, Q3 11.5 MB, Q4 7.5 MB, Q5 0 full clears.
- 2026-11-22, commit 23f7843: PTY smoke test (fake server, 100x40): `!echo`
  output shown and sent to the model; a turn ran; `/rewind` reported.
- 2026-11-22, commit 2b5bd3f: PTY smoke test of `--fullscreen`: answer
  shown, PgUp shows the scroll marker, alternate screen entered and left.
- 2026-11-22, commit d600b69: PTY smoke tests: status line rows shown and
  `refreshInterval` 1 s gave 4 runs in 3.8 s; `odin attach` showed a `!echo`
  result from a `serve --socket` session, and the session kept running
  after `/quit`.
- 2026-11-22: `cargo check -p odin-tools --target x86_64-unknown-linux-gnu
  --all-targets` OK (the whole workspace needs a Linux C cross-compiler for
  aws-lc-sys, not installed).
- Owner check needed: `--server-compact` (Anthropic on-demand compaction,
  beta), `--tool-search`, and `--clear-tool-results` (context editing, beta;
  two `anthropic-beta` lines when combined with compaction) have only
  fake-server or body tests.
- Not run: real provider calls (no keys by design); Linux; iTerm2/Ghostty/
  tmux/Zellij; real-terminal resize.

## Blockers / unknowns / risks

- No local LLM model installed (Ollama present, no models). Real end-to-end
  runs need the owner (API key or `ollama pull`).
- Usage limit hit once on 2026-11-22 during parallel research; keep subagent use small.

## Next safe action

Next: no large sourced item left that can be verified on macOS without the
owner. Owner: on the first `odin` run, answer the one-time env-key question. Decide on pushing (CI
workflow in `.github/workflows/ci.yml` runs the Linux sandbox tests);
`cargo build --release`, `odin doctor`, a real run, `odin eval evals -k 3
--max-cost 5` (costs money; the cap bounds it); then the same with
`--hashline` (and with `--provider ollama` models) to choose edit formats.

- 2026-11-29, commit a210e13 (local, no code change): `scripts/check-budgets.sh`
  binary 12,755,904 bytes, `--version` 3.21 ms, peak memory 7,684,096 bytes,
  Q6 0.048 ms per tool call (all under budget). `scripts/tui-smoke.py` 27/27
  ok, exit 0 (debug build). Clippy, fmt, rustdoc clean. Not done: cargo-audit
  DB refresh (needs owner yes: network download).
- 2026-11-29: scan of non-test `unwrap`/`expect`/`unreachable!` (odin-cli,
  odin-core, odin-llm, odin-mcp, odin-tui). 15 sites: serde of plain types,
  mutex locks, and invariants set just above (editor `rows`, `open`,
  `Runner::Mcp` only when `mcp_tool` is Some). No change needed.
- 2026-11-29: owner approved the advisory DB download. `cargo audit` fetched
  the RustSec DB (1571 advisories), scanned 280 crate dependencies: exit 0, no
  vulnerabilities. One informational warning: `chrono` 0.4.45 unmaintained
  (RUSTSEC-2026-0543). Not fixed; no security finding.
  chrono comes only through `rmcp` 3.11.0 (MCP SDK). `cargo update --dry-run`
  for rmcp and chrono: 0 packages to update within semver. Fix needs an
  upstream rmcp release; no change made.
