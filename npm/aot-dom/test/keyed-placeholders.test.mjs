import assert from 'node:assert/strict'
import { test } from '@crab-dev/wake/test'
import { flushSync, mount, useCell, useEffect } from '../dist/index.mjs'
import { jsx } from '../dist/jsx-runtime.mjs'

function list(initial) {
  const root = document.body.appendChild(document.createElement('main'))
  let write
  function App() {
    const [read, set] = useCell(() => initial)
    write = next => set(() => next)
    return read
  }
  const stop = mount(root, jsx(App, {}))
  return { root, write, close() { stop(); root.remove() } }
}

test('empty slots preserve keyed state, draft, focus and selection through a reorder', async () => {
  const calls = []
  function Field(props) {
    const id = props.id
    calls.push('mount ' + id)
    useEffect(() => () => calls.push('release ' + id), [])
    return jsx('input', { title: () => props.label })
  }
  const field = (id, label = id) => jsx(Field, { id, label }, id)
  const { root, write, close } = list(Object.freeze([field('a'), null]))
  try {
    const input = root.firstElementChild
    input.value = 'draft'
    input.focus()
    input.setSelectionRange(1, 4, 'backward')
    write([field('a', 'updated'), field('b')])
    await Promise.resolve()
    assert.equal(root.firstElementChild, input)
    assert.equal(input.title, 'updated')
    const second = root.lastElementChild
    flushSync(() => write([false, field('b'), undefined, field('a'), true]))
    assert.deepEqual([...root.children], [second, input])
    assert.equal(input.value, 'draft')
    assert.equal(document.activeElement, input)
    assert.deepEqual([input.selectionStart, input.selectionEnd, input.selectionDirection], [1, 4, 'backward'])
    assert.deepEqual(calls, ['mount a', 'mount b'])
    flushSync(() => write([null, false, undefined]))
    assert.equal(root.childElementCount, 0)
    assert.deepEqual(calls, ['mount a', 'mount b', 'release b', 'release a'])
  } finally { close() }
  assert.equal(calls.length, 4)
})

test('sparse dynamic arrays reconcile present items and accept a single keyed branch', () => {
  const item = value => jsx('span', { children: value }, 0)
  const { root, write, close } = list(item('a'))
  try {
    const kept = root.firstElementChild
    const sparse = new Array(5)
    sparse[2] = item('b')
    flushSync(() => write(Object.freeze(sparse)))
    assert.equal(root.firstElementChild, kept)
    assert.equal(root.textContent, 'b')
    flushSync(() => write(item('c')))
    assert.equal(root.firstElementChild, kept)
    assert.equal(root.textContent, 'c')
    flushSync(() => write(new Array(4)))
    assert.equal(root.childElementCount, 0)
  } finally { close() }
})

test('duplicate keys separated by empty slots fail before changing a retained list', () => {
  const item = label => jsx('span', { children: label }, 'a')
  const { root, write, close } = list([item('old')])
  try {
    const kept = root.firstElementChild
    const invalid = [null, item('new'), false, , item('duplicate')]
    assert.throws(() => flushSync(() => write(invalid)), /Duplicate key: a/)
    assert.equal(root.firstElementChild, kept)
    assert.equal(root.textContent, 'old')
    flushSync(() => write([undefined, item('retry')]))
    assert.equal(root.firstElementChild, kept)
    assert.equal(root.textContent, 'retry')
  } finally { close() }
})

test('an invalid keyed replacement preserves prior text and unkeyed resources', () => {
  const refs = []
  const bad = () => [jsx('span', {}, 1), null, jsx('div', {}, 1)]
  const { root, write, close } = list('ready')
  try {
    assert.throws(() => flushSync(() => write(bad())), /Duplicate key: 1/)
    assert.equal(root.textContent, 'ready')
    flushSync(() => write(jsx('input', { ref(node) { refs.push(node) } })))
    const field = root.firstElementChild
    assert.throws(() => flushSync(() => write(bad())), /Duplicate key: 1/)
    assert.equal(root.firstElementChild, field)
    assert.deepEqual(refs, [field])
    flushSync(() => write([jsx('div', {}, 1)]))
    assert.deepEqual(refs, [field, null])
  } finally { close() }
})

test('actual text and unkeyed siblings keep their normal child order and values', () => {
  const row = jsx('b', { children: 'row' }, 0)
  const { root, write, close } = list([null, row, 0, false, 'tail'])
  try {
    assert.equal(root.textContent, 'row0tail')
    flushSync(() => write([undefined, jsx('i', { children: 'head' }), row, null]))
    assert.equal(root.textContent, 'headrow')
    assert.equal(root.childElementCount, 2)
  } finally { close() }
})
