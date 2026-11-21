# Durable project learning

- 2026-11-22: Eight parallel Opus research subagents exhausted the 5-hour usage
  limit in about 25 minutes; seven died before reporting, but five had already
  written their notes files. Lesson: write notes files early, use fewer
  parallel agents, and use a lighter model for broad web research.
- 2026-11-22: Anthropic requires append-only history (preserved thinking: edited
  history can return 400 for newer accounts). Odin's log and request assembly
  must never rewrite sent messages. Source:
  `docs/research_notes/Odin agent harness design/anthropic_api_constraints.md`.
- 2026-11-22: Rejected `eventsource-stream` (last release 2022) and
  `tui-textarea` (last release 2024) as core dependencies; wrote an own SSE
  parser instead. Source: `.../rust_stack.md`.
- 2026-11-22: Claude Code reads AGENTS.md natively since v2.1.277, so the repo
  needs no CLAUDE.md copy. Source: `.../claude_code_and_codex.md` §13.
