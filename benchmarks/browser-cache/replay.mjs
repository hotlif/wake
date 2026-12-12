// Recompute both ratios, the CPU spans, transfers and every budget without Chrome.
import assert from 'node:assert/strict'
import { join, resolve } from 'node:path'
import { read, matrix, label } from './build.mjs'
import { classify, compare, observation, serialDepth } from './report.mjs'
import { cpuTimes, paths, summarize } from './metrics.mjs'

const root = resolve(process.argv[2])
const records = join(root, 'observations')
const visits = []
const builds = []
for (const cell of matrix()) {
  const dir = join(root, label(cell))
  const a = read(join(dir, 'a.inventory.json')),
    b = read(join(dir, 'b.inventory.json'))
  builds.push({ ...cell, ...read(join(dir, 'build.json')) })
  assert.deepEqual(compare(a, b), read(join(dir, 'inventory-diff.json')))
  for (const path of Object.keys(paths))
    for (const mode of ['cold', 'warm']) {
      const row = read(join(records, [label(cell), path, mode].join('-') + '.json'))
      const { requests, metrics, early, byKind, cpu } = row
      const actual = requests.filter((r) => r.server)
      for (const r of requests) {
        assert.equal(classify(r, r.server), r.source)
        const file = b.find((f) => (f.kind === 'html' ? r.kind === 'html' : f.url === r.url))
        assert.ok(file)
        assert.equal(r.body ?? 0, r.server === 200 ? file.gzip : 0)
      }
      assert.equal(actual.length, metrics.requests)
      assert.equal(
        actual.reduce((n, r) => n + r.body, 0),
        metrics.transfer,
      )
      const steps = new Set(actual.map((r) => r.step))
      const depth = [...steps].reduce(
        (n, s) => n + serialDepth(actual.filter((r) => r.step === s).map((r) => [r.start, r.end])),
        0,
      )
      assert.equal(depth, metrics.depth)
      const timing = cpuTimes(cpu, metrics.execution)
      assert.equal(timing.parse, metrics.parse)
      assert.equal(timing.compile, metrics.compile)
      if (mode === 'warm') {
        const log = observation(row)
        assert.deepEqual(
          log.next,
          requests.map(({ url, step }) => ({ url, step })),
        )
        assert.deepEqual(
          log.old,
          row.prior.map(({ url, step }) => ({ url, step })),
        )
        assert.deepEqual(compare(a, b, log), row.diff)
      }
      visits.push({ ...cell, path, mode, metrics, early, byKind })
    }
}
assert.deepEqual(builds, read(join(root, 'builds.json')))
assert.deepEqual(visits, read(join(records, 'visits.json')))
const result = summarize(visits, builds, read(join(records, 'memory.json')))
assert.deepEqual(result, read(join(root, 'summary.json')))
console.log(
  JSON.stringify({
    verified: visits.length,
    builds: builds.length,
    passed: result.passed,
    failures: result.failures,
    weighted: result.weighted,
  }),
)
