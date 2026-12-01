#!/usr/bin/env python3
# This Source Code Form is subject to the terms of the Mozilla Public
# License, v. 2.0. If a copy of the MPL was not distributed with this
# file, You can obtain one at https://mozilla.org/MPL/2.0/.

import argparse
import csv
import re
import subprocess
from math import comb
from pathlib import Path
from statistics import median
from tempfile import mkdtemp
from urllib.parse import urlencode

from materialize_stats_probe import require_stats_disabled


def paired_statistics(baseline, candidate):
    if 0 in baseline:
        return ("n/a", "n/a", "n/a", "n/a")

    changes = sorted(100 * (after - before) / before for before, after in zip(baseline, candidate))
    count = len(changes)
    lower = upper = "n/a"
    tail = 0
    # Invert the two-sided sign test to get an order-statistic interval
    # with at least 95% coverage when enough pairs are available.
    for index in range(count // 2):
        tail += comb(count, index)
        if 40 * tail > 1 << count:
            break
        lower = f"{changes[index]:+.2f}"
        upper = f"{changes[-index - 1]:+.2f}"

    # The exact two-sided sign test excludes pairs with identical times.
    faster = sum(after < before for before, after in zip(baseline, candidate))
    slower = sum(after > before for before, after in zip(baseline, candidate))
    tail = sum(comb(faster + slower, index) for index in range(min(faster, slower) + 1))
    p_value = min(1.0, 2 * tail / (1 << (faster + slower)))
    return (f"{median(changes):+.2f}", lower, upper, f"{p_value:.6g}")


def main():
    directory = Path(__file__).resolve().parent
    root = directory.parents[3]
    parser = argparse.ArgumentParser(description="Compare lazy-binding benchmark times.")
    parser.add_argument(
        "--baseline-binary",
        type=Path,
        required=True,
        help="baseline QuickJS build with materialize_stats disabled",
    )
    parser.add_argument(
        "--binary",
        type=Path,
        default=root / "target/release/servoshell",
        help="candidate QuickJS build with materialize_stats disabled",
    )
    parser.add_argument("--runs", type=int, default=5, help="process runs per build")
    parser.add_argument("--case", help="exact benchmark name (default: run the full page)")
    parser.add_argument("--timeout", type=int, default=120, help="seconds per process")
    args = parser.parse_args()
    if args.runs < 1 or args.timeout < 1:
        parser.error("--runs and --timeout must be positive")

    binaries = {"baseline": args.baseline_binary.resolve(), "candidate": args.binary.resolve()}
    for binary in binaries.values():
        if not binary.is_file():
            parser.error(f"binary not found: {binary}")

    log_root = root / "local-debug/logs"
    log_root.mkdir(parents=True, exist_ok=True)
    logs = Path(mkdtemp(prefix="lazy-binding-perf-", dir=log_root))
    print(f"Results: {logs}", flush=True)
    page = (directory / "dom-microbenchmark.html").as_uri()
    if args.case is not None:
        page += "?" + urlencode({"case": args.case})
    prefs = root / "resources/wpt-prefs.json"
    benchmark_prefs = directory.parent / "runtime/prefs.json"
    require_stats_disabled(binaries, prefs, logs, timeout=args.timeout)
    samples = {label: {} for label in binaries}
    expected = None
    for run in range(1, args.runs + 1):
        order = list(binaries) if run % 2 else list(reversed(binaries))
        for label in order:
            print(f"{label} {run}/{args.runs}", flush=True)
            log = logs / f"{label}-{run}.log"
            with log.open("w") as output:
                try:
                    subprocess.run(
                        [binaries[label], "-z", "--exit", "--prefs-file", prefs,
                         "--prefs-file", benchmark_prefs, page],
                        stdout=output,
                        stderr=subprocess.STDOUT,
                        timeout=args.timeout,
                        check=True,
                    )
                except (OSError, subprocess.SubprocessError) as error:
                    raise SystemExit(f"{log}: {error}")
            output = log.read_text(errors="replace")
            rows = re.findall(r"^\[BENCH\] (.+) ([0-9]+\.[0-9]{3})$", output, re.MULTILINE)
            cases = [name for name, _ in rows]
            if args.case is None:
                valid_cases = len(cases) == 10 and len(set(cases)) == 10
                expected_output = "10 distinct cases"
            else:
                valid_cases = cases == [args.case]
                expected_output = repr(args.case)
            if not valid_cases or "[BENCH-END]" not in output:
                raise SystemExit(f"{log}: expected {expected_output} and a completion marker")
            if expected is None:
                expected = cases
            if cases != expected:
                raise SystemExit(f"{log}: benchmark cases differ from the first run")
            for name, elapsed in rows:
                samples[label].setdefault(name, []).append(int(elapsed.replace(".", "")))

    rows = [
        (
            "case",
            "baseline_median_ms",
            "candidate_median_ms",
            "change_percent",
            "paired_median_change_pct",
            "ci95_lower_pct",
            "ci95_upper_pct",
            "p_value",
        )
    ]
    for name in expected:
        baseline_samples = samples["baseline"][name]
        candidate_samples = samples["candidate"][name]
        baseline = median(baseline_samples)
        candidate = median(candidate_samples)
        change = f"{(candidate / baseline - 1) * 100:+.2f}%" if baseline else "n/a"
        rows.append(
            (
                name,
                f"{baseline / 1000:.3f}",
                f"{candidate / 1000:.3f}",
                change,
                *paired_statistics(baseline_samples, candidate_samples),
            )
        )
    with (logs / "comparison.csv").open("w", encoding="utf-8", newline="") as report:
        csv.writer(report).writerows(rows)
    for row in rows:
        print("\t".join(row))


if __name__ == "__main__":
    main()
