import unittest
from unittest.mock import patch

from report import summarize

import bench


class BenchmarkTests(unittest.TestCase):
    def setUp(self):
        self.exports = [
            ["Vector3", "function"],
            ["Matrix", "function"],
            ["Scene", "function"],
        ]
        self.header = {
            "args": {
                "tools": ["/tmp/wake"],
                "cases": ["cold"],
                "runs": 2,
                "warmups": 1,
            },
            "graph": {"bytes": 1000},
        }

    def sample(self, index, ms):
        result = {
            "ms": ms,
            "cpuMs": 20,
            "cpuPct": 200,
            "rssKiB": 2048,
            "bytes": 30,
            "sha256": "x",
        }
        return {"tool": "wake", "mode": "cold", "i": index, "results": {"cold": result}}

    def test_report_omits_warmups(self):
        rows = [
            self.header,
            self.sample(-1, 500),
            self.sample(0, 10),
            self.sample(1, 30),
        ]
        (result,) = summarize(iter(rows))
        self.assertEqual(result["p50_ms"], 20)
        self.assertEqual(result["p95_ms"], 30)
        self.assertEqual(result["samples"], 2)

    def test_report_rejects_partial_duplicate_and_failed_runs(self):
        rows = [self.header, self.sample(-1, 100), self.sample(0, 10)]
        for last in (
            [],
            [self.sample(0, 30)],
            [{"tool": "wake", "mode": "cold", "error": "bad output", "i": 1}],
        ):
            with self.assertRaises(ValueError):
                list(summarize(iter(rows + last)))

    def test_verifier_rechecks_cached_results_against_current_edit(self):
        reference = {"keys": self.exports, "edits": {}}
        with (
            patch.object(bench, "reference", reference, create=True),
            patch.object(bench, "checked", {}),
            patch.object(bench, "bundle") as bundle,
            patch.object(bench, "execute", return_value=reference) as execute,
        ):
            bundle.read_bytes.return_value = b"first"
            bench.verify("cold", {})
            with self.assertRaisesRegex(ValueError, "stale edits"):
                bench.verify("cold", {"changed.js": 1})
            self.assertEqual(execute.call_count, 1)
            bundle.read_bytes.return_value = b"second"
            execute.return_value = {"keys": self.exports[:-1], "edits": {}}
            with self.assertRaisesRegex(ValueError, "Export mismatch"):
                bench.verify("cold", {})
