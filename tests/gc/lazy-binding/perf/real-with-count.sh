#!/bin/sh
set -eu

cd "$(dirname "$0")/../../../.."

TZ=Asia/Shanghai \
  exec uv run --no-project --with "scipy>=1.10" python -B tests/gc/lazy-binding/perf/compare.py \
    --count-binary target/eager-check-ablation/real_with_count --cpus 2 --runs 15 "$@"
