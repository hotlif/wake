import assert from 'node:assert/strict'
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { resolve } from 'node:path'
import test from 'node:test'

import { evaluateReport, normalizeEstimate, renderMarkdown } from './performance-report.mjs'
import * as performanceRunner from './run-performance.mjs'
import { applicationEntries, sampleEstimate } from './northstar-app.mjs'

const { compareProbeResults, keyBenchmarks, reportEntries } = performanceRunner

test('a new Northstar harness is installed once and never replaces an existing benchmark', t => {
  const root = mkdtempSync(resolve(tmpdir(), 'wake-harness-'))
  t.after(() => rmSync(root, { recursive: true, force: true }))
  const crate = resolve(root, 'crates/wake_bundler')
  const manifest = resolve(crate, 'Cargo.toml')
  const bench = resolve(crate, 'benches/northstar.rs')
  mkdirSync(resolve(crate, 'benches'), { recursive: true })
  writeFileSync(manifest, '[[bench]]\nname = "bundle"\n')
  performanceRunner.bootstrapNorthstar(root)
  assert.equal(readFileSync(bench, 'utf8'), readFileSync('crates/wake_bundler/benches/northstar.rs', 'utf8'))
  writeFileSync(bench, '// base')
  performanceRunner.bootstrapNorthstar(root)
  assert.equal(readFileSync(bench, 'utf8'), '// base')
  assert.equal(readFileSync(manifest, 'utf8').match(/name = "northstar"/g).length, 1)
})

test('Criterion has a nested median as well as a mean, unlike application samples', () => {
  const data = { ...estimate(100), median: estimate(92).mean }
  assert.equal(normalizeEstimate(data).point, 100)
  assert.equal(normalizeEstimate(data).confidenceLevel, 0.95)
})

test('application ranges have no confidence level and retests use their own baseline', () => {
  const [entry] = applicationEntries([{ reload: [100, 102, 98] }, { reload: [124, 122, 123] }])
  const measured = evaluateReport({
    schemaVersion: 'wake.performance.v1', enforce: true,
    benchmarks: [{ ...entry, retest: sampleEstimate([125]), retestBase: sampleEstimate([124]) }],
  })
  const [row] = measured.benchmarks
  assert.equal(row.base.point, 100)
  assert.equal(row.base.lower, 98)
  assert.equal(row.base.upper, 102)
  assert.equal(row.base.confidenceLevel, undefined)
  assert.ok(row.second.changePercent < 1)
  assert.equal(measured.failed, false)
  assert.throws(() => sampleEstimate([]))
  assert.throws(() => sampleEstimate([NaN]))
})

test('Northstar uses a shared verified fixture and one retest for its four PR gates', () => {
  const { benchmarkPlan } = performanceRunner
  const specs = benchmarkPlan('full').specs.filter(spec => spec.bench === 'northstar')
  assert.equal(specs.length, 1)
  assert.equal(specs[0].package, 'wake_bundler')
  assert.ok(benchmarkPlan('key','bundler').specs.includes(specs[0]))
  assert.deepEqual(specs[0].gateIds, ['northstar/edit_config','northstar/edit_16_operations',
    'northstar/dev_config', 'northstar/dev_config_map'])
  assert.deepEqual(performanceRunner.keyRetestSpecsForIds(specs[0].gateIds), specs)
  assert.ok(specs[0].fixture.includes('generate.mjs'))
  assert.ok(specs[0].fixture.includes('profile.mjs'))
  assert.ok(specs[0].fixture.includes('expected/project.json'))
  const input = resolve('generated', 'input')
  const plan = performanceRunner.measurementPlan('/base', '/head/target', '/results', input)
  for (const run of Object.values(plan)) assert.equal(run.northstarInput, input)
  assert.notEqual(
    performanceRunner.benchmarkDefinitionSha256(specs[0]),
    performanceRunner.benchmarkDefinitionSha256({ ...specs[0], fixture: [] }),
  )
})

test('the warning boundary is exclusive and the retest boundary is inclusive', () => {
  const report = evaluateReport({
    schemaVersion: 'wake.performance.v1', enforce: true,
    benchmarks: [
      { id: 'at-warning', gate: true, base: estimate(100), head: estimate(105) },
      { id: 'at-failure', gate: true, base: estimate(100), head: estimate(115), retest: estimate(115) },
    ],
  })
  assert.deepEqual(report.benchmarks.map(item => item.status), ['stable', 'failure'])
})

test('application metrics keep units separate and require a confirmed regression', () => {
  const report = evaluateReport({
    schemaVersion: 'wake.performance.v1', baseSha:'1'.repeat(40),headSha:'2'.repeat(40), enforce:true,
    benchmarks:[{id:'cli/bytes',unit:'bytes',gate:true,base:estimate(1024),head:estimate(2048),retest:estimate(2048)}],
  })
  assert.equal(report.failed,true)
  assert.match(renderMarkdown(report), /1.00 KiB.*2.00 KiB/)
})

test('PR shards partition every key benchmark and keep the equivalence gate with the bundler', () => {
  const { benchmarkPlan } = performanceRunner
  const core = benchmarkPlan('key', 'core')
  const bundler = benchmarkPlan('key', 'bundler')
  assert.deepEqual([...core.specs, ...bundler.specs], keyBenchmarks)
  assert.ok(bundler.specs.every(spec => spec.package === 'wake_bundler'))
  assert.ok(core.specs.every(spec => spec.package !== 'wake_bundler'))
  assert.equal(core.probe, false)
  assert.equal(bundler.probe, true)
  assert.deepEqual(benchmarkPlan('key'), { specs: keyBenchmarks, probe: true })
  assert.equal(benchmarkPlan('full').probe, true)
  assert.throws(() => benchmarkPlan('full', 'core'))
  assert.throws(() => benchmarkPlan('key', 'unknown'))
})

test('both revisions build independently and record comparable, isolated Criterion samples', () => {
  const plan = performanceRunner.measurementPlan('/base', '/head/target', '/results')
  assert.notEqual(plan.base.targetDir, plan.head.targetDir)
  assert.equal(plan.head.targetDir, plan.retest.targetDir)
  assert.equal(new Set(Object.values(plan).map(run => run.criterionDir)).size, 3)
  assert.deepEqual(plan.base.args, ['--save-baseline', 'wake-base'])
  assert.deepEqual(plan.head.args, plan.base.args)
  assert.deepEqual(plan.retest.args, plan.base.args)
})

const cases = JSON.parse(readFileSync(
  resolve(import.meta.dirname, 'fixtures/performance-report/cases.json'),
  'utf8',
))

function estimate(point, lower = point * 0.99, upper = point * 1.01) {
  return {
    mean: {
      point_estimate: point,
      confidence_interval: { confidence_level: 0.95, lower_bound: lower, upper_bound: upper },
    },
  }
}

for (const fixture of cases) {
  test(fixture.name, () => {
    const report = evaluateReport({
      schemaVersion: 'wake.performance.v1',
      mode: 'pull-request',
      baseSha: 'a'.repeat(40),
      headSha: 'b'.repeat(40),
      warningThresholdPercent: 5,
      failureThresholdPercent: 15,
      enforce: true,
      benchmarks: fixture.benchmarks.map((item) => ({
        id: item.id,
        gate: item.gate,
        base: item.base && estimate(...item.base),
        head: item.head && estimate(...item.head),
        retest: item.retest && estimate(...item.retest),
      })),
    })
    assert.deepEqual(report.benchmarks.map(({ status }) => status), fixture.statuses)
    assert.equal(report.failed, fixture.failed)
    assert.match(renderMarkdown(report), /Wake performance report/)
  })
}

test('invalid Criterion estimate is rejected', () => {
  const invalid = JSON.parse(readFileSync(
    resolve(import.meta.dirname, 'fixtures/performance-report/invalid-estimates.json'),
    'utf8',
  ))
  assert.throws(() => normalizeEstimate(invalid), /positive finite number/)
})

test('invalid report schema is rejected', () => {
  assert.throws(() => evaluateReport({ benchmarks: [] }), /wake\.performance\.v1/)
})

test('an incompatible baseline is clearly rendered as report-only', () => {
  const report = evaluateReport({
    schemaVersion: 'wake.performance.v1',
    mode: 'pull-request',
    baseSha: 'a'.repeat(40),
    headSha: 'b'.repeat(40),
    enforce: false,
    baselineCompatibility: { compatible: false, reasons: ['benchmark fixture changed'] },
    benchmarks: [{
      id: 'changed',
      gate: true,
      base: estimate(100, 99, 101),
      head: estimate(120, 118, 122),
      retest: estimate(119, 117, 121),
    }],
  })
  assert.equal(report.failed, false)
  assert.match(renderMarkdown(report), /incompatible.*report-only/)
})

test('a gated benchmark without usable comparison data blocks the PR', () => {
  for (const [status, base, head] of [
    ['new', undefined, estimate(100)],
    ['missing', estimate(100), undefined],
    ['invalid', estimate(100), estimate(-1)],
  ]) {
    const report = evaluateReport({
      schemaVersion: 'wake.performance.v1',
      mode: 'pull-request',
      baseSha: 'a'.repeat(40),
      headSha: 'b'.repeat(40),
      enforce: true,
      benchmarks: [{ id: 'required', gate: true, base, head }],
    })
    assert.equal(report.benchmarks[0].status, status)
    assert.equal(report.failed, true, `${status} must fail closed`)
    assert.match(renderMarkdown(report), /benchmark data.*blocked/i)
  }
})

test('a key benchmark omitted by both Criterion runs is retained in the report', () => {
  const entries = reportEntries(new Map(), new Map(), new Set(['required']))
  assert.deepEqual(entries, [{
    id: 'required',
    gate: true,
    base: undefined,
    head: undefined,
    error: 'no Criterion measurement in either revision',
  }])
  const report = evaluateReport({
    schemaVersion: 'wake.performance.v1',
    mode: 'pull-request',
    baseSha: 'a'.repeat(40),
    headSha: 'b'.repeat(40),
    enforce: true,
    benchmarks: entries,
  })
  assert.equal(report.failed, true)
  assert.equal(report.benchmarks[0].status, 'invalid')
})

test('both lint input sizes are gated by their measured Criterion full IDs', () => {
  const measurements = new Map([
    ['lint/lint_text/16384', estimate(100)],
    ['lint/lint_text/131072', estimate(200)],
  ])
  const lintIds = new Set(keyBenchmarks
    .filter((spec) => spec.package === 'wake_lint_core')
    .flatMap(({ gateIds, filter }) => gateIds ?? [filter]))
  const entries = reportEntries(measurements, measurements, lintIds)
  assert.deepEqual(entries.map(({ id, gate, error }) => ({ id, gate, error })), [
    { id: 'lint/lint_text/131072', gate: true, error: undefined },
    { id: 'lint/lint_text/16384', gate: true, error: undefined },
  ])
  const report = evaluateReport({
    schemaVersion: 'wake.performance.v1',
    mode: 'pull-request',
    baseSha: 'a'.repeat(40),
    headSha: 'b'.repeat(40),
    enforce: true,
    benchmarks: entries,
  })
  assert.equal(report.failed, false)
})

test('a lint retest runs the shared Criterion filter once for both gated IDs', () => {
  const specs = performanceRunner.keyRetestSpecsForIds([
    'lint/lint_text/16384',
    'lint/lint_text/131072',
  ])
  assert.deepEqual(specs.map(({ filter }) => filter), ['lint/lint_text'])
})

test('report entries retain the measured benchmark definition digest for historical comparison', () => {
  const digest = 'd'.repeat(64)
  const entries = reportEntries(
    new Map(),
    new Map([['parser/parse_module', estimate(100)]]),
    new Set(),
    new Map([['parser/parse_module', digest]]),
  )
  assert.equal(entries[0].definitionSha256, digest)
})

test('required output and diagnostic equivalence fails closed without changing timing thresholds', () => {
  for (const status of ['different', 'unavailable']) {
    const report = evaluateReport({
      schemaVersion: 'wake.performance.v1',
      mode: 'pull-request',
      baseSha: 'a'.repeat(40),
      headSha: 'b'.repeat(40),
      enforce: false,
      requireOutputEquivalence: true,
      outputEquivalence: { status, reason: `${status} probe`, cases: [] },
      benchmarks: [],
    })
    assert.equal(report.blockingEquivalenceError, true)
    assert.equal(report.failed, true)
    assert.match(renderMarkdown(report), /output and diagnostic equivalence.*blocked/i)
  }
  const equivalent = evaluateReport({
    schemaVersion: 'wake.performance.v1',
    mode: 'pull-request',
    baseSha: 'a'.repeat(40),
    headSha: 'b'.repeat(40),
    enforce: false,
    requireOutputEquivalence: true,
    outputEquivalence: { status: 'equivalent', cases: [] },
    benchmarks: [],
  })
  assert.equal(equivalent.failed, false)
})

test('Bundler probe compares complete output and diagnostics by scenario', () => {
  const base = {
    schemaVersion: 'wake.performance-equivalence.v1',
    cases: [
      { id: 'bundle_2k', output: { bundle: 'code', chunks: ['chunk'] }, diagnostics: [] },
      { id: 'missing_dependency', output: { bundle: '' }, diagnostics: [{ code: 'WAKE0301' }] },
    ],
  }
  assert.equal(compareProbeResults(base, structuredClone(base)).status, 'equivalent')
  const changed = structuredClone(base)
  changed.cases[0].output.bundle = 'different code'
  changed.cases[1].diagnostics[0].code = 'WAKE0302'
  const result = compareProbeResults(base, changed)
  assert.equal(result.status, 'different')
  assert.deepEqual(result.cases.map(({ outputEqual, diagnosticsEqual }) =>
    [outputEqual, diagnosticsEqual]), [[false, true], [true, false]])
  assert.equal(compareProbeResults(base, { ...base, cases: [] }).status, 'unavailable')
})
