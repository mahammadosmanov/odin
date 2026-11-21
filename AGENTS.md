# Odin — agent instructions

Odin is an AI agent harness (agent loop, tools, context management,
extensibility, terminal UI). Most code is Rust.

## Where things are

- `docs/PLAN.md` — canonical plan: product scope, principles, architecture,
  decisions, roadmap. Read it before any design or code change.
- `docs/reports/` — research reports with sources. `docs/research_notes/` —
  raw research notes behind those reports.
- `.rps/STATE.md` — current stage, active work, verification, next action.
- `.rps/MEMORY.md` — durable lessons and rejected options.

## Rules

- Keep the core small. Add a crate, dependency, or abstraction only when a
  current milestone needs it. Prefer the standard library and existing crates.
- Every claim in docs about other tools must cite a source (URL or file).
  Mark inferences and estimates as such.
- Tests must not call real model APIs or the network. Use the scripted mock
  provider and recorded fixtures.
- Never commit secrets. Never read API key values from the user's machine.
- Commits are local checkpoints. Do not push, publish, or create remote
  repositories without explicit approval from the owner.

<!-- RPS PROJECT ENTRY START -->
## RPS project workflow

For software work, read `.rps/PROTOCOL.md` and `.rps/STATE.md`, then the
canonical configuration and relevant requirements, decisions, change record,
and code. Keep reads relevant; do not load all historical documents.

In Codex, use the installed `rps` skill when available. In other agents, follow
the repository-local protocol directly; no Codex installation is required to
read it. The local protocol is pinned: propose upgrades, do not silently replace
it. Surface conflicting instructions and respect `AGENTS.override.md` priority.

Use actual project commands, bounded changes, risk-appropriate verification,
and explicit action permissions. Preserve unrelated edits. Record failed or
unrun checks. Checkpoint state and the current change after meaningful work,
including incomplete work, before handoff when possible. Update durable
memory only for important learning; never store secrets or raw chat logs.

Do not claim implemented work was verified or released without evidence.
<!-- RPS PROJECT ENTRY END -->
