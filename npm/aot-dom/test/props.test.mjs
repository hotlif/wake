import assert from 'node:assert/strict'
import { afterEach, test } from '@crab-dev/wake/test'
import * as dom from '../dist/dom.mjs'
import { mount, useCell, flushSync, bind } from '../dist/index.mjs'
import * as runtime from '../dist/jsx-runtime.mjs'
import * as development from '../dist/jsx-dev-runtime.mjs'

const { jsx } = runtime
const container = () => document.body.appendChild(document.createElement('main'))
afterEach(() => document.body.replaceChildren())

test('spread keys are live, ordered and independent of ordinary bindings', () => {
  const root = container()
  let change, reads = 0, titles = 0, labels = 0
  function App() {
    const [read, set] = useCell({ disabled: true, title: 'loading', children: 'busy' })
    change = set
    return jsx('button', runtime.mergeProps(
      { get title() { titles++; return 'ready' }, children: 'idle' },
      () => { reads++; return read() },
      { 'aria-label': bind(() => { labels++; return 'save' }, []), type: 'button' },
    ))
  }
  const close = mount(root, jsx(App, {}))
  const button = root.querySelector('button')
  assert.equal(development.mergeProps, runtime.mergeProps)
  assert.equal(button.title, 'loading')
  assert.equal(button.textContent, 'busy')
  assert.equal(button.disabled, true)
  assert.deepEqual([reads, titles, labels], [1, 0, 1])
  flushSync(() => change({ type: 'submit', title: undefined, 'data-step': 2 }))
  assert.equal(button.hasAttribute('title'), false)
  assert.equal(button.textContent, 'idle')
  assert.equal(button.disabled, false)
  assert.equal(button.type, 'button')
  assert.equal(button.getAttribute('data-step'), '2')
  flushSync(() => change(null))
  assert.equal(root.querySelector('button'), button)
  assert.equal(button.hasAttribute('data-step'), false)
  assert.equal(button.title, 'ready')
  assert.deepEqual([reads, titles, labels], [3, 1, 1])
  close()
})

test('component forwarding tracks added, removed and shadowed own properties', () => {
  const root = container()
  let change, view, runs = 0
  function Child(props) {
    runs++
    view = props
    return jsx('output', runtime.mergeProps(props, { children: () => Object.keys(props).sort().join('/') }))
  }
  function Parent() {
    const [read, set] = useCell(Object.assign(Object.create({ inherited: 'skip' }), { title: 'first' }))
    change = set
    return jsx(Child, runtime.mergeProps(false, read, null))
  }
  const close = mount(root, jsx(Parent, {}))
  const output = root.querySelector('output')
  assert.equal(output.textContent, 'title')
  const source = { id: 'second', get title() { return this.id } }
  flushSync(() => change(source))
  assert.equal(view.title, 'second')
  assert.equal(output.id, 'second')
  assert.equal(output.textContent, 'id/title')
  flushSync(() => change({}))
  assert.equal(Object.hasOwn(view, 'title'), false)
  assert.equal(output.hasAttribute('id'), false)
  assert.equal(output.textContent, '')
  assert.equal(runs, 1)
  const special = runtime.mergeProps(JSON.parse('{"__proto__":{"x":1},"constructor":"own"}'))
  assert.equal(special.constructor, 'own')
  assert.equal(special.__proto__.x, 1)
  assert.equal(special.x, undefined)
  close()
})

test('keyed props defer creating accessors until a component inspects its own properties', () => {
  const root = container()
  const define = Object.defineProperty
  let current, write, accessors = 0
  function Row(props) {
    current = props
    return jsx('output', { children: () => props.marker })
  }
  function App() {
    const [read, set] = useCell({ marker: 'first' })
    write = set
    return () => [jsx(Row, read(), 'row')]
  }
  Object.defineProperty = function (object, name, descriptor) {
    if (name === 'marker' && descriptor.get) accessors++
    return define(object, name, descriptor)
  }
  let close
  try {
    close = mount(root, jsx(App, {}))
    assert.equal(root.textContent, 'first')
    assert.equal(accessors, 0)
    flushSync(() => write({ marker: 'second', extra: 1 }))
    assert.equal(root.textContent, 'second')
    assert.equal(accessors, 0)
    assert.deepEqual(Object.keys(current), ['marker', 'extra'])
    assert.equal(Object.getOwnPropertyDescriptor(current, 'marker').get(), 'second')
    assert.equal(accessors, 1)
    flushSync(() => write({ extra: 2 }))
    assert.deepEqual(Object.keys(current), ['extra'])
    assert.equal(root.textContent, '')
  } finally {
    Object.defineProperty = define
    close?.()
  }
})

test('event and ref reassignment detaches each previous binding exactly once', () => {
  const root = container()
  const calls = []
  const first = { onClick: () => calls.push('a'), ref: n => {
    calls.push(n ? 'attached' : 'null')
    return () => calls.push('cleared')
  } }
  const ref = { current: null }
  let change
  function App() {
    const [read, set] = useCell(first)
    change = set
    return jsx('button', runtime.mergeProps(read))
  }
  const close = mount(root, jsx(App, {}))
  const button = root.querySelector('button')
  button.click()
  flushSync(() => change({ ...first, title: 'other' }))
  button.click()
  flushSync(() => change({ ref, onClick: () => calls.push('b') }))
  assert.equal(ref.current, button)
  button.click()
  flushSync(() => change({}))
  assert.equal(ref.current, null)
  button.click()
  flushSync(() => change(first))
  close()
  close()
  button.click()
  assert.deepEqual(calls, ['attached', 'a', 'a', 'cleared', 'b', 'attached', 'cleared'])
})

test('listener cleanup preserves its order relative to a later ref', () => {
  const root = container()
  const calls = []
  const close = mount(root, jsx('button', {
    onClick: () => calls.push('click'),
    ref(node) {
      return () => { calls.push('ref'); node.click() }
    },
  }))
  const button = root.firstElementChild
  close()
  button.click()
  assert.deepEqual(calls, ['ref', 'click'])
})

test('merged refs clean up in reverse order, survive reassignment and roll back a failed mount', () => {
  const root = container()
  const ref = { current: null }
  const calls = []
  const callback = node => { calls.push(node ? 'on' : 'off') }
  const combined = dom.mergeRefs(ref, callback, false, null, () => () => calls.push('release'))
  const close = mount(root, jsx('div', { ref: combined }))
  assert.equal(ref.current, root.firstChild)
  ref.current = root
  close()
  assert.equal(ref.current, root)
  assert.deepEqual(calls, ['on', 'release', 'off'])
  assert.throws(() => mount(root, jsx('div', {
    ref: dom.mergeRefs(callback, () => { throw new Error('bad ref') }),
  })), /bad ref/)
  assert.deepEqual(calls.slice(-2), ['on', 'off'])
  assert.equal(root.childNodes.length, 0)
})

test('partial binding failures and throwing ref cleanups do not leak listeners or refs', () => {
  const root = container()
  const ref = { current: null }
  assert.throws(() => mount(root, jsx('input', {
    get ref() { return ref },
    get title() { throw new Error('title failed') },
  })), /title failed/)
  assert.equal(ref.current, null)
  let calls = 0
  const close = mount(root, jsx('button', runtime.mergeProps({
    ref() { return () => { throw new Error('ref failed') } },
    onClick() { calls++ },
  })))
  const button = root.firstChild
  assert.throws(close, /ref failed/)
  button.click()
  assert.equal(calls, 0)
  assert.equal(root.childNodes.length, 0)
})

test('a newly inserted keyed spread evaluates once and a stable Fragment forwards new children', () => {
  const root = container()
  let change
  const evaluations = []
  function App() {
    const [read, set] = useCell([])
    change = set
    return [
      () => read().map(key => jsx('button', runtime.mergeProps(() => {
        evaluations.push(key)
        return { title: key }
      }), key)),
      () => jsx(runtime.Fragment, { children: read().join(',') }, 'summary'),
    ]
  }
  const close = mount(root, jsx(App, {}))
  flushSync(() => change(['a']))
  assert.deepEqual(evaluations, ['a'])
  assert.equal(root.textContent, 'a')
  flushSync(() => change(['b', 'a']))
  assert.deepEqual(evaluations, ['a', 'b', 'a'])
  assert.equal(root.textContent, 'b,a')
  close()
})
