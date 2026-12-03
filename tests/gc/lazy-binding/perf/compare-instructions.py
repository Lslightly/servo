#!/usr/bin/env python3
# This Source Code Form is subject to the terms of the Mozilla Public
# License, v. 2.0. If a copy of the MPL was not distributed with this
# file, You can obtain one at https://mozilla.org/MPL/2.0/.

import argparse
import csv
import hashlib
import json
import os
import re
import shlex
import shutil
import subprocess
import sys
from datetime import datetime
from pathlib import Path
from statistics import median
from urllib.parse import urlencode

from compare import paired_statistics, read_samples
from materialize_stats_probe import require_stats_disabled


INSTRUCTIONS = "instructions:u"
CPU_EVENTS = ("task-clock", "cycles:u", "context-switches")


def read_counters(path, events):
    counts = {}
    with path.open(encoding="utf-8") as output:
        for row in csv.reader(output):
            if len(row) < 3 or row[2] not in events:
                continue
            value, _, event = row[:3]
            try:
                count = float(value) if event == "task-clock" else int(value)
            except ValueError as error:
                raise SystemExit(f"{path}: invalid {event} count: {value}") from error
            if event in counts or count < 0 or (event == INSTRUCTIONS and count == 0):
                raise SystemExit(f"{path}: invalid or duplicate {event} count: {value}")
            counts[event] = count
    if counts.keys() != set(events):
        raise SystemExit(f"{path}: missing counters: {set(events) - counts.keys()}")
    return counts


def analyzer_cpu_seconds():
    processes = subprocess.run(
        ["ps", "-C", "rust-analyzer", "-o", "pid=,times="],
        capture_output=True, text=True,
    )
    if processes.returncode not in (0, 1):
        raise SystemExit(f"ps failed: {processes.stderr.strip()}")
    return dict(line.split() for line in processes.stdout.splitlines())


def measure_case(case, url, logs, binaries, environments, perf, events, index, runs, timeout):
    logs.mkdir()
    labels = list(binaries)
    samples = {label: [] for label in labels}
    with (logs / "runs.jsonl").open("w", encoding="utf-8") as trace:
        for run in range(1, runs + 1):
            order = labels if (index + run) % 2 == 0 else reversed(labels)
            for label in order:
                log = logs / f"{label}-{run}.log"
                command = [str(binaries[label]), "-z", "--exit", url]
                if events:
                    stat = log.with_suffix(".stat")
                    command = [
                        perf, "stat", "-x", ",", "--no-big-num", "-e", ",".join(events),
                        "-o", str(stat), "--", *command,
                    ]
                record = {
                    "pair": run, "build": label, "command": command,
                    "started": datetime.now().astimezone().isoformat(timespec="milliseconds"),
                    "loadavg": os.getloadavg(),
                    "rust_analyzer_cpu_seconds": analyzer_cpu_seconds(),
                }
                trace.write(json.dumps(record) + "\n")
                trace.flush()
                with log.open("w", encoding="utf-8") as output:
                    try:
                        subprocess.run(
                            command, env=environments[label], stdout=output, stderr=subprocess.STDOUT,
                            timeout=timeout, check=True,
                        )
                    except (OSError, subprocess.SubprocessError) as error:
                        raise SystemExit(f"{log}: {error}") from error
                values = {"page_ms": read_samples(log, [case])[case]}
                if events:
                    values.update(read_counters(stat, events))
                samples[label].append(values)
    return tuple(samples.values())


def summarize_samples(before, after, key, scale=1):
    baseline = [sample[key] for sample in before]
    candidate = [sample[key] for sample in after]
    extra = median(b - a for a, b in zip(baseline, candidate)) / scale
    return (
        median(baseline) / scale, median(candidate) / scale, extra,
        *paired_statistics(baseline, candidate),
    )


def write_summary(path, rows, labels, unit):
    with path.open("w", encoding="utf-8", newline="") as output:
        writer = csv.writer(output)
        writer.writerow([
            "case", f"{labels[0]}_median_{unit}", f"{labels[1]}_median_{unit}",
            f"median_paired_extra_{unit}", "median_paired_delta_pct",
            "ci95_lower_pct", "ci95_upper_pct", "sign_test_p",
        ])
        writer.writerows(rows)


def main():
    directory = Path(__file__).resolve().parent
    root = directory.parents[3]
    page = directory / "dom-microbenchmark.html"
    cases = re.findall(r'^\s*(?:measure|once)\("([^"]+)"', page.read_text(), re.MULTILINE)
    if not cases or len(cases) != len(set(cases)) or any(
        "/" in case or case in {".", ".."} for case in cases
    ):
        raise SystemExit(f"{page}: expected unique case names suitable for log directories")

    parser = argparse.ArgumentParser(description="Compare eager Servo builds by elapsed time or perf instructions:u.")
    parser.add_argument("--false-binary", type=Path, default=root / "target/dom-stub-ab/false")
    parser.add_argument("--real-binary", type=Path, default=root / "target/dom-stub-ab/real")
    parser.add_argument(
        "--legacy-baseline", type=Path,
        help="compare this baseline to the eager false build instead of comparing false to real",
    )
    parser.add_argument(
        "--metric", choices=("instructions", "time", "both"), default="instructions",
        help="collect both metrics in separate processes when using both",
    )
    parser.add_argument(
        "--cpu-stats", action="store_true",
        help="also collect task-clock, user cycles, and context switches with perf",
    )
    parser.add_argument("--runs", type=int, default=15, help="paired runs per case (default: 15)")
    parser.add_argument(
        "--case", choices=cases, action="append",
        help="run this case, repeat to select more than one (default: all cases)",
    )
    parser.add_argument("--timeout", type=int, default=120, help="seconds per process")
    args = parser.parse_args()
    if args.runs < 1 or args.timeout < 1:
        parser.error("--runs and --timeout must be positive")

    metrics = ("time", "instructions") if args.metric == "both" else (args.metric,)
    if args.cpu_stats and "instructions" not in metrics:
        parser.error("--cpu-stats requires --metric instructions or both")
    events = (INSTRUCTIONS, *CPU_EVENTS) if args.cpu_stats else (INSTRUCTIONS,)
    perf = shutil.which("perf") if "instructions" in metrics else None
    if "instructions" in metrics and perf is None:
        parser.error("perf is required")
    binaries = {"false": args.false_binary.resolve(), "real": args.real_binary.resolve()}
    if args.legacy_baseline is not None:
        binaries = {"baseline": args.legacy_baseline.resolve(), "false": binaries["false"]}
    for binary in binaries.values():
        if not binary.is_file() or not os.access(binary, os.X_OK):
            parser.error(f"binary is not executable: {binary}")
    labels = list(binaries)
    if binaries[labels[0]].samefile(binaries[labels[1]]):
        parser.error("pass two different binaries")

    selected = args.case if args.case is not None else cases
    if len(set(selected)) != len(selected):
        parser.error("pass each --case only once")
    environments = {
        label: dict(os.environ, SERVO_EAGER_DOM_BINDING="1", LC_ALL="C") for label in binaries
    }
    if "baseline" in environments:
        environments["baseline"].pop("SERVO_EAGER_DOM_BINDING")
    log_root = root / "local-debug/logs/local-tests"
    log_root.mkdir(parents=True, exist_ok=True)
    started = datetime.now().astimezone()
    logs = log_root / f"{started:%Y%m%d-%H%M%S}"
    try:
        logs.mkdir()
    except FileExistsError as error:
        raise SystemExit(f"{logs}: batch directory already exists") from error
    print(f"Results: {logs}", flush=True)
    command = shlex.join([sys.executable, *sys.orig_argv[1:]])
    if os.environ.get("TZ"):
        command = "TZ=" + shlex.quote(os.environ["TZ"]) + " " + command
    (logs / "command.sh").write_text(
        "#!/bin/sh\ncd " + shlex.quote(str(Path.cwd())) + " || exit 1\n" + command + "\n",
        encoding="utf-8",
    )
    metadata = {
        "started": started.isoformat(timespec="seconds"),
        "environment": {
            label: {name: env.get(name) for name in ("SERVO_EAGER_DOM_BINDING", "LC_ALL")}
            for label, env in environments.items()
        },
        "metrics": metrics,
        "page": str(page),
        "events": events if perf else (),
        "script_sha256": hashlib.sha256(Path(__file__).read_bytes()).hexdigest(),
        "page_sha256": hashlib.sha256(page.read_bytes()).hexdigest(),
        "binary_sha256": {
            label: hashlib.sha256(binary.read_bytes()).hexdigest()
            for label, binary in binaries.items()
        },
        "perf": perf,
        "binaries": {label: str(binary) for label, binary in binaries.items()},
        "cases": selected,
        "runs": args.runs,
        "timeout": args.timeout,
        "order": "Alternating within each case and across case starts",
    }
    (logs / "meta.json").write_text(json.dumps(metadata, indent=2) + "\n", encoding="utf-8")
    for label, binary in binaries.items():
        require_stats_disabled(
            {label: binary}, root / "resources/wpt-prefs.json", logs,
            timeout=args.timeout, env=environments[label],
        )

    rows = {metric: [] for metric in metrics}
    cpu_rows = []
    for index, case in enumerate(selected, 1):
        print(f"{index}/{len(selected)} {case}", flush=True)
        case_logs = logs / case
        if len(metrics) > 1:
            case_logs.mkdir()
        url = page.as_uri() + "?" + urlencode({"case": case, "exact": "1"})
        for metric in metrics:
            metric_logs = case_logs / metric if len(metrics) > 1 else case_logs
            perf_events = events if metric == "instructions" else ()
            baseline, candidate = measure_case(
                case, url, metric_logs, binaries, environments, perf,
                perf_events, index, args.runs, args.timeout,
            )
            key, scale, unit = (
                ("page_ms", 1000, "ms") if metric == "time"
                else (INSTRUCTIONS, 1, "instructions")
            )
            result = summarize_samples(baseline, candidate, key, scale)
            rows[metric].append((case, *result))
            name = f"summary-{metric}.csv" if len(metrics) > 1 else "summary.csv"
            write_summary(logs / name, rows[metric], labels, unit)
            if perf_events and args.cpu_stats:
                cpu_rows.extend(
                    (case, event, *summarize_samples(
                        baseline, candidate, event, 1000 if event == "page_ms" else 1,
                    ))
                    for event in ("page_ms", *perf_events)
                )
                with (logs / "summary-cpu.csv").open("w", encoding="utf-8", newline="") as output:
                    writer = csv.writer(output)
                    writer.writerow([
                        "case", "metric", f"{labels[0]}_median", f"{labels[1]}_median",
                        "median_paired_extra", "median_paired_delta_pct",
                        "ci95_lower_pct", "ci95_upper_pct", "sign_test_p",
                    ])
                    writer.writerows(cpu_rows)
            print(f"  {result[2]:+,.3f} {unit}, {result[3]}% (paired median)", flush=True)
    print(f"Summaries: {logs}", flush=True)


if __name__ == "__main__":
    main()
