# Local baseline: installed agent harnesses on the owner's machine

Evidence type: OBSERVED (measured by the coordinator on 2026-11-22).
Machine: macOS 27.2.1, arm64 (Apple Silicon). Rust toolchain present: rustc 1.98.1.
Script: `/tmp/odin-bench/startup.py` (runs `<cli> --version` 7 times under
`/usr/bin/time -l`; reports the median). `/usr/bin/time` wall time has 10 ms
resolution, so "0" means under 10 ms.

## Startup fast path (`--version`) and peak memory

| Harness (version) | Runtime / packaging | Wall time (median) | Peak RSS (median) |
|---|---|---|---|
| Claude Code 2.1.330 | single native executable (Mach-O arm64) | 10 ms | 26.2 MB |
| Codex CLI 0.149.1, native binary | Rust binary | < 10 ms | 16.7 MB |
| Codex CLI 0.149.1, npm wrapper | Node script that spawns the Rust binary | 20 ms | 41.7 MB |
| OpenCode v2.3.0 | single native executable (Bun-compiled, per install path) | 30 ms | 84.9 MB |
| Gemini CLI 0.60.0 | Node script bundle | 530 ms | 228.8 MB |
| Pi 0.85.0 | Node script | 130 ms | 119.5 MB |

Limits: `--version` is a fast path. It is a lower bound and does not measure
time to an interactive prompt or memory during a real session.

## Executable size on disk

| Harness | File | Size |
|---|---|---|
| Claude Code 2.1.330 | `~/.local/share/claude/versions/2.1.330` | 363,855,808 bytes (≈ 364 MB) |
| Codex 0.149.1 | `.../codex-darwin-arm64/vendor/aarch64-apple-darwin/bin/codex` | 220,552,944 bytes (≈ 221 MB) |
| Codex 0.149.1 | `.../bin/codex-code-mode-host` (separate helper binary) | 57,149,920 bytes (≈ 57 MB) |
| OpenCode v2.3.0 | `~/.bun/install/global/node_modules/@opencode/cli/bin/opencode.exe` | 223,583,968 bytes (≈ 224 MB) |
| Gemini CLI 0.60.0 | npm package folder | 99 MB (du) |

## Live session memory

- One long-running interactive Claude Code 2.1.330 process (`--resume ...`,
  elapsed 16 h 42 min at measurement time): RSS 225.1 MB (from `ps`).

## Owner's existing agent setup (names and counts only; no file contents read)

- `~/.claude/skills`: 286 entries. `~/.agents/skills`: 200 entries.
  `~/.codex/skills`: 21 entries. `~/.hermes/skills`: 0 entries.
- Codex config uses `~/.codex/config.toml` and `~/.codex/hooks.json`.
- Hermes keeps `cron/`, `gateway_state.json`, `kanban.db`, `state.db` (SQLite) in `~/.hermes`.
- Observed in the coordinator's own Claude Code session (2026-11-22): the skill
  list given to the model was cut after about 100 entries with descriptions; later
  entries appeared as names only. This shows a context budget for skill indexes.

## Lessons for Odin (coordinator analysis, not sourced facts)

- A Rust binary is not small by default (Codex is ≈ 221 MB). Set a size budget
  and measure it in CI (release profile with LTO, strip, panic=abort).
- The owner has hundreds of skills. Odin must not put every skill description
  in the prompt. It needs a budgeted index plus search or lazy loading.
- Reading existing `~/.claude`, `~/.agents`, `~/.codex` skills and `AGENTS.md`
  /`CLAUDE.md` files would let the owner adopt Odin with no migration work.
