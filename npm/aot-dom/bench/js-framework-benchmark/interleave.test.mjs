import assert from 'node:assert/strict'
import { test } from 'node:test'
import { blocks } from './interleave.mjs'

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
