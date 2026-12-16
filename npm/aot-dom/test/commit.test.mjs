import assert from 'node:assert/strict'
import { test } from '@crab-dev/wake/test'
import {
  flushSync, mount, useBeforeUpdate, useCell, useEffect, useImperativeHandle,
  useLayoutEffect, useSyncExternalStore,
} from '../dist/index.mjs'
import { jsx } from '../dist/jsx-runtime.mjs'

test('all roots measure old DOM before writes, then publish handles, layout and effects', () => {
  const left = document.createElement('div')
  const right = document.createElement('div')
  const writes = []
  const trace = []
  const handles = [{ current: null }, { current: null }]
  function App({ id }) {
    const [read, write] = useCell(0)
    writes.push(write)
    const dom = () => left.textContent + right.textContent
    useEffect(() => { read(); trace.push('effect ' + id + ' ' + dom()) })
    useLayoutEffect(() => {
      assert.equal(handles[id].current.value(), read())
      trace.push('layout ' + id + ' ' + dom())
    })
    useBeforeUpdate(() => { trace.push('before ' + id + ' ' + dom()) })
    useImperativeHandle(handles[id], () => ({ value: read }), [])
    return read
  }
  const a = mount(left, jsx(App, { id: 0 }))
  const b = mount(right, jsx(App, { id: 1 }))
  assert.deepEqual(trace, ['layout 0 0', 'effect 0 0', 'layout 1 00', 'effect 1 00'])
  trace.length = 0
  const result = flushSync(() => { writes[0](1); writes[1](2); return 'done' })
  assert.equal(result, 'done')
  assert.deepEqual(trace, [
    'before 0 00', 'before 1 00', 'layout 0 12', 'layout 1 12', 'effect 0 12', 'effect 1 12',
  ])
  a()
  b()
  assert.deepEqual(handles, [{ current: null }, { current: null }])
})

test('measurement and layout honor dependency changes and dispose their last cleanup once', () => {
  const root = document.createElement('div')
  const trace = []
  let set, tick
  function App() {
    const [read, write] = useCell(0)
    const [, unrelated] = useCell(0)
    set = write
    tick = unrelated
    forPhase(useBeforeUpdate, 'measure')
    forPhase(useLayoutEffect, 'layout')
    function forPhase(register, name) {
      register(() => {
        const label = name + ':' + root.textContent
        trace.push(label)
        return () => trace.push('clear ' + label)
      }, () => [read()])
    }
    return read
  }
  const dispose = mount(root, jsx(App, {}))
  tick(1)
  flushSync()
  assert.deepEqual(trace, ['layout:0'])
  set(1)
  flushSync()
  set(2)
  flushSync()
  dispose()
  dispose()
  assert.deepEqual(trace, [
    'layout:0', 'measure:0', 'clear layout:0', 'layout:1',
    'clear measure:0', 'measure:1', 'clear layout:1', 'layout:2', 'clear layout:2', 'clear measure:1',
  ])
})

test('a parent sees child handles during layout, ref callbacks release on change and removal', () => {
  const root = document.createElement('div')
  const trace = []
  let set, stop
  const object = { current: null }
  function Child(props) {
    useImperativeHandle(props.ref, () => ({ name: props.read() }), () => [props.read()])
    return jsx('input', {})
  }
  function Parent() {
    const [read, write] = useCell('a')
    set = write
    useLayoutEffect(() => { trace.push('layout ' + object.current.name) })
    const ref = value => {
      trace.push('attach ' + value.name)
      return () => trace.push('release ' + value.name)
    }
    return [jsx(Child, { ref: object, read }), jsx(Child, { ref, read })]
  }
  stop = mount(root, jsx(Parent, {}))
  set('b')
  flushSync()
  object.current = { name: 'replacement' }
  stop()
  assert.deepEqual(trace, ['attach a', 'layout a', 'release a', 'attach b', 'layout b', 'release b'])
  assert.equal(object.current.name, 'replacement')
})

test('a plain listener forwards the current handler, receiver, arguments and result', () => {
  const root = document.createElement('div')
  let replace, event
  function App() {
    const [handler, change] = useCell(() => function (n) { return this.base + n })
    replace = change
    event = function (...args) { return handler().apply(this, args) }
    return jsx('button', { onClick: e => { e.currentTarget.title = event.call({ base: 4 }, 2) } })
  }
  const stop = mount(root, jsx(App, {}))
  const original = event
  const button = root.firstChild
  button.click()
  assert.equal(button.title, '6')
  replace(() => function (n) { return this.base * n })
  assert.equal(original.call({ base: 3 }, 5), 15)
  flushSync()
  assert.equal(event, original)
  assert.equal(button, root.firstChild)
  button.click()
  assert.equal(button.title, '8')
  stop()
  button.title = 'detached'
  button.click()
  assert.equal(button.title, 'detached')
})

test('external snapshots close the subscription gap and batch writes without resubscribing', async () => {
  const root = document.createElement('div')
  let snapshot = { text: 'stale' }
  let notify, reads = 0, subscriptions = 0, releases = 0
  const seen = []
  function App() {
    const read = useSyncExternalStore(listener => {
      subscriptions++
      notify = listener
      snapshot = { text: 'ready' }
      return () => { releases++ }
    }, () => { reads++; return snapshot })
    useLayoutEffect(() => { seen.push([read(), root.textContent]) })
    return () => read().text
  }
  const stop = mount(root, jsx(App, {}))
  assert.deepEqual(seen, [[snapshot, 'ready']])
  notify()
  await Promise.resolve()
  assert.equal(seen.length, 1)
  snapshot = { text: 'skip' }
  notify()
  snapshot = { text: 'final' }
  notify()
  await Promise.resolve()
  assert.equal(seen.length, 2)
  assert.equal(seen[1][0], snapshot)
  assert.equal(seen[1][1], 'final')
  stop()
  stop()
  const previous = reads
  notify()
  assert.equal(reads, previous)
  assert.equal(subscriptions, 1)
  assert.equal(releases, 1)
})

test('an external snapshot error after subscribe releases the subscription during rollback', () => {
  const root = document.createElement('div')
  let subscribed = false, disposed = 0
  function App() {
    return useSyncExternalStore(() => {
      subscribed = true
      return () => { disposed++ }
    }, () => {
      if (subscribed) throw new Error('snapshot failed')
      return 1
    })
  }
  assert.throws(() => mount(root, jsx(App, {})), /snapshot failed/)
  assert.equal(disposed, 1)
  assert.equal(root.childNodes.length, 0)
})
