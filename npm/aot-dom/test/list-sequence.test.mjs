import assert from 'node:assert/strict'
import { test } from '@crab-dev/wake/test'
import { flushSync, keyed, mount, useCell, useEffect } from '../dist/index.mjs'
import { jsx } from '../dist/jsx-runtime.mjs'

// Force each transition at least once, then vary their order and positions.
// Keep previous snapshots immutable so retained rows can share item references.
function* snapshots(seed) {
  function pick(limit) {
    seed = seed * 16807 % 2147483647
    return seed % limit
  }
  const a = { id: 1, label: 'a' }
  const b = { id: 2, label: 'b' }
  const edited = { ...a, label: 'edited' }
  yield [a]
  yield [a, b]
  yield [b, a]
  yield [b, edited]
  yield [edited]
  yield []
  let rows = [b, a]
  yield rows
  for (let step = 0; step < 64; step++) {
    const next = rows.slice()
    const index = pick(rows.length || 1)
    const op = pick(10)
    if (!rows.length || op < 3) {
      next.splice(pick(rows.length + 1), 0, { id: step + 3, label: 'new' + step })
    } else if (op < 5) {
      next.splice(index, 1)
    } else if (op < 7) {
      next[index] = { ...rows[index], label: 'edit' + step }
    } else if (op < 9) {
      next.splice(index, 1)
      next.splice(pick(rows.length), 0, rows[index])
    } else {
      next.length = 0
    }
    rows = next
    yield rows
  }
}

async function replay(seed, mode, sync) {
  const root = document.createElement('main')
  const active = new Set()
  let write, step = 0, mounts = 0, expectedMounts = 0
  function Row(props) {
    const id = props.id
    useEffect(() => {
      assert.ok(!active.has(id), 'duplicate mount ' + id)
      mounts++
      active.add(id)
      return () => { assert.ok(active.delete(id), 'duplicate cleanup ' + id) }
    }, [])
    return jsx('input', { id: String(id), get title() { return props.label } })
  }
  function App() {
    const [read, set] = useCell([])
    write = set
    if (mode === 'keyed') return keyed(read, {
      key: row => row.id,
      render: row => jsx(Row, row),
    })
    return () => read().map(row => jsx(Row, row, row.id))
  }
  const stop = mount(root, jsx(App, {}))
  let previous = new Map()
  try {
    for (const rows of snapshots(seed)) {
      step++
      const update = () => {
        // The temporary empty list must never dispose a retained row.
        write([])
        write(rows)
      }
      if (sync) flushSync(update)
      else {
        update()
        await Promise.resolve()
      }
      const nodes = [...root.children]
      assert.deepEqual(nodes.map(node => [node.id, node.title]),
        rows.map(row => [String(row.id), row.label]))
      assert.equal(active.size, rows.length)
      const current = new Map()
      for (const [index, { id }] of rows.entries()) {
        const node = nodes[index]
        assert.ok(active.has(id))
        if (previous.has(id)) {
          assert.equal(node, previous.get(id))
          assert.equal(node.value, 'draft ' + id)
        } else {
          expectedMounts++
          assert.equal(node.value, '')
          node.value = 'draft ' + id
        }
        current.set(id, node)
      }
      assert.equal(mounts, expectedMounts)
      previous = current
    }
  } catch (error) {
    throw new Error('seed ' + seed + ', step ' + step + ': ' + error.message, { cause: error })
  } finally { stop() }
  assert.equal(active.size, 0)
  assert.equal(root.childNodes.length, 0)
}

for (const seed of [27, 2026]) {
  for (const mode of ['jsx', 'keyed']) {
    for (const sync of [true, false]) {
      test(mode + ' list matches snapshots, seed ' + seed + (sync ? ' sync' : ' microtask'),
        () => replay(seed, mode, sync))
    }
  }
}
