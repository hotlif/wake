import assert from 'node:assert/strict'
import { test } from '@crab-dev/wake/test'
import {
  ErrorBoundary, flushSync, mount, useBeforeUpdate, useCell, useEffect, useImperativeHandle,
  useLayoutEffect,
} from '../dist/index.mjs'
import { jsx } from '../dist/jsx-runtime.mjs'

test('disposing from a measurement also cancels later dependency reads', () => {
  const root = document.createElement('main')
  const reads = []
  let write
  function App() {
    const [n, set] = useCell(0)
    write = set
    useBeforeUpdate(() => stop())
    useBeforeUpdate(() => {}, () => { reads.push(n()); return [n()] })
    return n
  }
  const stop = mount(root, jsx(App, {}))
  flushSync(() => write(1))
  assert.deepEqual(reads, [0])
  assert.equal(root.childNodes.length, 0)
})

for (const phase of ['cleanup', 'fallback']) {
  test('disposing in boundary ' + phase + ' cancels the remaining fallback work', () => {
    const root = document.createElement('main')
    const calls = []
    let write
    function Child() {
      const [n, set] = useCell(0)
      write = set
      useEffect(() => () => {
        calls.push('cleanup')
        if (phase === 'cleanup') stop()
      }, [])
      return () => { if (n()) throw new Error('failed'); return 0 }
    }
    const stop = mount(root, ErrorBoundary({
      children: jsx(Child, {}),
      fallback() {
        calls.push('fallback')
        stop()
        return jsx(() => { calls.push('render'); return 'late' }, {})
      },
    }))
    flushSync(() => write(1))
    assert.deepEqual(calls, phase === 'cleanup' ? ['cleanup'] : ['cleanup', 'fallback'])
    assert.equal(root.childNodes.length, 0)
  })
}

test('releasing the last measurement removes its path from the parent', async () => {
  const root = document.createElement('main')
  let update, tick
  function Child() {
    useBeforeUpdate(() => { throw new Error('measure') })
    const [read, set] = useCell(0)
    update = set
    return read
  }
  function Parent() {
    const [, set] = useCell(0)
    tick = set
    return ErrorBoundary({ children: jsx(Child, {}), fallback: () => 'done' })
  }
  const stop = mount(root, jsx(Parent, {}))
  try {
    // Remove the measured subtree without scheduling it in the first place.
    tick(1)
    await Promise.resolve()
    assert.equal(root.textContent, 'done')
    const enqueue = globalThis.queueMicrotask
    let tasks = 0
    try {
      globalThis.queueMicrotask = fn => { tasks++; enqueue(fn) }
      update(1)
      tick(2)
    } finally { globalThis.queueMicrotask = enqueue }
    assert.equal(tasks, 0)
  } finally { stop() }
})

test('a nested flush can release a branch still scheduled in the enclosing flush', () => {
  const root = document.createElement('main')
  const peer = document.createElement('aside')
  let fail, trigger
  function Inner() {
    const [read, set] = useCell(false)
    fail = set
    return () => {
      if (read()) throw new Error('inner')
      return 'initial'
    }
  }
  function Peer() {
    const [read, set] = useCell(false)
    trigger = set
    useBeforeUpdate(() => flushSync(() => fail(true)))
    return () => String(read())
  }
  const stop = mount(root, ErrorBoundary({ children: jsx(Inner, {}), fallback: e => e.message }))
  const close = mount(peer, jsx(Peer, {}))
  try {
    flushSync(() => { trigger(true); fail(true); fail(false) })
    assert.equal(root.textContent, 'inner')
    assert.equal(peer.textContent, 'true')
  } finally { close(); stop() }
})

for (const sync of [false, true]) {
  test('a measurement failure cancels the old queue and leaves other roots usable ' +
    (sync ? 'during flushSync' : 'in a microtask'), async () => {
    const root = document.createElement('main')
    const other = document.createElement('aside')
    const trace = []
    const measurements = []
    let update, advance
    function Child() {
      const [n, set] = useCell(0)
      update = set
      useBeforeUpdate(() => { throw new Error('measurement') })
      useEffect(() => () => { trace.push('release') }, [])
      return () => { trace.push(n()); return n() }
    }
    function Other() {
      const [n, set] = useCell(0)
      advance = set
      useBeforeUpdate(() => { measurements.push(root.textContent) })
      return n
    }
    const stop = mount(root, ErrorBoundary({
      children: jsx(Child, {}),
      fallback(error) { trace.push(error.message); return 'recovered' },
    }))
    const close = mount(other, jsx(Other, {}))
    try {
      update(1)
      advance(1)
      if (sync) flushSync()
      else await Promise.resolve()
      assert.equal(root.textContent, 'recovered')
      assert.equal(other.textContent, '1')
      assert.deepEqual(measurements, ['0'])
      update(2)
      advance(2)
      await Promise.resolve()
      assert.equal(other.textContent, '2')
      assert.deepEqual(measurements, ['0', 'recovered'])
    } finally { stop(); close() }
    assert.deepEqual(trace, [0, 'release', 'measurement'])
  })
}

for (const phase of ['write', 'handle', 'layout', 'effect', 'measure']) for (const sync of [false, true]) {
  test('a failing ' + phase + ' fallback reaches the outer boundary exactly once ' +
    (sync ? 'during flushSync' : 'in a microtask'), async () => {
    const root = document.createElement('main')
    const peer = document.createElement('aside')
    const trace = []
    let update, advance
    function Peer() {
      const [n, set] = useCell(0)
      advance = set
      return n
    }
    function Child() {
      const [n, set] = useCell(0)
      update = set
      function check() { if (n()) throw new Error(phase) }
      if (phase === 'measure') useBeforeUpdate(check)
      if (phase === 'handle') useImperativeHandle({ current: null }, check, () => [n()])
      if (phase === 'layout') useLayoutEffect(check)
      if (phase === 'effect') useEffect(check)
      useEffect(() => () => { trace.push('released') }, [])
      return phase === 'write' ? check : n
    }
    const stop = mount(root, ErrorBoundary({
      children: ErrorBoundary({
        children: jsx(Child, {}),
        fallback(error) { trace.push(error.message); throw new Error('fallback') },
      }),
      fallback(error) { trace.push(error.message); return 'outer' },
    }))
    const close = mount(peer, jsx(Peer, {}))
    try {
      update(1)
      advance(1)
      if (sync) flushSync()
      else await Promise.resolve()
      assert.equal(root.textContent, 'outer')
      assert.equal(peer.textContent, '1')
      update(2)
      advance(2)
      await Promise.resolve()
      assert.equal(peer.textContent, '2')
      assert.equal(root.textContent, 'outer')
    } finally { close(); stop() }
    assert.deepEqual(trace, ['released', phase, 'fallback'])
  })
}
