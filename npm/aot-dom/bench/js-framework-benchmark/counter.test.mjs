import assert from 'node:assert/strict'
import { test } from '@crab-dev/wake/test'
import { checkSnapshotWork, installDOMCounter } from './counter.mjs'

test('a sparse update must keep all rows and touch only the changed labels', () => {
  const entry = {
    case: '03_update10th1k_x16',
    dom: {
      rows: { before: 1000, after: 1000, retained: 1000 },
      calls: { data: 100 },
      connected: { rowsInserted: 0, rowsRemoved: 0, rowsMoved: 0 },
      connectedCalls: { inserted: 0 },
      mutations: { addedRows: 0, removedRows: 0, movedRows: 0, characterData: 100, attributes: 0 },
    },
    runtime: {
      'dom.bindSnapshot': 0, 'dom.refreshSnapshot': 100, 'dom.releaseSnapshots': 0,
      'dom.releaseRow': 0, 'scope.release': 0, 'dom.reconcile': 0, 'dom.moveBefore': 0,
    },
  }
  checkSnapshotWork(entry)
  entry.dom.rows.retained--
  assert.throws(() => checkSnapshotWork(entry), /retained/)
  entry.dom.rows.retained++
  entry.dom.mutations.characterData--
  assert.throws(() => checkSnapshotWork(entry), /characterData/)
  entry.dom.mutations.characterData++
  entry.runtime['dom.refreshSnapshot']++
  assert.throws(() => checkSnapshotWork(entry), /refreshSnapshot/)
  entry.runtime['dom.refreshSnapshot']--
  entry.dom.calls.data++
  assert.throws(() => checkSnapshotWork(entry), /data/)
  entry.dom.calls.data--
  entry.runtime['dom.writeCellText'] = 100
  entry.runtime['dom.jsxTemplate'] = 0
  entry.runtime['reactivity.unlink'] = 0
  entry.runtime['dom.refreshSnapshot'] = 0
  entry.runtime['scope.refresh'] = 0
  checkSnapshotWork(entry)
  entry.runtime['scope.refresh']++
  assert.throws(() => checkSnapshotWork(entry), /scope.refresh/)
  entry.runtime['scope.refresh']--
  entry.runtime['dom.jsxTemplate']++
  assert.throws(() => checkSnapshotWork(entry), /jsxTemplate/)
})

test('one certified swap must move the pair without scanning for another edit', () => {
  const entry = {
    case: '05_swap1k',
    dom: {
      rows: { before: 1000, after: 1000, retained: 1000 },
      calls: { moveBefore: 2 },
      connected: { rowsInserted: 0, rowsRemoved: 0, rowsMoved: 2 },
      connectedCalls: { inserted: 0 },
      mutations: { addedRows: 2, removedRows: 2, movedRows: 2, characterData: 0, attributes: 0 },
    },
    runtime: {
      'dom.bindSnapshot': 0, 'dom.refreshSnapshot': 0, 'dom.releaseSnapshots': 0,
      'dom.releaseRow': 0, 'scope.release': 0, 'dom.reconcile': 0, 'dom.moveBefore': 2,
      'dom.moveRecords': 1, 'dom.swapRecords': 0,
      'reactivity.evaluate': 1,
    },
  }
  checkSnapshotWork(entry)
  entry.runtime['dom.swapRecords']++
  assert.throws(() => checkSnapshotWork(entry), /swapRecords/)
  entry.runtime['dom.swapRecords']--
  entry.runtime['dom.moveRecords']--
  assert.throws(() => checkSnapshotWork(entry), /moveRecords/)
  entry.runtime['dom.moveRecords']++
  entry.runtime['reactivity.evaluate']++
  assert.throws(() => checkSnapshotWork(entry), /reactivity.evaluate/)
})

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

test('counts a variadic insertion of row groups before a list boundary', () => {
  const body = document.body.appendChild(document.createElement('tbody'))
  const marker = body.appendChild(document.createTextNode(''))
  const rows = document.createDocumentFragment()
  rows.append(document.createElement('tr'), document.createElement('tr'))
  const stop = installDOMCounter(body)
  try {
    marker.before(rows, document.createElement('tr'))
    const { calls, connected, connectedCalls, mutations } = stop()
    assert.equal(calls.before, 1)
    assert.equal(connectedCalls.inserted, 1)
    assert.equal(connectedCalls.fragments, 1)
    assert.equal(connected.rowsInserted, 3)
    assert.equal(mutations.addedRows, 3)
  } finally {
    stop()
    body.remove()
  }
})

test('counts a bulk detach and distinguishes the retained list boundary from removed rows', () => {
  const table = document.body.appendChild(document.createElement('table'))
  const body = table.appendChild(document.createElement('tbody'))
  body.append(document.createElement('tr'), document.createElement('tr'))
  const marker = body.appendChild(document.createTextNode(''))
  const stop = installDOMCounter(table)
  try {
    body.replaceChildren(marker)
    const { connected, calls, mutations } = stop()
    assert.equal(calls.replaceChildren, 1)
    assert.equal(connected.rowsRemoved, 2)
    assert.equal(connected.removed, 2)
    assert.equal(connected.moved, 1)
    assert.equal(mutations.removedRows, 2)
  } finally {
    stop()
    table.remove()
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
