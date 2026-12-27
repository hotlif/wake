import assert from 'node:assert/strict'
import test from 'node:test'
import { renderProfile } from './stage-profile.mjs'

test('CPU flame graph adds exclusive samples to every parent and isolates cases', () => {
  const svg = renderProfile('folded cold 1 scan 1000000\nfolded cold 1 scan;parse 2000000\nfolded bulk 1 emit 9999999', 'cold')
  assert.match(svg, /scan · 3.000 ms/)
  assert.match(svg, /parse · 2.000 ms/)
  assert.doesNotMatch(svg, /emit/)
  assert.throws(() => renderProfile('', 'cold'), /no samples/)
})
