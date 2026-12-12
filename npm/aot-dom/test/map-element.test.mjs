import assert from 'node:assert/strict'
import { test } from '@crab-dev/wake/test'
import { createPortal, flushSync, Fragment, mapElement, mergeProps, mount, useCell } from '../dist/index.mjs'
import { jsx, jsxHtml, jsxTemplate } from '../dist/jsx-runtime.mjs'

test('keyed hosts keep full property semantics across compiler entry points', () => {
  const root = document.createElement('main')
  let replace, clicks = 0
  function App() {
    const [read, write] = useCell(0)
    replace = write
    return () => read() === 1
      ? jsx('input', { checked: true, style: { color: 'red' } }, 'a')
      : jsxHtml('input', { className: 'plain', 'aria-hidden': false, onClick: () => clicks++ }, 'a')
  }
  const stop = mount(root, jsxHtml(App, {}))
  try {
    const input = root.firstElementChild
    assert.equal(input.getAttribute('aria-hidden'), 'false')
    input.click()
    flushSync(() => replace(1))
    assert.equal(input.checked, true)
    assert.equal(input.style.color, 'red')
    input.click()
    flushSync(() => replace(2))
    assert.equal(root.firstElementChild, input)
    assert.equal(input.checked, false)
    assert.ok(!input.style.color)
    assert.equal(input.className, 'plain')
    input.click()
    assert.equal(clicks, 2)
  } finally { stop() }
})

test('production factories share keyed rows, template fallback and mapping with public JSX', () => {
  const root = document.createElement('main')
  const plan = ['article', ['class', 'row'], ['span', [], 1]]
  let replace
  function Row(props) {
    return jsxTemplate(plan, { s1: () => props.label })
  }
  function App() {
    const [rows, setRows] = useCell(['A', 'B'])
    replace = setRows
    return () => rows().map(label => jsx(Row, { label }, label))
  }
  const standalone = jsxTemplate(plan, { s1: 'single' })
  const dispose = mount(root, [jsx(App, {}), mapElement(standalone, () => ({ title: 'mapped' }))])
  try {
    const first = root.firstElementChild
    assert.equal(root.textContent, 'ABsingle')
    assert.equal(first.className, 'row')
    assert.equal(root.lastElementChild.title, 'mapped')
    flushSync(() => replace(['B', 'A']))
    assert.equal(root.children[1], first)
    assert.equal(root.textContent, 'BAsingle')
  } finally { dispose() }
  assert.equal(root.childNodes.length, 0)
})

test('a field updates a single editor without replacing its input or modifying the source', () => {
  const root = document.body.appendChild(document.createElement('main'))
  let update, received, calls = 0
  const original = jsx('input', { value: 'initial', onInput: event => { received = event } })
  function App() {
    const [value, set] = useCell('Ada')
    update = set
    const field = mapElement(original, (type, props) => {
      assert.equal(type, 'input')
      return { value: value(), onInput(event) { calls++; props.onInput(event) } }
    })
    return [field, original]
  }
  const stop = mount(root, jsx(App, {}))
  const [input, untouched] = root.querySelectorAll('input')
  assert.equal(input.value, 'Ada')
  input.focus()
  flushSync(() => update('Grace'))
  assert.equal(document.activeElement, input)
  assert.equal(input.value, 'Grace')
  assert.equal(untouched.value, 'initial')
  const event = new Event('input')
  input.dispatchEvent(event)
  assert.equal(received, event)
  assert.equal(calls, 1)
  stop()
  input.dispatchEvent(event)
  assert.equal(calls, 1)
  root.remove()
})

test('mapped components retain their key and read current spread values', () => {
  let change, mounts = 0
  function Editor(props) {
    mounts++
    return jsx('span', { children: () => props.label })
  }
  function App() {
    const [data, set] = useCell({ name: 'a' })
    change = set
    const editor = jsx(Editor, mergeProps(data), 42)
    const mapped = mapElement(editor, (type, props) => {
      assert.equal(type, Editor)
      return { label: props.name ?? 'missing' }
    })
    assert.equal(mapped.key, 42)
    return () => [mapped]
  }
  const root = document.createElement('main')
  const stop = mount(root, jsx(App, {}))
  assert.equal(root.textContent, 'a')
  flushSync(() => change({ name: 'b' }))
  assert.equal(root.textContent, 'b')
  flushSync(() => change({}))
  assert.equal(root.textContent, 'missing')
  assert.equal(mounts, 1)
  stop()
})

test('mapping rejects non-element children before executing the mapper', () => {
  let calls = 0
  for (const child of [jsx(Fragment, {}), createPortal(null, document.body), document.body, () => null, []]) {
    assert.throws(() => mapElement(child, () => { calls++ }), TypeError)
  }
  assert.equal(calls, 0)
  assert.throws(() => mapElement(jsx('input', {}, 'id'), () => ({ key: 'other' })), TypeError)
})

test('compiled template slots recover ordinary props for mapping and SVG', () => {
  const root = document.createElement('main')
  const svg = document.createElementNS('http://www.w3.org/2000/svg', 'svg')
  const plan = ['article', ['class', 'packed'], [['span', [], 1], ['a', ['onClick', 2], 5]]]
  const hits = []
  const original = jsxTemplate(plan, { s1: 'label', s2: () => hits.push('click'), s5: 'action' })
  const mapped = mapElement(original, (type, props) => {
    assert.equal(type, 'article')
    assert.equal(props.className, 'packed')
    assert.ok(props.children.every(entry => typeof entry === 'function'))
    return { title: 'mapped' }
  })
  const stop = mount(root, [mapped, original])
  const close = mount(svg, original)
  try {
    assert.deepEqual([...root.children].map(node => [node.title, node.textContent]),
      [['mapped', 'labelaction'], ['', 'labelaction']])
    assert.equal(svg.querySelector('span').namespaceURI, svg.namespaceURI)
    assert.equal(svg.textContent, 'labelaction')
    root.querySelector('a').click()
    assert.deepEqual(hits, ['click'])
  } finally {
    close()
    stop()
  }
})
