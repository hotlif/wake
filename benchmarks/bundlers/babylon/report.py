"""Turn a complete Babylon benchmark run into CSV. Reject partial or failed series."""

import csv
import json
import math
import sys
from pathlib import Path
from statistics import median


def summarize(rows):
    header = next(rows)
    args = header["args"]
    samples = {}
    failed = set()
    for row in rows:
        key = row["tool"], row["mode"]
        if "error" in row:
            failed.add(key)
            continue
        series = samples.setdefault(key, {})
        if row["i"] in series:
            raise ValueError(f"Duplicate sample {key} {row['i']}")
        series[row["i"]] = row["results"]
    expected = set(range(-args["warmups"], args["runs"]))
    for mode in args["cases"]:
        for tool in (Path(name).name for name in args["tools"]):
            key = tool, mode
            series = samples.get(key, {})
            if key in failed or set(series) != expected:
                raise ValueError(f"Failed or incomplete series: {tool}/{mode}")
            cases = (
                [mode]
                if mode != "watch"
                else (["unchanged"] if tool != "vite" else [])
                + ["leaf", "core", "batch"]
            )
            for case in cases:
                stats = [series[i][case] for i in range(args["runs"])]
                times = sorted(r["ms"] for r in stats)
                time = median(times)
                yield {
                    "tool": tool,
                    "case": case,
                    "samples": len(stats),
                    "p50_ms": round(time, 3),
                    "p95_ms": round(times[math.ceil(0.95 * len(times)) - 1], 3),
                    "cpu_ms": median(r["cpuMs"] for r in stats),
                    "cpu_pct": round(median(r["cpuPct"] for r in stats), 2),
                    "peak_rss_mib_median": round(
                        median(r["rssKiB"] for r in stats) / 1024, 2
                    ),
                    "bytes": median(r["bytes"] for r in stats),
                    "input_MB_s": round(header["graph"]["bytes"] / 1000 / time, 2)
                    if mode in ("cold", "min")
                    else "",
                    "distinct_outputs": len({r["sha256"] for r in stats}),
                    "null_engine_class_literal": any(
                        r["nullEngineClass"] for r in stats
                    )
                    if case == "tree"
                    else "",
                }


if __name__ == "__main__":
    with open(sys.argv[1]) as file:
        results = list(summarize(map(json.loads, file)))
    writer = csv.DictWriter(sys.stdout, fieldnames=results[0])
    writer.writeheader()
    writer.writerows(results)
