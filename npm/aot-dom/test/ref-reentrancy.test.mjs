import assert from 'node:assert/strict'
import { test } from '@crab-dev/wake/test'
import {
  flushSync, mergeProps, mergeRefs, mount, useCell, useImperativeHandle, useSyncExternalStore,
} from '../dist/index.mjs'
import { jsx } from '../dist/jsx-runtime.mjs'

test('a failed ref replacement can reconnect the last successful ref', () => {
  const root = document.createElement('main')
  const calls = []
  let write
  function App() {
    const [failed, set] = useCell(false)
    write = set
    const ref = node => { calls.push(node ? 'attach' : 'clear') }
    function broken() { throw new Error('attach failed') }
    return jsx('input', { get ref() { return failed() ? broken : ref } })
  }
  const dispose = mount(root, jsx(App, {}))
  try {
    assert.throws(() => flushSync(() => write(true)), /attach failed/)
    flushSync(() => write(false))
  } finally { dispose() }
  assert.deepEqual(calls, ['attach', 'clear', 'attach', 'clear'])
})

test('ref cleanup preserves the first thrown value and releases every resource once', () => {
  const root = document.createElement('main')
  const calls = []
  const ref = mergeRefs(
    () => () => { calls.push('first'); throw new Error('later') },
    () => () => { calls.push('second'); throw null },
  )
  const dispose = mount(root, jsx('input', { get ref() { return ref } }))
  let caught
  try { dispose() } catch (error) { caught = error }
  dispose()
  assert.deepEqual(calls, ['second', 'first'])
  assert.equal(root.childNodes.length, 0)
  assert.equal(caught, null)
})

for (const phase of ['create', 'ref', 'subscribe']) {
  test('disposing during ' + phase + ' stops publication and releases late resources', () => {
    const root = document.createElement('main')
    const calls = []
    let write
    function Child() {
      if (phase === 'subscribe') {
        useSyncExternalStore(() => {
          dispose()
          return () => calls.push('release')
        }, () => 0)
      } else {
        const refs = mergeRefs(
          () => { calls.push('attach'); dispose(); return () => calls.push('release') },
          () => calls.push('late'),
        )
        useImperativeHandle(refs, () => {
          if (phase === 'create') dispose()
          return {}
        }, [])
      }
      return jsx('div', {})
    }
    function App() {
      const [visible, set] = useCell(false)
      write = set
      return () => visible() && jsx(Child, {})
    }
    const dispose = mount(root, jsx(App, {}))
    flushSync(() => write(true))
    dispose()
    assert.deepEqual(calls, phase === 'create' ? [] : phase === 'ref' ? ['attach', 'release'] : ['release'])
    assert.equal(root.childNodes.length, 0)
  })
}

for (const mode of ['branch', 'list', 'replace', 'remove']) {
  test('disposing during ' + mode + ' cleanup cancels new children', () => {
    const root = document.createElement('main')
    const calls = []
    let write
    function Next() { calls.push('next'); return jsx('i', {}) }
    function App() {
      const [changed, set] = useCell(false)
      write = set
      const first = jsx('button', { ref(node) { if (!node) dispose() } }, mode === 'branch' ? undefined : 1)
      const kept = jsx('span', {}, 2)
      return () => {
        if (!changed()) return mode === 'branch' ? first : [first, kept]
        if (mode === 'remove') return [kept, jsx(Next, {}, 3)]
        if (mode === 'replace') return [jsx(Next, {}, 3)]
        return jsx(Next, {})
      }
    }
    const dispose = mount(root, jsx(App, {}))
    flushSync(() => write(true))
    assert.deepEqual(calls, [])
    assert.equal(root.childNodes.length, 0)
  })
}

test('disposing from the previous ref cancels its replacement', async () => {
  const root = document.createElement('main')
  const calls = []
  let change
  function App() {
    const [read, set] = useCell(false)
    change = set
    const previous = node => {
      calls.push(node ? 'attach' : 'clear')
      if (!node) dispose()
    }
    const next = () => calls.push('replacement')
    return jsx('input', { get ref() { return read() ? next : previous } })
  }
  const dispose = mount(root, jsx(App, {}))
  change(true)
  await Promise.resolve()
  assert.equal(root.childNodes.length, 0)
  dispose()
  assert.deepEqual(calls, ['attach', 'clear'])
})

test('a ref that disposes during a spread update releases its returned cleanup immediately', () => {
  const root = document.createElement('main')
  const calls = []
  let change
  function App() {
    const [read, set] = useCell({})
    change = set
    return jsx('button', mergeProps(read))
  }
  const dispose = mount(root, jsx(App, {}))
  const button = root.firstElementChild
  flushSync(() => change({
    ref() {
      calls.push('attach')
      dispose()
      return () => calls.push('clear')
    },
    onClick() { calls.push('click') },
  }))
  calls.push('committed')
  dispose()
  button.click()
  assert.equal(root.childNodes.length, 0)
  assert.deepEqual(calls, ['attach', 'clear', 'committed'])
})

test('a ref can dispose an array branch before its next sibling mounts', () => {
  const root = document.createElement('main')
  const calls = []
  let change
  function Sibling() {
    calls.push('sibling')
    return jsx('input', {})
  }
  function App() {
    const [read, set] = useCell(false)
    change = set
    return () => read() && [
      jsx('button', { ref(node) { if (node) dispose() } }),
      jsx(Sibling, {}),
    ]
  }
  const dispose = mount(root, jsx(App, {}))
  flushSync(() => change(true))
  assert.deepEqual(calls, [])
  assert.equal(root.childNodes.length, 0)
})

for (const keyed of [false, true]) {
  test(`disposing during merged ref publication cancels later refs in a ${keyed ? 'keyed batch' : 'branch'}`, () => {
    const root = document.createElement('main')
    const calls = []
    let change, button
    function App() {
      const [read, set] = useCell(false)
      change = set
      const ref = mergeRefs(
        node => { calls.push(node ? 'first' : 'clear first') },
        node => {
          button = node
          calls.push('second')
          dispose()
          return () => calls.push('clear second')
        },
        () => calls.push('late'),
      )
      return () => {
        if (!read()) return null
        const item = jsx('button', { ref, onClick() { calls.push('click') } }, keyed ? 1 : undefined)
        return keyed ? [item, jsx('input', { ref: () => calls.push('sibling') }, 2)] : item
      }
    }
    const dispose = mount(root, jsx(App, {}))
    flushSync(() => change(true))
    dispose()
    button.click()
    assert.equal(root.childNodes.length, 0)
    assert.deepEqual(calls, ['first', 'second', 'clear second', 'clear first'])
  })
}
