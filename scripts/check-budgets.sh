#!/bin/sh
# Checks the release budgets from docs/PLAN.md §7: Q1 (`odin --version`
# under 10 ms and 10 MB), Q4 (binary under 30 MB), and Q6 (under 2 ms of
# harness time per tool call). macOS or Linux.
set -eu
cd "$(dirname "$0")/.."
cargo build --release -q
bin=target/release/odin
size=$(wc -c < "$bin" | tr -d ' ')
fail=0
echo "Q4 binary: $size bytes (budget 31457280)"
[ "$size" -lt 31457280 ] || { echo "  over budget"; fail=1; }

# Best of 20 runs after 3 warm-up runs, in milliseconds (a cold first run
# or a busy machine can read several times slower).
best=$(python3 -c '
import subprocess, sys, time
for _ in range(3):
    subprocess.run([sys.argv[1], "--version"], stdout=subprocess.DEVNULL, check=True)
times = []
for _ in range(20):
    start = time.perf_counter()
    subprocess.run([sys.argv[1], "--version"], stdout=subprocess.DEVNULL, check=True)
    times.append((time.perf_counter() - start) * 1000)
print(f"{min(times):.2f}")
' "$bin")
echo "Q1 --version: ${best} ms, best of 20 (budget 10 ms)"
# ODIN_Q1_MS loosens the limit on a slow machine (a CI runner read 10.07).
python3 -c "import sys; sys.exit(0 if float(sys.argv[1]) < float(sys.argv[2]) else 1)" \
  "$best" "${ODIN_Q1_MS:-10}" || { echo "  over budget"; fail=1; }

if [ "$(uname)" = Darwin ]; then
  rss=$(/usr/bin/time -l "$bin" --version 2>&1 >/dev/null | awk '/maximum resident set size/ {print $1}')
else
  rss=$(( $(/usr/bin/time -f %M "$bin" --version 2>&1 >/dev/null) * 1024 ))
fi
echo "Q1 peak memory: $rss bytes (budget 10485760)"
[ "$rss" -lt 10485760 ] || { echo "  over budget"; fail=1; }

# Q6: harness overhead per tool call, enforced by a release-mode test.
q6=$(cargo test -q --release -p odin-core q6_harness_overhead -- --nocapture 2>&1) || { echo "$q6"; fail=1; }
echo "$q6" | grep '^Q6:' || true
exit $fail
