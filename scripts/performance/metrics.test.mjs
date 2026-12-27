import test from 'node:test'
import assert from 'node:assert/strict'
import { applicationEntries, sampleEstimate, parseTimings, applicationLabels } from './northstar-app.mjs'
import { evaluateReport } from './performance-report.mjs'
import { keyBenchmarks, criterionStats } from './run-performance.mjs'
import { buildComment } from './pr-comment.mjs'
import { assertScaleRows, scalePlan } from './scale.mjs'
import { assertReleaseBudget, packageFootprint } from './package-footprint.mjs'
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs'
import { join } from 'node:path'
import { tmpdir } from 'node:os'

test('daily scale stops at 10k and weekly includes 50k and tail distributions', () => {
  assert.deepEqual(scalePlan(false).map(row => row.modules), [100, 1000, 10000])
  const weekly = scalePlan(true)
  assert.equal(weekly.at(-1).modules, 50000)
  assert.ok(weekly[0].edits * weekly[0].rounds >= 100)
})

test('scale rejects missing scenarios and unnecessary invalidations', () => {
  const rows = ['cold', 'entry', 'leaf', 'shared', 'unchanged', 'batch'].map((name, i) => {
    const updated = [100, 1, 1, 1, 0, 0][i]
    return { modules: 100, case: name, iteration: 1, updated, cached: 100 - updated }
  })
  assertScaleRows(rows, 100, 1)
  const bulk = { modules: 100, case: 'bulk', iteration: 1, updated: 25, cached: 75, loads: 25 }
  assertScaleRows([...rows, bulk], 100, 1, true)
  assert.throws(() => assertScaleRows(rows, 100, 1, true))
  assert.throws(() => assertScaleRows([...rows, { ...bulk, loads: 100 }], 100, 1, true), /bulk/)
  assert.throws(() => assertScaleRows([...rows.slice(0, -1), rows[4]], 100, 1), /unchanged/)
  assert.throws(() => assertScaleRows([{ ...rows[0], cached: 2 }, ...rows.slice(1)], 100, 1), /cold/)
  rows[2] = { ...rows[2], updated: 2, cached: 98 }
  assert.throws(() => assertScaleRows(rows, 100, 1), /leaf/)
})

test('npm footprint counts installed native CLI, binding, CSS and WASM separately', t => {
  const dir = mkdtempSync(join(tmpdir(), 'wake-size-'))
  t.after(() => rmSync(dir, { recursive: true, force: true }))
  const pkg = join(dir, 'pkg')
  mkdirSync(pkg)
  mkdirSync(join(pkg, 'bin'))
  mkdirSync(join(pkg, 'test-host'))
  writeFileSync(join(pkg, 'test-host', 'wake-test-host.exe'), 'host')
  for (const name of ['wake', 'wake.exe']) writeFileSync(join(pkg, 'bin', name), 'cli')
  for (const name of ['test.node', 'main.css', 'index.js', 'app.wasm']) writeFileSync(join(pkg, name), 'abc')
  const archive = join(dir, 'pkg.tgz')
  writeFileSync(archive, 'test')
  const nested = join(pkg, 'node_modules', 'extra')
  mkdirSync(nested, { recursive: true })
  writeFileSync(join(nested, 'index.js'), 'js')
  assert.deepEqual(packageFootprint([pkg, nested], [archive, archive]), {
    packed: 4, installed: 24, napi: 3, cli: 6, host: 4, wasm: 3, css: 3, js: 5,
  })
})

test('release budgets cover the whole Windows closure and keep Unix targets independent', () => {
  const MiB = 1024 * 1024
  for (const [name, packed, installed] of [['@crab-dev/wake-core', 15, 40], ['@crab-dev/wake', 41, 111]]) {
    const exact = { cli: MiB, installed: installed * MiB, packed: packed * MiB,
      host: name === '@crab-dev/wake' ? 60 * MiB : 0 }
    const check = (bytes, suffix = 'win32-x64-msvc') => assertReleaseBudget(suffix, name, bytes)
    check(exact)
    if (exact.host) assert.throws(() => check({ ...exact, host: 0 }), /host/)
    for (const key of Object.keys(exact)) assert.throws(() => check({ ...exact, [key]: exact[key] + 1 }), /budget|launcher/)
    check({ ...exact, host: exact.host * 2, packed: exact.packed * 2 }, 'linux-x64-gnu')
    assert.throws(() => check({ ...exact, cli: 0 }, 'linux-x64-gnu'))
  }
})

test('PR labels include the fixed PnP workload and keep details collapsible', () => {
  const names = [...keyBenchmarks.flatMap(spec => spec.gateIds ?? [spec.filter]), ...Object.keys(applicationLabels)]
  assert.equal(names.length, 42)
  assert.equal(names.length, new Set(names).size)
  for (const key of ['pnp349_boot', 'pnp349_reload', 'pnp349_updated_script']) {
    assert.ok(applicationLabels[key], key)
  }
  const body = buildComment({ head_sha: 'a'.repeat(40), conclusion: 'success' }, [])
  assert.match(body.split('<details>')[0], /PnP 349 ZIP · 读到新脚本/)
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
