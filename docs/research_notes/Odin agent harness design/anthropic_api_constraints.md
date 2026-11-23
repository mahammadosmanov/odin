# Anthropic Messages API: constraints that shape a harness

Evidence type: SUPPORTED by the locally installed `claude-api` skill
(`~/.claude/skills/claude-api/`, model table "cached: 2026-09-25"). Files read on
2026-11-22: `SKILL.md`, `shared/agent-design.md`, `shared/prompt-caching.md`,
`shared/tool-use-concepts.md`, `curl/examples.md`. Rust has no official Anthropic
SDK; the skill directs unsupported languages to the raw HTTP (cURL) shapes.
Cite as "claude-api skill: <file>".

## Wire basics (curl/examples.md)

- Endpoint `POST https://api.anthropic.com/v1/messages`. Headers: `x-api-key`,
  `anthropic-version: 2023-06-01`, `content-type: application/json`, optional
  `anthropic-beta: <ids>`.
- Streaming SSE event order: `message_start` → `content_block_start` →
  `content_block_delta` (`text_delta`, `input_json_delta`, thinking deltas) →
  `content_block_stop` → `message_delta` (stop_reason, usage) → `message_stop`.
- Usage fields include `cache_creation_input_tokens` and `cache_read_input_tokens`.
- OAuth credentials go in `Authorization: Bearer <token>` plus
  `anthropic-beta: oauth-2025-04-20` (SKILL.md, Authentication).

## Models and reasoning controls (SKILL.md)

- Current IDs include `claude-opus-5-5` (default), `claude-sonnet-5-5`,
  `claude-fable-5-1`, `claude-haiku-4-5`; 1M context for the 5.x family, 128K
  max output. Use exact IDs; no date suffixes.
- `thinking: {type: "adaptive"}`; depth via `output_config.effort`
  (`low|medium|high|xhigh|max`). On Opus 5.5 thinking cannot be disabled and the
  default effort is `medium`. `budget_tokens` returns 400 on 5.x models.
- Thinking display is `"omitted"` by default on current models; set
  `display: "summarized"` to stream a readable summary (otherwise users see a long pause).
- Forced `tool_choice` (`any` / `tool`) returns 400 on Fable 5.1, Opus 5.5,
  Sonnet 5.5. Use `auto` plus instructions, `strict: true`, or structured outputs.
- Assistant prefill returns 400 on the 4.6+ family.
- `stop_reason` values to handle: `end_turn`, `tool_use`, `max_tokens`,
  `pause_turn` (server tools), `refusal` (check before reading content).
- Models API (`GET /v1/models/{id}`) returns `max_input_tokens`, `max_tokens`,
  `capabilities` — live capability discovery.

## Append-only history is mandatory (SKILL.md, preserved thinking)

- Thinking blocks are bound to the model and conversation. Editing earlier
  turns invalidates them; accounts created on or after 2026-08-31 get a 400 on
  edited history. The skill says: "Make every harness append-only".
- Echo thinking blocks back unchanged when continuing on the same model.
- Compaction must use the API's supported shapes (server-side compaction beta
  `compact-2026-01-12`; keep-tail/background compaction under `compact-2026-09-04`).
  Append the full `response.content` (not only text) so compaction blocks survive.

## Prompt caching rules (shared/prompt-caching.md)

- Caching is a prefix match over `tools` → `system` → `messages`. One changed
  byte invalidates everything after it.
- Keep the system prompt frozen. Put dynamic context (date, mode, git status)
  later in `messages`: as a `{"role": "system"}` message where supported, else a
  `<system-reminder>` text block in a user turn (agent-design.md).
- Do not change tools or model mid-session. Serialize tools deterministically
  (sort by name). Use tool search (`defer_loading`) or the
  `mid-conversation-tool-changes-2026-07-01` beta (`tool_addition` /
  `tool_removal`) instead of swapping the tool list.
- Forks (compaction, subagents, side calls) must copy the parent's `system`,
  `tools`, and `model` byte-for-byte, then append fork-specific content.
- Silent invalidators: timestamps, UUIDs, unsorted JSON, per-user interpolation,
  conditional system sections, per-user tool sets.
- Each breakpoint looks back at most 20 block positions; add intermediate
  breakpoints every ~15 positions in long turns. Max 4 breakpoints per request.
- A cache entry is readable only after the first response begins streaming.
  For fan-out, send one request, wait for the first token, then send the rest.
- `thinking` or `effort` changes invalidate the messages cache; pin them per route.

## Tool loop rules (shared/tool-use-concepts.md, agent-design.md)

- Execute parallel `tool_use` blocks concurrently and return all `tool_result`
  blocks in one user message; splitting them trains the model to stop parallel calls.
- Failed tool → `tool_result` with `is_error: true`; never drop it.
- For streamed client tools set `eager_input_streaming: true`, then strictly
  parse and validate the accumulated JSON against the schema before running the
  tool; on `max_tokens` or `refusal` stop reasons never execute that turn's tools;
  on invalid JSON return an `is_error` result with the raw input.
- Bash vs dedicated tools: start with bash for breadth; promote an action to a
  dedicated tool when the harness must gate, render, audit, or parallelize it
  (examples: edit tool with staleness check, question tool rendered as modal,
  read-only grep/glob marked parallel-safe).
- Context management options: context editing (`clear_tool_uses_20250919`,
  beta `context-management-2025-06-27`) clears old tool results; compaction
  summarizes; memory persists across sessions.

## Lessons for Odin (coordinator analysis)

- Design the session log as append-only events from day one; compaction and
  "rewind" must create new branches, never rewrite sent history.
- Build one request-assembly function that is deterministic (sorted tools,
  frozen system prompt, stable JSON), and test it with a byte-equality snapshot.
- Model metadata (context window, output cap) should come from the provider's
  models endpoint or a pinned registry, not hard-coded constants.
- Tool scheduler: parallel-safe tools run concurrently; results return in one message.

## Server-side compaction (fetched 2026-11-22)

Sources: https://platform.claude.com/docs/en/build-with-claude/compaction.md (overview),
https://platform.claude.com/docs/en/build-with-claude/compaction-on-demand.md (verbatim to about 39,900 of 49,379 characters),
https://platform.claude.com/docs/en/build-with-claude/compaction-threshold.md (verbatim to about 39,900 of 126,439 characters). [doc]

- Two APIs. On-demand: beta `compact-2026-09-04`, top-level `"compaction": {"type": "summarize"}` (optional `instructions`, up to 16,384 characters, replaces the prompt). Threshold: beta `compact-2026-01-12`, `context_management.edits: [{"type": "compact_20260112", "trigger": {"type": "input_tokens", "value": 150000}, "pause_after_compaction": false, "instructions": null}]`; trigger minimum 50,000. The two cannot be combined on one request.
- On-demand response: content is one block `{"type": "compaction", "content": "...", "signature": "..."}`, `stop_reason: "compaction"`, top-level usage 0, real usage in `usage.iterations` (`{"type": "compaction", ...}`).
- On-demand streaming (verbatim): the block arrives whole in one `content_block_start`, then `content_block_stop`; no deltas. Raw SSE text: not on the read part.
- Sending back (on-demand, verbatim): keep the block unchanged (signature); put it first (its own assistant message, or first block of the first message); remove exactly the summarized messages (else 400 `compaction_block_misplaced`); send exactly one block on every later request, with the beta header. Compact again: send `compaction` again; send only the newest block.
- Failures: HTTP 200 with empty content and stop reasons `max_tokens`, `model_context_window_exceeded`, `tool_use`, `refusal`, `end_turn`; errors 529 `compaction_unavailable` (retry), 400 `compaction_signature_invalid`/`compaction_content_mismatch`, 400 when the last assistant turn ends in a tool call with no result. Rejected on a compaction request: `stop_sequences`, `tool_choice` any/tool, structured output. Send the same system and tools.
- Models (on-demand list): claude-fable-5-2, claude-fable-5-1, claude-fable-5, claude-opus-5-5, claude-opus-5, claude-sonnet-5-5, claude-sonnet-5, claude-haiku-5-5, claude-opus-4-8, claude-opus-4-7, claude-opus-4-6, claude-sonnet-4-6 (and Mythos models). Per-model check: Models API `capabilities.compaction`.
- Threshold-mode streaming, usage, and caching details came only from a model summary of the page: unverified.
- Lesson for Odin (analysis): on-demand compaction maps onto `/compact` and the 85% auto trigger. Plan: Anthropic only, opt-in until the owner runs it once with a real key; send `compaction` with the thread's exact system and tools (Odin's replay of unknown blocks as `Opaque` already keeps the block byte-exact); new history = the block, then the user's next message, all later requests with the beta header; on any failure stop reason or error, fall back to the current handoff summary. Open questions to check on the first real run: whether the project instructions survive the summary well enough, and the raw SSE payload.

## Context editing (fetched 2026-11-23)

- Request: `"context_management": {"edits": [{"type": "clear_tool_uses_20250919", "trigger": {"type": "input_tokens", "value": 30000}, "keep": {"type": "tool_uses", "value": 3}, "clear_at_least": {"type": "input_tokens", "value": 5000}, "exclude_tools": ["web_search"]}]}` (verbatim example); minimal form `{"type": "clear_tool_uses_20250919"}`. Beta header `context-management-2025-06-27`. Defaults (trigger 100,000 input tokens, keep 3 tool uses) came from a tool summary, not verbatim.
- "Context editing is applied server-side before the prompt reaches Claude. Your client application maintains the full, unmodified conversation history. You do not need to sync your client state with the edited version."
- Caching: "Invalidates cached prompt prefixes when content is cleared. To account for this, clear enough tokens to make the cache invalidation worthwhile. Use the `clear_at_least` parameter to ensure a minimum number of tokens is cleared each time."
- "Context editing is available on all supported Claude models." Interaction of tool-result clearing with adaptive thinking: not stated in the verbatim part. No source, cannot verify.
- Source: https://platform.claude.com/docs/en/build-with-claude/context-editing (first ~40k characters verbatim)
- 2026-11-24, models overview and pricing pages (USD per MTok: input / output / cache hit; all 1M context, 128K output, adaptive thinking): `claude-fable-5-2` $8 / $40 / $0.20; `claude-opus-5-5` $4 / $20 / $0.20; `claude-sonnet-5-5` $2 / $10 / $0.10 (Odin had $0.20; fixed); `claude-haiku-5-5` $0.10 / $0.50 / $0.01 up to 100,000 prompt tokens, $0.50 / $2.50 / $0.05 above (the whole request pays the higher tier). The skill's `shared/models.md` did not list Fable 5.2 or Haiku 5.5 yet. — [Models overview](https://platform.claude.com/docs/en/about-claude/models/overview.md), [Pricing](https://platform.claude.com/docs/en/about-claude/pricing.md)
