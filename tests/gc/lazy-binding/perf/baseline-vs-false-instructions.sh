#!/bin/sh
set -eu

cd "$(dirname "$0")/../../../.."

TZ=Asia/Shanghai BENCH_BASELINE_KIND=legacy-no-lazy-binding \
  exec uv run --no-project --with "scipy>=1.10" python -B tests/gc/lazy-binding/perf/compare-instructions.py \
    --baseline-binary "/home/lqw/mygit/servo-ohos-lazy-binding-base/servo-ohos/target/release/servoshell" \
    --binary target/eager-check-ablation/false --cpus 2 --runs 15 "$@"
