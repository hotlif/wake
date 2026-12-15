import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import { pathToFileURL } from 'node:url'
import { firstBuildSummary, options } from './benchmark.mjs'

const read = file => JSON.parse(readFileSync(file, 'utf8'))

// Recompute from the paired measurements. A summary cannot establish
// which tool ran first or whether a warmup was accidentally counted.
export function firstGoal(reports) {
  assert.equal(reports.length, 5, 'expected five six-pair reports')
  const reference = reports[0]
  // Archived first-build comparisons can still be checked against their own oracle.
  const expected = read(new URL(reference.input.graph.reachable === 50_000
    ? './archive/50k/expected/project.json' : '../../fixtures/2k-modules/expected/project.json', import.meta.url))
  assert.deepEqual(reference.input.source, expected.source, 'unexpected Northstar sources')
  assert.deepEqual(reference.input.graph, expected.graph, 'unexpected Northstar dependency graph')
  const dates = new Set()
  const directories = new Set()
  const fresh = reference.config.fresh === true
  const expectedConfig = options(['--suite', 'first', ...(fresh ? ['--fresh'] : [])])
  const groups = reports.map(({ input, metadata, config, samples }) => {
    assert.deepEqual(config, expectedConfig)
    assert.deepEqual(input, reference.input, 'different Northstar inputs')
    const time = Date.parse(metadata.date)
    assert.ok(Number.isFinite(time) && !dates.has(time), 'invalid or duplicate measurement')
    dates.add(time)
    for (const key of ['platform', 'os', 'arch', 'cpu', 'logicalCpus', 'ramBytes', 'node', 'lockSha256']) {
      assert.ok(metadata[key], 'missing ' + key)
      assert.equal(metadata[key], reference.metadata[key], 'different ' + key)
    }
    for (const key of ['nodeOptions', 'bundleSideEffects']) {
      assert.deepEqual(metadata[key], reference.metadata[key], 'different ' + key)
    }
    for (const key of ['wakeSha256', 'bunSha256']) {
      assert.match(metadata.versions[key], /^[a-f0-9]{64}$/)
      assert.equal(metadata.versions[key], reference.metadata.versions[key], 'different ' + key)
    }
    const { ratios, ...stats } = firstBuildSummary(samples, config, directories)
    for (const [i, sample] of samples.entries()) {
      const previous = reference.samples[i].cold
      assert.equal(sample.cold.sha256, previous.sha256, 'different output')
      assert.equal(sample.cold.cacheSha256, previous.cacheSha256, 'different cache')
    }
    return { date: metadata.date, ...stats, headroom: stats.ratio <= 0.9, ratios }
  })
  const ratios = groups.flatMap(group => group.ratios).sort((a, b) => a - b)
  const wins = ratios.filter(r => r < 1).length
  const twentieth = ratios[19]
  const met = twentieth < 1 && groups.every(group => group.wakeMs < group.bunMs)
  return { fresh, groups, wins, twentieth, met }
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  const result = firstGoal(process.argv.slice(2).map(read))
  console.log(JSON.stringify(result, null, 2))
  if (!result.met) process.exitCode = 1
}
