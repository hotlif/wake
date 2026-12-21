import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import { summarizeInput, presentation, verifyGpu } from './input.mjs'

const paths = process.argv.slice(2)
assert.equal(paths.length, 2, 'Expected first.json and second.json with opposite start orders')
const [first, second] = paths.map(path => JSON.parse(readFileSync(path, 'utf8')))
assert.deepEqual(first.builds, second.builds)
const scenario = first.scenario ?? 'standard'
assert.equal(scenario, second.scenario ?? 'standard')
const pipeline = scenario === 'frames' ? 'frames' : scenario === 'pipeline'
const gpu = scenario === 'gpu' || !!pipeline
assert.ok(gpu || ['standard', 'chain', 'direct', 'input'].includes(scenario))
assert.deepEqual(Object.keys(first.engines), Object.keys(second.engines))

function median(values) {
  assert.ok(values.length && values.every(Number.isFinite))
  values.sort((a, b) => a - b)
  const i = values.length >> 1
  return Number(((values[i - 1] + values[i]) / 2).toFixed(2))
}

function summarize(samples) {
  const tasks = samples[0].tasks !== null
  assert.ok(samples.every(s => Array.isArray(s.tasks) === tasks && s.elapsed >= s.maxGap && s.maxGap > 0))
  return {
    count: samples.length,
    elapsed: median(samples.map(s => s.elapsed)),
    maxGap: median(samples.map(s => s.maxGap)),
    frames: median(samples.map(s => s.frames)),
    worstGap: Math.max(...samples.map(s => s.maxGap)),
    affected: tasks ? samples.filter(s => s.tasks.length).length : null,
    worstTask: tasks ? Math.max(0, ...samples.flatMap(s => s.tasks)) : null,
  }
}

if (gpu) assert.deepEqual(Object.keys(first.engines), ['chromium'])
const engines = {}
// Older reports only split total and reverse gaps. Do not synthesize a
// handoff for them or combine different measurement boundaries in one pair.
const gapKeys = ['restoreGap', 'handoffGap', 'afterGap']
const splitGaps = Object.values(first.engines).some(engine => engine.samples.some(s => 'handoffGap' in s))
for (const [engine, a] of Object.entries(first.engines)) {
  const b = second.engines[engine]
  assert.equal(a.version, b.version)
  assert.equal(a.samples.length, b.samples.length)
  assert.notEqual(a.samples[0].name, b.samples[0].name)
  const result = engines[engine] = { version: a.version }
  if (gpu) {
    verifyGpu(a.gpu)
    assert.deepEqual(a.gpu, b.gpu)
    result.gpu = a.gpu
  }
  for (const name of ['reference', 'current']) {
    if (scenario === 'input' || gpu) {
      const idle = [], restoring = []
      for (const run of [a, b]) {
        assert.equal(run.samples.length % 4, 0)
        for (let i = 0; i < run.samples.length; i += 2) {
          const pair = run.samples.slice(i, i + 2)
          assert.equal(pair[0].name === run.samples[0].name, i % 8 < 4)
          const sample = pair.find(s => s.name === name)
          assert.equal(sample?.round, i / 2)
          assert.equal(sample.restoring, i % 4 === 2)
          if (gpu) {
            assert.equal(pair[0].delay, pair[1].delay)
            assert.equal('compositor' in sample, scenario === 'frames')
            for (const [key, value] of Object.entries(presentation(sample, sample.events, pipeline))) {
              assert.deepEqual(sample[key], value)
            }
          }
          const group = sample.restoring ? restoring : idle
          group.push(sample)
        }
      }
      result[name] = { idle: summarizeInput(idle), restoring: summarizeInput(restoring) }
      continue
    }
    if (scenario !== 'standard') {
      const samples = []
      for (const run of [a, b]) {
        assert.ok(run.samples.length % 2 === 0)
        for (let i = 0; i < run.samples.length; i += 2) {
          const pair = run.samples.slice(i, i + 2)
          assert.equal(pair[0].round, i / 2)
          assert.equal(pair[1].round, i / 2)
          assert.notEqual(pair[0].name, pair[1].name)
          assert.equal(pair[0].name === run.samples[0].name, i % 4 === 0)
          const sample = pair.find(s => s.name === name)
          assert.ok(sample && sample.restoreCommit >= 0 && sample.reverseCommit >= 0 &&
            sample.reverse >= sample.reverseCommit &&
            sample.reverseGap > 0 && sample.reverseGap <= sample.maxGap &&
            Math.abs(sample.elapsed - sample.restoreCommit - sample.reverse) < 0.001)
          assert.equal(sample.restoreCommit === 0, scenario === 'direct')
          if (splitGaps) {
            assert.ok(gapKeys.every(key => Number.isFinite(sample[key]) && sample[key] >= 0))
            assert.equal(sample.reverseGap, Math.max(sample.handoffGap, sample.afterGap))
            assert.equal(sample.maxGap, Math.max(sample.restoreGap, sample.reverseGap))
            if (scenario === 'direct') assert.equal(sample.restoreGap, 0)
          } else assert.ok(gapKeys.every(key => !(key in sample)))
          if (scenario === 'direct') assert.equal(sample.reverseGap, sample.maxGap)
          samples.push(sample)
        }
      }
      result[name] = { ...summarize(samples), restoreCommit: median(samples.map(s => s.restoreCommit)),
        reverseCommit: median(samples.map(s => s.reverseCommit)), reverse: median(samples.map(s => s.reverse)),
        reverseGap: median(samples.map(s => s.reverseGap)) }
      if (splitGaps) for (const key of gapKeys) result[name][key] = median(samples.map(s => s[key]))
      continue
    }
    const sync = [], batch = []
    for (const run of [a, b]) {
      assert.equal(run.checks[name].final, 0)
      assert.equal(run.checks[name].prefix, 1024)
      const rows = run.samples.filter(s => s.name === name)
      assert.equal(rows.length * 2, run.samples.length)
      for (let round = 0; round < rows.length / 2; round++) {
        const pair = rows.filter(s => s.round === round)
        assert.equal(pair.length, 2)
        assert.notEqual(pair[0].progressive, pair[1].progressive)
        sync.push(pair.find(s => !s.progressive))
        batch.push(pair.find(s => s.progressive))
      }
    }
    result[name] = {
      sync: summarize(sync), batch: summarize(batch),
      pairedGap: median(batch.map((s, i) => s.elapsed - sync[i].elapsed)),
    }
    if (batch[0].restore) {
      result[name].restore = {
        sync: summarize(sync.map(s => s.restore)), batch: summarize(batch.map(s => s.restore)),
        clonedRoots: [a, b].map(run => run.checks[name].restore.roots),
      }
    }
  }
}
console.log(JSON.stringify({ builds: first.builds, scenario, engines }, null, 2))
