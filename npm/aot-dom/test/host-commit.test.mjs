import assert from 'node:assert/strict'
import { test } from '@crab-dev/wake/test'
import {
  bind, createContext, createPortal, createTextCell, ErrorBoundary, flushSync,
  keyed, mergeProps, mount, useBeforeUpdate, useCell, useContextReader, useLayoutEffect,
} from '../dist/index.mjs'
import { jsx, derive } from '../dist/jsx-runtime.mjs'

for (const spread of [false, true]) {
  test('context reaches measurements before any root writes ' + (spread ? 'via spread' : 'via getter'), async () => {
    const Theme = createContext('default')
    const root = document.createElement('main')
    const peer = document.createElement('div')
    const portal = document.createElement('aside')
    const seen = []
    const snapshot = () => root.textContent + portal.textContent + peer.textContent
    let change, tick, providerReads = 0
    function Child({ name }) {
      const read = useContextReader(Theme)
      useBeforeUpdate(() => { seen.push(['before', name, read(), snapshot()]) }, () => [read()])
      useLayoutEffect(() => { seen.push(['layout', name, read(), snapshot()]) }, () => [read()])
      return read
    }
    function App() {
      const [value, write] = useCell('A')
      const [, force] = useCell(0)
      change = write
      tick = force
      const children = [jsx(Child, { name: 'main' }), createPortal(jsx(Child, { name: 'portal' }), portal)]
      return jsx(Theme.Provider, spread
        ? mergeProps({ children }, () => { providerReads++; return { value: value() } })
        : { get value() { providerReads++; return value() }, children })
    }
    const text = createTextCell('1')
    const close = mount(peer, text)
    const stop = mount(root, jsx(App, {}))
    try {
      seen.length = 0
      text.set('2')
      change('skipped')
      change('B')
      await Promise.resolve()
      assert.deepEqual(seen, [
        ['before', 'main', 'B', 'AA1'], ['before', 'portal', 'B', 'AA1'],
        ['layout', 'main', 'B', 'BB2'], ['layout', 'portal', 'B', 'BB2'],
      ])
      assert.equal(providerReads, 2)
      flushSync(() => tick(1))
      assert.equal(seen.length, 4)
    } finally { stop(); close() }
  })
}

test('nested providers prepare from the new outer value before measuring', () => {
  const Outer = createContext('x'), Inner = createContext('y')
  const root = document.createElement('main')
  let write
  const log = []
  function Nested() {
    const outer = useContextReader(Outer)
    return jsx(Inner.Provider, { get value() { return outer() + '!' }, children: jsx(Read, {}) })
  }
  function Read() {
    const inner = useContextReader(Inner)
    useBeforeUpdate(() => { log.push(inner() + '/' + root.textContent) }, () => [inner()])
    return inner
  }
  function App() {
    const [value, set] = useCell('old')
    write = set
    return jsx(Outer.Provider, { value: bind(value), children: jsx(Nested, {}) })
  }
  const close = mount(root, jsx(App, {}))
  try {
    flushSync(() => write('new'))
    assert.deepEqual(log, ['new!/old!'])
    assert.equal(root.textContent, 'new!')
  } finally { close() }
})

test('a text cell schedules measured consumers even without an ordinary state setter', async () => {
  const root = document.createElement('main')
  const text = createTextCell('A')
  const onlyMeasured = createTextCell('0')
  const log = []
  function App() {
    useBeforeUpdate(() => { log.push(text() + root.textContent + onlyMeasured()) }, () => [text(), onlyMeasured()])
    useLayoutEffect(() => { log.push('layout ' + text() + root.textContent) }, () => [text()])
    return text
  }
  const stop = mount(root, jsx(App, {}))
  log.length = 0
  try {
    text.set('B')
    text.set('C')
    await Promise.resolve()
    flushSync(() => onlyMeasured.set('1'))
    assert.deepEqual(log, ['CA0', 'layout CC', 'CC1'])
  } finally { stop() }
  flushSync(() => text.set('D'))
  assert.equal(log.length, 3)
})

test('a retained keyed provider publishes its incoming props before the consumer measures', () => {
  const root = document.createElement('main')
  const Theme = createContext('none')
  const seen = []
  let change
  function Read() {
    const read = useContextReader(Theme)
    useBeforeUpdate(() => { seen.push(read() + '/' + root.textContent) }, () => [read()])
    return read
  }
  function App() {
    const [theme, set] = useCell('A')
    change = set
    return () => jsx(Theme.Provider, { value: theme(), children: jsx(Read, {}) }, 'theme')
  }
  const stop = mount(root, jsx(App, {}))
  try {
    flushSync(() => change('B'))
    assert.equal(root.textContent, 'B')
    assert.deepEqual(seen, ['B/A'])
  } finally { stop() }
})

test('immutable list patches and structural changes stage provider props before measurements', () => {
  const root = document.createElement('main')
  const Theme = createContext('none')
  const seen = []
  let change, renders = 0
  function Read() {
    const read = useContextReader(Theme)
    useBeforeUpdate(() => { seen.push(read() + '/' + root.textContent) }, () => [read()])
    return read
  }
  function App() {
    const [rows, set] = useCell(['a', 'b'])
    change = set
    return keyed(rows, {
      key: name => name.toLowerCase(),
      render(name) {
        renders++
        return jsx(Theme.Provider, { value: name, children: jsx(Read, {}) })
      },
    })
  }
  const stop = mount(root, jsx(App, {}))
  try {
    flushSync(() => change(['A', 'b']))
    assert.equal(root.textContent, 'Ab')
    assert.deepEqual(seen, ['A/ab'])
    assert.equal(renders, 3)
    flushSync(() => change(['B', 'c', 'A']))
    assert.equal(root.textContent, 'BcA')
    assert.deepEqual(seen, ['A/ab', 'B/Ab'])
    assert.equal(renders, 5)
    assert.throws(() => flushSync(() => change(['b', 'B'])), /Duplicate key/)
    assert.equal(root.textContent, 'BcA')
    flushSync(() => change(['b', 'c', 'A']))
    assert.deepEqual(seen, ['A/ab', 'B/Ab', 'b/BcA'])
  } finally { stop() }
})

test('keyed provider reorders publish retained inputs once and keep the old DOM until measurement', () => {
  const root = document.createElement('main')
  const Theme = createContext('none')
  const seen = []
  let change, reads = 0, lists = 0
  function Read() {
    const read = useContextReader(Theme)
    useBeforeUpdate(() => { seen.push(read() + '/' + root.textContent) }, () => [read()])
    return read
  }
  function App() {
    const [rows, set] = useCell(['a', 'b'])
    change = set
    return () => {
      lists++
      return rows().map(name => jsx(Theme.Provider, {
        get value() { reads++; return name },
        children: jsx(Read, {}),
      }, name.toLowerCase()))
    }
  }
  const stop = mount(root, jsx(App, {}))
  try {
    flushSync(() => change(['B', 'A']))
    assert.deepEqual(seen, ['A/ab', 'B/ab'])
    assert.equal(root.textContent, 'BA')
    assert.equal(reads, 4)
    flushSync(() => change(['c', 'a']))
    assert.equal(root.textContent, 'ca')
    assert.deepEqual(seen, ['A/ab', 'B/ab', 'a/BA'])
    assert.equal(lists, 3)
    assert.throws(() => flushSync(() => change(['d', 'D'])), /Duplicate key/)
    assert.equal(root.textContent, 'ca')
    flushSync(() => change([]))
    assert.equal(root.textContent, '')
  } finally { stop() }
})

test('a provider failure does not publish its fallback until other measurements finish', () => {
  const Context = createContext('default')
  const root = document.createElement('main')
  const other = document.createElement('aside')
  const seen = []
  let change, tick
  function Child() {
    const value = useContextReader(Context)
    useBeforeUpdate(() => { seen.push('stale') })
    return value
  }
  function App() {
    const [bad, set] = useCell(false)
    change = set
    return ErrorBoundary({ children: jsx(Context.Provider, {
      get value() { if (bad()) throw new Error('failed'); return 'ok' },
      children: jsx(Child, {}),
    }), fallback: e => e.message })
  }
  function Other() {
    const [read, set] = useCell(0)
    tick = set
    useBeforeUpdate(() => { seen.push(root.textContent) })
    return read
  }
  const stop = mount(root, jsx(App, {})), close = mount(other, jsx(Other, {}))
  try {
    flushSync(() => { change(true); tick(1) })
    assert.deepEqual(seen, ['ok'])
    assert.equal(root.textContent, 'failed')
    assert.equal(other.textContent, '1')
  } finally { stop(); close() }
})

test('mixed dependencies poll on scope updates without forcing equal bindings or state-only reads', () => {
  const root = document.createElement('div')
  let external = 'A', tick, set, pureReads = 0, renders = 0
  function App() {
    const [count, write] = useCell(0)
    const [, force] = useCell(0)
    tick = force
    set = write
    const mixed = bind(() => count() + external, () => [count(), external])
    const wrapped = derive(() => '[' + mixed() + ']')
    const pure = bind(() => count(), () => { pureReads++; return [count()] }, true)
    return [mixed, '|', () => { renders++; return wrapped() }, '|', pure]
  }
  const stop = mount(root, jsx(App, {}))
  try {
    external = 'B'
    flushSync(() => tick(1))
    assert.equal(root.textContent, '0B|[0B]|0')
    flushSync(() => tick(2))
    assert.equal(renders, 2)
    assert.equal(pureReads, 1)
    flushSync(() => set(1))
    assert.equal(root.textContent, '1B|[1B]|1')
    assert.equal(pureReads, 2)
  } finally { stop() }
})

test('equal derived output can switch between signal-only and mixed inputs', () => {
  const root = document.createElement('main')
  let choose, tick, external = 'A', reads = 0
  function App() {
    const [active, set] = useCell(false)
    const [count] = useCell(0)
    const [, change] = useCell(0)
    choose = set
    tick = change
    const mixed = bind(() => count() + external, () => { reads++; return [count(), external] })
    const wrapped = derive(() => active() ? mixed() : '0A')
    return wrapped
  }
  const stop = mount(root, jsx(App, {}))
  try {
    flushSync(() => choose(true))
    assert.equal(root.textContent, '0A')
    external = 'B'
    flushSync(() => tick(1))
    assert.equal(root.textContent, '0B')
    flushSync(() => choose(false))
    const before = reads
    flushSync(() => tick(2))
    assert.equal(reads, before)
  } finally { stop() }
})

test('checking a mixed binding and reading its result share one dependency evaluation', () => {
  const root = document.createElement('main')
  let update, checks = 0, suffix = 'A'
  function App() {
    const [n, set] = useCell(0)
    update = set
    return bind(() => n() + suffix, () => { checks++; return [n(), suffix] })
  }
  const stop = mount(root, jsx(App, {}))
  try {
    suffix = 'B'
    flushSync(() => update(1))
    assert.equal(root.textContent, '1B')
    assert.equal(checks, 2)
  } finally { stop() }
})
