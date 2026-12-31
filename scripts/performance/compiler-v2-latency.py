"""Compare two retained compilers on the same edit histories (Linux, Python 3)."""
import csv
import json
import math
import os
from pathlib import Path
import statistics
import subprocess
import sys
import tempfile
from collections import defaultdict

binaries, results = map(Path, sys.argv[1:])
cycles = int(os.environ.get("CYCLES", "12"))
replace_edits = int(os.environ.get("REPLACE_EDITS", "30"))
extra_cold = int(os.environ.get("EXTRA_COLD_CYCLES", "0"))
if cycles < 2:
    raise ValueError("at least two cycles are required to reverse execution order")
if replace_edits < 1 or extra_cold < 0:
    raise ValueError("expected positive REPLACE_EDITS and nonnegative EXTRA_COLD_CYCLES")
results.mkdir(exist_ok=True, parents=True)
samples = defaultdict(list)
expected = {}


def verify(key, observation):
    if expected.setdefault(key, observation) != observation:
        raise RuntimeError(f"output, work or eviction mismatch for {key}")


def run(version, name, *args):
    command = [binaries / f"{version}-{name}", *map(str, args)]
    with tempfile.TemporaryFile() as stdout:
        process = subprocess.Popen(command, stdout=stdout)
        _, status, usage = os.wait4(process.pid, 0)
        process.returncode = os.waitstatus_to_exitcode(status)
        if process.returncode:
            raise RuntimeError((command, process.returncode))
        stdout.seek(0)
        return stdout.read().decode().splitlines(), usage.ru_maxrss


def churn(version, cycle, position, write, mode, edits):
    lines, rss = run(version, "residency", mode, 1024, edits)
    samples[mode, 1024, "rss", "KiB", version].append(rss)
    after = False
    rows = list(csv.DictReader(lines))
    if len(rows) != edits + 1 or all(r["released"] == "false" for r in rows):
        raise RuntimeError("expected a complete history containing automatic eviction")
    for step, row in enumerate(rows):
        if row["case"] != mode or int(row["step"]) != step:
            raise RuntimeError(f"unexpected edit in {mode}")
        release = row["released"] == "true"
        verify((mode, step), (row["step"], row["hash"], release))
        if step == 0:
            continue
        kind = "release" if release else "next" if after else "ordinary"
        after = release
        ns = int(row["ns"])
        write([mode, 1024, cycle, position, version, kind, step, ns])
        for group in (kind, "all"):
            samples[mode, 1024, group, "ns", version].append(ns)


def hot(version, cycle, position, write, mode, n, cold_only):
    iterations = 1 if cold_only else 24
    lines, rss = run(version, "performance_scale", n, iterations, "--" + mode)
    if not cold_only:
        samples[mode, n, "rss", "KiB", version].append(rss)
    if len(lines) != 1 + 5 * iterations or json.loads(lines[0])["case"] != "cold":
        raise RuntimeError("incomplete hot edit history")
    for row in map(json.loads, lines[:1] if cold_only else lines):
        case, step = row["case"], row["iteration"]
        verify((mode, n, case, step), (row["updated"], row["cached"], row["loads"]))
        ns = row["elapsedNs"]
        write([mode, n, cycle, position, version, case, step, ns])
        if case == "cold" or step > 2:
            samples[mode, n, case, "ns", version].append(ns)


cases = [(mode, size) for size in (1024, 4096) for mode in ("dev", "hot")]
with (results / "raw.csv").open("w") as raw:
    write = csv.writer(raw).writerow
    write(["mode", "size", "cycle", "position", "version", "event", "step", "ns"])
    # Additional processes contribute only their first build. Never mix
    # their shorter histories into the hot-edit or peak RSS distributions.
    for cycle in range(cycles + extra_cold):
        order = ("base", "head") if cycle % 2 == 0 else ("head", "base")
        cold_only = cycle >= cycles
        print("cold" if cold_only else "cycle", cycle + 1, *order, flush=True)
        for pos, v in enumerate(order + order[::-1]):
            if not cold_only:
                churn(v, cycle, pos, write, "rotate", 1023)
                churn(v, cycle, pos, write, "replace", replace_edits)
            for mode, size in cases:
                hot(v, cycle, pos, write, mode, size, cold_only)

# Keep hashing, allocator instrumentation and first text access out of edit timings.
with (results / "digests.csv").open("w") as hashes:
    write = csv.writer(hashes).writerow
    write(["mode", "size", "case", "step", "sha256"])
    for mode, size in cases:
        for v in ("base", "head"):
            args = [binaries / (v + "-performance_scale"), str(size), "24", "--" + mode, "--probe"]
            lines = subprocess.check_output(args, input=b"\n" * 256).splitlines()
            rows = [json.loads(line) for line in lines if line.startswith(b"{")]
            if len(rows) != 121:
                raise RuntimeError("incomplete digest run")
            for row in rows:
                key = (mode, size, row["case"], row["iteration"])
                verify(("sha256", *key), row["sha256"])
                if v == "head":
                    write([*key, row["sha256"]])
            data, _ = run(v, "performance_scale", size, 4, "--" + mode, "--allocations")
            for row in map(json.loads, data):
                samples[mode, size, row["case"], "bytes", v].append(row["requestedBytes"])

for v in ("base", "head"):
    lines, _ = run(v, "residency-meter", "rotate", 1024, 1023)
    rows = list(csv.DictReader(lines))
    if len(rows) != 1024:
        raise RuntimeError("incomplete metered history")
    for step, row in enumerate(rows):
        verify(("rotate", step), (row["step"], row["hash"], row["released"] == "true"))
    (results / (v + "-heap.csv")).write_text("\n".join(lines) + "\n")
    samples["rotate", 1024, "heap_peak", "bytes", v].append(max(int(row["peak"]) for row in rows))
    samples["rotate", 1024, "heap_final", "bytes", v].append(int(rows[-1]["live"]))


def nearest(values, percentile):
    return sorted(values)[math.ceil(percentile * len(values) / 100) - 1]


with (results / "summary.csv").open("w") as summary:
    write = csv.writer(summary).writerow
    write(["mode", "size", "event", "unit", "count", "percentile", "base", "head", "percent"])
    for (mode, size, case, unit, version), a in sorted(samples.items()):
        if version != "base":
            continue
        b = samples[mode, size, case, unit, "head"]
        if len(a) != len(b):
            raise RuntimeError(f"unpaired samples for {mode} {size} {case}")
        for p in ((50, 95, 99) if unit == "ns" else (50,)):
            x, y = (statistics.median(a), statistics.median(b)) if p == 50 else (nearest(a, p), nearest(b, p))
            write([mode, size, case, unit, len(a), p, x, y, round((y / x - 1) * 100, 2) if x else ""])
