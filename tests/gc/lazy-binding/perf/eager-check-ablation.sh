#!/bin/sh
set -eu

cd "$(dirname "$0")/../../../.."
export TZ=Asia/Shanghai
perf_dir=tests/gc/lazy-binding/perf

if [ "${1:-}" = --help ]; then
  printf '%s\n' "Usage: $0 [runner options such as --case NAME or --cpus LIST]" \
    'Requires uv. The runners load SciPy through uv.'
  exit 0
fi

out="local-debug/logs/eager-check-ablation/$(date +%Y%m%d-%H%M%S)-eager-stub-check"
mkdir -p "$(dirname "$out")"
mkdir "$out"
printf 'Results: %s\n' "$out"

for group in false-vs-real baseline-vs-false baseline-vs-real; do
  for metric in time instructions; do
    run="$group-$metric"
    printf 'Running %s\n' "$run"
    if ! sh "$perf_dir/$run.sh" --output-dir "$out/$run" "$@" > "$out/$run.log" 2>&1; then
      printf 'Failed. See %s\n' "$out/$run.log" >&2
      exit 1
    fi
  done
done
printf 'Running real-with-count\n'
if ! sh "$perf_dir/real-with-count.sh" --output-dir "$out/real-with-count" "$@" \
    > "$out/real-with-count.log" 2>&1; then
  printf 'Failed. See %s\n' "$out/real-with-count.log" >&2
  exit 1
fi

uv run --no-project python -B - "$out" <<'PY'
import csv
import shutil
import sys
from pathlib import Path

results = Path(sys.argv[1])
for metric, filename in (("time", "comparison.csv"), ("instructions", "summary.csv")):
    with (results / f"{metric}-summary.csv").open("w", newline="") as output:
        writer = csv.writer(output)
        for index, group in enumerate(("false-vs-real", "baseline-vs-false", "baseline-vs-real")):
            with (results / f"{group}-{metric}" / filename).open(newline="") as source:
                rows = csv.reader(source)
                header = next(rows)
                if index == 0:
                    writer.writerow(("comparison", *header))
                writer.writerows((group, *row) for row in rows)

counts = "stub-check-counts.csv"
shutil.copyfile(results / "real-with-count" / counts, results / counts)
PY
printf 'Summaries: %s\n' "$out"
