import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'

// Compare modes of one bundle or the same batch policy across two builds. Cold diagnostics,
// mismatched browsers and repeated runs in the same order skew the result.
const paths = process.argv.slice(2)
assert.equal(paths.length, 2, 'Expected paired.json and reversed.json')
const reports = paths.map(path => JSON.parse(readFileSync(path, 'utf8')))
const [first, second] = reports
assert.notEqual(first.samples[0].name, second.samples[0].name, 'Repeat with REVERSE=1')
for (const report of reports) {
  assert.ok(report.stress && report.batch > 0)
  assert.equal(report.samples.length, 12, 'Expected six warmed pairs')
  assert.equal(report.browser, first.browser)
  assert.equal(report.batch, first.batch)
  assert.equal(report.clearBatch, first.clearBatch)
  assert.equal(report.both, first.both)
  assert.deepEqual(report.builds.reference, first.builds.reference)
  assert.deepEqual(report.builds.current, first.both ? first.builds.current : first.builds.reference)
  if (first.both) {
    assert.deepEqual(report.interaction.reference.hits, report.interaction.current.hits)
  }
  for (const [index, sample] of report.samples.entries()) {
    assert.equal(sample.round, index >> 1)
    assert.equal(sample.mounted, 10000)
    assert.equal(sample.name === report.samples[0].name, index % 4 === 0 || index % 4 === 3)
  }
}

function median(values) {
  assert.ok(values.every(Number.isFinite))
  values.sort((a, b) => a - b)
  const i = values.length >> 1
  return Number(((values[i - 1] + values[i]) / 2).toFixed(2))
}

function summarize(name) {
  const samples = reports.flatMap(report => report.samples.filter(s => s.name === name))
  assert.equal(samples.length, 12)
  const actions = {}
  for (const action of ['create', 'select', 'filter', 'restore', 'reverse', 'clear']) {
    const times = samples.map(s => s.times[action])
    const peaks = samples.map(({ tasks }, i) => {
      const { start, frame } = times[i]
      const overlapping = tasks.filter(t => t.startTime < start + frame && t.startTime + t.duration > start)
      return Math.max(0, ...overlapping.map(t => t.duration))
    })
    actions[action] = {
      frame: median(times.map(t => t.frame)),
      maxGap: median(times.map(t => t.maxGap)),
      affected: peaks.filter(Boolean).length,
      worstTask: Math.max(...peaks),
      longestTask: median(peaks),
    }
  }
  const sum = (tasks, threshold) => tasks.reduce((total, t) => total + Math.max(0, t.duration - threshold), 0)
  return {
    count: median(samples.map(s => s.tasks.length)),
    longest: median(samples.map(s => Math.max(0, ...s.tasks.map(t => t.duration)))),
    total: median(samples.map(s => sum(s.tasks, 0))),
    above50ms: median(samples.map(s => sum(s.tasks, 50))),
    actions,
  }
}

console.log(JSON.stringify({
  browser: first.browser, sha256: first.builds.current.sha256,
  referenceSha256: first.builds.reference.sha256, both: first.both,
  batch: first.batch, clearBatch: first.clearBatch || first.batch,
  reference: summarize('reference'), current: summarize('current'),
}, null, 2))
