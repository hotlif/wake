import assert from 'node:assert/strict'
import { test } from '@crab-dev/wake/test'
import { flushSync, keyed, mount, useCell } from '../dist/index.mjs'
import { jsx } from '../dist/jsx-runtime.mjs'

test('changing selection reads only affected positions, in order, including absent keys', () => {
  const root = document.createElement('main')
  const rendered = []
  let reads = 0, keys = 0, select, invalidate
  const items = new Proxy(Array.from({ length: 1000 }, (_, i) => i), {
    get(array, key) {
      if (typeof key === 'string' && /^\d+$/.test(key)) reads++
      return array[key]
    },
  })
  function App() {
    const [selected, set] = useCell(999)
    const [version, bump] = useCell(0)
    invalidate = () => bump(n => n + 1)
    select = set
    return keyed(() => { version(); return items }, {
      key: id => { keys++; return id }, selected,
      render(id, active) {
        rendered.push(id)
        return jsx('span', { children: active ? 'yes' : 'no' })
      },
    })
  }
  const stop = mount(root, jsx(App, {}))
  try {
    const first = root.firstElementChild, last = root.lastElementChild
    reads = keys = rendered.length = 0
    flushSync(() => select(0))
    assert.equal(first.textContent, 'yes')
    assert.equal(last.textContent, 'no')
    assert.deepEqual(rendered, [0, 999])
    assert.equal(reads, 2)
    reads = rendered.length = 0
    flushSync(() => select(-1))
    assert.equal(first.textContent, 'no')
    assert.deepEqual(rendered, [0])
    assert.equal(reads, 1)
    reads = 0
    flushSync(() => select(null))
    assert.equal(reads, 0)
    flushSync(invalidate)
    assert.equal(reads, 0)
    assert.equal(keys, 0)
  } finally { stop() }
})

test('selection uses the same numeric key equality as the row index', () => {
  const root = document.createElement('main')
  const rendered = []
  let select, replace
  function App() {
    const [items, setItems] = useCell([NaN, 0, 1])
    const [selected, set] = useCell(NaN)
    select = set
    replace = setItems
    return keyed(items, {
      key: id => id, selected,
      render(id, active) {
        rendered.push(id)
        return jsx('span', { children: active ? 'Y' : 'N' })
      },
    })
  }
  const stop = mount(root, jsx(App, {}))
  try {
    const first = root.firstElementChild
    assert.equal(root.textContent, 'YNN')
    rendered.length = 0
    flushSync(() => select(-0))
    assert.deepEqual(rendered, [NaN, 0])
    assert.equal(root.textContent, 'NYN')
    rendered.length = 0
    flushSync(() => select(0))
    assert.deepEqual(rendered, [])
    flushSync(() => { replace([1, 0, NaN]); select(NaN) })
    assert.equal(root.textContent, 'NNY')
    assert.equal(root.lastElementChild, first)
    flushSync(() => select(null))
    assert.equal(root.textContent, 'NNN')
  } finally { stop() }
})

test('selection can replace a row type without losing unrelated rows', () => {
  const root = document.createElement('main')
  const items = ['a', 'b', 'c', 'd']
  let select
  function App() {
    const [selected, set] = useCell('d')
    select = set
    return keyed(() => items, {
      key: id => id, selected,
      render: (id, active) => jsx(active ? 'b' : 'i', { children: id }),
    })
  }
  const stop = mount(root, jsx(App, {}))
  try {
    const middle = root.children[2]
    flushSync(() => select('a'))
    assert.equal(root.textContent, 'abcd')
    assert.equal(root.children[2], middle)
    assert.equal(root.querySelector('b'), root.firstElementChild)
    assert.equal(root.querySelectorAll('b').length, 1)
  } finally { stop() }
})
