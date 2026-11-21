# Rust implementation stack for Odin (state as of 2026-11-22)

Version data: crates.io API (https://crates.io/api/v1/crates?ids[]=...) fetched 2026-11-22 ("Updated" = crates.io updated_at, may reflect latest publish of any release). Lessons are analysis, not sourced fact.

## Evidence for and against Rust for agent harnesses

### Takeaway
OpenAI gave four reasons for the Codex Rust rewrite (install, security bindings, no GC, extensible protocol) but published no measurements. Claude Code, OpenCode and Gemini CLI appear to use TypeScript; no primary source states their reasons.

### Cited Findings
- Codex CLI rewrite reasons (30 May 2025): (1) zero-dependency install, Node v22+ required before; (2) native security bindings (Rust already used for Linux sandboxing); (3) performance, no runtime GC, lower memory; (4) extensible wire protocol, MCP already supported. The post says the ink-based TypeScript UI was easy to iterate on. Measured results: none in the post. — [GitHub discussion](https://github.com/openai/codex/discussions/1174)
- Dec 2025: a maintainer said `npm i -g @openai/codex` had installed the native version for months; standalone binaries are in GitHub releases. — [same discussion](https://github.com/openai/codex/discussions/1174)
- Search found no reliable before/after measurement for Codex (old vs new). Third-party suites compare Codex with other tools and conflict (34.5 ms vs 57 ms startup; 46 MB idle). Secondary, unreliable. — [claw-bench](https://github.com/devswha/claw-bench) (secondary), [search summary](https://www.infoq.com/news/2025/06/codex-cli-rust-native-rewrite) (secondary)
- Secondary article: codex-rs is ~70 crates, 95.7% Rust, sub-millisecond claims unbacked by benchmarks. — [codex.danielvaughan.com](https://codex.danielvaughan.com/2026/03/28/codex-rs-rust-rewrite-architecture/) (secondary)
- Current codex-rs workspace is far larger than 70 members (200+ directories listed incl. tui, core, protocol, sandboxing, linux-sandbox, rmcp-client, app-server, state, utils/pty, utils/fuzzy-match). — [codex-rs/Cargo.toml](https://github.com/openai/codex/blob/main/codex-rs/Cargo.toml)
- Claude Code: Anthropic acquired Bun and says it powers Claude Code; Claude Code built with Bun; shipped via `bun build --compile` (secondary commentary). — [bun.sh blog](https://bun.sh/blog/bun-joins-anthropic); [secondary](https://dev.to/frr149/claude-code-native-build-100mb-binary-to-ditch-node-for-good-2gi6)
- OpenCode: repo files (bun.lock, tsconfig.json) suggest TypeScript on Bun; no stated reason on repo page. — [github.com/sst/opencode](https://github.com/sst/opencode)
- Pi: TypeScript on Node; no stated reason for the language. Pi uses a simple differential-rendering TUI that appends to scrollback, caches components, uses synchronized output; author says Claude Code, Codex, Droid work this way too. — [Pi post](https://mariozechner.at/posts/2025-11-30-pi-coding-agent/)
- Gemini CLI: TypeScript-style config files, npm/Homebrew install; no stated reason. — [github.com/google-gemini/gemini-cli](https://github.com/google-gemini/gemini-cli)
- Goose is Rust ("Rust exposes the full agent runtime"), has Python/Kotlin bindings, implements ACP (`goose acp`) and uses the same for its desktop; workspace v1.60.0, rust-version 1.95.0, members `crates/*`. — [block/goose](https://github.com/block/goose), [Cargo.toml](https://github.com/block/goose/blob/main/Cargo.toml)
- Zed is Rust; ~37 listed relevant members incl. 13 gpui crates, agent, agent_ui, acp_thread, language_model(s). — [zed Cargo.toml](https://github.com/zed-industries/zed/blob/main/Cargo.toml)

### Inferences (my analysis)
- Lesson for Odin: Rust is justified by install (single binary), sandbox bindings, and a protocol-first core, not by proven speed. Do not claim speed gains without own benchmarks (hyperfine, RSS). Copy: core + protocol so UI could be anything. Avoid: choosing Rust for "performance" alone.

### Gaps
- No source: why Claude Code, OpenCode, Pi, Gemini CLI chose TypeScript. No source: measured startup/memory/binary size/dev speed for old vs new Codex. No source for Goose/Zed reasons for Rust.

## Crate stack (latest version, update date; all from crates.io API above)

### Takeaway
Core crates are active. Stale-but-used: crossterm 0.29.0 (2025-04), eventsource-stream 0.2.3 (2022), reqwest-eventsource 0.6.0 (2024), nucleo 0.5.0 (2024), tui-textarea 0.7.0 (2024), portable-pty 0.9.0 (2025-02), seccompiler 0.5.0 (2025-03), wiremock 0.6.5 (2025-08), syntect 5.3.0 (2025-09).

### Cited Findings
- tokio 1.54.1 (2026-10-21); reqwest 0.13.5 (2026-09-08; Codex still on 0.12, Goose on 0.13.2); serde/toml 1.2.2+spec-1.1.0 (2026-11-21); tracing 0.1.44 (2025-12-18); thiserror 2.0.21 (2026-09-23); anyhow 1.0.104 (2026-07-18); clap 4.6.9 (2026-11-20). — [crates.io API](https://crates.io/api/v1/crates?q=tokio&per_page=1), [Codex deps](https://github.com/openai/codex/blob/main/codex-rs/Cargo.toml), [Goose deps](https://github.com/block/goose/blob/main/Cargo.toml)
- SSE: Codex uses the `eventsource_stream` crate (plus a Responses WebSocket path with HTTP fallback; session-scoped fallback). eventsource-stream 0.2.3 last published 2022-02-17; reqwest-eventsource 0.6.0 2024-03-29. — [codex client.rs](https://github.com/openai/codex/blob/main/codex-rs/core/src/client.rs), crates.io API
- LLM abstraction: genai 0.7.5 (2026-11-14, 645k downloads); rig-core 0.47.0 (2026-11-20, 4.6M); async-openai 0.43.0 (2026-11-01, 11.2M). Codex has own crates codex-client/codex-api/model-provider-info (own thin client). — crates.io API; [Codex Cargo.toml](https://github.com/openai/codex/blob/main/codex-rs/Cargo.toml)
- MCP: rmcp 3.11.0 (2026-11-17), official SDK (modelcontextprotocol/rust-sdk), client+server, stdio and Streamable HTTP, OAuth feature; used by Codex (=3.6.0 pinned) and Goose (3.9.0). — [docs.rs rmcp](https://docs.rs/rmcp/latest/rmcp/)
- ACP: agent-client-protocol 5.5.1 (2026-11-21), repo agentclientprotocol/rust-sdk, roles Client/Agent/Proxy/Conductor, stdio transport; Zed pins =5.4.0, Goose uses 2.2.0. — [docs.rs](https://docs.rs/agent-client-protocol/latest/agent_client_protocol/), Zed/Goose Cargo.toml above. Note version gap between Goose (2.2.0) and Zed (5.4.0): API churn risk.
- TUI: ratatui 0.30.2 (2026-06-19); crossterm 0.29.0 (Codex patches it with an OpenAI fork); tui-textarea 0.7.0 (2024-10-22, stale). — crates.io API; Codex Cargo.toml
- Codex TUI: custom `Terminal` type (custom_terminal module), init doc "inline viewport; history stays in normal scrollback"; can own alternate screen for session/overlays (`AltScreenMode`, configurable); `insert_history_lines`; synchronized updates. Secondary article calls it "fullscreen" (conflicts; primary code shows hybrid). — [tui.rs](https://github.com/openai/codex/blob/main/codex-rs/tui/src/tui.rs), [lib.rs](https://github.com/openai/codex/blob/main/codex-rs/tui/src/lib.rs)
- Markdown/highlight/diff: pulldown-cmark 0.13.6 (2026-10-30); syntect 5.3.0 (2025-09-27); tree-sitter 0.27.2 and tree-sitter-highlight 0.27.2 (2026-11-07; Codex on tree-sitter 0.25.10); similar 3.2.1 (2026-10-24). — crates.io API
- Files/search/fuzzy: ignore 0.4.34 (2026-10-27); grep 0.4.1 (2025-10-22); nucleo 0.5.0 (2024-04-02), Helix workspace dep. — crates.io API; [Helix Cargo.toml](https://github.com/helix-editor/helix/blob/master/Cargo.toml)
- PTY: portable-pty 0.9.0 (2025-02-11, 18.5M recent downloads). Codex has utils/pty crate. — crates.io API
- Sandbox: landlock 0.4.8 (2026-11-20); seccompiler 0.5.0 (2025-03-07). Codex: macOS Seatbelt via /usr/bin/sandbox-exec, Linux Landlock + seccomp, Windows restricted token (secondary), modes read-only / workspace-write / danger-full-access. — crates.io API; [secondary](https://codex.danielvaughan.com/2026/03/28/codex-rs-rust-rewrite-architecture/)
- Storage: rusqlite 0.43.0 (2026-11-15); redb 5.0.0 (2026-11-18). Codex workspace uses sqlx 0.9.0 (sqlite). — crates.io API; Codex Cargo.toml
- Testing/release: insta 1.49.0 (2026-10-03); cargo-nextest 0.9.152 (2026-11-13); wiremock 0.6.5 (2025-08-24); cargo-dist 0.34.0 (2026-11-02, 19k recent downloads). Codex requires insta snapshots for tui changes (secondary). Codex npm package installs native binary (primary discussion above). Gemini CLI ships npm + Homebrew. — crates.io API; discussion; gemini-cli repo
- Plugin/script: wasmtime 51.0.0 (2026-11-20; Zed pins 48.0.7); extism 1.41.0 (2026-10-09); mlua 0.12.2 (2026-10-03); rhai 1.27.0 (2026-10-21). Zed extensions: Rust compiled to WebAssembly via wasm32-wasip2 target, `zed_extension_api` crate. WIT/component model not stated on the page. — crates.io API; [Zed docs](https://zed.dev/docs/extensions/developing-extensions)
- GUI: tauri 2.12.7 (2026-11-18); gpui 0.2.2 (2026-10-30); dioxus 0.7.10 (2026-10-16); iced 0.14.0 (2025-12-07); slint 1.19.0 (2026-11-16); egui 0.37.0 (2026-10-15). Tauri 2: system webview, desktop and mobile, Rust backend, any web frontend; minimal app under 600KB (vendor claim). — crates.io API; [tauri docs](https://v2.tauri.app/start/)

### Inferences (my analysis)
- Odin: tokio, reqwest 0.13, serde, toml, tracing, thiserror (libs) + anyhow (bin), clap, insta, nextest. Thin own provider client (Codex does so) plus hand-written or eventsource-stream SSE; avoid depending on an unmaintained SSE crate for core path (SSE is small; eventsource-stream not updated since 2022 yet very widely used). rmcp and agent-client-protocol: use, but pin exactly (Zed does) because versions move fast.
- TUI: ratatui + crossterm; copy Codex hybrid (inline viewport, history in native scrollback, alt screen only for overlays). Write own textarea rather than tui-textarea (stale).
- Sandbox: copy Codex approach (Seatbelt, Landlock+seccomp) behind one trait.
- GUI later: Tauri 2 fits a protocol-driven core (Goose desktop talks ACP to `goose acp`). GPUI is Zed-coupled (not evaluated further).

### Gaps
- No source (not fetched): notable users per crate (Tauri, Dioxus, Iced, Slint, egui), Helix/Zed plugin systems beyond Zed WASM, genai vs rig quality comparison, Homebrew details, tree-sitter-highlight vs syntect real-world usage, wasmtime WIT in mature apps, redb/rusqlite usage in agents. No source on how Zed's wasmtime uses WIT.

## Workspace layouts

### Takeaway
All mature projects use many small crates with protocol/core crates separate from UI crates.

### Cited Findings
- codex-rs: entry points (cli, tui, exec, app-server) over core engine (core, protocol, config, state) over platform layers (mcp, sandboxing, clients); submit `Op` / receive `EventMsg` async model; app-server speaks JSON-RPC 2.0; TS schemas generated from Rust types. — [secondary](https://codex.danielvaughan.com/2026/03/28/codex-rs-rust-rewrite-architecture/); crate list in [Cargo.toml](https://github.com/openai/codex/blob/main/codex-rs/Cargo.toml)
- Helix: 14 members: helix-core, helix-view, helix-term, helix-tui, helix-lsp(+types), helix-dap(+types), helix-event, helix-loader, helix-vcs, helix-parsec, helix-stdx, xtask; default member helix-term; thin LTO release, fat-LTO `opt` profile. — [Helix Cargo.toml](https://github.com/helix-editor/helix/blob/master/Cargo.toml)
- Zed: separate agent, agent_ui, agent_servers, acp_thread, language_model, language_models crates; 13 gpui crates (platform-split). — [Zed Cargo.toml](https://github.com/zed-industries/zed/blob/main/Cargo.toml)
- Goose: `crates/*`; reusable "oi-kit" components vs the goose agent. — [block/goose](https://github.com/block/goose)

### Inferences (my analysis)
- Odin layout: `odin-protocol` (types, Op/Event, no I/O) -> `odin-core` (loop, tools, context) -> `odin-providers`, `odin-mcp`, `odin-sandbox`, `odin-state` -> `odin-server` (JSON-RPC/ACP) -> `odin-tui`, `odin-cli`. UI must depend only on protocol. Start with fewer crates than Codex; split when compile time or coupling hurts.

### Gaps
- Goose crate names not obtained; Zed full member list not obtained.
