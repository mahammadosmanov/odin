# UI and UX patterns of AI agent harnesses (state on 2026-11-22)

Conventions. [doc] = official live documentation with no date on the page; read on 2026-11-22. (secondary) = blog, forum, review, social post, or survey. "Possibly outdated" = the source is dated before 2026-06-01 and describes a product state. (search excerpt) = I saw the text only in a web-search summary and did not open the page; verify it before you use it. "Lesson for Odin (analysis)" lines are my analysis, not sourced facts. I paraphrase sources; names in `code` are UI labels, commands, or settings.

## 1. Terminal rendering: streaming output, flicker causes and fixes, inline vs alternate screen

### Takeaway
Flicker comes from redraws that erase and rewrite many lines, so the terminal shows half-drawn frames. The fixes are: diff each frame and write only changed lines or cells, and wrap each frame in synchronized output (DEC private mode 2026). In 2026, Claude Code, Codex CLI, and pi made a fullscreen mode (in-app scroll, search, selection) their default and kept a native-scrollback mode as an option; the cost is copy/paste and scrollback friction, which is now the largest complaint.

### Cited Findings

#### Causes of flicker
- In July 2025, Claude Code and Gemini CLI erased earlier lines and wrote new output on each update. This is expensive, can show a partial frame, and flicker becomes bad after a few pages of redraw. — [Will McGugan: Announcing Toad](https://willmcgugan.github.io/announcing-toad) (2025-07-23; possibly outdated)
- First Claude Code flicker report: each spinner/timer update redrew the full terminal buffer and flashed old text. The reporter asked for line-level updates and called the flashing an accessibility problem for light-sensitive users. The issue has 298 thumbs-up, is still open, and has reproductions up to v2.1.168 (June 2026). — [anthropics/claude-code#769](https://github.com/anthropics/claude-code/issues/769) (opened 2025-04-12; labels changed 2026-11-20)
- Ink, the React-based renderer that Claude Code used first, did not support fine-grained incremental updates. — [steipete: The Signature Flicker](https://steipete.me/posts/2025/signature-flicker) (secondary; no date on page; covers Dec 2025; possibly outdated)

#### Claude Code
- December 2025: the team rewrote the terminal renderer and reported about 85% less flicker. — [Boris Cherny on Threads](https://www.threads.com/@boris_cherny/post/DSZbZatiIvJ) (2025-12-18; possibly outdated)
- Timeline: v2.0.10 (Oct 2025) replaced Ink with a custom renderer; v2.0.72 (Dec 2025) added a differential renderer that writes only changed cells; the January 2026 rollout used packed typed arrays to cut garbage-collection pauses; v2.1.88 (2026-03-30) added `CLAUDE_CODE_NO_FLICKER=1` (alternate screen). Anthropic also sent synchronized-output patches to the VS Code terminal and tmux. A Claude Code TUI engineer compared the app to a small game engine. — [slyapustin: CLAUDE_CODE_NO_FLICKER](https://slyapustin.com/blog/claude-code-no-flicker.html) (secondary; 2026-03-31)
- Fullscreen rendering draws on the alternate screen (like vim or htop), keeps only visible messages in the render tree, keeps memory flat in long sessions, and sends only changed cells between frames. The gain is largest where terminal throughput is the bottleneck (VS Code terminal, tmux, iTerm2). It is still a "research preview". — [Claude Code docs: Fullscreen rendering](https://code.claude.com/docs/en/fullscreen.md) [doc]
- Default renderer: fullscreen if you first used Claude Code on or after 2026-05-06 (sessions with feature flags), or if the machine's first launch ran v2.1.239 or later (sessions without flags). Other users stay on the classic renderer and can see an opt-in dialog on at most three launches. After two failed fullscreen starts, Claude Code falls back to classic. `/tui fullscreen` and `/tui default` switch and relaunch the same conversation. — [Fullscreen doc](https://code.claude.com/docs/en/fullscreen.md) [doc]
- Claude Code probes the terminal for synchronized-output support at startup. tmux up to the 3.6 series does not implement it, so flicker is higher there. `CLAUDE_CODE_FORCE_SYNC_OUTPUT=1` turns it on for terminals that support it but are not detected (example: Emacs eat), without a renderer change. — [Fullscreen doc](https://code.claude.com/docs/en/fullscreen.md) [doc]; [Claude Code docs: Terminal configuration](https://code.claude.com/docs/en/terminal-config) [doc]
- Windows Terminal and other ConPTY hosts merge positioned writes incorrectly and leave stale text. `CLAUDE_CODE_ALT_SCREEN_FULL_REPAINT=1` repaints every cell on every frame (on by default for Windows background sessions). `Ctrl+L` redraws and keeps conversation and input. — [Fullscreen doc](https://code.claude.com/docs/en/fullscreen.md) [doc]

#### Codex CLI (Rust, Ratatui)
- 2025: Ratatui favours full-screen apps, so Codex managed its own scrollback and native drag-select copy broke. Writing into native scrollback (Ratatui `insert_before`) made popups and live updates (spinners, tool output) harder; Ratatui issue #984 blocked a clean fix. In August 2025 the team gave scrollback and selection back to the terminal. — [openai/codex#1247](https://github.com/openai/codex/issues/1247) (2025-06-06 to 2025-08-02; possibly outdated)
- December 2025: a merged PR says Codex uses the alternate screen (CSI 1049), which keeps no scrollback, and adds `tui.alternate_screen = auto | always | never` and `--no-alt-screen`; `auto` skips the alternate screen in Zellij. A maintainer did not want a config knob. A Zellij maintainer said the app must implement scrollback itself. The PR mentions a "TUI2" transcript design that prints history on exit or suspend. — [openai/codex PR #8555](https://github.com/openai/codex/pull/8555) (opened 2025-12-26, merged 2026-01-09; possibly outdated)
- Release rust-v0.157.0 turned fullscreen transcripts on by default, added Shift-click to extend a selection, kept native scrollback for Terminal.app over SSH in auto mode, and respected tmux mouse settings. — [Codex release rust-v0.157.0](https://github.com/openai/codex/releases/tag/rust-v0.157.0) (dated "25 Sep", year not shown; it matches the 2026-09-25 staff note below). Conflict: third-party summaries put the switch in 0.156.0. — [ai-tldr: Codex CLI 0.156](https://ai-tldr.dev/releases/openai-codex-cli-0-156/index.md) (secondary; search excerpt)
- `/tui` selects scrollback or fullscreen transcript mode; the change applies at the next launch. — [Codex docs: Developer commands](https://learn.chatgpt.com/docs/developer-commands.md?surface=cli) [doc]
- After the switch, tmux copy-mode showed no history. OpenAI staff confirmed the new default. Support gave two workarounds: `/tui` → scrollback, or `codex --no-alt-screen`. — [OpenAI forum: tmux scrollback](https://community.openai.com/t/umm-looks-like-recent-versions-may-prevent-scrolling-up-for-more-information-in-tmux-session-via-ctrl-b/1402100) (secondary; 2026-09-30)

#### pi (pi-tui)
- November 2025 design: inline mode, because a coding chat is linear and native scroll and search work. Components return lines for a given width; finished messages cache their lines. Diff rule: first render writes all; a width change clears and redraws all; else find the first changed line and redraw from there to the end. If that line is above the viewport, pi must clear and redraw all, because a terminal cannot write into scrollback. The back buffer costs a few hundred KB for very large sessions. Each render is wrapped in `CSI ?2026h` / `CSI ?2026l`. The author saw no flicker in Ghostty and iTerm2, and some flicker in the VS Code terminal. He rejected Ink (React model), Blessed (unmaintained), and OpenTUI (not production-ready at that time). — [Mario Zechner: What I learned building an opinionated and minimal coding agent](https://mariozechner.at/posts/2025-11-30-pi-coding-agent/) (2025-11-30; possibly outdated)
- Current docs: fullscreen mode is the default. It keeps the editor and status area fixed and scrolls the transcript inside the window. Regular mode uses native scrollback. Choose with `/settings` or `--tui-mode`. The page does not say if fullscreen uses the alternate screen. — [pi docs: usage.md](https://github.com/badlogic/pi-mono/blob/main/packages/coding-agent/docs/usage.md) [doc]

#### Toad (Textual)
- Toad updates regions as small as one character, so it shows no flicker. It keeps its own scrollback, so you can scroll back, interact with, and copy earlier output. A Python/Textual front end talks to the agent back end with JSON over stdin/stdout; the two can run on different machines. — [Announcing Toad](https://willmcgugan.github.io/announcing-toad) (2025-07-23; possibly outdated)
- Now Toad is a front end for any Agent Client Protocol (ACP) agent, with an agent "app store", full mouse support, and `toad serve` for a web UI (Linux, macOS, WSL). — [Toad README](https://raw.githubusercontent.com/batrachianai/toad/main/README.md) [doc]

#### OpenCode (OpenTUI)
- OpenTUI has a Zig core with a C API, TypeScript bindings, React and Solid renderers, and Rust crates. The repo says OpenCode runs it in production for millions of users. The repo page gives no render-algorithm details. — [OpenTUI repo](https://github.com/sst/opentui) [doc]
- OpenCode uses the full-screen style, which loses native scrollback and needs in-app search. — [Zechner](https://mariozechner.at/posts/2025-11-30-pi-coding-agent/) (2025-11-30; possibly outdated)
- A blogger reported: OpenCode did not run in stock macOS Terminal before macOS 26; auto-scroll hurt on small screens; no scrollbar; right-click paste failed. — [steipete](https://steipete.me/posts/2025/signature-flicker) (secondary; possibly outdated)

#### Crush (Bubble Tea v2)
- Bubble Tea v2 uses the "Cursed Renderer", modeled on the ncurses algorithm; Charm claims orders-of-magnitude speed gains. v2 lists synchronized rendering, inline mode as a first-class use, clipboard over SSH, and inline images. v2 has run Crush in production from the start. — [Charm: v2 blog](https://charm.land/blog/v2/) (2026-02-23)
- Crush has an optional compact TUI mode. — [Crush README](https://github.com/charmbracelet/crush) [doc]

#### Inline vs alternate screen: trade-offs
- Inline keeps native scrollback, search, and selection, but content above the viewport is frozen. The alternate screen gives full control but breaks native selection, scroll, and search. A blogger called Codex's move to the alternate screen a regression. — [steipete](https://steipete.me/posts/2025/signature-flicker) (secondary; possibly outdated); [Zechner](https://mariozechner.at/posts/2025-11-30-pi-coding-agent/) (2025-11-30); [Announcing Toad](https://willmcgugan.github.io/announcing-toad) (2025-07-23)
- Claude Code fullscreen replaces native features with in-app ones: `Ctrl+O` transcript mode with `/` search and `n`/`N`; `[` writes the full conversation into native scrollback; `v` opens it in `$EDITOR`; mouse selection copies on release; wheel scroll; click to expand tool output. Auto-follow pauses when you scroll up; a jump-to-bottom button counts new messages. The docs call mouse capture the most common friction point, mainly over SSH and in tmux. `CLAUDE_CODE_DISABLE_MOUSE=1` keeps flicker-free rendering with native selection. Copy goes through pbcopy, wl-copy/xclip/xsel, PowerShell, the tmux buffer, or OSC 52 over SSH, and a toast names the path. It does not work with iTerm2 `tmux -CC`. — [Fullscreen doc](https://code.claude.com/docs/en/fullscreen.md) [doc]
- Zellij drops scrollback for alternate-screen apps by design, with no user setting. A PR commenter said Gemini CLI defaults to no alternate buffer. — [PR #8555](https://github.com/openai/codex/pull/8555) (2025-12 to 2026-01; possibly outdated)

### Inferences
- Lesson for Odin (analysis), frame diffing: Keep a model of the last frame. Diff by line or cell. Write only the changes. Cache finished messages and re-render only the live tail (pi and Claude Code prove this).
- Lesson for Odin (analysis), synchronized output: Wrap every frame in DEC 2026. Probe support at startup. Add a forced-on override and a full-repaint fallback for ConPTY.
- Lesson for Odin (analysis), modes: Ship both modes from the start behind one renderer interface: inline (native scrollback) and fullscreen (alternate screen). Select by environment (Zellij, `tmux -CC`, SSH, Terminal.app). Let the user switch at runtime without losing the session. The 2026 trend is fullscreen by default, but tmux and Zellij users push back.
- Lesson for Odin (analysis), fullscreen escape hatches: Give in-app search, "write transcript to native scrollback", and "open transcript in $EDITOR". Make mouse capture easy to turn off.
- Lesson for Odin (analysis), Rust: Ratatui is full-screen-first, and Codex had to fight it for inline scrollback. Plan Odin's own diff/flush layer (for example on crossterm), or verify Ratatui's current inline support before you commit.

### Gaps
- No primary technical write-up of Claude Code's current diff algorithm; the December 2025 X thread was not readable. Only secondary summaries.
- OpenTUI render algorithm, frame rate, and whether OpenCode uses the alternate screen today: not on the repo page.
- Crush: no source says if it renders inline or on the alternate screen, or if it had flicker problems.
- Codex "TUI2" status and current renderer internals: no primary design document found.
- pi: date of the change to fullscreen default, and if it uses the alternate screen: not stated.
- Current state of Ratatui inline viewport (issue #984): not checked.

## 2. Interaction patterns

### Takeaway
The leading harnesses now share one pattern set: a mode cycle on one key (manual → accept edits → plan → auto); "steer now" vs "queue for later" while a turn runs; Esc to interrupt; double-Esc to rewind or fork; `@` fuzzy file search; `/` command menus; a one-chord model picker; a footer with context % and cost; notifications when the agent waits; and git worktrees for parallel agents. Vendor data shows per-action approval prompts do not protect users, because users approve 93–97% of them.

### Cited Findings

#### Plan mode
- Claude Code plan mode reads files and runs exploring shell commands, writes a plan, and blocks source edits until you approve. Choices: `Yes, and use auto mode`, `Yes, manually approve edits`, `No, keep planning`. `Ctrl+G` opens the plan in your editor. Enter with `Shift+Tab`, a `/plan` prefix, or `--permission-mode plan`; `defaultMode: "plan"` sets it per project. — [Claude Code docs: Permission modes](https://code.claude.com/docs/en/permission-modes.md) [doc]
- Codex has `/plan`, with an optional starting prompt. — [Codex docs: Developer commands](https://learn.chatgpt.com/docs/developer-commands.md?surface=cli) [doc]
- Cursor CLI plan mode asks clarifying questions; enter with `Shift+Tab`, `/plan`, or `--plan`; a "Build in Cloud" option hands the plan to a cloud agent. — [Cursor docs: Using Agent in CLI](https://cursor.com/docs/cli/using) (search excerpt)
- pi has no plan mode by design. The author writes plans to PLAN.md and says Claude Code's plan mode needs many approvals and hides sub-agent work. — [Zechner](https://mariozechner.at/posts/2025-11-30-pi-coding-agent/) (2025-11-30; possibly outdated; author opinion)

#### Approvals and permission fatigue
- Claude Code modes: `default` (shown as Manual), `acceptEdits`, `plan`, `auto` (a classifier reviews actions), `dontAsk` (denies anything that would prompt; for CI), `bypassPermissions` (containers/VMs only). Deny rules apply in every mode. `Shift+Tab` cycles modes. Auto mode returns to prompts after 3 blocks in a row or 20 in total. Since v2.1.283, auto is the starting mode in interactive terminal and VS Code sessions where available. — [Permission modes doc](https://code.claude.com/docs/en/permission-modes.md) [doc]
- Anthropic: users accepted 93% of manual prompts, and approval fatigue makes users stop reading them. The classifier has two stages and sees only user messages and tool calls (not Claude's prose or tool output); a separate probe screens tool output for prompt injection. Measured: 0.4% false positives on 10,000 real actions; 17% missed on 52 real over-eager actions. — [Anthropic Engineering: Claude Code auto mode](https://anthropic.com/engineering/claude-code-auto-mode) (2026-03-25; vendor data)
- Anthropic (later): users approve 97% of prompts. In June 2026, 49.5% of active CLI users had a manual Bash allow-rule; 62% had used bypass or "don't ask again" on Bash; 25% of interactive sessions started in bypass mode. In a study of 1,053 testers, humans caught 13.6% of dangerous commands; auto mode blocked 89%. Auto mode became the default for new Pro, Max, and Team sessions from August 14. — [Claude blog: Auto mode default](https://claude.com/blog/auto-mode-default-in-claude-code) (2026-08-07, updated 2026-10-22; vendor data). The sources do not explain the 93% vs 97% difference.
- OS-level sandboxing (filesystem and network isolation; a proxy asks before new domains) cut permission prompts by 84% in Anthropic's internal use. — [Anthropic Engineering: Claude Code sandboxing](https://www.anthropic.com/engineering/claude-code-sandboxing) (2025-10-20; possibly outdated)
- Crush asks before tool calls by default, has allow and deny lists, runs a set of provably read-only shell commands without a prompt, and has `--yolo`. — [Crush README](https://github.com/charmbracelet/crush) [doc]
- pi never prompts (YOLO by design); the author calls most agent security measures theater; `--tools read,grep,find,ls` makes a read-only agent. — [Zechner](https://mariozechner.at/posts/2025-11-30-pi-coding-agent/) (2025-11-30; possibly outdated; author opinion)
- Zed: Agent Profiles select the available tools; Tool Permissions set allow, deny, or confirm per gated call. — [Zed docs: Agent panel](https://zed.dev/docs/ai/agent-panel) [doc]
- Codex: `/permissions` sets what runs without asking; `/status` shows approval policy, writable roots, and token use. — [Codex developer commands](https://learn.chatgpt.com/docs/developer-commands.md?surface=cli) [doc]

#### Diff review
- Zed: accept or reject each hunk or the full change set, in a multi-buffer review tab or inline; "follow the agent" moves the editor to each file the agent touches. — [Zed agent panel](https://zed.dev/docs/ai/agent-panel) [doc]
- Claude Code CLI: `/diff` opens a live side panel (fullscreen mode) with changed files, +/- counts, and per-turn views. It opens by itself when the terminal is at least 144 columns wide, and stays closed after you close it. — [Claude Code docs: Interactive mode](https://code.claude.com/docs/en/interactive-mode.md) [doc]
- Claude desktop: hover a diff line, click `+`, write a comment; `Cmd+Enter` sends all comments; Claude replies with a new diff. `/code-review` shows findings with `Fix this one` and `Apply fixes`. — [Claude Code docs: Desktop](https://code.claude.com/docs/en/desktop.md) [doc]
- Codex `/review` checks uncommitted changes, a commit, or a base branch and reports prioritized findings without changing the working tree; `/diff` includes untracked files. — [Codex docs: CLI](https://learn.chatgpt.com/docs/codex/cli) [doc]; [Codex developer commands](https://learn.chatgpt.com/docs/developer-commands.md?surface=cli) [doc]
- Toad: side-by-side or unified diffs with syntax highlighting. — [Toad README](https://raw.githubusercontent.com/batrachianai/toad/main/README.md) [doc]

#### Checkpoints, rewind, undo
- Claude Code snapshots files before each prompt that starts a turn (last 100 kept; about 30-day retention). `Esc Esc` on an empty prompt, or `/rewind` (alias `/undo`), offers: restore code and conversation, restore conversation, restore code, summarize from here, summarize up to here. Limits: files changed only by shell commands are not tracked; most sub-agent edits are not restored; external edits are not tracked; symlinks and hard links are skipped. — [Claude Code docs: Checkpointing](https://code.claude.com/docs/en/checkpointing.md) [doc]
- OpenCode: `/undo` (`Ctrl+X U`) reverts the last user message and the work after it; `/redo` restores it; a new prompt accepts the revert. — [OpenCode docs: TUI](https://opencode.ai/docs/tui) [doc]
- Codex: `Esc Esc` on an empty composer edits the previous message and forks the chat at that point. — [Codex developer commands](https://learn.chatgpt.com/docs/developer-commands.md?surface=cli) [doc]
- Codex app saves a snapshot before it deletes a worktree; reopening the chat restores it. — [Codex docs: Git worktrees](https://learn.chatgpt.com/docs/environments/git-worktrees) [doc]

#### Task and todo display
- Claude Code: `Ctrl+T` shows or hides Claude's to-do checklist in the status area; `/tasks` lists running shells and sub-agents. — [Interactive mode doc](https://code.claude.com/docs/en/interactive-mode.md) [doc]
- Codex: `/goal` sets, pauses, resumes, or clears a persistent task goal; `/ps` lists background terminals. — [Codex developer commands](https://learn.chatgpt.com/docs/developer-commands.md?surface=cli) [doc]
- pi has no built-in todos; the author uses a TODO.md file and says todo state adds failure modes. — [Zechner](https://mariozechner.at/posts/2025-11-30-pi-coding-agent/) (2025-11-30; author opinion)

#### Queueing, steering, interrupt
- Claude Code: `Enter` during a turn queues the message; queued and unread messages show in gray. A queued message reaches Claude after the current tool calls, in the same turn. Commands and `!` shell commands wait for the end of the turn. `Ctrl+Enter` (or `Ctrl+X Ctrl+S`) sends now: work that can go to the background moves there, else the turn is interrupted. `Esc` interrupts, keeps work done, and sends the queue. `Up` takes queued items back into the input. `/model`, `/effort`, `/fast` run at once. — [Interactive mode doc](https://code.claude.com/docs/en/interactive-mode.md) [doc]
- Codex: `Enter` injects instructions into the current turn; `Tab` queues a prompt, slash command, or shell command for the next turn. — [Codex developer commands](https://learn.chatgpt.com/docs/developer-commands.md?surface=cli) [doc]. Steer became the default in a February 2026 change; before that, Enter queued. — [MemoryLake: Codex steer vs queue](https://www.memorylake.ai/en/blogs/codex-steer-vs-queue) (secondary; search excerpt)
- pi: `Enter` while busy queues a steering message for the next response; `Alt+Enter` queues a follow-up for after the task; `Alt+Up` returns queued messages; `Esc` stops and returns the queue to the editor. — [pi usage doc](https://github.com/badlogic/pi-mono/blob/main/packages/coding-agent/docs/usage.md) [doc]
- OpenCode: `Enter` steers the active session; `Ctrl+X` then `Enter` queues. — [OpenCode TUI doc](https://opencode.ai/docs/tui) [doc]
- Zed: messages sent during generation queue by default; a "Steer" toggle interrupts at the next step; every sent message is editable. — [Zed agent panel](https://zed.dev/docs/ai/agent-panel) [doc]
- Complaint: a Codex CLI user found the queued-follow-up prompt cumbersome; another asked for a smoother way to review and answer queued inputs. No staff reply. — [OpenAI forum: queued follow-up inputs](https://community.openai.com/t/i-find-this-new-queued-follow-up-inputs-feature-a-little-frustrating/1398627) (secondary; 2026-09-17)

#### Slash commands, palette, shell passthrough
- Claude Code: `/` lists commands and skills. Completion also works mid-prompt after a space; only names that start with the typed letters match, so paths like `/tmp/x` do not open the list. — [Interactive mode doc](https://code.claude.com/docs/en/interactive-mode.md) [doc]
- Crush: `Ctrl+P` command palette; skills run from the palette with `user:` or `project:` prefixes. — [Crush README](https://github.com/charmbracelet/crush) [doc]
- pi: custom slash commands are Markdown templates with arguments; `/hotkeys` lists active shortcuts. — [Zechner](https://mariozechner.at/posts/2025-11-30-pi-coding-agent/) (2025-11-30); [pi usage doc](https://github.com/badlogic/pi-mono/blob/main/packages/coding-agent/docs/usage.md) [doc]
- Side questions that stay out of history: Claude Code `/btw`; Codex `/side` (alias `/btw`); OpenCode `/btw`; Claude desktop side chat (`Cmd+;`, not saved after the app closes). — [Interactive mode doc](https://code.claude.com/docs/en/interactive-mode.md); [Codex developer commands](https://learn.chatgpt.com/docs/developer-commands.md?surface=cli); [OpenCode TUI doc](https://opencode.ai/docs/tui); [Desktop doc](https://code.claude.com/docs/en/desktop.md) [doc]
- `!` runs a shell command from the prompt: Claude Code (Claude then reacts to the output), Codex (under the current approval and sandbox settings), OpenCode (output stays in the session). Toad runs a real shell where `cd` and env changes persist and claims to be the only terminal UI that does. — [Interactive mode doc](https://code.claude.com/docs/en/interactive-mode.md); [Codex developer commands](https://learn.chatgpt.com/docs/developer-commands.md?surface=cli); [OpenCode TUI doc](https://opencode.ai/docs/tui); [Toad README](https://raw.githubusercontent.com/batrachianai/toad/main/README.md) [doc]

#### @-mentions and fuzzy file search
- `@` file search exists in Claude Code, Codex, OpenCode, pi, Toad, and Zed. OpenCode accepts line ranges (`@src/auth.ts#20-45`). Toad's picker narrows as you type; `Tab` switches to a tree view. Zed `@` also adds folders, symbols, past threads, skills, diagnostics, branch diffs, and URLs. Claude Code `@` also suggests other live sessions to message. — [Interactive mode doc](https://code.claude.com/docs/en/interactive-mode.md); [Codex developer commands](https://learn.chatgpt.com/docs/developer-commands.md?surface=cli); [OpenCode TUI doc](https://opencode.ai/docs/tui); [pi usage doc](https://github.com/badlogic/pi-mono/blob/main/packages/coding-agent/docs/usage.md); [Toad README](https://raw.githubusercontent.com/batrachianai/toad/main/README.md); [Zed agent panel](https://zed.dev/docs/ai/agent-panel) [doc]
- Complaint: Cursor's `@` fuzzy match stopped ignoring hyphens and underscores. — [Cursor forum: Cursor 3.0 usability gaps](https://forum.cursor.com/t/cursor-3-0-agentic-ide-huge-potential-but-blocked-by-key-usability-gaps/156803) (secondary; 2026-04)

#### Model switching
- Claude Code `Option+P` / `Alt+P` switches model and keeps the draft. — [Interactive mode doc](https://code.claude.com/docs/en/interactive-mode.md) [doc]
- Codex `/model` picks model and reasoning effort. — [Codex developer commands](https://learn.chatgpt.com/docs/developer-commands.md?surface=cli) [doc]
- Crush `Ctrl+L` opens the model picker; you can switch mid-session and keep context. — [Crush README](https://github.com/charmbracelet/crush) [doc]
- pi `Ctrl+L` or `/model`; `Shift+Tab` cycles thinking level; the editor border shows the level. — [pi usage doc](https://github.com/badlogic/pi-mono/blob/main/packages/coding-agent/docs/usage.md) [doc]
- Zed `cmd-alt-/` opens the selector; `alt-tab` cycles favorite models. — [Zed agent panel](https://zed.dev/docs/ai/agent-panel) [doc]

#### Status line, cost, context
- Claude Code status line runs your script with session JSON on stdin: model, `cost.total_cost_usd` (client-side estimate at list price), `context_window.used_percentage` (input tokens only), 5-hour and 7-day rate-limit use. Updates are debounced at 300 ms; `refreshInterval` adds timed refresh. — [Claude Code docs: Status line](https://code.claude.com/docs/en/statusline.md) [doc]
- Codex footer shows context left (example: `100% context left · ? for shortcuts`); `/statusline` sets footer items and order. — [Codex docs: CLI](https://learn.chatgpt.com/docs/codex/cli); [Codex developer commands](https://learn.chatgpt.com/docs/developer-commands.md?surface=cli) [doc]
- pi footer: folder, session, model, context use, total usage and cost. — [pi usage doc](https://github.com/badlogic/pi-mono/blob/main/packages/coding-agent/docs/usage.md) [doc]
- Zed shows tokens used by the active thread and summarizes long threads near the limit. — [Zed agent panel](https://zed.dev/docs/ai/agent-panel) [doc]

#### Notifications
- Claude Code sends a notification when a task ends or a permission prompt waits and you seem away: desktop notifications in Ghostty, Kitty, iTerm2; bell or nothing elsewhere; `preferredNotifChannel` and Notification hooks change this. Terminals with the OSC 7501 Program Status Protocol show each session as working, waiting, or done (v2.1.295+). — [Terminal config doc](https://code.claude.com/docs/en/terminal-config) [doc]
- Crush notifications (auto, native, OSC, bell, off) fire only when the terminal is not focused. — [Crush README](https://github.com/charmbracelet/crush) [doc]
- Zed: desktop notification, sound, or both when generation ends. — [Zed agent panel](https://zed.dev/docs/ai/agent-panel) [doc]
- Claude desktop: OS notification when a session finishes and you are not viewing it. — [Desktop doc](https://code.claude.com/docs/en/desktop.md) [doc]

#### Session resume and fork
- Claude Code: `claude -c`, `claude -r`, `/resume`; `/branch` or `--continue --fork-session` to branch. — [Claude Code docs: Quickstart](https://code.claude.com/docs/en/quickstart.md); [Checkpointing doc](https://code.claude.com/docs/en/checkpointing.md) [doc]
- Codex: `/resume` (search local chats), `/fork`, `/new`. — [Codex developer commands](https://learn.chatgpt.com/docs/developer-commands.md?surface=cli); [Codex docs: CLI](https://learn.chatgpt.com/docs/codex/cli) [doc]
- pi: `/resume`, `/tree`, `/fork`, `/clone`, `--continue`; `/session` shows ID, message count, tokens, cost. — [pi usage doc](https://github.com/badlogic/pi-mono/blob/main/packages/coding-agent/docs/usage.md) [doc]
- Toad `Ctrl+R` resumes past agent sessions. Zed Thread History lists all threads across projects. — [Toad README](https://raw.githubusercontent.com/batrachianai/toad/main/README.md); [Zed agent panel](https://zed.dev/docs/ai/agent-panel) [doc]

#### Background tasks
- Claude Code: `Ctrl+B` moves a running Bash command or agent to the background; commands that reach their timeout move to the background instead of stopping; `/tasks` lists them. — [Interactive mode doc](https://code.claude.com/docs/en/interactive-mode.md) [doc]
- Codex `/ps` lists background terminals and recent output. — [Codex developer commands](https://learn.chatgpt.com/docs/developer-commands.md?surface=cli) [doc]
- pi has no background bash; the author uses tmux for visibility. — [Zechner](https://mariozechner.at/posts/2025-11-30-pi-coding-agent/) (2025-11-30; author opinion)

#### Parallel agents and git worktrees
- Claude Code agent view (`claude agents`, research preview): one screen for all background sessions; states working, needs input, idle, completed, failed, stopped; `Space` peeks and lets you reply without attaching; `Enter` attaches; `←` detaches. A supervisor process keeps sessions running after the terminal closes. Before editing, a session moves into its own worktree under `.claude/worktrees/`; deleting the session also deletes uncommitted changes. Each session uses quota separately; row summaries use a small model at small extra cost. — [Claude Code docs: Agent view](https://code.claude.com/docs/en/agent-view.md) [doc]
- Codex app: each chat runs Local or in a worktree; "handoff" moves chat and code between them; worktrees start on a detached HEAD with a `Create branch here` button; the app keeps the 15 newest managed worktrees by default; scheduled tasks run on background worktrees. — [Codex docs: Git worktrees](https://learn.chatgpt.com/docs/environments/git-worktrees) [doc]
- Claude desktop: `Cmd+N` starts a parallel session; per-session Worktree toggle; split view. — [Desktop doc](https://code.claude.com/docs/en/desktop.md) [doc]
- Conductor (Mac app) runs parallel Claude Code, Codex, and Cursor agents in isolated workspaces, with at-a-glance status, review, and merge. — [Conductor](https://www.conductor.build/) (landing page; v0.98.0)
- Cursor worktrees give each agent task an isolated checkout, set up by `.cursor/worktrees.json`. — [Cursor docs: Worktrees](https://cursor.com/docs/configuration/worktrees.md) (search excerpt)
- Toad `Ctrl+S` shows all running agents, which can be from different providers. — [Toad README](https://raw.githubusercontent.com/batrachianai/toad/main/README.md) [doc]

#### Continuity across CLI, desktop, web, mobile
- Claude: cloud sessions continue with your computer off and show on web and mobile; Remote Control shows local sessions on other devices; Dispatch sends phone push notifications when a session finishes or needs approval; `Open in → Cloud` moves a session with a summary of the conversation. — [Desktop doc](https://code.claude.com/docs/en/desktop.md) [doc]
- Codex mobile starts tasks, approves actions, and reviews work, but it controls a connected computer; worktrees do not run on the phone. — [Codex docs: features index](https://learn.chatgpt.com/docs/features.md); [Codex docs: Git worktrees](https://learn.chatgpt.com/docs/environments/git-worktrees) [doc]
- OpenCode runs as terminal, desktop, and web clients; `opencode pair` prints a one-time web link that expires in 5 minutes. — [OpenCode v2 docs](https://opencode.ai/v2/index.md) [doc]. OpenCode 2.0 puts all clients on one shared service, so a terminal session continues in desktop or web. — [The New Stack](https://thenewstack.io/opencode-2-shared-service/) (secondary; search excerpt)
- Toad splits front end and back end (JSON over stdio), so the UI can run remote; pi offers JSON, RPC, and SDK modes. — [Announcing Toad](https://willmcgugan.github.io/announcing-toad) (2025-07-23); [pi README](https://github.com/badlogic/pi-mono/blob/main/packages/coding-agent/README.md) [doc]
- Goose: CLI sessions can resume in the desktop app. — [Goose docs: Session management](https://block.github.io/goose/docs/guides/sessions/session-management) (search excerpt)

### Inferences
- Lesson for Odin (analysis), plan mode: Make plan a permission mode (read-only tools), not a separate agent. End it with a 3-way choice (go auto / go manual / keep planning) and "edit plan in $EDITOR".
- Lesson for Odin (analysis), approvals: Do not depend on per-action prompts. Default to an OS sandbox (filesystem + network) plus allow/deny rules. Offer an optional classifier mode. Keep deny rules absolute in every mode. Always show the mode, and cycle it with one key.
- Lesson for Odin (analysis), diff review: Give per-hunk accept/reject, line comments sent as one batch, and a read-only `/review`. Keep a live diff panel when width allows.
- Lesson for Odin (analysis), checkpoints: Snapshot before every turn. Also track file changes made by shell commands (a known Claude Code gap). Offer "restore code" and "restore conversation" separately. Make "edit an earlier message = fork" the rewind gesture.
- Lesson for Odin (analysis), steering: Use two named actions: steer (deliver at the next tool boundary) and queue (deliver after the turn). Show queued items. Let `Up` take them back. Show in the footer what `Enter` does now; Codex users found this confusing.
- Lesson for Odin (analysis), commands: One `/` menu for commands, skills, and prompt templates. Fuzzy `@` with line ranges and symbols. A side-question command that does not touch history.
- Lesson for Odin (analysis), status: Always show model, mode, context %, and cost. Let users script the status line from JSON on stdin, with a debounce.
- Lesson for Odin (analysis), notifications: Notify only when the user is away or the terminal is unfocused. Support terminal notification protocols and hooks.
- Lesson for Odin (analysis), sessions: Store sessions as a tree from day one (fork, branch, clone).
- Lesson for Odin (analysis), parallel agents: Run each background agent in its own worktree under a supervisor. Show one agent list with states. Clean up old worktrees, but snapshot first. Never delete uncommitted work without a warning.
- Lesson for Odin (analysis), continuity: Make the core a headless server with a typed protocol (ACP-compatible, with a steer operation). Then TUI, desktop, web, and phone are thin clients.

### Gaps
- Codex app review pane (inline comments, staging): page not fetched.
- Cursor plan mode and worktree docs: only search excerpts.
- No usage data on how often users steer vs queue.
- Codex CLI notification options: no source fetched.
- The 93% vs 97% approval-rate difference: not explained by the sources.

## 3. Desktop and IDE agent apps: praise and complaints

### Takeaway
Desktop apps add what terminals do badly: panes for diff, browser preview, terminal, and files; line comments on diffs; worktree management; and cross-device continuity. Complaints focus on agent-first windows that lose IDE basics (extensions, LSP, navigation), defaults pushed on users, and copy/paste bugs. I found little structured praise; most evidence is feature docs and forum complaints.

### Cited Findings

#### Claude desktop (Code tab)
- Panes: chat, diff, browser, terminal, file editor, plan, tasks, sub-agent (and iOS Simulator on macOS). Drag to rearrange; pop panes out into their own windows. A details panel shows environment, changes, background tasks, and context use. — [Desktop doc](https://code.claude.com/docs/en/desktop.md) [doc]
- Browser pane: Claude starts a dev server; with auto-verify on, it takes screenshots and checks errors before it finishes. PR card shows CI status, with `Auto-fix` and `Merge when ready` (needs `gh`). Claude proposes side work as suggested tasks that you start in another session. — [Desktop doc](https://code.claude.com/docs/en/desktop.md) [doc]
- Mode selector under the prompt box; `Shift+Tab` does not cycle modes in desktop. — [Desktop doc](https://code.claude.com/docs/en/desktop.md) [doc]
- Copy/paste bugs also affect desktop and IDE surfaces (labels `area:desktop`, `area:ide` on the meta-issue). — [anthropics/claude-code#81472](https://github.com/anthropics/claude-code/issues/81472) (2026-07-26)

#### Codex app
- Local vs worktree chats, handoff, detached HEAD, 15-worktree limit, snapshots before cleanup, phone control of a connected computer. — [Codex docs: Git worktrees](https://learn.chatgpt.com/docs/environments/git-worktrees) [doc]
- Mobile, automations, notifications, browser and computer use, voice, and Composer Predictions (next-message suggestions) are listed as features. — [Codex docs: features index](https://learn.chatgpt.com/docs/features.md) [doc]

#### OpenCode desktop
- The same agent runs as terminal, desktop, and web clients. — [OpenCode v2 docs](https://opencode.ai/v2/index.md) [doc]
- Desktop is in beta, with tabs, on macOS, Windows, and Linux. — [opencode.ai](https://opencode.ai/en) (search excerpt)

#### Goose desktop
- July 2026: maintainers made the Goose developer kit (GDK) the main direction. The desktop app stays as a reference client and should become a developer workbench: request/response viewer with edit and replay, tool-call viewer, context viewer, per-exchange token and timing stats, hook visibility. Users asked for an integrated terminal and asked the team not to drop the desktop app. — [aaif-goose/goose discussion #10356](https://github.com/aaif-goose/goose/discussions/10356) (2026-07-09)

#### Zed agent panel
- Per-hunk review, follow-the-agent, token display, queue/steer, notifications, thread history, editable messages, and external ACP agents. — [Zed agent panel](https://zed.dev/docs/ai/agent-panel) [doc]

#### Cursor 3 Agents Window
- Praise: the thread author calls the direction impressive, with obvious potential. — [Cursor forum: Cursor 3.0 usability gaps](https://forum.cursor.com/t/cursor-3-0-agentic-ide-huge-potential-but-blocked-by-key-usability-gaps/156803) (secondary; 2026-04-06)
- Complaints in the same thread: no VS Code extensions (top issue); agent-touched files shown as all-new in diffs; per-file diff toggle; file links open new tabs; review separate from file browsing; no file-type filter in search; no custom themes; built-in browser without auto-refresh; WSL not supported; LSP unstable; go-to-definition unreliable. Staff said they track all feedback and that classic mode is still more reliable for blocked tasks. — same thread
- Other threads: users ask Cursor to stop pushing the Agents Window, and one thread calls the new worktree workflow a downgrade. — [Cursor forum: Agent Window push](https://forum.cursor.com/t/please-stop-pushing-the-agent-window-so-aggressively-in-ide/160204); [Cursor forum: worktree workflow](https://forum.cursor.com/t/new-worktree-workflow-seems-like-a-downgrade/157556/3) (secondary; search excerpts)

#### Conductor and Toad
- Conductor: Mac app for parallel Claude Code, Codex, and Cursor agents in isolated workspaces, with status at a glance, review, and merge. — [Conductor](https://www.conductor.build/) (landing page)
- Toad: one terminal front end for many ACP agents, with an agent "app store" and a single screen for all running agents. — [Toad README](https://raw.githubusercontent.com/batrachianai/toad/main/README.md) [doc]

### Inferences
- Lesson for Odin (analysis): Keep code and diffs central. Treat agents as a panel, not a replacement for the editor (Cursor complaints).
- Lesson for Odin (analysis): Reuse the user's editor, extensions, and LSP. Do not rebuild them.
- Lesson for Odin (analysis): Build desktop and web clients only after the core protocol is stable, and keep them thin (Toad, OpenCode, Goose GDK).
- Lesson for Odin (analysis): Ship developer inspection views early (raw request/response, tool calls, context, token and timing per exchange). Goose maintainers found developers want them.
- Lesson for Odin (analysis): Do not force a new UI mode on users. Keep the old path, and make agent windows opt-in.

### Gaps
- No structured praise found for Claude desktop, Codex app, Zed agent panel, or OpenCode desktop.
- Codex app review pane and steer behaviour in the app: not verified.
- Conductor internals (worktree use, diff UX): the landing page has no detail.

## 4. Onboarding, configuration, theming, keyboard design, accessibility

### Takeaway
Good first runs need no configuration: run the binary, log in through the browser or reuse an env API key, and start. Most terminal friction is key handling (Shift+Enter, Option as Meta, tmux passthrough), which harnesses fix with one-time setup commands. Claude Code has the most complete accessibility design I found (a screen reader mode with linear, labeled text); I found no equal mode in other harnesses.

### Cited Findings

#### First run and authentication
- Claude Code: install, run `claude` in a project, log in through the browser on first use. If `ANTHROPIC_API_KEY` is set and you approve it, login is skipped. The prompt then shows version, model, and directory. Native installs auto-update; the Homebrew `claude-code` cask lags about a week and skips releases with major regressions. — [Claude Code docs: Quickstart](https://code.claude.com/docs/en/quickstart.md) [doc]
- Claude Code shows a gray example prompt taken from the project's git history in the first session. — [Interactive mode doc](https://code.claude.com/docs/en/interactive-mode.md) [doc]
- Crush: pick a Hyper model and follow the auth steps, or press `Ctrl+L`, pick a provider, and paste a key; env vars also work. — [Crush README](https://github.com/charmbracelet/crush) [doc]
- pi: `/login` connects a subscription or API key. — [pi README](https://github.com/badlogic/pi-mono/blob/main/packages/coding-agent/README.md) [doc]
- Toad: a settings UI, so no manual JSON editing. — [Toad README](https://raw.githubusercontent.com/batrachianai/toad/main/README.md) [doc]

#### Configuration UX
- Claude Code `/terminal-setup` writes a Shift+Enter binding for VS Code, Cursor, Zed, and older Alacritty. It backs up Zed's keymap first; if it cannot parse or verify the result, it changes nothing and prints the block for you to add. In VS Code it also turns GPU acceleration off to stop garbled text. — [Terminal config doc](https://code.claude.com/docs/en/terminal-config) [doc]
- Renderer switch relaunches with the same conversation, mode, model, and flags, and refuses if it cannot carry a restriction. — [Fullscreen doc](https://code.claude.com/docs/en/fullscreen.md) [doc]
- Pastes over 800 characters or three lines collapse to a `[Pasted text #N]` chip. Claude is told that pasted text can hold instructions the user did not write. Invisible Unicode is removed on Enter. — [Terminal config doc](https://code.claude.com/docs/en/terminal-config) [doc]

#### Theming
- Claude Code: `/theme` with auto light/dark that follows the OS; presets include daltonized and ANSI variants; custom JSON themes in `~/.claude/themes/` override named color tokens and hot-reload; invalid values are ignored, so a typo cannot break rendering; `maxProseWidth` caps line width. — [Terminal config doc](https://code.claude.com/docs/en/terminal-config) [doc]
- Crush: themes preview live while you browse; `Ctrl+E` edits a theme. — [Crush README](https://github.com/charmbracelet/crush) [doc]
- pi: customizable themes with live reload. — [Zechner](https://mariozechner.at/posts/2025-11-30-pi-coding-agent/) (2025-11-30; possibly outdated)
- Codex `/theme` sets the syntax-highlighting theme. — [Codex developer commands](https://learn.chatgpt.com/docs/developer-commands.md?surface=cli) [doc]

#### Keyboard design
- Claude Code newline: `Ctrl+J` or `\` then Enter works in every terminal. Shift+Enter works natively in Ghostty, Kitty, iTerm2, WezTerm, Warp, Windows Terminal 1.25+, and kitty-keyboard-protocol terminals; it needs `/terminal-setup` in VS Code, Cursor, Zed; it is not available in gnome-terminal and JetBrains terminals. Option shortcuts on macOS need "Option as Meta". All actions remap in a keybindings file (example: swap `chat:submit` and `chat:newline`). Vim mode exists. — [Terminal config doc](https://code.claude.com/docs/en/terminal-config) [doc]
- Claude Code input: `Ctrl+G` external editor; `Ctrl+R` history search (scope: session, project, all); `Ctrl+S` stash draft; `Up` recalls the last ten cleared drafts; `Ctrl+Y` pastes back deleted text. — [Interactive mode doc](https://code.claude.com/docs/en/interactive-mode.md) [doc]
- OpenCode uses a leader key, `Ctrl+X` (`Ctrl+X U` undo, `Ctrl+X E` editor). — [OpenCode TUI doc](https://opencode.ai/docs/tui) [doc]
- Context help: Toad's footer shows the keys for the current context and `F1` opens full help; Claude Code agent view shows shortcuts with `?`; pi lists active keys with `/hotkeys`. — [Toad README](https://raw.githubusercontent.com/batrachianai/toad/main/README.md); [Agent view doc](https://code.claude.com/docs/en/agent-view.md); [pi usage doc](https://github.com/badlogic/pi-mono/blob/main/packages/coding-agent/docs/usage.md) [doc]

#### Accessibility
- Claude Code screen reader mode (`--ax-screen-reader`, env var, or user setting; project settings cannot turn it on): plain linear text; no box drawing; no color-only cues; no redraw of unchanged content; spinners as static text; tables as `Header: value`; diffs as `+`/`-` lines; labeled lines (`you:`, `claude:`, `tool:`, `Permission Required:`); cursor stays on the input caret; menus become numbered lists; yes/no answers are typed; terminal bell when Claude finishes, asks, or a tool over 5 s ends; OSC 133 marks for jump-to-prompt. Limits: not auto-detected; mode changes by command are not announced; attached background sessions use the alternate screen; cost is announced only at exit. — [Claude Code docs: Accessibility](https://code.claude.com/docs/en/accessibility.md) [doc]
- Other options: a visible cursor for magnifiers (`CLAUDE_CODE_ACCESSIBILITY=1`), `prefersReducedMotion`, daltonized themes. — [Accessibility doc](https://code.claude.com/docs/en/accessibility.md) [doc]
- Commentary: modern TUI frameworks (Ink, Bubble Tea, tcell) turn a linear stream into a 2D grid and move the cursor on every update, which confuses screen readers. Suggestions: a plain CLI mode, and scroll regions instead of full redraws. — [OSNews: The text mode lie](https://www.osnews.com/story/144892/the-text-mode-lie-why-modern-tuis-are-a-nightmare-for-accessibility/) (secondary; 2026-05-05)
- Redraw flashing is an accessibility problem for light-sensitive users. — [anthropics/claude-code#769](https://github.com/anthropics/claude-code/issues/769)

### Inferences
- Lesson for Odin (analysis), first run: Zero config. Reuse env keys only after explicit consent. Browser OAuth. Show model, mode, and directory at the top.
- Lesson for Odin (analysis), setup commands: Back up user config before you change it. If you cannot verify the result, change nothing and print the snippet.
- Lesson for Odin (analysis), keys: Support the kitty keyboard protocol. Always keep a universal newline (`Ctrl+J`). Define all bindings as named actions in one file. Show context key hints in the footer.
- Lesson for Odin (analysis), theming: Use semantic color tokens, auto light/dark, daltonized presets, hot reload, and ignore invalid values.
- Lesson for Odin (analysis), accessibility: Make a linear plain-text renderer a first-class client of the event stream (labels, numbered menus, bell). A headless core makes this cheap.
- Lesson for Odin (analysis), safety in input: Mark pasted text as untrusted in the prompt, and strip invisible Unicode.

### Gaps
- Codex CLI first-run and sign-in flow: no source fetched.
- OpenCode first-run and provider setup: not verified.
- Screen-reader support in Codex, OpenCode, Crush, Toad: no official source found. Only user comments that Codex CLI reads well apart from box drawing (search excerpts from AppleVis; not verified).

## 5. Most common pain points

### Takeaway
The most-reported problems are about the terminal surface, not the model: flicker and scroll jumps, broken copy/paste, and lost native scrollback in fullscreen modes. Next come permission-prompt fatigue, unclear steer/queue behaviour, and agent-first IDE windows that drop IDE basics. Survey data adds a trust gap: most developers say AI output is almost right but not quite, and worry about agent accuracy.

### Cited Findings
- Flicker and scroll jumps: Claude Code #769 has 298 thumbs-up, is open since April 2025, and has reports through June 2026, including the view jumping to the top on scroll. The terminal-config docs still list flicker and scroll jumps as a symptom and point to fullscreen mode. — [anthropics/claude-code#769](https://github.com/anthropics/claude-code/issues/769); [Terminal config doc](https://code.claude.com/docs/en/terminal-config) [doc]
- Copy/paste fidelity: a meta-issue groups 42 open Claude Code copy/paste issues across TUI, IDE, and desktop: hard line breaks at about 80 columns, gutter spaces, mouse capture and alternate screen (11 issues), OSC 52 corruption, wrapped URLs that break login and MCP OAuth, silent content loss. Users report fullscreen mode drops characters; one workaround is to remove `"tui": "fullscreen"`. No substantive maintainer reply; `bug` label added 2026-11-20. — [anthropics/claude-code#81472](https://github.com/anthropics/claude-code/issues/81472) (2026-07-26)
- Lost scrollback in alternate-screen modes (tmux, Zellij, SSH). — [OpenAI forum: tmux scrollback](https://community.openai.com/t/umm-looks-like-recent-versions-may-prevent-scrolling-up-for-more-information-in-tmux-session-via-ctrl-b/1402100) (secondary; 2026-09-30); [openai/codex PR #8555](https://github.com/openai/codex/pull/8555); [Fullscreen doc](https://code.claude.com/docs/en/fullscreen.md) [doc]
- Permission fatigue: 93–97% of prompts approved; 25% of interactive sessions start in bypass mode. — [Anthropic Engineering: auto mode](https://anthropic.com/engineering/claude-code-auto-mode) (2026-03-25); [Claude blog: Auto mode default](https://claude.com/blog/auto-mode-default-in-claude-code) (2026-08-07; vendor data)
- Unclear steering vs queueing. — [OpenAI forum: queued follow-up inputs](https://community.openai.com/t/i-find-this-new-queued-follow-up-inputs-feature-a-little-frustrating/1398627) (secondary; 2026-09-17)
- Agent-first IDE windows that drop IDE basics. — [Cursor forum: Cursor 3.0 usability gaps](https://forum.cursor.com/t/cursor-3-0-agentic-ide-huge-potential-but-blocked-by-key-usability-gaps/156803) (secondary; 2026-04-06)
- Opaque sub-agents and approval-heavy plan mode (author opinion). — [Zechner](https://mariozechner.at/posts/2025-11-30-pi-coding-agent/) (2025-11-30; possibly outdated)
- Terminal setup friction (Shift+Enter, Option as Meta, tmux passthrough, notifications): Claude Code keeps a full docs page of per-terminal fixes. — [Terminal config doc](https://code.claude.com/docs/en/terminal-config) [doc]
- Trust (survey): 66% say AI solutions are almost right but not quite; 45.2% say debugging AI code takes more time. On agents: 86.9% agree accuracy is a concern and 81.4% cite security/privacy. 30.9% use agents at some frequency (14.1% daily); 37.9% neither use nor plan to. Only 3.1% highly trust AI accuracy. — [Stack Overflow Developer Survey 2025: AI](https://survey.stackoverflow.co/2025/ai) (secondary; July 2025; possibly outdated)

### Inferences
- Lesson for Odin (analysis), quality bar in priority order: (1) no flicker; (2) byte-exact copy; (3) scrollback that works in tmux, Zellij, and SSH; (4) few prompts through sandboxing; (5) clear steer/queue; (6) visible sub-agent work.
- Lesson for Odin (analysis), tests: Add snapshot tests of rendered frames and copy round-trip tests (select → clipboard bytes must equal source text). Treat copy/paste as one defect class, not many small bugs.
- Lesson for Odin (analysis), trust: Show evidence (diffs, test output, tool calls) by default, because users doubt AI accuracy.

### Gaps
- No cross-tool, quantitative survey of harness UX complaints found; evidence is per-product issue trackers, forums, and vendor data.
- OpenCode, Crush, and pi issue trackers: not reviewed in depth.
- Usage-limit and cost-surprise complaints: not researched here.

#### Status line details (fetched 2026-11-22)
- Setting: `"statusLine": {"type": "command", "command": ..., "padding": N}`; optional `refreshInterval` (seconds, minimum 1) and `hideVimModeIndicator`. Runs at session start and when an assistant message arrives, `/compact` finishes, the permission mode changes, and more; updates are debounced at 300 ms; a new update cancels the in-flight script. Each printed line is a row; ANSI colors and OSC 8 links are allowed; `COLUMNS`/`LINES` give the size. Stdin JSON includes `cwd`, `session_id`, `transcript_path`, `model.{id,display_name}`, `workspace.{current_dir,project_dir}`, `version`, `cost.total_cost_usd`, `context_window.{total_input_tokens,total_output_tokens,context_window_size,used_percentage,remaining_percentage,current_usage}`, and optional fields. — [Claude Code docs: Status line](https://code.claude.com/docs/en/statusline.md) (fetch returned 39,942 of 62,032 characters verbatim; timeout rules not in the verbatim part) [doc]

- Update 2026-11-23, Claude Code interactive mode doc (verbatim rows): `Ctrl+O` "Toggle transcript viewer" (detailed tool usage, timestamps, model per message); the viewer's keys are `?`, `{`/`}`, `Ctrl+E` (show all), `[` (write to native scrollback), `v`, `q`/`Ctrl+C`/`Esc`; no search key is listed there, so the earlier note of `/` search in transcript mode may be outdated. `Ctrl+S` "Stash or restore prompt": with text, stashes it and clears; on an empty prompt, restores the text, cursor position, pasted content, and input mode. `Ctrl+R` inline searches prompts from all projects; the fullscreen dialog cycles scope (session, project, all) with `Ctrl+S`. Cleared drafts: `Up` once right after `Ctrl+C`; the ten most recent cleared drafts are kept for the session. `Ctrl+Y` pastes the last text deleted by `Ctrl+K`/`Ctrl+U`/`Ctrl+W`; `Alt+Y` cycles older deletions. `Ctrl+G` or `Ctrl+X Ctrl+E` opens the prompt in the default editor. — [Interactive mode doc](https://code.claude.com/docs/en/interactive-mode) (fetched 2026-11-23; rows verbatim from the first ~40,000 characters)
