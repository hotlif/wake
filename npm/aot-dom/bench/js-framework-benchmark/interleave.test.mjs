import assert from 'node:assert/strict'
import { test } from 'node:test'
import { blocks } from './interleave.mjs'
import { comparisonEntries, frameworkVersion } from './bundle.mjs'

test('Vue and Vapor report separate upstream versions, including prereleases', () => {
  assert.equal(frameworkVersion('vue', 'vue-v3.5.39-keyed'), '3.5.39')
  assert.equal(frameworkVersion('vue-vapor', 'vue-vapor-v3.6.0-rc.5-keyed'), '3.6.0-rc.5')
  assert.throws(() => frameworkVersion('vue', 'vue-vapor-v3.6.0-rc.5-keyed'))
  assert.throws(() => frameworkVersion('vue-vapor', 'vue-vapor-v3.6.0-rc.5-non-keyed'))
})

test('the fourteen homepage rounds put every implementation in every position twice', () => {
  const names = Object.keys(comparisonEntries)
  assert.deepEqual(names, ['aot-dom', 'react-hooks', 'vue', 'vue-vapor', 'angular-cf-signals-nozone', 'svelte', 'solid'])
  const rounds = [...blocks(names, 14, 1)]
  assert.equal(rounds.length, 14)
  for (const [index, round] of rounds.entries()) {
    assert.equal(round.size, 1)
    assert.deepEqual([...round.order].sort(), [...names].sort())
    if (index % 2) assert.deepEqual(round.order, [...rounds[index - 1].order].reverse())
  }
  for (const name of names) {
    const positions = rounds.map(round => round.order.indexOf(name)).sort()
    assert.deepEqual(positions, [0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6])
  }
})

test('alternates head-to-head order and keeps the requested sample count', () => {
  assert.deepEqual([...blocks(['AOT', 'React'], 7, 2)], [
    { order: ['AOT', 'React'], size: 2 },
    { order: ['React', 'AOT'], size: 2 },
    { order: ['AOT', 'React'], size: 2 },
    { order: ['React', 'AOT'], size: 1 },
  ])
})

test('rotates through both directions from each starting position with a baseline', () => {
  assert.deepEqual([...blocks(['AOT', 'React', 'baseline'], 6, 1)].map(block => block.order), [
    ['AOT', 'React', 'baseline'], ['baseline', 'React', 'AOT'],
    ['React', 'baseline', 'AOT'], ['AOT', 'baseline', 'React'],
    ['baseline', 'AOT', 'React'], ['React', 'AOT', 'baseline'],
  ])
})
