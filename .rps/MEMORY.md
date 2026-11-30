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
- 2026-11-22: Ratatui's inline viewport cannot change height (issue #984 open
  since 2024-03-12), so the inline UI uses an own line renderer on crossterm
  (D13). Rows are counted from display width; the renderer assumes terminals
  reflow soft-wrapped lines on resize.
- 2026-11-22: In this environment the terminal-panel tool refuses command
  lines that assign `XDG_*` variables; put such launches in a script file.
  Writing to a PTY master after the child exits can block on macOS; test
  harnesses must check `waitpid` before writing again.
- 2026-11-22: Allow patterns for shell commands must not match compound
  commands (`cargo test && rm -rf ~`). Deny patterns over shell text stay
  best effort ("a denylist over shell strings is structurally incomplete":
  Hermes SECURITY.md, cited in `.../general_agents_and_security.md`).
- 2026-11-27: Egress allowlist now accepts only host-name characters
  (letters, digits, `-`, `.`, `_`, `:`). Before, `evil.test#.good.test`
  passed the suffix check; a resolver that stops at `#` could then reach
  `evil.test`. Found by review of `proxy.rs`, not by an exploit; test
  `allowlist_and_address_rules` fails on the old code.
- 2026-11-27: `read`, `edit` and `grep` refuse pipes, devices and files over
  10 MB before reading (`check_readable`). Before, `read` of a FIFO blocked
  and of `/dev/zero` or a huge file filled memory; `grep` read huge files
  before skipping them. Test `pipes_devices_and_huge_files_are_not_read_whole`
  hangs on the old code (negative check). `write` to an existing pipe is
  refused too (it needs a prior `read`, which fails); tested.
  `hashline_edit` and `apply_patch` got the same check later the same day
  (they read whole files too); tested with a pipe.
- 2026-11-27: `bash` keeps at most 32 MB of output in memory (`CAPTURE_LIMIT`);
  the rest is read and dropped, with a note. Before, a command such as `yes`
  filled memory until its 120 s timeout. Test
  `endless_output_is_dropped_past_a_capture_limit`.
- 2026-11-27: The SSE parser keeps at most 64 MB per line and per event's
  data. Before, a server that never sent a newline could fill memory (the idle
  timeout does not help while bytes arrive). Cut data fails to decode, which
  ends the call with an error. Test `a_line_without_a_newline_stops_growing`.
- 2026-11-27: Model API error bodies are read up to 64 KB and compact
  replies up to 64 MB, each with the 300 s idle timeout (`http::body_text`).
  Before, `response.text()` had neither limit. Test
  `an_error_body_is_cut_at_the_limit`. A network error while reading a compact
  reply now shows as a decode error, not a network error.
- 2026-11-27: Model API calls time out at 30 s to connect and 300 s to
  receive the response head (the same 300 s as mid-stream silence). Before, a
  server that took the request and never answered hung the call until the
  user interrupted. A slow local model that needs more than 300 s to start
  answering fails with the idle error and is retried twice. Test
  `a_server_that_never_answers_ends_the_call` (3.9 s: retries wait 1 s, 2 s).
- 2026-11-27: An MCP call with no answer for 10 minutes fails (`CALL_TIMEOUT`),
  as `bash`'s longest timeout. Test `a_call_the_server_never_answers_times_out`
  (fixture `ECHO_HANG`). Dropping the servers ends a hung one within about
  3 s (rmcp's own graceful close; test checks this and passes with or without
  `kill_on_drop`). The first test run left the fixture alive because the
  runtime ended before that async close ran: when Odin exits at once, a server
  that ignores a closed stdin may linger. `kill_on_drop(true)` is set on the
  server command as a cheap guard for that case (not separately testable
  in-process).
- 2026-11-27: The status line command runs at most 10 s and only its first
  64 KB of output is read. Before, `wait_with_output` held all output in
  memory and a hung script never ended. Test `endless_or_hung_commands_end`.
- 2026-11-27: Hook commands: writing stdin now happens inside the hook
  timeout, and each of stdout and stderr is read up to 1 MB. Before, a hook
  that never read its stdin hung the turn once the input passed the pipe
  buffer (about 64 KB; the write came before the timeout), and a flooding hook
  filled memory. Test `hooks_that_ignore_input_flood_output_or_hang_end`.
- 2026-11-27: SECURITY. `AGENTS.md` / `CLAUDE.md` read at session start (and
  folder instructions read after a tool call) followed symlinks: a repository
  could link `AGENTS.md` to `~/.ssh/id_rsa` and its text (up to 32 KiB) went to
  the model provider with the first request, in any mode. Now
  `instruction_text` refuses any instruction file that resolves into a
  credential store (`secret_paths`), outside the project (git root or cwd;
  the global folder may link anywhere except credential stores), is not a
  regular file, or is over 1 MB. Tests: `instruction_links_must_stay_in_the_project`
  and e2e `instruction_links_to_credential_stores_are_not_sent` (fails on the
  old code: the canary text was sent). Skills got the same check later the
  same day (`skill_file_ok`: regular file, under 10 MB, not in a credential
  store); `odin doctor` with 299 skills still takes about 0.01 s. Not covered:
  hooks files (trust-hashed, and the agent cannot write `.odin`).
- 2026-11-27: An MCP server gets 30 s for the handshake and 30 s for its tool
  list (`STARTUP_TIMEOUT`). Before, the tool list had no limit: a server that
  answered `initialize` but never `tools/list` hung Odin before the UI
  opened. Test `a_server_that_never_lists_its_tools_is_skipped`.
- 2026-11-27: SECURITY. `odin exec` and `--plain` printed model text, tool
  names, commands and approval prompts raw. A `\r` or escape sequence in a
  command could rewrite the approval prompt on screen, set the window title
  or write the clipboard (the full-screen UI already cleaned text). Now
  `text::printable` drops control characters other than newline and tab: in
  approval prompts and questions always; in notes, reasoning and errors when
  stderr is a terminal; in answer text when stdout is a terminal. Piped
  stdout stays exact (scripts want the real bytes). Test (fails on the old
  code): `plain_mode_approval_prompt_drops_control_characters`. The terminal
  branch of the answer text is not tested (no terminal in tests).
- 2026-11-27: The WebSocket server compares its token without early exit
  (`same_token`) and gives a silent client 10 s for the handshake. The token
  is 128 random bits and the listener is on 127.0.0.1, so this is hardening,
  not a found exploit. The handshake timeout has no test; the compare has a
  unit test.
- 2026-11-27: Session logs and `spill/<id>` folders had no cleanup and grew
  without limit. Added `odin prune DAYS` (lists; `--delete` removes; running
  sessions kept; by log mtime). Not automatic: deleting your data is your
  call, not a background job (Claude Code's `cleanupPeriodDays` is the
  comparable setting, not checked this session). Forks keep working after
  their parent is removed (they only name it). Test
  `prune_lists_first_then_removes_old_sessions_only`.
- 2026-11-27: Interaction of two limits: `bash` output can be saved up to
  32 MB, but `read` refuses files over 10 MB, and the system prompt says to
  `read` the saved file. The cut-output note now says "too big for read (use
  grep, or bash with sed -n or tail)" when the saved file is over 10 MB.
  `read` itself does not page through big files (not built; grep and
  `sed -n` do the job).
- 2026-11-27: Editing `havamal.md` (the system prompt) changes the `system`
  field of every resumed session, not its first message: one prompt-cache
  miss per resumed session. Inference, not tested: a session compacted with
  `--server-compact` under an older prompt and resumed under a new one may
  get `compaction_content_mismatch` (notes `anthropic_api_constraints.md`
  say to send the same system and tools). `--server-compact` is still
  unrun with a real key; check this on its first real run, and keep the
  system prompt frozen once it is in use.
- 2026-11-27: MCP servers now start together (`JoinSet`), results handled in
  name order. Before, N slow servers (each an `npx` download) added up; each
  still has the 30 s limit. Test
  `servers_start_together_and_tools_stay_in_name_order` (timing margin:
  3 x 0.5 s start delay must take under 1.3 s; a loaded machine could flake
  it: raise the margin first if so). Also: test `STARTUP_TIMEOUT` is 700 ms
  and the fixture delay is 500 ms, so a loaded machine can skip a server
  (flake). Checked 2026-11-29: 3 clean full runs, fmt/clippy/rustdoc clean; then 10
  of 10 clean runs of this test alone (no flake seen).
- 2026-11-27: BUG FIXED. The full-screen renderer panicked ("attempt to
  subtract with overflow", `render.rs`, `height - live`) when one live line was
  taller than the screen, as in a tiny terminal window. Found by the new
  `renderers_never_panic_on_random_sessions_at_tiny_sizes` (it failed before
  the fix). Now `saturating_sub`; the line is clipped by the terminal.
- 2026-11-27: Three more files Odin creates are now mode 0600 on Unix (an
  existing file keeps its mode): the prompt history (`history.jsonl`, which can
  hold pasted secrets; prompts over 16 KB are no longer saved, since nothing
  trims the file), `/export` transcripts, and the egress audit log. Before,
  they got the umask default (usually 0644). Your own data folder is mode 755,
  so the history file would have been readable by other users on this Mac.
  Tests: `the_prompt_history_file_is_private_and_skips_huge_prompts`, mode
  asserts in the export and proxy tests. Not changed: trust files (they hold
  hashes only) and files the agent writes in your project (normal mode).
- 2026-11-27: BUG FIXED. `read` computed `(offset - 1) + limit` in plain
  `usize`: a model-chosen `limit` near u64::MAX with `offset` >= 2 overflowed
  (panic in debug builds; in release it wraps, giving a wrong "more lines"
  note). Now `saturating_add`. Test `read_with_extreme_offset_and_limit_does_not_overflow`
  failed on the old code. The broad test `tools_never_panic_on_odd_json_input`
  (odd JSON in every tool field) did NOT catch it even on the old code: random
  fuzzing needs the right combination of fields; targeted tests found it.
- 2026-11-22: Rejected plain-HTTP forwarding in the egress proxy (no sourced
  need; unencrypted traffic). HTTPS (CONNECT) only.
- 2026-11-22: Session logs hold an OS file lock while open. A forked child
  holds a copy until exec, so lock attempts retry for up to 1 s.
- 2026-11-22: Deferred Codex-style pre-main hardening (no core dumps, deny
  ptrace, drop LD_PRELOAD/DYLD_*; notes `claude_code_and_codex.md` §1). It
  needs `unsafe` system calls and the workspace forbids `unsafe_code`.
  Revisit only with an owner decision to allow one small audited module.

- 2026-11-22: MCP stdio servers no longer inherit the full environment. A server that needed an inherited variable (API key, proxy) must name it in `env` as `"${VAR}"`. Unset variable → server fails to start (chosen over Claude Code's keep-the-text behavior; inference).
- 2026-11-22: `${VAR}` in MCP `url`/headers could send a key to a remote host. Accepted because Odin reads MCP config only from the user config dir or an explicit `--mcp FILE` (main.rs). If project-level MCP config is ever added, block credential variables there (Claude Code reads some as empty in url/headers, docs "Configuration warnings").
- 2026-11-23: Hidden characters are shown as <U+XXXX> in instruction files, skills and MCP tool definitions, but NOT in read/grep tool output: edit old_string must match the real file bytes. MCP call results are also left as is (no source for a need; may hold legitimate zero-width text).
- 2026-11-23: Compact-and-retry on HTTP 413 (OpenCode does it) rejected for now: both handoff summary and server compaction send the same oversized history, so they would fail too. The error now says to /rewind or /new. Revisit with a trimming summarizer.
- 2026-11-23: Background shell commands (OpenCode moves timed-out commands to the background; Claude Code has background shells) not built: pi omits them on purpose (tmux instead), and no eval shows a need. Revisit if evals show long-running commands (dev servers, watchers) failing.
- 2026-11-23 (superseded the same day: `defer` is built): Hook `defer` not built. It needs resume to keep one unfinished tool call (Odin's resume closes dangling calls) and `odin exec` to end with a deferred stop. Useful later for answering the `question` tool from outside a headless run.
- Rejected 2026-11-23: in-session `/resume`. The guard's working folder is
  fixed at start, so a session from another folder would be judged against
  the wrong paths; thread setup (secret scrub, sandbox, proxy) would be
  repeated. `odin --resume` / `--continue` cover it.
- 2026-11-24 (superseded the deferral above): hook heartbeat built as a
  wrapper (`watched`) at every hook call that has a client: a notice every
  30 s while the hook runs. `SessionEnd` (no client) is not watched.
- 2026-11-23: Known limit, accepted: in `full` mode a shell command run
  outside the sandbox (`outside_sandbox: true`, or `--sandbox off`) can read
  credential stores without asking. A text check on the command line is
  easy to defeat (`cat ~/.s*h/id`), so none was added; `full` means the user
  accepts every action. File tools and sandboxed commands are covered.
- 2026-11-25: Haiku 5.5's two price tiers (prompts over 100,000 tokens cost
  5x, per request) are not modeled: Odin sums usage and prices it once
  (footer, `--max-cost`, eval, `odin sessions`), and logs store usage per
  turn, not per call. The table uses the higher tier, so costs are never
  under-counted. Doing it right means a cost per call in events and logs.
