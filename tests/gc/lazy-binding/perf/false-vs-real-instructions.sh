#!/bin/sh
set -eu

cd "$(dirname "$0")/../../../.."

TZ=Asia/Shanghai BENCH_BASELINE_KIND=eager-false \
  exec uv run --no-project --with "scipy>=1.10" python -B tests/gc/lazy-binding/perf/compare-instructions.py \
    --baseline-binary "target/eager-check-ablation/false" \
    --binary target/eager-check-ablation/real --cpus 2 --runs 15 "$@"
