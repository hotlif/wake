import assert from 'node:assert/strict'
import { test } from '@crab-dev/wake/test'
import { flushSync, mount, useCell, useLayoutEffect, useRef } from '../dist/index.mjs'
import { jsxDEV, mergeProps } from '../dist/jsx-dev-runtime.mjs'

function register(type) {
  const boundary = { current: type, mounts: new Set() }
  Object.defineProperty(type, Symbol.for('wake.aot.hot'), { value: boundary })
  return boundary
}

test('hot component instances own independent state and release old effects', () => {
  let starts = 0, active = 0
  const writes = {}
  function counter(label) {
    return ({ id }) => {
      const [read, write] = useCell(() => ++starts)
      writes[id] = write
      useLayoutEffect(() => {
        active++
        return () => { active-- }
      }, [])
      return jsxDEV('button', { children: [label, read] })
    }
  }
  const First = counter('old')
  const boundary = register(First)
  const root = document.createElement('main')
  const dispose = mount(root, [jsxDEV('input', {}), jsxDEV(First, { id: 'a' }), jsxDEV(First, { id: 'b' })])
  const input = root.firstChild
  const stale = writes.a
  try {
    flushSync(() => writes.a(8))
    assert.equal(root.textContent, 'old8old2')
    for (const label of ['new', 'latest']) {
      boundary.current = counter(label)
      for (const refresh of [...boundary.mounts]) refresh()
      assert.equal(root.textContent, label + '8' + label + '2')
      assert.equal(root.firstChild, input)
      assert.equal(starts, 2)
      assert.equal(active, 2)
    }
    flushSync(() => { stale(99); writes.b(10) })
    assert.equal(root.textContent, 'latest8latest10')
  } finally { dispose() }
  assert.equal(active, 0)
  assert.equal(boundary.mounts.size, 0)
})

test('hot component rejects a changed number of state slots', () => {
  const First = () => useCell(0)[0]
  const boundary = register(First)
  const dispose = mount(document.createElement('main'), jsxDEV(First, {}))
  try {
    boundary.current = () => 'no state'
    assert.throws([...boundary.mounts][0], /state layout changed/)
  } finally { dispose() }
  assert.equal(boundary.mounts.size, 0)
})

test('component updates stay asynchronous without native queueMicrotask', async () => {
  const root = document.createElement('main')
  let update
  function Counter() {
    const [read, write] = useCell(0)
    update = write
    return read
  }
  const dispose = mount(root, jsxDEV(Counter, {}))
  const native = globalThis.queueMicrotask
  try {
    globalThis.queueMicrotask = undefined
    update(2)
    assert.equal(root.textContent, '0')
    await Promise.resolve()
    assert.equal(root.textContent, '2')
  } finally {
    globalThis.queueMicrotask = native
    dispose()
  }
})

test('parent refresh restores nested component state by boundary and key', () => {
  let starts = 0
  const setters = {}
  function Leaf({ id }) {
    const [read, write] = useCell(() => ++starts)
    setters[id] = write
    return jsxDEV('span', { children: [id, read] })
  }
  const leaf = register(Leaf)
  const list = ids => () => ids.map(id => jsxDEV(Leaf, { id }, id))
  const First = list(['a', 'b'])
  const parent = register(First)
  const root = document.createElement('main')
  const dispose = mount(root, jsxDEV(First, {}))
  try {
    flushSync(() => setters.a(8))
    parent.current = list(['b', 'a'])
    for (const refresh of [...parent.mounts]) refresh()
    assert.equal(root.textContent, 'b2a8')
    assert.equal(starts, 2)
    assert.equal(leaf.mounts.size, 2)
    parent.current = list(['a', 'c'])
    for (const refresh of [...parent.mounts]) refresh()
    assert.equal(root.textContent, 'a8c3')
    flushSync(() => setters.a(10))
    assert.equal(root.textContent, 'a10c3')
  } finally { dispose() }
  assert.equal(leaf.mounts.size, 0)
})

test('compatible host refresh keeps the ref, draft and only the latest event handler', () => {
  let ref
  const events = []
  function editor(version, type = 'text') {
    return function Editor() {
      ref = useRef(null)
      return jsxDEV('section', { children: [
        jsxDEV('input', { id: 'draft', type, ref, onInput: () => events.push(version) }),
        jsxDEV('input', { id: 'bound', value: version }),
      ] })
    }
  }
  const First = editor('one')
  const boundary = register(First)
  const root = document.createElement('main')
  const dispose = mount(root, jsxDEV(First, {}))
  const original = ref
  const field = ref.current
  try {
    field.value = 'draft'
    boundary.current = editor('two')
    for (const refresh of [...boundary.mounts]) refresh()
    assert.equal(ref, original)
    assert.equal(ref.current, field)
    assert.equal(field.value, 'draft')
    assert.equal(root.querySelector('#bound').value, 'two')
    field.dispatchEvent(new Event('input'))
    boundary.current = editor('three', 'password')
    for (const refresh of [...boundary.mounts]) refresh()
    assert.notEqual(ref.current, field)
    assert.equal(ref.current.value, '')
    field.dispatchEvent(new Event('input'))
    ref.current.dispatchEvent(new Event('input'))
    assert.deepEqual(events, ['two', 'three'])
  } finally { dispose() }
  assert.equal(original.current, null)
})

test('stable callback refs transfer once and changed callbacks clean up in order', () => {
  const log = []
  const record = id => node => {
    log.push(id + '+')
    return () => log.push(id + '-')
  }
  const first = record('old')
  const second = record('new')
  const editor = ref => () => jsxDEV('input', { ref })
  const First = editor(first)
  const boundary = register(First)
  const root = document.createElement('main')
  const dispose = mount(root, jsxDEV(First, {}))
  try {
    for (const ref of [first, second, second]) {
      boundary.current = editor(ref)
      for (const refresh of [...boundary.mounts]) refresh()
    }
    assert.deepEqual(log, ['old+', 'old-', 'new+'])
  } finally { dispose() }
  assert.deepEqual(log, ['old+', 'old-', 'new+', 'new-'])
})

test('hot host identity follows stable ids through inserts and removes stale attributes', () => {
  const field = (id, extra = {}) => jsxDEV('input', { id, ...extra })
  const First = () => [field('a', { title: 'stale' }), field('b')]
  const boundary = register(First)
  const root = document.createElement('main')
  const dispose = mount(root, jsxDEV(First, {}))
  const a = root.querySelector('#a')
  const b = root.querySelector('#b')
  try {
    a.value = 'draft'
    boundary.current = () => [field('x'), field('b'), field('a')]
    for (const refresh of [...boundary.mounts]) refresh()
    const nodes = root.querySelectorAll('input')
    assert.equal(nodes.length, 3)
    assert.equal(nodes[1], b)
    assert.equal(nodes[2], a)
    assert.equal(a.value, 'draft')
    assert.equal(a.hasAttribute('title'), false)
    boundary.current = () => field('other')
    for (const refresh of [...boundary.mounts]) refresh()
    assert.equal(root.querySelector('input').value, '')
    assert.equal(root.querySelectorAll('input').length, 1)
  } finally { dispose() }
})

test('nested keyed editors retain focus, selection and native control state on parent refresh', () => {
  const root = document.body.appendChild(document.createElement('main'))
  function Editor({ id }) {
    return jsxDEV('section', { children: [
      jsxDEV('input', { id: () => id }),
      jsxDEV('input', { type: 'checkbox' }),
      jsxDEV('select', { defaultValue: 'first', children: ['first', 'second'].map(value =>
        jsxDEV('option', { value, children: value })) }),
    ] })
  }
  register(Editor)
  const list = ids => () => ids.map(id => jsxDEV(Editor, { id }, id))
  const First = list(['left', 'right'])
  const parent = register(First)
  const dispose = mount(root, jsxDEV(First, {}))
  try {
    const field = root.querySelector('#left')
    const check = root.querySelector('input[type=checkbox]')
    const select = root.querySelector('select')
    field.value = 'draft'
    field.focus()
    field.setSelectionRange(1, 4, 'backward')
    check.checked = true
    select.value = 'second'
    parent.current = list(['right', 'left'])
    for (const refresh of [...parent.mounts]) refresh()
    assert.equal(root.querySelector('input').id, 'right')
    assert.equal(root.querySelector('#left'), field)
    assert.equal(document.activeElement, field)
    assert.deepEqual([field.value, field.selectionStart, field.selectionEnd, field.selectionDirection],
      ['draft', 1, 4, 'backward'])
    assert.equal(check.checked, true)
    assert.equal(select.value, 'second')
  } finally { dispose(); root.remove() }
})

test('hot rows, spread listeners and unique fields follow their identity across containers', () => {
  let revision = 1
  const hits = []
  function Editor() {
    const version = revision
    const input = jsxDEV('input', mergeProps({ id: 'old' }, { id: 'draft', onInput: () => hits.push(version) }))
    return jsxDEV('section', { children: [
      jsxDEV('div', { children: version === 1 ? input : null }),
      jsxDEV('aside', { children: version !== 1 ? input : null }),
      jsxDEV('ul', { children: () => (version === 1 ? ['a', 'b'] : ['b', 'a']).map(id =>
        jsxDEV('input', { id }, id)) }),
      jsxDEV('my-editor', { id: 'widget' })
    ] })
  }
  const boundary = register(Editor)
  const root = document.createElement('main')
  const dispose = mount(root, jsxDEV(Editor, {}))
  try {
    const field = root.querySelector('#draft')
    const row = root.querySelector('#a')
    const widget = root.querySelector('#widget')
    field.value = 'draft'
    for (revision = 2; revision <= 10; revision++) {
      for (const update of [...boundary.mounts]) update()
      assert.ok(root.querySelector('aside input') === field)
      assert.equal(field.value, 'draft')
      assert.ok(root.querySelector('ul').lastElementChild === row)
      assert.ok(root.querySelector('#widget') === widget)
      field.dispatchEvent(new Event('input'))
    }
    assert.deepEqual(hits, [2,3,4,5,6,7,8,9,10])
  } finally { dispose() }
  assert.equal(boundary.mounts.size, 0)
})

test('reordering cell and ref slots rejects the patch even with identical counts', () => {
  function First() { useCell(1); useRef(null) }
  const boundary = register(First)
  const dispose = mount(document.createElement('main'), jsxDEV(First, {}))
  try {
    boundary.current = () => { useRef(null); useCell(1) }
    assert.throws([...boundary.mounts][0], /layout changed/)
  } finally { dispose() }
})

test('private positional symbols keep nested drafts scoped to their keyed rows', () => {
  let ids = ['left', 'right']
  function Rows() {
    return jsxDEV('ul', { children: () => ids.map(id =>
      jsxDEV('li', { children: jsxDEV('input', { name: 'title' }) }, id)) })
  }
  const boundary = register(Rows)
  const root = document.createElement('main')
  const dispose = mount(root, jsxDEV(Rows, {}))
  try {
    const field = root.querySelector('input')
    field.value = 'left draft'
    ids = ['right', 'left']
    for (const update of [...boundary.mounts]) update()
    const inputs = root.querySelectorAll('input')
    assert.equal(inputs.length, 2)
    assert.ok(inputs[1] === field)
    assert.equal(inputs[1].value, 'left draft')
    assert.equal(inputs[0].value, '')
  } finally { dispose() }
})

test('ambiguous ids and fields from another form never transfer a draft', () => {
  let moved = false
  function Editor() {
    const field = id => jsxDEV('input', { id })
    return jsxDEV('section', { children: [
      jsxDEV('form', { children: moved ? null : field('email') }),
      jsxDEV('form', { children: moved ? field('email') : null }),
      jsxDEV('div', { children: moved ? null : field('duplicate') }),
      jsxDEV('aside', { children: moved ? null : field('duplicate') }),
      jsxDEV('footer', { children: moved ? field('duplicate') : null })
    ] })
  }
  const boundary = register(Editor)
  const root = document.createElement('main')
  const dispose = mount(root, jsxDEV(Editor, {}))
  try {
    for (const node of root.querySelectorAll('input')) node.value = 'private'
    moved = true
    for (const update of [...boundary.mounts]) update()
    assert.deepEqual(Array.from(root.querySelectorAll('input'), node => node.value), ['', ''])
  } finally { dispose() }
})
