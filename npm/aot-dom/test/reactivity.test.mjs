import assert from 'node:assert/strict'
import { test } from '@crab-dev/wake/test'
import { bind, flushSync, mount, useBeforeUpdate, useCell, useEffect, useLayoutEffect } from '../dist/index.mjs'
import { derive, hookArgs, jsx, mergeProps } from '../dist/jsx-runtime.mjs'
import { cell, createSignal, prepareRead } from '../dist/reactivity.mjs'

const subscribers = read => read[cell].subscribers ?? (read[cell].subscriber ? [read[cell].subscriber] : [])
const count = read => Array.from(subscribers(read)).length

test('unobserved writes stay synchronous without scheduling an empty commit', async () => {
  const root = document.createElement('main')
  let read, write, change
  function App() {
    ;[read, write] = useCell(0)
    const [label, set] = useCell('before')
    change = set
    return label
  }
  const stop = mount(root, jsx(App, {}))
  const enqueue = globalThis.queueMicrotask
  let commits = 0
  try {
    globalThis.queueMicrotask = fn => { commits++; enqueue(fn) }
    write(1)
    assert.equal(read(), 1)
    assert.equal(commits, 0)
    change('after')
    change('latest')
    assert.equal(commits, 1)
    assert.equal(root.textContent, 'before')
    await Promise.resolve()
    assert.equal(root.textContent, 'latest')
  } finally {
    globalThis.queueMicrotask = enqueue
    stop()
  }
})

test('omitted effect dependencies track the active branch, excluding cleanup and unrelated writes', async () => {
  const root = document.createElement('main')
  const trace = []
  let toggle, updateLeft, updateRight, unrelated, left, right, ignored
  function App() {
    const [pick, change] = useCell(true)
    toggle = change
    ;[left, updateLeft] = useCell('L')
    ;[right, updateRight] = useCell('R')
    ;[ignored, unrelated] = useCell(0)
    const value = () => pick() ? left() : right()
    useLayoutEffect(() => { trace.push('layout ' + value() + root.textContent) })
    useEffect(() => {
      const seen = value()
      trace.push('effect ' + seen)
      return () => { trace.push('release ' + seen + ignored()) }
    })
    return value
  }
  const stop = mount(root, jsx(App, {}))
  try {
    flushSync(() => { updateRight('X'); unrelated(1) })
    assert.deepEqual(trace, ['layout LL', 'effect L'])
    toggle(false)
    updateRight('R2')
    await Promise.resolve()
    assert.equal(count(left), 0)
    assert.equal(count(ignored), 0)
    flushSync(() => { updateLeft('unused'); unrelated(2) })
    assert.deepEqual(trace, ['layout LL', 'effect L', 'layout R2R2', 'release L1', 'effect R2'])
    updateRight('late')
  } finally { stop() }
  await Promise.resolve()
  assert.equal(count(right), 0)
  assert.deepEqual(trace.slice(5), ['release R22'])
})

test('a stable derived value skips both effect phases and their cleanups', () => {
  const root = document.createElement('main')
  const trace = []
  let write
  function App() {
    const [read, set] = useCell(1)
    write = set
    const parity = derive(() => read() % 2)
    useLayoutEffect(() => { trace.push('layout ' + parity()); return () => trace.push('before') })
    useEffect(() => { trace.push('effect ' + parity()); return () => trace.push('after') })
    return read
  }
  const stop = mount(root, jsx(App, {}))
  try {
    flushSync(() => write(3))
    assert.equal(root.textContent, '3')
    assert.deepEqual(trace, ['layout 1', 'effect 1'])
    flushSync(() => write(4))
    assert.deepEqual(trace, ['layout 1', 'effect 1', 'before', 'layout 0', 'after', 'effect 0'])
  } finally { stop() }
})

test('a batched diamond publishes one stable result and skips unrelated and equal bindings', async () => {
  const root = document.createElement('main')
  const seen = []
  let write, readDiamond, unrelated = 0, equal = 0
  function App() {
    const [count, set] = useCell(0)
    const [other] = useCell(3)
    write = set
    const left = derive(() => count() + 10)
    const right = derive(() => count() * 2)
    const parity = bind(() => count() % 2, () => [count()])
    readDiamond = bind(() => `${left()}:${right()}`, () => [left(), right()])
    useEffect(() => { seen.push(['effect', readDiamond(), root.textContent]) })
    return [
      () => { const value = readDiamond(); seen.push(['read', value]); return value },
      () => { unrelated++; return other() },
      () => { equal++; return parity() },
    ]
  }
  const dispose = mount(root, jsx(App, {}))
  try {
    assert.deepEqual(seen, [['read', '10:0'], ['effect', '10:0', '10:030']])
    seen.length = 0
    write(1)
    write(2)
    assert.equal(readDiamond(), '12:4')
    assert.equal(root.textContent, '10:030')
    await Promise.resolve()
    assert.deepEqual(seen, [['read', '12:4'], ['effect', '12:4', '12:430']])
    assert.deepEqual([unrelated, equal], [1, 1])
  } finally { dispose() }
})

test('switching a dependency unlinks it and disposal removes queued subscribers from both sides', async () => {
  const root = document.createElement('main')
  const seen = []
  let choose, left, right, pick, writeLeft, writeRight
  function App() {
    ;[choose, pick] = useCell(true)
    ;[left, writeLeft] = useCell('left')
    ;[right, writeRight] = useCell('right')
    return () => {
      const value = choose() ? left() : right()
      seen.push(value)
      return value
    }
  }
  const close = mount(root, jsx(App, {}))
  const [active] = subscribers(left)
  try {
    assert.deepEqual([count(choose), count(left), count(right)], [1, 1, 0])
    flushSync(() => pick(false))
    assert.deepEqual([count(choose), count(left), count(right)], [1, 0, 1])
    flushSync(() => writeLeft('ignored'))
    writeRight('queued')
  } finally { close(); close() }
  await Promise.resolve()
  assert.deepEqual(seen, ['left', 'right'])
  assert.deepEqual([count(choose), count(left), count(right)], [0, 0, 0])
  assert.equal(active.dependencies.size, 0)
  assert.equal(root.textContent, '')
})

test('a binding stores one subscription inline and promotes or shrinks with its reads', () => {
  const root = document.createElement('main')
  let mode, write, extra
  function App() {
    ;[mode, write] = useCell(0)
    ;[extra] = useCell('extra')
    return () => mode() === 1 ? extra() : 'initial'
  }
  const close = mount(root, jsx(App, {}))
  const [subscriber] = subscribers(mode)
  try {
    assert.equal(subscriber.dependencies, undefined)
    assert.equal(subscriber.source, mode[cell])
    flushSync(() => write(1))
    assert.equal(subscriber.dependencies.size, 2)
    assert.equal(count(extra), 1)
    assert.equal(root.textContent, 'extra')
    flushSync(() => write(2))
    assert.equal(subscriber.dependencies, undefined)
    assert.equal(subscriber.source, mode[cell])
    assert.equal(count(extra), 0)
    assert.equal(root.textContent, 'initial')
  } finally { close() }
  assert.equal(subscriber.source, undefined)
  assert.equal(count(mode), 0)
})

test('independent bindings share one scheduler and release their subscriptions', () => {
  const root = document.createElement('main')
  let first, second
  function App() {
    ;[first] = useCell('first')
    ;[second] = useCell('second')
    return [first, second]
  }
  const close = mount(root, jsx(App, {}))
  try {
    const [one] = subscribers(first)
    const [two] = subscribers(second)
    assert.equal(one.schedule, two.schedule)
    assert.equal(first[cell].subscriber, one)
    assert.equal(second[cell].subscriber, two)
    assert.equal(one.direct, first[cell])
    assert.equal(two.direct, second[cell])
    assert.equal(one.root.observers, two)
    assert.equal(two.nextObserver, one)
    assert.equal(root.textContent, 'firstsecond')
  } finally { close() }
  assert.equal(count(first), 0)
  assert.equal(count(second), 0)
})

test('spread and retained keyed row changes notify only the affected property readers', () => {
  const root = document.createElement('main')
  const reads = { title: 0, id: 0 }
  let write
  function Row(props) {
    return jsx('output', { children: [
      () => { reads.title++; return props.title },
      () => { reads.id++; return props.id },
    ] })
  }
  function App() {
    const [get, set] = useCell({ title: 'a', id: 'b' })
    write = set
    return () => [jsx(Row, mergeProps(get()), 'row')]
  }
  const dispose = mount(root, jsx(App, {}))
  const output = root.firstElementChild
  try {
    flushSync(() => write({ title: 'x', id: 'b' }))
    assert.equal(root.firstElementChild, output)
    assert.equal(output.textContent, 'xb')
    assert.deepEqual(reads, { title: 2, id: 1 })
  } finally { dispose() }
})

test('a retained keyed row keeps property subscriptions independent as props change shape', () => {
  const root = document.createElement('main')
  const reads = { title: 0, detail: 0 }
  let update, show
  function Row(props) {
    const [detail, set] = useCell(false)
    show = set
    return jsx('output', { children: [
      () => { reads.title++; return props.title },
      () => {
        if (!detail()) return ''
        reads.detail++
        return props.detail
      },
    ] })
  }
  function App() {
    const [props, set] = useCell({ title: 'a' })
    update = set
    return () => [jsx(Row, props(), 'row')]
  }
  const close = mount(root, jsx(App, {}))
  try {
    const output = root.firstElementChild
    flushSync(() => show(true))
    assert.deepEqual(reads, { title: 1, detail: 1 })
    flushSync(() => update({ title: 'a', detail: 'b' }))
    assert.equal(output.textContent, 'ab')
    assert.deepEqual(reads, { title: 1, detail: 2 })
    flushSync(() => update({ title: 'x', detail: 'b' }))
    assert.equal(root.firstElementChild, output)
    assert.equal(output.textContent, 'xb')
    assert.deepEqual(reads, { title: 2, detail: 2 })
    flushSync(() => update({ title: 'x' }))
    assert.equal(output.textContent, 'x')
    assert.deepEqual(reads, { title: 2, detail: 3 })
  } finally { close() }
})

test('an effect subscribed across mounts runs after the originating DOM update', () => {
  const left = document.createElement('main')
  const right = document.createElement('aside')
  const seen = []
  let read, write
  function Source() {
    ;[read, write] = useCell(0)
    return read
  }
  function Subscriber() {
    useEffect(() => { seen.push([read(), left.textContent]) })
    return 'subscriber'
  }
  const disposeSource = mount(left, jsx(Source, {}))
  const disposeSubscriber = mount(right, jsx(Subscriber, {}))
  try {
    flushSync(() => write(1))
    assert.deepEqual(seen, [[0, '0'], [1, '1']])
  } finally {
    disposeSubscriber()
    disposeSource()
  }
})

test('a live spread subscribes to sources from another mount without a second initial read', () => {
  const source = document.createElement('main')
  const target = document.createElement('aside')
  let read, write, reads = 0
  function Source() {
    ;[read, write] = useCell({ title: 'initial' })
    return null
  }
  function Subscriber() {
    return jsx('output', mergeProps(() => { reads++; return read() }))
  }
  const disposeSource = mount(source, jsx(Source, {}))
  const disposeSubscriber = mount(target, jsx(Subscriber, {}))
  try {
    const output = target.firstElementChild
    assert.equal(output.title, 'initial')
    assert.equal(reads, 1)
    flushSync(() => write({ id: 'updated' }))
    assert.equal(output.title, '')
    assert.equal(output.id, 'updated')
    assert.equal(reads, 2)
  } finally {
    disposeSubscriber()
    disposeSource()
  }
  assert.equal(count(read), 0)
})

test('automatic memo reads subscribe to the active branch and share the cached value', async () => {
  const root = document.createElement('main')
  let setLeft, setRight, choose, calls = 0
  const seen = []
  function App() {
    const [left, a] = useCell(1)
    const [right, b] = useCell(2)
    const [pick, select] = useCell(true)
    setLeft = a
    setRight = b
    choose = select
    const value = derive(() => { calls++; return pick() ? left() : right() })
    useEffect(() => { seen.push(value()) })
    return value
  }
  const stop = mount(root, jsx(App, {}))
  assert.equal(calls, 1)
  setRight(3)
  await Promise.resolve()
  assert.equal(calls, 1)
  choose(false)
  await Promise.resolve()
  assert.equal(root.textContent, '3')
  setLeft(9)
  await Promise.resolve()
  assert.equal(calls, 2)
  setRight(4)
  await Promise.resolve()
  assert.deepEqual(seen, [1, 3, 4])
  assert.equal(calls, 3)
  stop()
})

test('detached derived values retain identity without keeping subscriptions alive', () => {
  const root = document.createElement('main')
  let n, write, toggle, info, calls = 0
  function App() {
    ;[n, write] = useCell(0)
    const [show, change] = useCell(false)
    toggle = change
    const parity = derive(() => n() % 2)
    info = derive(() => { calls++; return { value: parity() } })
    return () => show() ? info().value : '-'
  }
  const stop = mount(root, jsx(App, {}))
  try {
    assert.equal(calls, 0)
    const first = info()
    assert.equal(first, info())
    assert.equal(count(n), 0)
    flushSync(() => toggle(true))
    assert.equal(count(n), 1)
    flushSync(() => toggle(false))
    assert.equal(count(n), 0)
    write(2)
    assert.equal(info(), first)
    write(3)
    assert.equal(calls, 1)
    flushSync(() => toggle(true))
    assert.equal(root.textContent, '1')
    assert.equal(calls, 2)
    assert.notEqual(info(), first)
  } finally { stop() }
  assert.equal(count(n), 0)
})

test('effects without reactive reads and explicit [] both run once per mount', () => {
  const root = document.createElement('main')
  const log = []
  let update
  function App() {
    const [n, set] = useCell(1)
    update = set
    useEffect(() => { log.push('start'); return () => log.push('stop') })
    useEffect(() => { log.push(n()); return () => log.push('release') }, [])
    return n
  }
  const stop = mount(root, jsx(App, {}))
  try {
    flushSync(() => update(2))
    assert.deepEqual(log, ['start', 1])
  } finally { stop() }
  assert.equal(log.length, 4)
  assert.ok(log.includes('release') && log.includes('stop'))
})

test('useEffect rejects manual dependencies in handwritten runtime code', () => {
  assert.throws(() => useEffect(() => {}, [1]), /useEffect/)
  assert.throws(() => useEffect(() => {}, () => []), /useEffect/)
})

test('a failed detached computation retries and caches the next successful result', () => {
  let attempts = 0
  const read = derive(() => {
    if (++attempts === 1) throw new Error('try again')
    return {}
  })
  assert.throws(read, /try again/)
  assert.equal(read(), read())
  assert.equal(attempts, 2)
})

test('a throwing teardown does not skip other effects or leave a subscription', () => {
  const root = document.createElement('main')
  const log = []
  let n
  function App() {
    ;[n] = useCell(4)
    useEffect(() => {
      const current = n()
      return () => log.push(current)
    })
    useEffect(() => () => { throw new Error('release failed') }, [])
    return n
  }
  const stop = mount(root, jsx(App, {}))
  assert.throws(stop, /release failed/)
  assert.deepEqual(log, [4])
  assert.equal(count(n), 0)
})

test('detached diamonds validate shared inputs once per publication, including passive reads', () => {
  const [source, write] = createSignal(1)
  const [, unrelated] = createSignal(0)
  let checks = 0, calls = 0, version = 0, read = source
  Object.defineProperty(source[cell], 'version', {
    get() { checks++; return version }, set(value) { version = value },
  })
  for (let i = 0; i < 12; i++) {
    const previous = read
    const a = derive(() => { calls++; return previous() + 1 })
    const b = derive(() => { calls++; return previous() + 2 })
    read = derive(() => { calls++; return a() + b() })
  }
  const first = read()
  checks = 0
  write(1)
  assert.equal(read(), first)
  assert.equal(checks, 0)
  unrelated(1)
  assert.equal(read(), first)
  assert.ok(checks <= 2)
  assert.equal(calls, 36)
  checks = 0
  const prepared = prepareRead(read)
  assert.equal(prepared.value, first)
  assert.ok(checks <= 2)
  write(2)
  checks = 0
  assert.equal(prepared.connect(), first + 2 ** 12)
  assert.ok(checks <= 5)
  assert.equal(calls, 72)
  assert.equal(count(source), 0)
})

test('caught derivation failures can recover when the input changes', () => {
  const log = []
  let write, source
  function App() {
    ;[source, write] = useCell(0)
    const result = derive(() => {
      if (!source()) throw new Error('empty')
      return source()
    })
    useEffect(() => {
      try { log.push(result()) } catch (error) { log.push(error.message) }
    })
    return null
  }
  const stop = mount(document.createElement('main'), jsx(App, {}))
  try {
    for (const n of [1, 0, 2]) flushSync(() => write(n))
    assert.deepEqual(log, ['empty', 1, 'empty', 2])
  } finally { stop() }
  assert.equal(count(source), 0)
})

for (const during of ['setup', 'cleanup']) {
  test('unmount during ' + during + ' balances every successful acquisition', async () => {
    const trace = []
    let stop, update
    function App() {
      const [read, write] = useCell(0)
      update = write
      useEffect(() => {
        const n = read()
        trace.push('acquire' + n)
        if (n === 1 && during === 'setup') stop()
        return () => {
          trace.push('release' + n)
          if (during === 'cleanup') stop()
        }
      })
      return null
    }
    stop = mount(document.createElement('main'), jsx(App, {}))
    update(1)
    await Promise.resolve()
    stop()
    assert.deepEqual(trace, during === 'setup'
      ? ['acquire0', 'release0', 'acquire1', 'release1']
      : ['acquire0', 'release0'])
  })
}

for (const phase of ['measure', 'write', 'effect']) {
  test('failure in ' + phase + ' preserves independent roots in the same commit', () => {
    let a, b
    const calls = []
    function Bad() {
      const [read, set] = useCell(0)
      a = set
      function check() { if (read() === 1) throw new Error('failed ' + phase) }
      if (phase === 'measure') useBeforeUpdate(check)
      if (phase === 'effect') useEffect(check)
      return phase === 'write' ? check : null
    }
    function Good() {
      const [read, set] = useCell(0)
      b = set
      useEffect(() => { calls.push(read()) })
      return read
    }
    const root = document.createElement('main')
    const stopA = mount(document.createElement('main'), jsx(Bad, {}))
    const stopB = mount(root, jsx(Good, {}))
    try {
      assert.throws(() => flushSync(() => { a(1); b(1) }), /failed/)
      assert.equal(root.textContent, '1')
      assert.deepEqual(calls, [0, 1])
      flushSync(() => { a(2); b(2) })
      assert.deepEqual(calls, [0, 1, 2])
    } finally { stopA(); stopB() }
  })
}

test('detached and subscribed graphs agree with direct evaluation across branch switches', () => {
  const inputs = Array.from({ length: 4 }, () => createSignal(0))
  const selected = derive(() => inputs[0][0]() % 2 ? inputs[1][0]() : inputs[2][0]())
  const twice = derive(() => selected() * 2)
  const combined = derive(() => twice() + selected() + inputs[3][0]())
  const expected = [0, 0, 0, 0]
  const root = document.createElement('main')
  let stop
  // Replay the same stream across subscriptions, including switches between equal outputs.
  let seed = 27
  for (let i = 0; i < 256; i++) {
    if (i % 16 === 0) stop = mount(root, combined)
    if (i % 16 === 8) { stop(); stop = undefined }
    seed = (seed * 16807) % 2147483647
    const index = seed % 4
    expected[index] = (seed >> 5) % 7
    flushSync(() => inputs[index][1](expected[index]))
    const result = expected[expected[0] % 2 ? 1 : 2] * 3 + expected[3]
    if (stop) assert.equal(root.textContent, String(result))
    assert.equal(combined(), result)
    if (!stop) for (const [read] of inputs) assert.equal(count(read), 0)
  }
})

test('uncompiled Hook calls get plain values and do not inherit a failed call frame', () => {
  const [n, set] = createSignal(0)
  function plain(value, callback) {
    assert.strictEqual(this, undefined)
    assert.equal(value, 0)
    assert.equal(callback, set)
    throw new Error('stop')
  }
  assert.throws(() => hookArgs.invoke(plain, null, hookArgs.live(n), set), /stop/)
  set(1)
  assert.equal(hookArgs.capture(plain)(0, 5), 5)
})

test('single-source computations and prepared reads allocate no dependency tables', () => {
  const [source, set] = createSignal(0)
  const Base = globalThis.Map
  let tables = 0
  let result
  try {
    globalThis.Map = class extends Base {
      constructor(...args) { super(...args); tables++ }
    }
    const twice = derive(() => source() + source())
    for (let i = 0; i < 20; i++) {
      set(i)
      result = prepareRead(twice).connect()
    }
  } finally { globalThis.Map = Base }
  assert.equal(result, 38)
  assert.equal(tables, 0)
})

test('a derived value releases extra inputs and reconnects after returning to one source', () => {
  const [n, set] = createSignal(0)
  const [offset, shift] = createSignal(10)
  const result = derive(() => n() ? n() + offset() : n())
  const root = document.createElement('main')
  const stop = mount(root, result)
  try {
    assert.equal(count(n), 1)
    assert.equal(count(offset), 0)
    flushSync(() => set(1))
    assert.equal(root.textContent, '11')
    assert.equal(count(offset), 1)
    flushSync(() => set(0))
    assert.equal(count(offset), 0)
    flushSync(() => shift(12))
    assert.equal(root.textContent, '0')
  } finally { stop() }
  assert.equal(count(n), 0)
  const prepared = prepareRead(result)
  set(2)
  assert.equal(prepared.connect(), 14)
  const again = mount(root, result)
  try {
    assert.equal(count(offset), 1)
    flushSync(() => shift(20))
    assert.equal(root.textContent, '22')
  } finally { again() }
  assert.equal(count(offset), 0)
  assert.equal(count(n), 0)
})

test('stable multi-input derivations reuse one table and forget inactive dependencies on failure', () => {
  const [choose, toggle] = createSignal(true)
  const [left, update] = createSignal(1)
  const [right, reset] = createSignal(10)
  const Base = globalThis.Map
  let tables = 0, writes = 0, calls = 0, value
  const result = derive(() => {
    calls++
    const n = choose() ? left() : right()
    if (n < 0) throw new Error('negative')
    return n
  })
  try {
    globalThis.Map = class extends Base {
      constructor(...args) { super(...args); tables++ }
      set(key, version) { writes++; return super.set(key, version) }
    }
    for (let i = 0; i < 100; i++) {
      update(i)
      value = result()
    }
  } finally { globalThis.Map = Base }
  assert.equal(value, 99)
  assert.equal(tables, 1)
  assert.equal(writes, 200)
  const host = document.createElement('main')
  const stop = mount(host, () => {
    try { return result() } catch { return 'error' }
  })
  try {
    flushSync(() => { toggle(false); reset(-1) })
    assert.equal(host.textContent, 'error')
    assert.equal(count(left), 0)
    const before = calls
    flushSync(() => update(300))
    assert.equal(calls, before)
    flushSync(() => reset(20))
    assert.equal(host.textContent, '20')
    flushSync(() => toggle(true))
    assert.equal(host.textContent, '300')
    assert.equal(count(right), 0)
  } finally { stop() }
  for (const read of [choose, left, right]) assert.equal(count(read), 0)
})

test('reused inputs distinguish zero and wide versions across changes in read order', () => {
  const [mode, select] = createSignal(0)
  const [left, setLeft] = createSignal(1)
  const [right, setRight] = createSignal(2)
  const [, unrelated] = createSignal(0)
  left[cell].version = 2 ** 32
  let runs = 0
  const value = derive(() => {
    runs++
    switch (mode()) {
      case 0: return left() + right()
      case 1: return right() - left()
      case 2: return 0
      default: return left() + left()
    }
  })
  assert.equal(value(), 3)
  select(1)
  assert.equal(value(), 1)
  unrelated(1)
  assert.equal(value(), 1)
  assert.equal(runs, 2)
  setLeft(5)
  assert.equal(value(), -3)
  select(2)
  assert.equal(value(), 0)
  setRight(12)
  assert.equal(value(), 0)
  assert.equal(runs, 4)
  select(3)
  assert.equal(value(), 10)
  setLeft(8)
  assert.equal(value(), 16)
  select(0)
  assert.equal(value(), 20)
  assert.equal(runs, 7)
})

test('two readers share a pair, deduplicate reads and expand only for a third subscriber', () => {
  const [read, write] = createSignal(1)
  const hosts = [0, 1, 2].map(() => document.createElement('main'))
  const stop = []
  try {
    stop.push(mount(hosts[0], () => read() + read()))
    const first = read[cell].subscriber
    stop.push(mount(hosts[1], read))
    assert.equal(Array.isArray(read[cell].subscribers), true)
    flushSync(() => write(2))
    assert.equal(count(read), 2)
    assert.equal(hosts[0].textContent, '4')
    assert.equal(hosts[1].textContent, '2')
    stop.push(mount(hosts[2], read))
    assert.equal(read[cell].subscribers instanceof Set, true)
    assert.equal(count(read), 3)
    stop.pop()()
    assert.equal(count(read), 2)
    assert.equal(Array.isArray(read[cell].subscribers), true)
    stop.pop()()
    assert.equal(read[cell].subscriber, first)
    flushSync(() => write(3))
    assert.equal(hosts[0].textContent, '6')
  } finally {
    for (const close of stop) close()
  }
  assert.equal(count(read), 0)
})

test('keyed row snapshots distinguish missing data, undefined and deferred accessors', () => {
  const root = document.createElement('main')
  let replace, reads = 0, calls = 0
  function Row(props) {
    assert.equal(Object.getPrototypeOf(props), null)
    return () => { reads++; return props.value }
  }
  function App() {
    const [props, set] = useCell({})
    replace = set
    return () => [jsx(Row, props(), 'row')]
  }
  const stop = mount(root, jsx(App, {}))
  try {
    flushSync(() => replace({}))
    assert.equal(reads, 1)
    flushSync(() => replace({ value: undefined }))
    assert.equal(reads, 2)
    flushSync(() => replace({ value: undefined }))
    assert.equal(reads, 2)
    const read = () => ++calls
    for (let n = 1; n <= 2; n++) {
      flushSync(() => replace({ get value() { return read() } }))
      assert.equal(calls, n)
      assert.equal(root.textContent, String(n))
    }
    flushSync(() => replace({}))
    assert.equal(root.textContent, '')
    assert.equal(reads, 5)
  } finally { stop() }
})
