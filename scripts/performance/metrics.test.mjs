import test from 'node:test'
import assert from 'node:assert/strict'
import { applicationEntries, sampleEstimate, parseTimings, applicationLabels } from './northstar-app.mjs'
import { evaluateReport } from './performance-report.mjs'
import { keyBenchmarks, criterionStats } from './run-performance.mjs'
import { buildComment } from './pr-comment.mjs'
import { scalePlan } from './scale.mjs'
import { packageFootprint } from './package-footprint.mjs'
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs'
import { join } from 'node:path'
import { tmpdir } from 'node:os'

test('daily scale stops at 10k and weekly includes 50k and tail distributions', () => {
  assert.deepEqual(scalePlan(false).map(row => row.modules), [100, 1000, 10000])
  const weekly = scalePlan(true)
  assert.equal(weekly.at(-1).modules, 50000)
  assert.ok(weekly[0].edits * weekly[0].rounds >= 100)
})

test('npm footprint counts the selected installed files and separates native, CSS and WASM', t => {
  const dir = mkdtempSync(join(tmpdir(), 'wake-size-'))
  t.after(() => rmSync(dir, { recursive: true, force: true }))
  const pkg = join(dir, 'pkg')
  mkdirSync(pkg)
  for (const name of ['test.node', 'main.css', 'index.js', 'app.wasm']) writeFileSync(join(pkg, name), 'abc')
  const archive = join(dir, 'pkg.tgz')
  writeFileSync(archive, 'test')
  assert.deepEqual(packageFootprint([pkg], [archive]), {
    packed: 4, installed: 12, napi: 3, wasm: 3, css: 3, js: 3,
  })
})

test('PR labels cover 30–40 unique, measured indicators and keep details collapsible', () => {
  const names = [...keyBenchmarks.flatMap(spec => spec.gateIds ?? [spec.filter]), ...Object.keys(applicationLabels)]
  assert.equal(names.length, new Set(names).size)
  assert.ok(names.length >= 30 && names.length <= 40)
  const body = buildComment({ head_sha: 'a'.repeat(40), conclusion: 'success' }, [])
  assert.match(body, /<details>/)
  assert.match(body, /常驻/)
  assert.match(body, /缓存文件/)
  assert.equal(body.match(/数据缺失/g).length, names.length)
})

test('tail latency is withheld until supported by independent samples', () => {
  const values = Array.from({ length: 100 }, (_, i) => i + 1)
  const small = sampleEstimate(values.slice(0, 7))
  assert.equal(small.stats.n, 7)
  assert.equal(small.stats.p95, undefined)
  assert.equal(sampleEstimate(values.slice(0, 20)).stats.p95, 19)
  assert.equal(sampleEstimate(values.slice(0, 99)).stats.p99, undefined)
  const summary = sampleEstimate(values).stats
  assert.equal(summary.p99, 99)
  assert.equal(summary.p50, 50.5)
  assert.ok(summary.cv > 0 && summary.cv < 100)
  const [entry] = applicationEntries([{ reload: values }, { reload: values }])
  const result = evaluateReport({ schemaVersion: 'wake.performance.v1', benchmarks: [entry] })
  assert.deepEqual(result.benchmarks[0].head.stats, summary)
  assert.equal(criterionStats({ iters: [1, 2, 4], times: [2, 8, 80] }).p50, 4)
  assert.throws(() => criterionStats({ iters: [0], times: [5] }))
})

test('profile phases convert Rust units without confusing app and bundler timings', () => {
  const trace = '[wake-timing] 模块=2001 workers=4 | scan=2.1ms (read=200ns resolve=1ms) | link=250.0µs | codegen=1.2s (optimize=400ms body=50ms) | emit=300us\n[wake-app-timing] build=2s finish=3ms'
  assert.deepEqual(parseTimings(trace), { scan: 2100000, link: 250000, codegen: 1200000000,
    optimize: 400000000, emit: 300000, finish: 3000000 })
  assert.throws(() => parseTimings('no trace'))
})

test('new noisy metrics stay diagnostic, existing gates and missing rows stay explicit', () => {
  const rows = applicationEntries([{ reload: [1], boot: [2] }, { reload: [3], boot: [4] }])
  assert.deepEqual(rows.map(r => r.gate), [true, false])
  assert.throws(() => applicationEntries([{ reload: [1] }, {}]))
})
