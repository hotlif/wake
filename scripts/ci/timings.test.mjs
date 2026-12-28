import assert from 'node:assert/strict'
import test from 'node:test'
import { summarize } from './timings.mjs'

test('parallel jobs add runner seconds without extending wall time, skipped jobs cost zero', () => {
  const at = second => new Date(second * 1000).toISOString()
  const job = (name, start, end) => ({ name, started_at: at(start), completed_at: at(end), conclusion: 'success' })
  const run = { id: 21, name: 'CI', created_at: at(0), run_started_at: at(1), updated_at: at(32), run_attempt: 1 }
  const row = summarize(run, [job('build', 3, 23), job('test', 10, 30), { conclusion: 'skipped' }])
  assert.equal(row.runnerSeconds, 40)
  assert.equal(row.elapsedSeconds, 32)
  assert.equal(row.firstJobDelaySeconds, 3)
  assert.equal(row.jobs, 2)
  assert.equal(row.lastJob, 'test')
})

test('a rerun excludes the original queue and previously completed jobs', () => {
  const at = second => new Date(second * 1000).toISOString()
  const run = { created_at: at(0), run_started_at: at(100), updated_at: at(112), run_attempt: 2 }
  const row = summarize(run, [
    { started_at: at(4), completed_at: at(25) },
    { started_at: at(104), completed_at: at(111) },
  ])
  assert.equal(row.elapsedSeconds, 12)
  assert.equal(row.runnerSeconds, 7)
  assert.equal(row.firstJobDelaySeconds, 4)
})
