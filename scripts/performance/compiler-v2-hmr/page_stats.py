"""Check complete interleaved process pairs and summarize edit-to-DOM measurements."""
import argparse
import csv
import json
from pathlib import Path
import sys

import numpy as np


def metrics(data, before, after, key, q):
    def values(stage):
        rows = data[stage]
        scale = 1 if key.endswith('_ms') else 1e6
        return np.asarray([[d[key]/scale for d in rows[i] if not d['warmup']]
                           for i in range(len(rows))])

    x, y = values(before), values(after)
    if x.shape != y.shape:
        raise ValueError('unbalanced process pairs')
    rng = np.random.default_rng(440044)
    ids = rng.integers(len(x), size=(4000, len(x)))

    def quantile(v):
        return np.quantile(v[ids].reshape(len(ids), -1), q, axis=1)

    low, high = np.quantile(100 * (quantile(y) / quantile(x) - 1), [.025, .975])
    a, b = np.quantile(x, q), np.quantile(y, q)
    faster = int(np.sum(np.median(y, axis=1) < np.median(x, axis=1)))
    points = (a, b, 100 * (b/a - 1), low, high)
    return [before, after, key.rsplit('_', 1)[0], round(q*100), len(x), x.size,
            *[round(float(v), 5) for v in points], faster]


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument('data', type=Path)
    p.add_argument('--baseline', default='38')
    args = p.parse_args()
    data, digests, configs = {}, {}, set()
    for line in args.data.read_text().splitlines():
        rec = json.loads(line)
        stage, pair, ds = rec['stage'], rec['pair'], rec['data']
        if pair in data.setdefault(stage, {}):
            raise ValueError(f'duplicate pair {stage} {pair}')
        if digests.setdefault(stage, rec['binary']) != rec['binary']:
            raise ValueError(f'binary changed for {stage}')
        data[stage][pair] = ds
        warmups = sum(d['warmup'] for d in ds)
        configs.add((rec['chromium'], rec['leaves'], len(ds), warmups))
        if warmups >= len(ds):
            raise ValueError('missing timed edits')
        for i, d in enumerate(ds):
            if (d['step'] != i or d['warmup'] != (i < warmups) or
                    d['version'] != f'v{i+1:06d}' or d['modules'] != rec['leaves'] + 2 or
                    d['status'] != 200 or not d['patch'].startswith('/__wake/patch-') or
                    d['updated'] != 1 or not 0 < d['write_ns'] <= d['ws_ns']
                    <= d['http_ns'] <= d['usable_ns'] or not 0 < d['server_ms']):
                raise ValueError((stage, pair, d))
    if len(configs) != 1 or args.baseline not in data or len(data) < 2:
        raise ValueError('expected comparable process pairs and baseline')
    w = csv.writer(sys.stdout)
    w.writerow(['baseline', 'stage', 'metric', 'percentile', 'pairs', 'edits_per_stage',
                'baseline_ms', 'stage_ms', 'delta_pct', 'lo95', 'hi95', 'faster_medians'])
    for stage in sorted(data):
        if stage != args.baseline:
            for key in ['write_ns', 'server_ms', 'ws_ns', 'http_ns', 'usable_ns']:
                for q in ([.5, .95] if key == 'usable_ns' else [.5]):
                    w.writerow(metrics(data, args.baseline, stage, key, q))


if __name__ == '__main__':
    main()
