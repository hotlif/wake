import assert from 'node:assert/strict'
import { test } from '@crab-dev/wake/test'
import { flushSync, keyed, memo, mount, useCell, useEffect } from '../dist/index.mjs'
import { jsx, jsxTemplate } from '../dist/jsx-runtime.mjs'

function Broken() { throw new Error('row failed') }

test('a failed switch to a keyed list can restore the previous text', () => {
  const root = document.createElement('main')
  let write
  function App() {
    const [read, set] = useCell('initial')
    write = set
    return read
  }
  const dispose = mount(root, jsx(App, {}))
  try {
    assert.throws(() => flushSync(() => write([jsx(Broken, {}, 1)])), /row failed/)
    flushSync(() => write('initial'))
    assert.equal(root.textContent, 'initial')
  } finally { dispose() }
})

test('a failed replacement can retry the same keyed array without remounting a surviving row', async () => {
  const root = document.createElement('main')
  const refs = []
  let write, starts = 0
  function Row(props) {
    starts++
    return jsx('span', { children: () => props.label })
  }
  const original = [jsx('span', { children: 'first' }, 1), jsx(Row, { label: 'kept' }, 2)]
  function App() {
    const [read, set] = useCell(original)
    write = set
    return read
  }
  const dispose = mount(root, jsx(App, {}))
  const kept = root.lastElementChild
  try {
    assert.throws(() => flushSync(() => write([
      jsx('i', { ref(node) { refs.push(!!node) } }, 3),
      jsx(Row, { label: 'changed' }, 2),
      jsx(Broken, {}, 4),
    ])), /row failed/)
    assert.deepEqual(refs, [true, false])
    write(original)
    await Promise.resolve()
    assert.equal(root.textContent, 'firstkept')
    assert.equal(root.lastElementChild, kept)
    assert.equal(starts, 1)
    flushSync(() => write([jsx(Row, { label: 'updated' }, 2)]))
    assert.equal(root.textContent, 'updated')
    assert.equal(root.firstElementChild, kept)
  } finally { dispose() }
})

for (const immutable of [false, true]) {
  test((immutable ? 'keyed' : 'a dynamic list') + ' can recover after clearing throws during cleanup', () => {
    const root = document.createElement('main')
    let write, cleanups = 0
    function Row() {
      useEffect(() => () => {
        if (++cleanups === 1) throw new Error('cleanup failed')
      }, [])
      return jsx('span', { children: 'restored' })
    }
    const original = immutable ? [1] : [jsx(Row, {}, 1)]
    function App() {
      const [read, set] = useCell(original)
      write = set
      return immutable ? keyed(read, { key: id => id, render: () => jsx(Row, {}) }) : read
    }
    const dispose = mount(root, jsx(App, {}))
    try {
      assert.throws(() => flushSync(() => write([])), /cleanup failed/)
      flushSync(() => write(original))
      assert.equal(root.textContent, 'restored')
      flushSync(() => write([]))
      assert.equal(root.textContent, '')
      assert.equal(cleanups, 2)
    } finally { dispose() }
  })
}

test('keyed retries earlier writes after a later same-key comparison throws', () => {
  const root = document.createElement('main')
  const original = [{ id: 1, label: 'first' }, { id: 2, label: 'second' }]
  const Row = memo(props => jsx('span', { children: () => props.label }), (_, next) => {
    if (next.label === 'fail') throw new Error('comparison failed')
    return false
  })
  let write
  function App() {
    const [read, set] = useCell(original)
    write = set
    return keyed(read, {
      key: item => item.id,
      render: item => item.id === 1 ? jsx('span', { children: item.label }) : jsx(Row, item),
    })
  }
  const dispose = mount(root, jsx(App, {}))
  const nodes = [...root.children]
  try {
    assert.throws(() => flushSync(() => write([
      { id: 1, label: 'changed' }, { id: 2, label: 'fail' },
    ])), /comparison failed/)
    flushSync(() => write(original))
    assert.equal(root.textContent, 'firstsecond')
    assert.deepEqual([...root.children], nodes)
  } finally { dispose() }
})

test('keyed can clear surviving rows directly after a failed removal and insertion', () => {
  const root = document.createElement('main')
  let write
  function App() {
    const [read, set] = useCell([1, 2, 3])
    write = set
    return keyed(read, {
      key: id => id,
      render: id => id === 4 ? jsx(Broken, {}) : jsx('span', { children: id }),
    })
  }
  const dispose = mount(root, jsx(App, {}))
  try {
    assert.throws(() => flushSync(() => write([2, 3, 4])), /row failed/)
    flushSync(() => write([]))
    assert.equal(root.childElementCount, 0)
  } finally { dispose() }
})

test('disposing in the first keyed batch releases staged templates and skips later rows', () => {
  const root = document.createElement('main')
  const calls = []
  const spec = ['article', [], 1]
  const Kept = memo(() => jsx('span', {}), () => { calls.push('refresh'); return true })
  function Late() { calls.push('late') }
  let write
  function App() {
    const [read, set] = useCell(['keep'])
    write = set
    return keyed(read, {
      key: id => id,
      render(id) {
        if (id === 'keep') return jsx(Kept, {})
        if (id === 'template') return jsxTemplate(spec, { s1: id })
        if (id === 'stop') return jsx('button', {
          ref() {
            calls.push('attach')
            dispose()
            return () => calls.push('clear')
          },
        })
        return jsx(Late, {})
      },
    })
  }
  const dispose = mount(root, jsx(App, {}))
  try {
    flushSync(() => write(['template', 'stop', 'keep', 'late']))
    assert.deepEqual(calls, ['attach', 'clear'])
    assert.equal(root.childNodes.length, 0)
  } finally { dispose() }
})

for (const removeFirst of [false, true]) {
  test('keyed restores a template group after a failed ' + (removeFirst ? 'replacement' : 'append'), () => {
    const root = document.createElement('main')
    const spec = ['article', [], 1]
    const original = Array.from({ length: 32 }, (_, id) => ({ id, label: String(id) }))
    let write
    function App() {
      const [read, set] = useCell(original)
      write = set
      return keyed(read, {
        key: item => item.id,
        render: item => item.fail ? jsx(Broken, {}) : jsxTemplate(spec, { s1: item.label }),
      })
    }
    const dispose = mount(root, jsx(App, {}))
    const kept = root.children[1]
    try {
      const changed = removeFirst ? original.slice(1) : [{ id: 0, label: 'changed' }, ...original.slice(1)]
      assert.throws(() => flushSync(() => write([...changed, { id: 32, fail: true }])), /row failed/)
      flushSync(() => write(original))
      assert.deepEqual([...root.children].map(node => node.textContent), original.map(item => item.label))
      assert.equal(root.children[1], kept)
      flushSync(() => write([original[1]]))
      assert.equal(root.firstElementChild, kept)
      assert.equal(root.textContent, '1')
    } finally { dispose() }
  })
}
