import assert from 'node:assert/strict'
import { test } from 'node:test'
import { scaleSchedule, checkRows, scaleTables } from './scale-cases.mjs'

test('each framework uses both sizes in both orders at every position', () => {
  const schedule = [...scaleSchedule()]
  assert.equal(schedule.length, 14 * 7 * 2)
  for (let i = 0; i < schedule.length; i += 2) {
    const [left, right] = schedule.slice(i, i + 2)
    assert.equal(left.framework, right.framework)
    assert.equal(left.round, right.round)
    assert.deepEqual([left.size, right.size].sort((a, b) => a - b), [1000, 10000])
  }
  for (let position = 0; position < 7; position++) {
    const first = schedule.filter((_, i) => i % 14 === 2 * position)
    assert.equal(new Set(first.map(item => item.framework + '/' + item.size)).size, 14)
  }
})

test('size tables compare complete series and preserve ties after rounding samples', () => {
  const trials = [...scaleSchedule()].map(trial => ({
    ...trial,
    samples: ['create', 'replace', 'update', 'swap', 'clear'].map(name => ({
      name, total: trial.size / 100 + trial.round + (trial.round % 2 ? 0.13 : 0.2),
    })),
  }))
  const result = scaleTables(trials)
  assert.equal(result.match(/\*\*17\.65\*\*/g).length, 35)
  assert.equal(result.match(/\*\*107\.65\*\*/g).length, 35)
  assert.throws(() => scaleTables(trials.slice(1)))
  assert.throws(() => scaleTables(trials.toReversed()))
  trials[0].samples.pop()
  assert.throws(() => scaleTables(trials))
})

test('the larger workload validates the last updated label and the original swap endpoints', () => {
  const size = 10000
  const row = id => ({ cells: [{ textContent: String(id) }, { textContent: 'item ' + id }] })
  const rows = Array.from({ length: size }, (_, i) => row(i + 1))
  const created = checkRows(rows, 'create', size, 0)
  assert.throws(() => checkRows(rows, 'replace', size, size, created))
  const replacement = rows.map((_, i) => row(i + size + 1))
  const replaced = checkRows(replacement, 'replace', size, size, created)
  for (let i = 0; i < size - 10; i += 10) replacement[i].cells[1].textContent += ' !!!'
  assert.throws(() => checkRows(replacement, 'update', size, size, replaced))
  replacement[size - 10].cells[1].textContent += ' !!!'
  const updated = checkRows(replacement, 'update', size, size, replaced)
  const swapped = replacement.slice()
  ;[swapped[1], swapped[998]] = [swapped[998], swapped[1]]
  checkRows(swapped, 'swap', size, size, updated)
  swapped[998] = row(size + 2)
  assert.throws(() => checkRows(swapped, 'swap', size, size, updated))
  assert.throws(() => checkRows(swapped, 'clear', size, size, updated))
  checkRows([], 'clear', size, size, updated)
})
