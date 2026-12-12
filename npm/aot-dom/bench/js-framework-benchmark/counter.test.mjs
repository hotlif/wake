import assert from 'node:assert/strict'
import { test } from '@crab-dev/wake/test'
import { installDOMCounter } from './counter.mjs'

test('counts connected inserts, moves, removals and no-op attribute calls separately', () => {
  const table = document.body.appendChild(document.createElement('table'))
  const body = table.appendChild(document.createElement('tbody'))
  const first = body.appendChild(document.createElement('tr'))
  const second = body.appendChild(document.createElement('tr'))
  first.appendChild(document.createElement('td'))
  const originalInsert = Node.prototype.insertBefore
  const stop = installDOMCounter(table)
  try {
    const row = document.createElement('tr')
    const cell = row.appendChild(document.createElement('td'))
    body.insertBefore(row, first)
    body.insertBefore(second, row)
    first.remove()
    cell.removeAttribute('title')
    cell.setAttribute('title', 'new')
    const result = stop()
    assert.deepEqual(result.connected, {
      inserted: 1, moved: 1, removed: 1, rowsInserted: 1, rowsMoved: 1, rowsRemoved: 1,
    })
    assert.deepEqual(result.attributes, { sets: 1, removals: 1, missingRemovals: 1 })
    assert.equal(result.calls.appendChild, 1)
    assert.equal(result.mutations.addedRows, 2)
    assert.equal(result.mutations.removedRows, 2)
    assert.equal(result.mutations.movedRows, 1)
    assert.equal(Node.prototype.insertBefore, originalInsert)
  } finally {
    stop()
    table.remove()
  }
})

test('distinguishes one fragment insertion call from the number of connected nodes', () => {
  const root = document.body.appendChild(document.createElement('div'))
  const stop = installDOMCounter(root)
  try {
    const fragment = document.createDocumentFragment()
    fragment.append(document.createElement('span'), document.createElement('span'))
    root.insertBefore(fragment, null)
    const counts = stop()
    assert.equal(counts.calls.append, 1)
    assert.equal(counts.connected.inserted, 2)
    assert.equal(counts.connectedCalls.inserted, 1)
    assert.equal(counts.connectedCalls.fragments, 1)
  } finally {
    stop()
    root.remove()
  }
})

test('counts a shallow template clone independently from createElement', () => {
  const root = document.body.appendChild(document.createElement('div'))
  const stop = installDOMCounter(root)
  try {
    const template = document.createElement('span')
    root.appendChild(template.cloneNode(false))
    const counts = stop()
    assert.equal(counts.created.elements, 1)
    assert.equal(counts.calls.cloneNode, 1)
  } finally {
    stop()
    root.remove()
  }
})
