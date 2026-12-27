"""Linux Babylon.js benchmark. Run from a scratch directory with pinned node_modules."""

import argparse
import hashlib
import json
import os
import platform
import select
import shutil
import subprocess as sp
import tempfile
import time
from contextlib import contextmanager
from pathlib import Path

here = Path(__file__).resolve().parent
bundle = Path("bundle.js")
entry = Path("entry.js")
full = 'import * as api from "./src/index.js"; globalThis.BABYLON=api;\n'
tree = 'import {Vector3,Matrix} from "./src/index.js"; globalThis.BABYLON={Vector3,Matrix};\n'
checked = {}


def check(condition, reason):
    if not condition:
        raise ValueError(reason)


def execute(file, mode):
    data = sp.check_output(["node", here / "verify.mjs", file, mode], timeout=60)
    return json.loads(data.splitlines()[-1])


def verify(mode, edits):
    data = bundle.read_bytes()
    digest = hashlib.sha256(data).hexdigest()
    if (mode, digest) not in checked:
        checked[mode, digest] = execute(bundle, mode)
    actual = checked[mode, digest]
    expected = reference["keys"]
    if mode == "tree":
        expected = [k for k in expected if k[0] in ("Matrix", "Vector3")]

    if actual["keys"] != expected:
        diff = set(map(tuple, expected)) ^ set(map(tuple, actual["keys"]))
        raise ValueError(f"Export mismatch ({len(diff)}) {sorted(diff)[:8]}")
    check(actual["edits"] == edits, f"stale edits: {actual['edits']} expected {edits}")
    return {
        "bytes": len(data),
        "sha256": digest,
        "nullEngineClass": (b"class NullEngine " in data),
    }


def usage(pid):
    root = Path("/proc") / str(pid)
    ticks = (root / "stat").read_text().rsplit(")", 1)[1].split()
    cpu = (int(ticks[11]) + int(ticks[12])) * 1000 / os.sysconf("SC_CLK_TCK")
    peak = int((root / "status").read_text().split("VmHWM:")[1].split()[0])
    return cpu, peak


@contextmanager
def start(tool, mode):
    if tool in ("vite", "rspack", "webpack"):
        cmd = ["node", here / "adapter.mjs", tool, mode]
    else:
        cmd = [Path(tool).resolve()] + (["--minify"] if mode == "min" else [])
    bundle.unlink(missing_ok=True)
    start_time = time.monotonic_ns()
    proc = sp.Popen(cmd, stdin=sp.PIPE, stdout=sp.PIPE, text=True)
    try:
        yield proc, start_time
    finally:
        proc.stdin.close()
        try:
            proc.wait(timeout=8)
        except sp.TimeoutExpired:
            proc.kill()
            proc.wait()
    check(proc.returncode == 0, f"exit code {proc.returncode}")


def read(proc, begin, changes=(), prior=0):
    print(json.dumps(changes), file=proc.stdin, flush=True)
    if not select.select([proc.stdout], [], [], 150)[0]:
        raise TimeoutError("no completed build")
    msg = proc.stdout.readline()
    elapsed = (time.monotonic_ns() - begin) / 1e6
    check(msg, "build terminated")
    cpu, rss = usage(proc.pid)
    info = json.loads(msg)
    if "modules" in info:
        check(info["modules"] == graph["modules"] + 1, "unexpected Wake module count")
    return {
        "ms": elapsed,
        "cpuMs": cpu - prior,
        "cpuPct": 100 * (cpu - prior) / elapsed,
        "rssKiB": rss,
        "internal": info,
    }


def cold(tool, mode, edits):
    with start(tool, mode) as (proc, t0):
        metrics = read(proc, t0)
    return metrics | verify(mode, edits)


def measure(tool, mode):
    entry.write_text(tree if mode == "tree" else full)
    if mode != "watch":
        return {mode: cold(tool, mode, {})}
    return watch(tool)


def watch(tool):
    original = {}
    snapshots = []
    edits = {}
    results = {}
    try:
        with start(tool, "watch") as (proc, t0):
            read(proc, t0)
            verify("cold", {})
            for case in ("unchanged", "leaf", "core", "batch"):
                if case == "unchanged" and tool == "vite":
                    continue
                paths = graph.get(case, [])
                for name in paths:
                    original[name] = Path(name).read_text()
                    edits[name] = 1
                prior = usage(proc.pid)[0]
                for name in paths:
                    Path(name).write_text(
                        original[name]
                        + f'\n;(globalThis.__edits ??= {{}})["{name}"]=1;\n'
                    )
                metrics = read(proc, time.monotonic_ns(), paths, prior)
                results[case] = metrics | verify("cold", edits)
                if paths:
                    snapshots.append((paths, edits.copy()))
        # Validate each cumulative edit against a fresh build once per tool.
        if tool not in validated:
            for paths, expected_edits in reversed(snapshots):
                cold(tool, "cold", expected_edits)
                for name in paths:
                    Path(name).write_text(original[name])
            validated.add(tool)
        return results
    finally:
        for name, text in original.items():
            Path(name).write_text(text)


validated = set()
if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument(
        "--tools", nargs="+", default=["wake", "vite", "rspack", "webpack"]
    )
    parser.add_argument(
        "--cases",
        nargs="+",
        choices=["cold", "min", "tree", "watch"],
        default=["cold", "min", "tree", "watch"],
    )
    parser.add_argument("--runs", type=int, default=30)
    parser.add_argument("--warmups", type=int, default=5)
    parser.add_argument("--out", default="samples.jsonl")
    args = parser.parse_args()
    check(args.runs > 0 and args.warmups >= 0, "invalid iteration count")
    check(
        len({Path(t).name for t in args.tools}) == len(args.tools),
        "tool names must be unique",
    )
    args.out = Path(args.out).resolve().as_posix()
    args.tools = [
        t if t in ("vite", "webpack", "rspack") else str(Path(t).resolve())
        for t in args.tools
    ]
    scratch = tempfile.TemporaryDirectory(prefix="wake-babylon-")
    os.chdir(scratch.name)
    Path("package.json").write_text('{"type":"module","private":true}')
    source = here / "node_modules/@babylonjs/core"
    check(
        json.loads((source / "package.json").read_text())["version"] == "7.54.3",
        "wrong fixture version",
    )
    shutil.copytree(source, "src")
    graph = json.loads(
        sp.check_output(["node", "--experimental-vm-modules", here / "graph.mjs"])
    )
    reference = execute("src/index.js", "cold")
    check(len(reference["keys"]) == 2029, "unexpected reference")
    versions = json.loads((here / "package.json").read_text())
    for package, pinned in versions["dependencies"].items():
        manifest = here / "node_modules" / package / "package.json"
        check(
            json.loads(manifest.read_text())["version"] == pinned,
            f"wrong version of {package}",
        )
    quota = Path("/sys/fs/cgroup/cpu.max")
    with open(args.out, "x") as log:

        def save(row):
            print(json.dumps(row), file=log, flush=True)

        save(
            {
                "date": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime()),
                "args": vars(args),
                "graph": graph,
                "host": platform.uname(),
                "node": sp.getoutput("node -v"),
                "cpus": sorted(os.sched_getaffinity(0)),
                "versions": versions,
                "cpu_max": quota.read_text().strip() if quota.exists() else None,
                "scripts": {
                    f: hashlib.sha256((here / f).read_bytes()).hexdigest()
                    for f in (
                        "adapter.mjs",
                        "graph.mjs",
                        "verify.mjs",
                        "bench.py",
                        "package-lock.json",
                    )
                },
                "binaries": {
                    t: hashlib.sha256(Path(t).read_bytes()).hexdigest()
                    for t in args.tools
                    if Path(t).is_file()
                },
            }
        )
        failed = set()
        for i in range(-args.warmups, args.runs):
            offset = i % len(args.tools)
            for mode in args.cases:
                for tool in args.tools[offset:] + args.tools[:offset]:
                    if (tool, mode) in failed:
                        continue
                    try:
                        results = measure(tool, mode)
                        save(
                            {
                                "tool": Path(tool).name,
                                "mode": mode,
                                "i": i,
                                "results": results,
                            }
                        )
                        print(
                            i,
                            tool,
                            mode,
                            [round(x["ms"], 2) for x in results.values()],
                            flush=True,
                        )
                    except (OSError, ValueError, sp.SubprocessError) as e:
                        failed.add((tool, mode))
                        save(
                            {
                                "tool": Path(tool).name,
                                "mode": mode,
                                "i": i,
                                "error": str(e),
                            }
                        )
                        print("FAIL", tool, mode, e, flush=True)
        if failed:
            raise SystemExit(1)
