import assert from 'node:assert/strict'
import { test } from '@crab-dev/wake/test'
import { flushSync, mount, useCell, useEffect } from '../dist/index.mjs'
import { derive, jsx } from '../dist/jsx-runtime.mjs'

for (const peerWrite of [false, true]) {
  test('a write from ' + (peerWrite ? 'a healthy root' : 'a failing effect') +
    ' can notify a derived subscriber in the next batch', async () => {
    const root = document.createElement('main')
    const peer = document.createElement('aside')
    const seen = []
    let write, trigger
    function App() {
      const [n, set] = useCell(0)
      write = set
      const twice = derive(() => n() * 2)
      useEffect(() => {
        if (n() !== 1) return
        if (!peerWrite) set(2)
        throw new Error('failed')
      })
      useEffect(() => { seen.push(twice()) })
      return n
    }
    function Peer() {
      const [run, set] = useCell(false)
      trigger = set
      useEffect(() => { if (run()) write(2) })
    }
    const stop = mount(root, jsx(App, {}))
    const close = mount(peer, jsx(Peer, {}))
    try {
      assert.throws(() => flushSync(() => { write(1); if (peerWrite) trigger(true) }), /failed/)
      await Promise.resolve()
      assert.equal(root.textContent, '2')
      assert.deepEqual(seen, [0, 4])
    } finally { close(); stop() }
  })
}

test('a skipped derived binding waits for its next source write to recover', async () => {
  const root = document.createElement('main')
  const reads = []
  let write, tick
  function App() {
    const [value, set] = useCell(0)
    const [other, update] = useCell('a')
    write = set
    tick = update
    const twice = derive(() => value() * 2)
    return [() => {
      const n = value()
      reads.push(n)
      if (n === 1) throw new Error('failed binding')
      return n
    }, ':', twice, ':', other]
  }
  const stop = mount(root, jsx(App, {}))
  try {
    assert.throws(() => flushSync(() => write(1)), /failed binding/)
    tick('b')
    await Promise.resolve()
    assert.equal(root.textContent, '0:0:b')
    assert.deepEqual(reads, [0, 1])
    write(2)
    write(3)
    await Promise.resolve()
    assert.equal(root.textContent, '3:6:b')
    assert.deepEqual(reads, [0, 1, 3])
  } finally { stop() }
})

test('an effect skipped after a sibling throws resumes without replaying the failed effect', async () => {
  const root = document.createElement('main')
  const log = []
  let write, tick
  function App() {
    const [value, set] = useCell(0)
    const [other, update] = useCell('a')
    write = set
    tick = update
    const twice = derive(() => value() * 2)
    useEffect(() => {
      const n = value()
      log.push('first ' + n)
      if (n === 1) throw new Error('failed effect')
    })
    useEffect(() => {
      const n = twice()
      log.push('second ' + n)
      return () => log.push('release ' + n)
    })
    return other
  }
  const stop = mount(root, jsx(App, {}))
  try {
    assert.throws(() => flushSync(() => write(1)), /failed effect/)
    tick('b')
    await Promise.resolve()
    assert.equal(root.textContent, 'b')
    assert.deepEqual(log, ['first 0', 'second 0', 'first 1'])
    write(2)
    await Promise.resolve()
    assert.deepEqual(log, ['first 0', 'second 0', 'first 1', 'first 2', 'release 0', 'second 4'])
  } finally { stop() }
  assert.equal(log.at(-1), 'release 4')
})

test('shared derivations recover through both arms of a skipped diamond after repeated failures', () => {
  const root = document.createElement('main')
  const peer = document.createElement('aside')
  let write, shared
  const seen = []
  function App() {
    const [value, set] = useCell(0)
    write = set
    shared = derive(() => value() * 2)
    const left = derive(() => shared() + 1)
    const right = derive(() => shared() - 1)
    const pair = derive(() => left() + '/' + right())
    useEffect(() => { seen.push(pair()) })
    return [() => {
      if (value() % 2) throw new Error('odd value')
      return value()
    }, ':', pair]
  }
  const stop = mount(root, jsx(App, {}))
  const stopPeer = mount(peer, shared)
  try {
    for (const n of [1, 3]) {
      assert.throws(() => flushSync(() => write(n)), /odd value/)
      assert.equal(peer.textContent, String(n * 2))
      assert.deepEqual(seen, ['1/-1'])
    }
    flushSync(() => write(4))
    assert.equal(root.textContent, '4:9/7')
    assert.equal(peer.textContent, '8')
    assert.deepEqual(seen, ['1/-1', '9/7'])
  } finally {
    stopPeer()
    stop()
  }
})
