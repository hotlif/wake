import assert from 'node:assert/strict'
import { test } from '@crab-dev/wake/test'
import { createPortal, flushSync, keyed, mount, useCell } from '../dist/index.mjs'
import { jsx } from '../dist/jsx-runtime.mjs'

function fragment(...children) {
  const source = document.createDocumentFragment()
  for (const child of children) source.appendChild(child)
  return source
}

test('a native fragment owns exactly the transferred children, even after reuse or relocation', () => {
  const root = document.createElement('main')
  const outside = document.createElement('aside')
  const label = document.createTextNode('label')
  const input = document.createElement('input')
  const source = fragment(label, input)
  root.appendChild(document.createTextNode('prefix'))
  const dispose = mount(root, source)
  assert.equal(source.childNodes.length, 0)
  assert.equal(input.parentNode, root)
  root.insertBefore(document.createTextNode('outside'), input)
  source.appendChild(document.createTextNode('later'))
  outside.appendChild(input)
  dispose()
  dispose()
  assert.equal(root.textContent, 'prefixoutside')
  assert.equal(label.parentNode, null)
  assert.equal(input.parentNode, null)
  assert.equal(source.textContent, 'later')
})

test('discarding a branch removes transferred portal children and preserves its siblings', () => {
  const target = document.createElement('aside')
  const root = document.createElement('main')
  const source = fragment(document.createTextNode('one'), document.createElement('input'))
  let update
  function App() {
    const [visible, set] = useCell(true)
    update = set
    return () => visible() && createPortal(source, target)
  }
  const dispose = mount(root, jsx(App, {}))
  try {
    assert.equal(target.childNodes.length, 2)
    target.appendChild(document.createTextNode('sibling'))
    flushSync(() => update(false))
    assert.equal(target.childNodes.length, 1)
    source.appendChild(document.createTextNode('two'))
    flushSync(() => update(true))
    assert.equal(target.textContent, 'siblingtwo')
  } finally { dispose() }
  assert.equal(target.textContent, 'sibling')
})

test('fragment roots keep independent dynamic ranges after the container enters the document', async () => {
  const root = document.body.appendChild(document.createElement('main'))
  const target = fragment(document.createTextNode('prefix'))
  let update
  function App() {
    const [visible, set] = useCell(false)
    update = set
    return () => visible() ? jsx('b', { children: 'new' }) : 'old'
  }
  const first = mount(target, jsx(App, {}))
  const second = mount(target, 'tail')
  try {
    root.appendChild(target)
    target.appendChild(document.createTextNode('later'))
    flushSync(() => update(true))
    assert.equal(root.textContent, 'prefixnewtail')
    update(false)
    await Promise.resolve()
    assert.equal(root.textContent, 'prefixoldtail')
    first()
    assert.equal(root.textContent, 'prefixtail')
    assert.equal(target.textContent, 'later')
    second()
    assert.equal(root.textContent, 'prefix')
  } finally { first(); second(); root.remove() }
})

test('synchronous unmount during fragment transfer cannot republish nodes or fail on an empty transfer', () => {
  for (const source of [fragment(), fragment(document.createTextNode('one'), document.createElement('b'))]) {
    const root = document.createElement('main')
    let show
    function App() {
      const [visible, set] = useCell(false)
      show = set
      return () => visible() && source
    }
    const dispose = mount(root, jsx(App, {}))
    const insert = root.insertBefore
    root.insertBefore = function (node, before) {
      const result = insert.call(this, node, before)
      if (node === source) dispose()
      return result
    }
    try {
      flushSync(() => show(true))
      assert.equal(root.childNodes.length, 0)
    } finally { root.insertBefore = insert; dispose() }
  }
})

test('a migrated keyed list moves and deletes complete native fragment rows', () => {
  const root = document.createElement('main')
  const target = fragment()
  let update
  function Row({ id }) {
    const input = document.createElement('input')
    input.value = id
    return fragment(document.createTextNode(id), input)
  }
  function App() {
    const [items, set] = useCell(['a', 'b'])
    update = set
    return keyed(items, { key: id => id, render: id => jsx(Row, { id }) })
  }
  const dispose = mount(target, jsx(App, {}))
  try {
    root.appendChild(target)
    root.appendChild(document.createTextNode('tail'))
    const first = root.firstElementChild
    first.value = 'draft'
    flushSync(() => update(['b', 'a', 'c']))
    assert.equal(root.textContent, 'bactail')
    assert.equal(root.children[1], first)
    assert.equal(first.value, 'draft')
    flushSync(() => update(['c']))
    assert.equal(first.parentNode, null)
    assert.equal(root.textContent, 'ctail')
  } finally { dispose() }
  assert.equal(root.childNodes.length, 1)
})

test('new branches and staged rows use the migrated portal target namespace', () => {
  const root = document.createElement('main')
  const target = fragment()
  const svg = document.createElementNS('http://www.w3.org/2000/svg', 'svg')
  let update
  function App() {
    const [visible, set] = useCell(false)
    update = set
    return createPortal([
      () => visible() && jsx('circle', { r: 3 }),
      () => visible() ? [jsx('rect', {}, 1), jsx('path', {}, 2)] : [],
    ], target)
  }
  const dispose = mount(root, jsx(App, {}))
  try {
    svg.appendChild(target)
    flushSync(() => update(true))
    assert.equal(svg.children.length, 3)
    for (const child of svg.children) assert.equal(child.namespaceURI, svg.namespaceURI)
  } finally { dispose() }
  assert.equal(svg.childNodes.length, 0)
})
