import assert from 'node:assert/strict'
import { test } from 'node:test'
import { plan, affected } from './plan.mjs'

const select = (...paths) => plan(paths).jobs
test('prose, site content and mixed edits have distinct costs', () => {
  assert.deepEqual(select('README.md'), ['content'])
  assert.deepEqual(select('engineering/TESTING.md'), ['content'])
  assert.deepEqual(select('docs/app/live-reload.mdx'), ['docs', 'js'])
  const mixed = select('docs/index.mdx', 'crates/wake_ecma_parser/src/tests.rs')
  for (const job of ['docs', 'js', 'rust', 'syntax']) assert.ok(mixed.includes(job))
  assert.ok(!mixed.includes('performance'))
})
test('unknown, deleted, policy and incomplete inputs fail closed', () => {
  for (const path of ['.github/workflows/ci.yml', 'new/thing', 'Cargo.lock', 'npm/css/package.json',
    'crates/removed/src/lib.rs', 'scripts/ci/plan.mjs', 'engineering/manifests/test-runtime-sources.json']) {
    assert.ok(select(path).includes('performance'), path)
  }
  assert.ok(select().includes('performance'))
  assert.ok(plan(['README.md'], { full: true }).jobs.includes('performance'))
})
test('reverse dependency closure is transitive and cycle safe', () => {
  const graph = new Map([['a', ['b']], ['b', ['c']], ['c', ['b']], ['d', []]])
  assert.deepEqual([...affected(graph, ['c'])].sort(), ['a', 'b', 'c'])
})
test('workspace tests preserve Windows host separation and skip unrelated crates', () => {
  const result = plan(['crates/wake_ecma_vm/tests/usage.rs'])
  assert.equal(result.tests.include.length, 2)
  assert.ok(result.tests.include[1].v8)
  assert.ok(result.tests.include.every(t => t.packages === '-p wake_ecma_vm'))
  const full = plan([]).tests.include
  assert.equal(full.length, 3)
  assert.match(full[1].packages, /--exclude wake_test_host/)
})
test('package and browser checks always have their producers', () => {
  for (const path of ['npm/aot-dom/src/dom.ts', 'npm/css/src/index.ts', 'crates/wake_bundler/src/lib.rs']) {
    const jobs = select(path)
    for (const name of ['js', 'wasm', 'browser']) assert.ok(jobs.includes(name), path + name)
  }
  const dom = plan(['npm/aot-dom/src/dom.ts'])
  assert.ok(dom.packages.includes('@crab-dev/wake'))
  assert.ok(!dom.jobs.includes('performance'))
  assert.ok(select('crates/wake_bundler/src/lib.rs').includes('performance'))
})

test('isolated checker changes build the native binding without scheduling benchmarks', () => {
  const jobs = select('scripts/conformance/check-typescript-checker.mjs')
  for (const name of ['js', 'native', 'wasm']) assert.ok(jobs.includes(name))
  assert.ok(!jobs.includes('performance'))
})

test('an API change includes its real downstream consumers', () => {
  const result = plan(['crates/wake_css_language/src/lib.rs'])
  assert.match(result.tests.include[0].packages, /-p wake_css_lsp/)
  assert.ok(!result.jobs.includes('performance'))
  assert.ok(select('npm/aot-dom/src/dom.ts', 'Cargo.lock').includes('full'))
})

test('every scheduling decision retains all producer jobs', () => {
  for (const file of ['npm/wake-lint-sdk/test/check.mjs', 'npm/css/src/index.ts',
    'npm/wake-polyfill/modules/es.math.sum-precise.js', 'engineering/decisions/README.md',
    'crates/wake_ecma_vm/src/lib.rs', 'crates/wake_test/tests/api.rs', 'scripts/ci/plan.mjs']) {
    const jobs = select(file)
    for (const job of ['native', 'browser', 'rust', 'lint', 'docs', 'architecture', 'types', 'css']) {
      if (jobs.includes(job)) assert.ok(jobs.includes('js'), file)
    }
    if (jobs.includes('browser') || jobs.includes('native')) assert.ok(jobs.includes('wasm'))
    if (jobs.includes('performance')) assert.ok(jobs.includes('native'))
  }
})

test('DOM tests use the Linux test host unless native packaging already runs the suite', () => {
  const file = 'npm/aot-dom/test/spread-commit.test.mjs'
  assert.deepEqual(select(file), ['css', 'dom-tests', 'js'])
  assert.ok(!select(file, 'npm/aot-dom/types/index.d.ts').includes('dom-tests'))
})

test('pure JS implementations reuse the test host, public declaration changes also verify native consumers', () => {
  for (const folder of ['aot-dom', 'css']) {
    const runtime = select('npm/' + folder + '/src/index.ts')
    assert.ok(runtime.includes('runtime'))
    assert.ok(!runtime.includes('native'))
    assert.ok(select('npm/' + folder + '/types/index.d.ts').includes('native'))
  }
})

test('syntax tooling and ignored browser fixtures keep their dedicated checks', () => {
  assert.ok(select('tools/wake_conformance/src/lib.rs').includes('syntax'))
  assert.ok(select('crates/wake_test/tests/aot_dom_conformance.rs').includes('browser'))
})

test('only isolated checker edits use a single native platform', () => {
  const checker = 'scripts/conformance/check-typescript-checker.mjs'
  assert.deepEqual(plan([checker]).native.include.map(row => row.platform), ['linux-x64-gnu'])
  for (const other of ['Cargo.lock', 'npm/aot-dom/test/spread.test.mjs', 'crates/wake_cli/src/main.rs']) {
    assert.equal(plan([checker, other]).native.include.length, 2)
  }
})

test('platform and memory model changes retain their dedicated checks', () => {
  assert.equal(plan(['crates/wake_css_language/src/tests.rs']).tests.include.length, 1)
  assert.equal(plan(['crates/wake_css_language/tests/windows.rs']).tests.include.length, 2)
  assert.ok(select('crates/wake_dataflow_engine/tests/loom_single_flight.rs').includes('loom'))
  assert.ok(select('crates/wake_ecma_ast/src/lib.rs').includes('miri'))
  assert.ok(!select('crates/wake_bundler/src/lib.rs').includes('loom'))
  assert.ok(select('Cargo.lock').includes('loom'))
})

test('a benchmark change owns the performance unit tests even in a mixed PR', () => {
  const jobs = select('crates/wake_css_language/benches/styles.rs', 'scripts/performance/summary.test.mjs')
  assert.ok(jobs.includes('bench'))
  assert.ok(!jobs.includes('perf-tests'))
})
