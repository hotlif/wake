import assert from 'node:assert/strict'
import { test } from '@crab-dev/wake/test'
import {
  createContext, createPortal, flushSync, mount, useBeforeUpdate, useCell,
  useContextReader, useLayoutEffect, useSyncExternalStore,
} from '../dist/index.mjs'
import { derive, jsx } from '../dist/jsx-runtime.mjs'

async function switchSource(from, to, portal) {
  const root = document.createElement('main')
  const target = portal ? document.createElement('aside') : root
  const Context = createContext('missing')
  const trace = [], evaluations = []
  const writes = {}
  let select, listener, external = 'a', reads = 0, releases = 0
  function subscribe(notify) {
    listener = notify
    return () => { listener = undefined; releases++ }
  }
  function Consumer() {
    const [state, setState] = useCell('a')
    const [base, setBase] = useCell('A')
    const [key, setKey] = useCell(from)
    select = setKey
    writes.state = setState
    writes.derived = value => setBase(value.toUpperCase())
    writes.external = value => { external = value; listener() }
    const sources = {
      state, derived: derive(() => base().toLowerCase()),
      context: useContextReader(Context),
      external: useSyncExternalStore(subscribe, () => external),
    }
    const selected = derive(() => {
      const source = key()
      evaluations.push(source)
      const value = sources[source]()
      if (value === 'invalid') throw new Error('invalid snapshot')
      return value
    })
    useBeforeUpdate(() => { trace.push('before ' + target.textContent) }, () => [selected()])
    useLayoutEffect(() => { trace.push('layout ' + target.textContent) }, () => [selected()])
    return jsx('span', { children: () => { reads++; return selected() } })
  }
  function App() {
    const [value, set] = useCell('a')
    writes.context = set
    const child = jsx(Consumer, {})
    return jsx(Context.Provider, {
      get value() { return value() },
      children: portal ? createPortal(child, target) : child,
    })
  }
  const stop = mount(root, jsx(App, {}))
  const node = target.firstElementChild
  try {
    assert.equal(node.textContent, 'a')
    flushSync(() => select(to))
    flushSync(() => writes[from]('stale'))
    assert.deepEqual(evaluations, [from, to])
    assert.equal(reads, 1)
    assert.deepEqual(trace, ['layout a'])
    // A failed measurement must leave the last DOM intact and allow recovery.
    assert.throws(() => flushSync(() => writes[to]('invalid')), /invalid snapshot/)
    assert.equal(node.textContent, 'a')
    writes[to]('skipped')
    writes[to]('b')
    await Promise.resolve()
    assert.equal(target.firstElementChild, node)
    assert.equal(node.textContent, 'b')
    assert.equal(reads, 2)
    assert.deepEqual(trace, ['layout a', 'before a', 'layout b'])
    writes[to]('pending')
  } finally { stop() }
  await Promise.resolve()
  assert.equal(target.textContent, '')
  assert.equal(reads, 2)
  assert.equal(trace.length, 3)
  assert.equal(releases, 1)
  assert.equal(listener, undefined)
}

const sources = ['state', 'derived', 'context', 'external']
for (const from of sources) {
  for (const to of sources) {
    if (from === to) continue
    for (const portal of [false, true]) {
      test((portal ? 'portal' : 'local') + ' switches equal inputs from ' + from + ' to ' + to,
        () => switchSource(from, to, portal))
    }
  }
}
