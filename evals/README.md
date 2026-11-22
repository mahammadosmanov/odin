# Eval tasks

Each folder is one task: `task.json` (`prompt`, `check`, optional
`timeout_s`) and `repo/` (starting files). A trial copies `repo/` to a temp
folder, runs one Odin turn there, then runs `check`; exit code 0 passes.

```bash
target/release/odin eval evals -k 3
```

Add `--bash-only` for the control run: the model gets only the bash tool.
Compare its pass rates with a normal run to see what the other tools add.

Every check here fails on the untouched repo and passes with a correct
solution (checked 2026-11-22). These three tasks are a smoke baseline, not a
benchmark. Real runs call the model and cost money.
