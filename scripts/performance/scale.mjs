import assert from 'node:assert/strict'
import { execFileSync } from 'node:child_process'
import { appendFileSync, mkdirSync, writeFileSync } from 'node:fs'
import { join, resolve } from 'node:path'
import { fileURLToPath } from 'node:url'
import { sampleEstimate } from './northstar-app.mjs'
import { formatMeasurement } from './performance-report.mjs'

export function scalePlan(weekly) {
  return (weekly ? [100, 1000, 10000, 50000] : [100, 1000, 10000]).map(modules => ({
    modules, rounds: modules === 50000 ? 3 : 5,
    edits: weekly && modules <= 1000 ? 20 : modules >= 10000 ? 2 : 4,
  }))
}

export function assertScaleRows(rows, modules, edits, bulk = false) {
  const expected = { cold: modules, unchanged: 0, batch: 0, entry: 1, leaf: 1, shared: 1 }
  if (bulk) expected.bulk = Math.floor(modules / 4)
  const seen = new Set()
  for (const row of rows) {
    const key = [row.case, row.iteration].join('/')
    assert.ok(Object.hasOwn(expected, row.case), key)
    assert.ok(Number.isInteger(row.iteration) && row.iteration >= 1 &&
      row.iteration <= (row.case === 'cold' ? 1 : edits), key)
    assert.ok(!seen.has(key), key)
    seen.add(key)
    assert.equal(row.modules, modules, key)
    if (row.case === 'bulk') assert.equal(row.loads, expected.bulk, key)
    assert.equal(row.updated, expected[row.case], key)
    assert.equal(row.cached + row.updated, modules, key)
  }
  assert.equal(seen.size, edits * (Object.keys(expected).length - 1) + 1)
}

export function measureScale(binary, plan, hot = false) {
  const results = []
  for (const { modules, rounds, edits } of plan) {
    const run = (count, allocation) => {
      const args = [String(modules), String(count), '--bulk']
      if (hot) args.push('--hot')
      if (allocation) args.push('--allocations')
      const output = execFileSync(binary, args, { encoding: 'utf8', timeout: 600000, windowsHide: true })
      const rows = output.trim().split(/\r?\n/).map(line => JSON.parse(line))
      assertScaleRows(rows, modules, count, true)
      return rows
    }
    const timings = Array.from({ length: rounds }, () => run(edits, false)).flat()
    const allocations = run(1, true)
    for (const { modules, requestedBytes, case: name } of allocations) {
      const samples = timings.filter(row => row.case === name)
      const estimate = sampleEstimate(samples.map(row => row.elapsedNs))
      results.push({ modules, name, estimate, requestedBytes, samples })
    }
  }
  return results
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  const out = resolve(process.argv[2] ?? '.wake-scale')
  const exe = join(resolve(process.env.CARGO_TARGET_DIR ?? 'target'), 'release/examples',
    process.platform === 'win32' ? 'performance_scale.exe' : 'performance_scale')
  const hot = process.argv.includes('--hot')
  const results = measureScale(exe, scalePlan(process.argv.includes('--weekly')), hot)
  const lines = [hot ? '## Synthetic module graphs with HMR' : '## Synthetic module graphs', '',
    '| Modules | Scenario | Samples | P50 | P95 | P99 | Requested bytes | Updated | Cache hits | Loads |',
    '| ---: | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |']
  for (const { modules, name, estimate, requestedBytes, samples } of results) {
    const times = ['p50', 'p95', 'p99'].map(k => estimate.stats[k] ? formatMeasurement(estimate.stats[k]) : '—')
    const average = key => (samples.reduce((sum, row) => sum + row[key], 0) / samples.length).toFixed(key === 'hitPercent' ? 3 : 2)
    lines.push('| ' + [modules, name, samples.length, ...times, requestedBytes, average('updated'),
      average('hitPercent') + '%', average('loads')].join(' | ') + ' |')
  }
  lines.push('', 'Allocation counts use a separate process and include full realloc requests. Work counts are averages.', '')
  mkdirSync(out, { recursive: true })
  writeFileSync(join(out, 'scale.json'), JSON.stringify({ sha: process.env.GITHUB_SHA, platform: process.platform, results }))
  writeFileSync(join(out, 'scale.md'), lines.join('\n'))
  if (process.env.GITHUB_STEP_SUMMARY) appendFileSync(process.env.GITHUB_STEP_SUMMARY, lines.join('\n'))
}
