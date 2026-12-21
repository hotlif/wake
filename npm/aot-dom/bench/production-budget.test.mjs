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
