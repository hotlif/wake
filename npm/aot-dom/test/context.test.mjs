import assert from 'node:assert/strict'
import { test } from '@crab-dev/wake/test'
import {
  bind, createContext, createPortal, flushSync, mount, useCell, useContext, useContextReader,
  useEffect,
} from '../dist/index.mjs'
import { jsx } from '../dist/jsx-runtime.mjs'

test('a provider publishes one real object per commit to ordinary and portal readers', () => {
  const root = document.createElement('div')
  const target = document.createElement('div')
  const Theme = createContext({ name: 'default' })
  const first = { name: 'first' }
  const second = { name: 'second' }
  let writes, reads = 0, mounts = 0, releases = 0
  const events = []
  const snapshots = []
  function Badge() {
    mounts++
    const theme = useContextReader(Theme)
    const internal = useContext(Theme, true)
    snapshots.push(useContext(Theme))
    useEffect(() => { events.push(theme()) })
    useEffect(() => () => { releases++ }, [])
    return jsx('span', { children: () => theme().name + '/' + internal().name })
  }
  function App() {
    const [read, write] = useCell(first)
    const [, tick] = useCell(0)
    writes = { write, tick }
    return jsx(Theme.Provider, {
      value: bind(() => { reads++; return read() }),
      children: [jsx(Badge, {}), createPortal(jsx(Badge, {}), target)],
    })
  }
  const dispose = mount(root, jsx(App, {}))
  const badge = root.firstChild
  assert.equal(reads, 1)
  assert.equal(target.textContent, 'first/first')
  writes.write({ name: 'skipped' })
  writes.write(second)
  flushSync()
  assert.equal(reads, 2)
  assert.equal(root.textContent, 'second/second')
  assert.equal(target.textContent, 'second/second')
  assert.equal(root.firstChild, badge)
  assert.equal(mounts, 2)
  assert.equal(snapshots[0], first)
  assert.equal(events[2], second)
  assert.equal(events[3], second)
  writes.tick(1)
  flushSync()
  assert.equal(reads, 3)
  assert.equal(events.length, 4)
  dispose()
  writes.write(first)
  flushSync()
  assert.equal(releases, 2)
  assert.equal(reads, 3)
  assert.equal(target.childNodes.length, 0)
})

test('nested providers shadow only the same context, including inside a portal', () => {
  const root = document.createElement('div')
  const target = document.createElement('div')
  const Label = createContext('default')
  const Count = createContext(0)
  let update
  function Read() {
    const text = useContextReader(Label)
    const count = useContextReader(Count)
    return [text, ':', count, ' ']
  }
  function App() {
    const [text, setText] = useCell('outer')
    const [count, setCount] = useCell(1)
    update = () => { setText('changed'); setCount(2) }
    return jsx(Count.Provider, {
      get value() { return count() },
      children: jsx(Label.Provider, {
        value: bind(text),
        children: [jsx(Read, {}), jsx(Label.Provider, {
          value: 'inner', children: createPortal(jsx(Read, {}), target),
        })],
      }),
    })
  }
  const dispose = mount(root, jsx(App, {}))
  const independent = mount(target, jsx(Read, {}))
  assert.equal(target.textContent, 'inner:1 default:0 ')
  update()
  flushSync()
  assert.equal(root.textContent, 'changed:2 ')
  assert.equal(target.textContent, 'inner:2 default:0 ')
  dispose()
  assert.equal(target.textContent, 'default:0 ')
  independent()
})

test('context dependencies use Object.is and independent child state still updates', () => {
  const root = document.createElement('div')
  const Num = createContext(1)
  const trace = []
  let set, tick
  function Read() {
    const value = useContextReader(Num)
    const [local, change] = useCell(0)
    tick = change
    useEffect(() => { trace.push(value()) })
    return [value, ':', local]
  }
  function App() {
    const [value, change] = useCell(NaN)
    set = change
    return jsx(Num.Provider, { value: bind(value), children: jsx(Read, {}) })
  }
  const stop = mount(root, jsx(App, {}))
  set(1)
  set(NaN)
  tick(1)
  flushSync()
  assert.equal(root.textContent, 'NaN:1')
  set(0)
  flushSync()
  set(-0)
  flushSync()
  assert.deepEqual(trace, [NaN, 0, -0])
  stop()
})
