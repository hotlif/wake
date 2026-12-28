import assert from 'node:assert/strict'

function step(title, reads, writes) {
  return { dom: '<span title="' + title + '"></span>', retained: true, reads, writes }
}

// An independent oracle also catches a regression shared by all current modes.
const expected = {
  steps: [step('a', 1, 0), step('b', 2, 1), step('c', 3, 2), step('c', 3, 2)],
  phases: ['layout a', 'before a', 'layout b', 'before b', 'layout c'],
  writes: ['b', 'c'],
  released: true,
}

// Only the archived 0.6.0 getter replay may hit the measured spread loop.
// In particular, a timeout, a different error or a failed bind is not allowed.
const measuredLoop = {
  steps: [step('a', 1, 0), step('b', 51, 1)],
  phases: ['layout a', 'before a'],
  writes: ['b'],
  error: 'getter read limit',
}

export function checkTrace(mode, actual) {
  assert.deepEqual(actual, {
    defaults: {
      initial: 'first', id: 'row', updated: 'second', retained: true,
      enumerations: mode === 'production' ? 0 : 2,
    },
    layered: {
      initial: 'first', id: 'save', updated: 'second', retained: true,
      clicked: 'clicked', kind: 'save', aria: 'Save',
      enumerations: mode === 'production' ? 0 : 6,
    },
    bind: expected,
    getter: mode === '0.6.0' ? measuredLoop : expected,
  })
}
