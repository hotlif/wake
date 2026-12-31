"""Compare two release builds. Pass a directory of base-*/head-* binaries and a result directory."""
import csv
import json
import math
import os
import pathlib
import statistics
import subprocess
import sys
import tempfile
from collections import defaultdict

binaries, results = map(pathlib.Path, sys.argv[1:3])
results.mkdir(exist_ok=True, parents=True)
samples = defaultdict(list)
truth = {}


def run(version, example, *args):
    with tempfile.TemporaryFile() as stdout:
        process = subprocess.Popen([binaries / f"{version}-{example}", *args], stdout=stdout)
        _, status, usage = os.wait4(process.pid, 0)
        process.returncode = os.waitstatus_to_exitcode(status)
        if process.returncode:
            raise RuntimeError((example, args, process.returncode))
        stdout.seek(0)
        return stdout.read().decode().splitlines(), usage.ru_maxrss


def record(case, size, unit, version, value):
    samples[case, size, unit, version].append(value)


def verify(key, value):
    if truth.setdefault(key, value) != value:
        raise RuntimeError(f"output or work mismatch at {key}")


for cycle in range(int(os.environ.get("CYCLES", "3"))):
    for v in ("base", "head", "head", "base"):
        print(f"cycle {cycle + 1} {v}", flush=True)
        for n in (128, 256, 512, 1024):
            lines, rss = run(v, "performance_scale", str(n), "8", "--dev")
            record("dev_process_peak", n, "KiB", v, rss)
            for line in lines:
                row = json.loads(line)
                case, iteration = row["case"], row["iteration"]
                verify((case, n, iteration), (row["updated"], row["cached"], row["loads"]))
                if case == "cold" or iteration > 2:
                    record("dev_" + case, n, "ns", v, row["elapsedNs"])
        for package in ("aot-dom", "css", "dependencies"):
            entry = f"npm/{package}/src/index.ts"
            lines, _ = run(v, "performance_project", ".", entry)
            row = json.loads(lines[0])
            verify(("workspace", package), row["sha256"])
            record("workspace_" + package, row["modules"], "ns", v, row["coldNs"])
            record("workspace_warm_" + package, row["modules"], "ns", v, row["unchangedNs"])
        lines, rss = run(v, "typescript_incremental")
        record("ts_process_peak", 130, "KiB", v, rss)
        for line in lines:
            name, value = line.split()
            if name == "hash":
                verify("ts_hash", value)
            else:
                record("ts_" + name, 130, "ns", v, int(value) * 1000)
        lines, _ = run(v, "compiler_v2_profile")
        for index, line in enumerate(lines):
            case, n, value, result = line.split()
            verify((case, n, index), result)
            record(case, int(n), "ns", v, int(value))

for v in ("base", "head"):
    lines, _ = run(v, "performance_scale", "1024", "3", "--dev", "--allocations")
    for line in lines:
        row = json.loads(line)
        record("alloc_" + row["case"], 1024, "bytes", v, row["requestedBytes"])

# Increase the number of independent cold processes without repeating every edit.
for cycle in range(int(os.environ.get("COLD_CYCLES", "0"))):
    for n in (128, 256, 512, 1024):
        for v in ("base", "head", "head", "base"):
            lines, _ = run(v, "performance_scale", str(n), "1", "--dev")
            cold = next(row for row in map(json.loads, lines) if row["case"] == "cold")
            verify(("cold", n, 1), (cold["updated"], cold["cached"], cold["loads"]))
            record("isolated_cold", n, "ns", v, cold["elapsedNs"])


def residency(version, case, n, steps, meter=False):
    probe = "residency-meter" if meter else "residency"
    lines, rss = run(version, probe, case, str(n), str(steps))
    rows = list(csv.DictReader(lines))
    if len(rows) != steps + 1:
        raise RuntimeError("incomplete replay")
    for step, row in enumerate(rows):
        verify((case, n, step), (int(row["step"]), row["hash"]))
    if meter:
        (results / f"{version}-{case}-{n}.csv").write_text("\n".join(lines) + "\n")
        record(case + "_final_live", n, "bytes", version, int(rows[-1]["live"]))
        record(case + "_peak", n, "bytes", version, max(int(r["peak"]) for r in rows))
    else:
        record(case + "_process_peak", n, "KiB", version, rss)
        record(case + "_cold", n, "ns", version, int(rows[0]["ns"]))
        for row in rows[1:]:
            record(case + "_edit", n, "ns", version, int(row["ns"]))


if (binaries / "base-residency").exists():
    for scenario in [("rotate", 1024, 1023), *(("types", n, 24) for n in (128, 512, 1024))]:
        for _ in range(4):
            for v in ("base", "head", "head", "base"):
                residency(v, *scenario)
        for v in ("base", "head"):
            residency(v, *scenario, meter=True)

with (results / "raw.csv").open("w") as raw, (results / "summary.csv").open("w") as summary:
    detail, stats = csv.writer(raw), csv.writer(summary)
    detail.writerow(["case", "size", "unit", "version", "sample", "value"])
    stats.writerow(["case", "size", "unit", "count", "base", "head", "percent", "base_p95", "head_p95"])
    for (case, n, unit, v), values in sorted(samples.items()):
        detail.writerows((case, n, unit, v, i, x) for i, x in enumerate(values))
        if v != "base":
            continue
        candidate = samples[case, n, unit, "head"]
        assert len(values) == len(candidate)
        a, b = map(statistics.median, (values, candidate))
        percentile = math.ceil(0.95 * len(values)) - 1
        stats.writerow([case, n, unit, len(values), a, b, round(100 * (b/a-1), 2) if a else "",
                        sorted(values)[percentile], sorted(candidate)[percentile]])

# Collect untimed digests with the existing performance_scale handshake.
for size in ("128", "256", "512", "1024"):
    for v in ("base", "head"):
        args = [binaries / f"{v}-performance_scale", size, "3", "--dev", "--probe"]
        output = subprocess.check_output(args, input=b"\n" * 64)
        for line in output.splitlines():
            if line.startswith(b"{"):
                row = json.loads(line)
                verify(("digest", size, row["case"], row["iteration"]), row["sha256"])

# Candidate-only phase and memory probes. These are intentionally separate
# executables so allocator accounting cannot perturb the timing binaries.
if (binaries / "work").exists():
    for program, steps in (("compare-modes", 35), ("work", 10)):
        with (results / (program + ".jsonl")).open("w") as target:
            for width in (32, 64, 128, 256):
                lines = subprocess.check_output(
                    [binaries / program, "1024", str(width), str(steps)], text=True
                ).splitlines()
                for line in lines:
                    row = json.loads(line)
                    verify(("modes", width, row["step"]), (row["delivered"], row["hash"]))
                    row["width"] = width
                    target.write(json.dumps(row) + "\n")
    with (results / "layout.txt").open("w") as target:
        for size in [32768, 65536, 131072, 262144]:
            subprocess.run([binaries / "layout", str(size), "15"], stdout=target, check=True)
