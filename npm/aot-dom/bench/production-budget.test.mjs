import assert from 'node:assert/strict'
import { test } from 'node:test'
import { checkProduction } from './production-budget.mjs'

const budget = { native: { explicit: [100, 50, 140, 80], html: [200, 90, 250, 125] } }

function fixture() {
  return Object.entries(budget.native).map(([mode, [raw, gzip, total, compressed]]) => ({
    mode, name: 'native', markers: [],
    js: { files: 1, raw, gzip },
    initial: { files: 2, raw: total, gzip: compressed },
  }))
}

test('both entry modes accept their own limits exactly', () => {
  checkProduction(fixture(), budget)
})

test('a missing or repeated case cannot be hidden by another entry mode', () => {
  const [explicit, html] = fixture()
  assert.throws(() => checkProduction([explicit], budget), /Missing.*html native/)
  assert.throws(() => checkProduction([explicit, explicit, html], budget), /Duplicate.*explicit native/)
  assert.throws(() => checkProduction([explicit, html, { ...html, name: 'extra' }], budget), /Unexpected.*html extra/)
})

for (const group of ['js', 'initial']) {
  for (const metric of ['raw', 'gzip', 'files']) {
    test(`a single excess ${group}.${metric} fails with the exact entry and metric`, () => {
      const cases = fixture()
      cases[0][group][metric]++
      assert.throws(() => checkProduction(cases, budget), new RegExp(`explicit native.*${group}\\.${metric}`))
    })
  }
}

test('incomplete measurements fail closed', () => {
  const cases = fixture()
  delete cases[1].initial.gzip
  assert.throws(() => checkProduction(cases, budget), /html native.*initial\.gzip/)
})

test('a computed counter cannot retain the list renderer even under its byte limits', () => {
  const cases = fixture().map(row => ({ ...row, name: 'computed', markers: ['microtask', 'keyed'] }))
  assert.throws(() => checkProduction(cases, { computed: budget.native }), /explicit computed.*keyed/)
})

test('explicit cells do not retain keyed reconciliation', () => {
  const cases = fixture().map(row => ({ ...row, name: 'cell', markers: ['microtask', 'keyed'] }))
  assert.throws(() => checkProduction(cases, { cell: budget.native }), /explicit cell.*keyed/)
})

test('an entry without measurement hooks excludes the measurement phase', () => {
  const cases = fixture().map(row => ({ ...row, name: 'input', markers: ['composition', 'measurements'] }))
  assert.throws(() => checkProduction(cases, { input: budget.native }), /explicit input.*measurements/)
})

test('ordinary cell entries may queue microtasks but must exclude progressive lists', () => {
  const cases = fixture().map(row => ({ ...row, name: 'cell', markers: ['microtask'] }))
  checkProduction(cases, { cell: budget.native })
  cases[0].markers.push('progressive')
  assert.throws(() => checkProduction(cases, { cell: budget.native }), /explicit cell.*progressive/)
})

test('controlled input keeps composition without loading lists or select handling', () => {
  const limits = { input: budget.native }
  const input = markers => fixture().map(row => ({ ...row, name: 'input', markers }))
  checkProduction(input(['composition']), limits)
  assert.throws(() => checkProduction(input([]), limits), /Missing form/)
  for (const marker of ['rowProxy', 'keyed', 'properties', 'selection']) {
    assert.throws(() => checkProduction(input(['composition', marker]), limits), /explicit input/)
  }
})

test('development scheduler diagnostics must not survive production bundling', () => {
  const limits = { cell: budget.native }
  const cases = fixture().map(row => ({ ...row, name: 'cell', markers: ['diagnostics'] }))
  assert.throws(() => checkProduction(cases, limits), /Unexpected helpers in explicit cell/)
})

test('layered spreads keep static and interactive entry points lightweight', () => {
  for (const name of ['layered', 'layeredCounter']) {
    const markers = name === 'layered' ? [] : ['microtask']
    const cases = fixture().map(row => ({ ...row, name, markers }))
    checkProduction(cases, { [name]: budget.native })
    markers.push('hooks')
    assert.throws(() => checkProduction(cases, { [name]: budget.native }), new RegExp('explicit ' + name))
  }
})

test('scalar plans keep the microtask scheduler without general component hooks', () => {
  for (const name of ['fixedInputs', 'switchingInputs', 'mixedInputs']) {
    const cases = fixture().map(row => ({ ...row, name, markers: ['microtask'] }))
    const limits = { [name]: budget.native }
    checkProduction(cases, limits)
    for (const markers of [[], ['microtask', 'hooks']]) {
      cases[1].markers = markers
      assert.throws(() => checkProduction(cases, limits), new RegExp('html ' + name))
    }
  }
})

test('the repeated card entry uses only the flat template renderer', () => {
  const limits = { templateCards: budget.native }
  const cases = fixture().map(row => ({ ...row, name: 'templateCards', markers: ['microtask', 'domTemplate'] }))
  checkProduction(cases, limits)
  for (const retained of [[], ['domTemplate', 'jsxObjects'], ['domTemplate', 'enumerate']]) {
    cases[0].markers = ['microtask', ...retained]
    assert.throws(() => checkProduction(cases, limits), /Expected a closed DOM template/)
  }
})

test('delivery overhead and application size have independent ceilings', () => {
  const cases = fixture()
  const item = cases[0]
  item.application = structuredClone({ js: item.js, initial: item.initial })
  item.js.raw += 1024
  item.initial.gzip += 2048
  checkProduction(cases, budget)
  item.initial.gzip++
  assert.throws(() => checkProduction(cases, budget), /delivered initial.gzip/)
  item.initial.gzip--
  item.application.js.raw++
  assert.throws(() => checkProduction(cases, budget), /explicit native js.raw/)
})
