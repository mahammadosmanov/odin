# Eval tasks

Each folder is one task: `task.json` (`prompt`, `check`, optional
`timeout_s`) and `repo/` (starting files). A trial copies `repo/` to a temp
folder, runs one Odin turn there, then runs `check`; exit code 0 passes.

```bash
target/release/odin eval evals -k 3
```

`--max-cost 5` starts no new trial once the estimated spend reaches $5 (a
running trial can pass it; the run then stops with incomplete results).

Add `--bash-only` for the control run: the model gets only the bash tool.
Compare its pass rates with a normal run to see what the other tools add.

Each trial line names its session. `odin eval TASK -k 1 --replay SESSION`
runs that trial's logged model answers again against current tools, with no
model call and no cost.

Every check here fails on the untouched repo and passes with a correct
solution (checked 2026-11-22 with reference solutions; for
`find-unused-function` a wrong answer also fails; for `follow-folder-rules`
a solution that ignores `shop/AGENTS.md` also fails). These eleven tasks are a
smoke baseline, not a benchmark: bug fixes in one or several files
(`fix-fizzbuzz`, `fix-pagination`, `fix-shared-helper`), new behavior
(`add-slugify`, `add-cli-flag`, `add-validation`), renames
(`rename-function`, `rename-config-key`), a shell script
(`fix-shell-script`), a read-only question (`find-unused-function`), and
rules from a subfolder `AGENTS.md` that only reach the model through tool
results (`follow-folder-rules`).
Real runs call the model and cost money.
