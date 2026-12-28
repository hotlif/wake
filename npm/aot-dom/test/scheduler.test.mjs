import assert from 'node:assert/strict'
import { test } from '@crab-dev/wake/test'
import { flushSync, mount, useCell, useLayoutEffect, useBeforeUpdate } from '../dist/index.mjs'
import { jsxDEV } from '../dist/jsx-dev-runtime.mjs'
import { cell } from '../dist/scope.mjs'

for (const indirect of [false, true]) {
  test('development identifies a repeated layout job ' + (indirect ? 'through a peer' : 'directly'), () => {
    const root = document.createElement('main')
    let start, calls = 0
    function App() {
      const [left, setLeft] = useCell(0)
      const [right, setRight] = useCell(0)
      start = setLeft
      function advance(value, write) {
        if (!value || ++calls > 300) return
        flushSync(() => write(value + 1))
      }
      useLayoutEffect(() => advance(left(), indirect ? setRight : setLeft))
      if (indirect) useLayoutEffect(() => advance(right(), setLeft))
      return null
    }
    const stop = mount(root, jsxDEV(App, {}))
    try {
      assert.throws(() => flushSync(() => start(1)), /Repeated AOT DOM task .*layout.*scope/)
      assert.ok(calls < 300)
    } finally { stop() }
  })
}

test('a wide batch coalesces notifications, keeps later versions and drops pending jobs', async () => {
  const root = document.createElement('main')
  const writes = [], sources = []
  let bindings = 0, measurements = 0
  function Row() {
    const [value, set] = useCell(0)
    writes.push(set)
    sources.push(value[cell])
    useBeforeUpdate(() => { measurements++ })
    return () => { bindings++; return value() }
  }
  const stop = mount(root, Array.from({ length: 256 }, () => jsxDEV(Row, {})))
  try {
    flushSync(() => {
      for (const write of writes) { write(1); write(1); write(2) }
    })
    assert.equal(bindings, 512)
    assert.equal(measurements, 256)
    assert.equal(root.textContent, '2'.repeat(256))
    for (let i = 0; i < 150; i++) flushSync(() => writes[0](3 + i))
    assert.equal(bindings, 662)
    for (const write of writes) write(-1)
  } finally { stop() }
  await Promise.resolve()
  assert.equal(bindings, 662)
  assert.ok(sources.every(source => !source.subscriber && !source.subscribers))
})

test('measurements that keep the next queue alive report the repeating scope', () => {
  const root = document.createElement('main')
  let start, calls = 0
  function App() {
    const [value, set] = useCell(0)
    start = set
    useBeforeUpdate(() => { if (++calls < 300) set(value() + 1) })
    return null
  }
  const stop = mount(root, jsxDEV(App, {}))
  try {
    start(1)
    assert.throws(() => {
      for (let i = 0; i < 300; i++) flushSync()
    }, /Repeated AOT DOM task .*measurement.*scope/)
  } finally { stop() }
})

test('two notifications share one queued job and disposal cancels the next one', async () => {
  const root = document.createElement('main')
  let read, write, notified = 0, executed = 0
  function App() {
    ;[read, write] = useCell('a')
    return () => read().toUpperCase()
  }
  const stop = mount(root, jsxDEV(App, {}))
  const job = read[cell].subscriber
  const { notify, run } = job
  job.notify = function (...args) { notified++; return notify.apply(this, args) }
  job.run = function (...args) { executed++; return run.apply(this, args) }
  try {
    write('b')
    write('c')
    write('c')
    assert.equal(job.root.queued, 1)
    assert.deepEqual([notified, executed], [2, 0])
    await Promise.resolve()
    assert.equal(root.textContent, 'C')
    assert.deepEqual([notified, executed, job.root.queued], [2, 1, 0])
    write('d')
    assert.equal(job.root.queued, 1)
  } finally { stop() }
  await Promise.resolve()
  assert.deepEqual([notified, executed, job.root.queued], [3, 1, 0])
})
