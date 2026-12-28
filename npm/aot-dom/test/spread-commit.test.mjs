import assert from 'node:assert/strict'
import { test } from '@crab-dev/wake/test'
import { bind, createTextCell, flushSync, mergeProps, mount, useBeforeUpdate, useCell, useLayoutEffect } from '../dist/index.mjs'
import { jsx } from '../dist/jsx-runtime.mjs'

// A non-converging synchronous flush also blocks timers in the test host.
function readGuard() {
  let reads = 0
  return () => {
    if (++reads > 20) throw new Error('update did not settle')
  }
}

function Forward(props) {
  return jsx('span', { get title() { return props.title }, get id() { return props.id } })
}

async function checkCommits(target, source, binding, measured) {
  const root = document.createElement('main')
  const before = [], layout = [], reads = []
  const guard = readGuard()
  let change
  function App() {
    const [value, set] = useCell('a')
    change = set
    if (measured) useBeforeUpdate(() => { before.push(root.firstChild.title) })
    useLayoutEffect(() => { layout.push(root.firstChild.title) }, () => [value()])
    function read() {
      guard()
      const next = value()
      reads.push(next)
      return next
    }
    const props = binding === 'getter' ? { get title() { return read() } } : { title: bind(read) }
    if (source === 'reactive') return jsx(target, mergeProps(props, () => ({ id: value() })))
    if (source === 'direct') return jsx(target, props)
    return jsx(target, mergeProps(source === 'object' ? props : () => props))
  }
  const stop = mount(root, jsx(App, {}))
  try {
    const node = root.firstChild
    assert.equal(node.title, 'a')
    flushSync(() => change('b'))
    assert.equal(node.title, 'b')
    change('skipped')
    change('c')
    assert.equal(node.title, 'b')
    await Promise.resolve()
    assert.equal(root.firstChild, node)
    assert.equal(node.title, 'c')
    if (source === 'reactive') assert.equal(node.id, 'c')
    assert.deepEqual(reads, ['a', 'b', 'c'])
    assert.deepEqual(before, measured ? ['a', 'b'] : [])
    assert.deepEqual(layout, ['a', 'b', 'c'])
  } finally { stop() }
}

for (const target of ['span', Forward]) {
  for (const source of ['direct', 'object', 'factory', 'reactive']) {
    for (const binding of ['getter', 'bind']) {
      for (const measured of [false, true]) {
        const name = [target.name ?? target, source, binding, measured ? 'measured' : 'ordinary'].join(' ')
        test(name + ' settles once per synchronous and batched commit', () =>
          checkCommits(target, source, binding, measured))
      }
    }
  }
}

test('a measured host switches sources, unsubscribes covered getters and cancels pending writes', async () => {
  const root = document.createElement('main')
  const trace = []
  let change, cover, value
  const guard = readGuard()
  function App() {
    const [covered, set] = useCell(false)
    cover = set
    useBeforeUpdate(() => { trace.push('before ' + root.firstChild.title) }, () => [covered()])
    return jsx('button', mergeProps(
      { get title() { guard(); trace.push('read'); return value() } },
      () => covered() && { title: 'fixed', disabled: true },
    ))
  }
  function Parent() {
    ;[value, change] = useCell('first')
    return jsx(App, {})
  }
  const stop = mount(root, jsx(Parent, {}))
  const node = root.firstChild
  try {
    flushSync(() => cover(true))
    assert.equal(node.disabled, true)
    flushSync(() => change('second'))
    assert.equal(node.title, 'fixed')
    flushSync(() => cover(false))
    assert.equal(root.firstChild, node)
    assert.equal(node.disabled, false)
    assert.equal(node.title, 'second')
    assert.deepEqual(trace, ['read', 'before first', 'before fixed', 'read'])
    change('pending')
  } finally { stop() }
  await Promise.resolve()
  assert.equal(root.firstChild, null)
  assert.equal(node.title, 'second')
  assert.equal(trace.length, 4)
})

test('a fallback spread polls mutable getters once and restores a controlled input', () => {
  const root = document.createElement('main')
  const guard = readGuard()
  let tick, reads = 0, resolves = 0, text = 'a'
  const source = {
    get title() { guard(); reads++; return text },
    get value() { guard(); return text },
  }
  function App() {
    const [, set] = useCell(0)
    tick = set
    useBeforeUpdate(() => {})
    return jsx('input', mergeProps(() => { resolves++; return source }))
  }
  const stop = mount(root, jsx(App, {}))
  try {
    const input = root.firstChild
    input.value = 'drift'
    flushSync(() => tick(1))
    assert.equal(input.value, 'a')
    text = 'b'
    flushSync(() => tick(2))
    assert.equal(root.firstChild, input)
    assert.equal(input.value, 'b')
    assert.equal(input.title, 'b')
    assert.deepEqual([resolves, reads], [3, 3])
  } finally { stop() }
})

test('a write queued by another root measures and refreshes its own spread next turn', async () => {
  const left = document.createElement('main')
  const right = document.createElement('main')
  const text = createTextCell('old')
  const before = []
  const guard = readGuard()
  let change
  function Sender() {
    const [value, set] = useCell('old')
    change = set
    useBeforeUpdate(() => { text.set(value()) })
    return value
  }
  function Receiver() {
    useBeforeUpdate(() => { before.push(right.firstChild.title) })
    return jsx('span', mergeProps({ get title() { guard(); return text() } }))
  }
  const stopLeft = mount(left, jsx(Sender, {}))
  const stopRight = mount(right, jsx(Receiver, {}))
  try {
    flushSync(() => change('new'))
    assert.equal(left.textContent, 'new')
    assert.equal(right.firstChild.title, 'old')
    await Promise.resolve()
    assert.equal(right.firstChild.title, 'new')
    assert.deepEqual(before, ['old'])
  } finally { stopLeft(); stopRight() }
})

test('retained keyed spreads switch getter dependencies and release removed rows', () => {
  const root = document.createElement('main')
  const first = createTextCell('first')
  const second = createTextCell('second')
  const guard = readGuard()
  const reads = []
  let replace
  function App() {
    const [rows, set] = useCell([first, second])
    replace = set
    useBeforeUpdate(() => {})
    return () => rows().map((read, key) => jsx('span', mergeProps({
      get title() { guard(); reads.push(key); return read() },
    }), key))
  }
  const stop = mount(root, jsx(App, {}))
  try {
    const node = root.firstElementChild
    flushSync(() => replace([second]))
    assert.equal(root.firstElementChild, node)
    assert.equal(node.title, 'second')
    reads.length = 0
    flushSync(() => first.set('stale'))
    assert.deepEqual(reads, [])
    flushSync(() => second.set('live'))
    assert.deepEqual(reads, [0])
    assert.equal(node.title, 'live')
  } finally { stop() }
})
