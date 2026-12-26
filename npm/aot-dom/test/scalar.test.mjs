import assert from 'node:assert/strict'
import { test } from '@crab-dev/wake/test'
import * as closed from '../dist/static.mjs'

const { jsxText: h, mountScalar, scalarState } = closed

test('scalar text and reflected attributes batch per mount and cancel on disposal', async () => {
  const root = document.createElement('main')
  function Counter() {
    const [count, set] = scalarState(0)
    return h('button', {
      className: 'test',
      get 'data-count'() { return count() },
      get 'aria-disabled'() { return count() >= 2 },
      get disabled() { return count() >= 2 },
      get title() { return count() ? null : 'start' },
      onClick: () => set(count() + 1),
      children: [count, '/', () => count() + 1],
    })
  }
  const stop = mountScalar(root, h(Counter, {}))
  const second = mountScalar(root, h(Counter, {}))
  const [a, b] = root.children
  const text = a.lastChild
  assert.equal(a.textContent, '0/1')
  assert.equal(a.title, 'start')
  assert.equal(a.className, 'test')
  assert.equal(a.getAttribute('aria-disabled'), 'false')
  a.click()
  a.click()
  assert.equal(a.textContent, '0/1')
  await Promise.resolve()
  assert.equal(a.textContent, '2/3')
  assert.equal(a.lastChild, text)
  assert.equal(a.disabled, true)
  assert.equal(a.getAttribute('data-count'), '2')
  assert.equal(a.getAttribute('aria-disabled'), 'true')
  assert.equal(a.hasAttribute('title'), false)
  assert.equal(b.textContent, '0/1')
  const retained = b.lastChild
  b.click()
  second()
  second()
  b.click()
  await Promise.resolve()
  assert.equal(retained.data, '1')
  assert.equal(b.getAttribute('data-count'), '0')
  stop()
  assert.equal(root.childNodes.length, 0)
})

test('scalar dependencies change with the branch and deduplicate shared expressions', async () => {
  let left, right, toggle, reads = 0
  const root = document.createElement('div')
  function Pair() {
    const [a, setA] = scalarState(1)
    const [b, setB] = scalarState(2)
    const [first, choose] = scalarState(true)
    left = setA
    right = setB
    toggle = choose
    return h('output', {
      get title() { return a() + b() },
      children: () => { reads++; return first() ? a() : b() },
    })
  }
  const stop = mountScalar(root, h(Pair, {}))
  right(4)
  await Promise.resolve()
  assert.equal(reads, 1)
  assert.equal(root.firstChild.title, '5')
  toggle(false)
  right(6)
  left(3)
  await Promise.resolve()
  assert.equal(reads, 2)
  assert.equal(root.textContent, '6')
  left(9)
  await Promise.resolve()
  assert.equal(reads, 2)
  assert.equal(root.firstChild.title, '15')
  stop()
})

test('scalar bindings preserve SVG booleans, event aliases and setup rollback', async () => {
  const root = document.createElementNS('http://www.w3.org/2000/svg', 'svg')
  let clicks = 0
  function Counter() {
    const [enabled, set] = scalarState(false)
    return h('button', {
      get disabled() { return enabled() },
      onClick: () => { clicks++ },
      onclick: () => set(true),
      children: () => enabled() ? 'yes' : 'no',
    })
  }
  const stop = mountScalar(root, h(Counter, {}))
  const button = root.firstChild
  assert.equal(button.getAttribute('disabled'), 'false')
  button.dispatchEvent(new Event('click'))
  await Promise.resolve()
  assert.equal(button.getAttribute('disabled'), 'true')
  assert.equal(clicks, 0)
  assert.equal(button.textContent, 'yes')
  stop()
  assert.throws(() => mountScalar(root, h('button', {
    get title() { throw new Error('setup failed') },
  })), /setup failed/)
  assert.equal(root.childNodes.length, 0)
})

test('direct text batches updates without a native queueMicrotask', async () => {
  const root = document.createElement('main')
  const [read, write] = closed.textState(0)
  const dispose = closed.mountText(root, h('span', { children: read }))
  const native = globalThis.queueMicrotask
  try {
    globalThis.queueMicrotask = undefined
    write(1)
    write(2)
    assert.equal(root.textContent, '0')
    await Promise.resolve()
    assert.equal(root.textContent, '2')
  } finally {
    globalThis.queueMicrotask = native
    dispose()
  }
})
