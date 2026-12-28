import assert from 'node:assert/strict'
import { test } from '@crab-dev/wake/test'
import * as closed from '../dist/static.mjs'

const { jsxText: h, mountScalar, scalarState } = closed

test('scalar text and reflected attributes batch per mount and cancel on disposal', async () => {
  const root = document.createElement('main')
  function Counter() {
    const [count, set] = scalarState(0)
    return h('button', {
      class: 'test',
      get 'data-count'() { return count() },
      get 'aria-disabled'() { return count() >= 2 },
      get disabled() { return count() >= 2 },
      get title() { return count() ? null : 'start' },
      onclick: () => set(count() + 1),
      children: [count, '/', () => count() + 1],
    })
  }
  const stop = mountScalar(root, h(Counter, {}))
  const second = closed.mountDirect(root, h(Counter, {}), [8, 0, 8, 0, 5, 11, 0, 11, 0, 10, 0, 9, 0])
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

test('scalar bindings preserve SVG booleans, listener cleanup and setup rollback', async () => {
  const root = document.createElementNS('http://www.w3.org/2000/svg', 'svg')
  let clicks = 0
  function Counter() {
    const [enabled, set] = scalarState(false)
    return h('button', {
      get disabled() { return enabled() },
      onclick: () => { clicks++; set(true) },
      children: () => enabled() ? 'yes' : 'no',
    })
  }
  const stop = closed.mountDirect(root, h(Counter, {}), [8, 0, 10, 0])
  const button = root.firstChild
  assert.equal(button.getAttribute('disabled'), 'false')
  button.dispatchEvent(new Event('click'))
  await Promise.resolve()
  assert.equal(button.getAttribute('disabled'), 'true')
  assert.equal(button.textContent, 'yes')
  stop()
  button.dispatchEvent(new Event('click'))
  assert.equal(clicks, 1)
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

test('fixed scalar text and attribute jobs retain their subscriptions until disposal', async () => {
  const root = document.createElement('main')
  let setA, setB, reads = 0
  function Button() {
    const [a, left] = scalarState(1)
    const [b, right] = scalarState(2)
    setA = left
    setB = right
    return h('button', {
      get title() { return a() >= 3 ? 'ready' : 'wait' },
      children: () => { reads++; return a() + a() + b() },
    })
  }
  const stop = closed.mountDirect(root, h(Button, {}), [12, 0, 1, 9, 0])
  const button = root.firstChild
  const text = button.firstChild
  const original = Set.prototype.delete
  let removals = 0
  try {
    Set.prototype.delete = function (job) {
      if (typeof job === 'number') removals++
      return original.call(this, job)
    }
    setA(3)
    setB(5)
    await Promise.resolve()
    setB(6)
    await Promise.resolve()
    assert.equal(removals, 0)
    assert.equal(reads, 3)
    assert.equal(button.title, 'ready')
    assert.equal(text.data, '12')
    assert.equal(button.firstChild, text)
    setA(4)
  } finally {
    Set.prototype.delete = original
    stop()
  }
  setB(7)
  await Promise.resolve()
  assert.equal(reads, 3)
  assert.equal(root.childNodes.length, 0)
})

test('mixed scalar bindings keep fixed text and attributes subscribed across switches', async () => {
  const root = document.createElement('main')
  let left, right, choose, reads = 0, removals = 0
  function Pair() {
    const [a, setA] = scalarState(1)
    const [b, setB] = scalarState(2)
    const [first, toggle] = scalarState(true)
    left = setA
    right = setB
    choose = toggle
    const current = () => { reads++; return first() ? a() : b() }
    const sum = () => a() + b()
    return h('div', {
      get title() { return current() },
      children: h('span', { get title() { return sum() }, children: [current, '/', sum] }),
    })
  }
  const stop = closed.mountMixed(root, h(Pair, {}), [0, 12, 0, 1, 13, 0, 1, 1])
  const span = root.firstChild.firstChild
  const dynamicText = span.firstChild, fixedText = span.lastChild
  const original = Set.prototype.delete
  try {
    Set.prototype.delete = function (job) {
      if (typeof job === 'number') removals++
      return original.call(this, job)
    }
    right(5)
    await Promise.resolve()
    assert.equal(span.textContent, '1/6')
    assert.equal(span.title, '6')
    assert.equal(reads, 2)
    assert.equal(removals, 0)
    choose(false)
    right(6)
    await Promise.resolve()
    assert.equal(span.textContent, '6/7')
    assert.equal(span.parentNode.title, '6')
    left(4)
    await Promise.resolve()
    assert.equal(span.textContent, '6/10')
    assert.equal(reads, 4)
    assert.equal(removals, 4)
    choose(true)
    left(8)
  } finally {
    Set.prototype.delete = original
    stop()
  }
  await Promise.resolve()
  assert.equal(reads, 4)
  assert.equal(root.childNodes.length, 0)
  assert.equal(dynamicText.data, '6')
  assert.equal(fixedText.data, '10')
})

test('direct subscriptions use the declared sources without collecting incidental reads', async () => {
  const root = document.createElement('main')
  let bump, touch, reads = 0
  function Pair() {
    const [a, setA] = scalarState(1)
    const [noise, setNoise] = scalarState(2)
    bump = setA
    touch = setNoise
    return h('span', { children: () => {
      reads++
      noise() // Probe only. This read does not contribute to the displayed value.
      return a() + a()
    } })
  }
  const stop = closed.mountDirect(root, h(Pair, {}), [8, 0])
  try {
    touch(3)
    await Promise.resolve()
    assert.equal(reads, 1)
    bump(4)
    await Promise.resolve()
    assert.equal(root.textContent, '8')
    assert.equal(reads, 2)
    bump(5)
  } finally { stop() }
  await Promise.resolve()
  assert.equal(reads, 2)
})

test('mixed plans isolate repeated instances and only retrack switching slots', async () => {
  const root = document.createElement('main')
  const instances = []
  function Row() {
    const [flag, toggle] = scalarState(false)
    const [count, set] = scalarState(1)
    const stats = { toggle, set, text: 0, title: 0 }
    instances.push(stats)
    return h('button', {
      get title() { stats.title++; return flag() ? count() : 0 },
      children: () => { stats.text++; flag(); return count() * 2 },
    })
  }
  const stop = closed.mountMixed(root, h('div', { children: [h(Row, {}), h(Row, {})] }),
    [8, 1, 1, 8, 3, 1])
  const [first, second] = instances
  try {
    first.toggle(true)
    second.set(3)
    await Promise.resolve()
    assert.equal(root.textContent, '26')
    assert.equal(root.firstChild.firstChild.getAttribute('title'), '1')
    assert.deepEqual(instances.map(s => [s.text, s.title]), [[1, 2], [2, 1]])
    first.toggle(false)
    first.set(2)
    await Promise.resolve()
    first.set(4)
    await Promise.resolve()
    assert.equal(root.textContent, '86')
    assert.deepEqual(instances.map(s => [s.text, s.title]), [[3, 3], [2, 1]])
    second.toggle(true)
  } finally { stop() }
  await Promise.resolve()
  assert.equal(second.title, 1)
})

test('failed inner direct mounts restore the outer signal registry', async () => {
  const root = document.createElement('main')
  let update
  function Broken() {
    scalarState(0)
    throw new Error('inner setup')
  }
  function Outer() {
    assert.throws(() => closed.mountDirect(root, h(Broken, {}), []), /inner setup/)
    const [value, set] = scalarState(1)
    update = set
    return h('span', { children: value })
  }
  const stop = closed.mountDirect(root, h(Outer, {}), [8, 0])
  try {
    update(2)
    await Promise.resolve()
    assert.equal(root.textContent, '2')
  } finally { stop() }
})

test('compiled DOM instructions enqueue slot offsets and discard constant slots', async () => {
  const root = document.createElement('main')
  let change
  function Row() {
    const [n, set] = scalarState(0)
    change = set
    return h('button', {
      class: 'row',
      get title() { return n() > 0 },
      get 'data-ready'() { return n() > 0 },
      get disabled() { return n() > 0 },
      children: () => n() + 1,
    })
  }
  const add = Set.prototype.add
  const jobs = []
  let stop
  try {
    Set.prototype.add = function (job) {
      if (typeof job === 'number' || typeof job === 'function') jobs.push(job)
      return add.call(this, job)
    }
    stop = closed.mountDirect(root, h(Row, {}), [8, 0, 5, 9, 0, 11, 0, 10, 0])
  } finally { Set.prototype.add = add }
  try {
    assert.deepEqual(jobs, [0, 5, 10, 15])
    const node = root.firstChild
    assert.equal(node.hasAttribute('title'), false)
    assert.equal(node.getAttribute('data-ready'), 'false')
    assert.equal(node.disabled, false)
    change(1)
    await Promise.resolve()
    assert.equal(node.getAttribute('title'), '')
    assert.equal(node.getAttribute('data-ready'), 'true')
    assert.equal(node.disabled, true)
    assert.equal(node.textContent, '2')
  } finally { stop() }
})

test('template addresses survive nested blocks, repeated instances and disposal', async () => {
  const root = document.createElement('main')
  const values = []
  function Item() {
    const [n, set] = scalarState(1)
    values.push(n)
    return [n, () => set(n() + 1), () => n() + 2]
  }
  const view = closed.domTemplate(
    [0, 0, 'section', 1, 1, 1, 1, 1, '#', '<end>'],
    [Item, 0, 'button', 1, '=', 'class', 'item', 1, 2, 1, 0, 1, '@', 'click', 1, ':', 'title'],
    [() => [], 0, 'span', 1, '#', 'n='],
  )
  const stop = closed.mountDirect(root, view, [8, 0, 9, 0, 8, 1, 9, 1])
  const [a, b] = root.querySelectorAll('button')
  try {
    assert.equal(root.textContent, 'n=1n=1<end>')
    assert.equal(a.className, 'item')
    b.click()
    await Promise.resolve()
    assert.deepEqual([a.title, b.title, b.textContent], ['3', '4', 'n=2'])
    a.click()
  } finally { stop() }
  b.click()
  await Promise.resolve()
  assert.equal(values[1](), 2)
  assert.equal(root.childNodes.length, 0)
})

test('template rollback removes earlier listeners and leaves unowned nodes alone', () => {
  const root = document.createElement('main')
  root.append('keep')
  let retained, calls = 0
  const view = closed.domTemplate(
    [0, 0, 1, 0, 2],
    [() => [() => calls++], 0, 'button', 1, '@', 'click'],
    [() => { retained = root.lastChild; throw Error('bad setup') }],
  )
  assert.throws(() => closed.mountDirect(root, view, []), /bad setup/)
  retained.click()
  assert.equal(calls, 0)
  assert.equal(root.textContent, 'keep')
})

test('templates respect SVG parents and foreignObject namespace boundaries', () => {
  const svg = document.createElementNS('http://www.w3.org/2000/svg', 'svg')
  const view = closed.domTemplate([0, 0, 'g', 1, 'foreignObject', 2, 'div', 1, 'title', 4, '#', 'ok'])
  const stop = closed.mountDirect(svg, view, [])
  try {
    const g = svg.firstChild
    assert.equal(g.firstChild.firstChild.namespaceURI, 'http://www.w3.org/1999/xhtml')
    assert.equal(g.lastChild.namespaceURI, svg.namespaceURI)
    assert.equal(g.lastChild.textContent, 'ok')
  } finally { stop() }
})
