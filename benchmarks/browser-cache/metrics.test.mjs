import { test } from '@crab-dev/wake/test'
import assert from 'node:assert/strict'
import { assess, cpuTimes, median, paths, summarize } from './metrics.mjs'

test('trace CPU intervals count nested work once and reject missing observations', () => {
  const span = (name, ts, dur, tid = 1) => ({ name, ts, dur, pid: 8, tid, ph: 'X' })
  const cpu = cpuTimes(
    [
      span('V8.ParseProgram', 0, 500),
      span('V8.ParseFunction', 100, 100),
      span('V8.CompileCode', 50, 1000),
      span('V8.CompileCode', 50, 300, 2),
    ],
    2,
  )
  assert.equal(cpu.parse, 0.5)
  assert.equal(cpu.compile, 1.3)
  assert.equal(cpu.execution, 2)
  assert.equal(cpuTimes([], 0).parse, null)
  assert.equal(median([20, 3, 12]), 12)
})
test('budgets are per cell, incomplete or failed paths cannot be averaged away', () => {
  assert.equal(
    Object.values(paths).reduce((n, p) => n + p.weight, 0),
    100,
  )
  const r = {
    transfer: 100,
    requests: 2,
    depth: 2,
    mapping: 100,
    ready: 20,
    parse: 1,
    compile: 1,
    execution: 1,
    dialog: 4,
    excel: 5,
  }
  assert.deepEqual(assess(r, r, 'cold'), [])
  // A missing warm sample must never become zero bytes through arithmetic coercion.
  assert.deepEqual(assess(r, { ...r, transfer: null }, 'warm'), ['transfer'])
  assert.deepEqual(assess({ ...r, transfer: -1 }, r, 'warm'), ['transfer'])
  assert.deepEqual(assess(r, { ...r, transfer: 10000 }, 'warm'), [])
  for (const [key, value] of Object.entries({
    transfer: 10000,
    requests: 15,
    depth: 6,
    mapping: 17000,
    ready: 80,
    parse: null,
    compile: 30,
    execution: 40,
    dialog: 58,
    excel: NaN,
  })) {
    assert.ok(assess(r, { ...r, [key]: value }, 'cold').includes(key), key)
  }
  assert.throws(() => summarize([], [], []), /missing|incomplete/)
})
