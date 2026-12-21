import assert from 'node:assert/strict'
import { afterEach, test } from '@crab-dev/wake/test'
import { flushSync, mergeProps, mount, useCell, useLayoutEffect } from '../dist/index.mjs'
import { jsx } from '../dist/jsx-runtime.mjs'

const container = () => document.body.appendChild(document.createElement('main'))
const options = values => values.map(value => jsx('option', { value, children: value }, value))
const selected = node => Array.from(node.options).filter(option => option.selected).map(option => option.value)
afterEach(() => document.body.replaceChildren())

test('a controlled select settles after its option component and before layout', async () => {
  const root = container()
  const layouts = []
  let replace
  function Options() {
    const [rows, set] = useCell([])
    replace = set
    useLayoutEffect(() => { layouts.push(root.querySelector('select').value) }, () => [rows()])
    return () => options(rows())
  }
  const close = mount(root, jsx('select', { value: 'b', children: jsx(Options, {}) }))
  const select = root.firstChild
  replace(['a', 'b'])
  await Promise.resolve()
  assert.equal(select.value, 'b')
  const b = select.options[1]
  flushSync(() => replace(['b', 'c', 'a']))
  assert.equal(select.options[0], b)
  assert.equal(select.value, 'b')
  flushSync(() => replace(['c', 'd']))
  assert.equal(select.value, '')
  assert.deepEqual(layouts.slice(1), ['b', 'b', ''])
  close()
})

test('multi-select uses the final option set without re-reading the value during calibration', () => {
  const root = container()
  let choose, replace, reads = 0
  function Options() {
    const [rows, set] = useCell([])
    replace = set
    return jsx('optgroup', { label: 'Group', get children() { return options(rows()) } })
  }
  function Select() {
    const [values, set] = useCell(['b'])
    choose = set
    return jsx('select', {
      get value() { reads++; return values() },
      multiple: true, children: jsx(Options, {}),
    })
  }
  const close = mount(root, jsx(Select, {}))
  const select = root.firstChild
  flushSync(() => { choose(['a', 'c']); replace(['a', 'b', 'c']) })
  assert.deepEqual(selected(select), ['a', 'c'])
  assert.equal(reads, 2)
  flushSync(() => replace(['c', 'd', 'a']))
  assert.deepEqual(selected(select), ['c', 'a'])
  assert.equal(reads, 2)
  flushSync(() => choose([]))
  assert.deepEqual(selected(select), [])
  close()
})

test('defaultValue initializes selection once, leaves user changes alone and seeds native reset', () => {
  const root = container()
  let write, initial
  function Form() {
    const [value, set] = useCell('b')
    write = set
    return jsx('form', { children: [
      jsx('select', {
        ref: node => { if (node) initial = node.value },
        defaultValue: value, children: options(['a', 'b', 'c']),
      }),
      jsx('select', { defaultValue: ['b', 'c'], multiple: true, children: options(['a', 'b', 'c']) }),
    ] })
  }
  const close = mount(root, jsx(Form, {}))
  const form = root.firstChild
  const [single, multiple] = form.children
  assert.equal(initial, 'b')
  assert.equal(single.value, 'b')
  assert.deepEqual(selected(multiple), ['b', 'c'])
  assert.equal(single.hasAttribute('defaultvalue'), false)
  single.value = 'c'
  multiple.options[2].selected = false
  flushSync(() => write('a'))
  assert.equal(single.value, 'c')
  assert.deepEqual(selected(multiple), ['b'])
  assert.deepEqual(Array.from(multiple.options, option => option.hasAttribute('selected')), [false, true, true])
  form.reset()
  assert.equal(single.value, 'b')
  // The fast DOM lacks defaultSelected and resets a multiple select as
  // a single select even for literal HTML. Validate the full reset in Chrome.
  if ('defaultSelected' in multiple.options[0]) assert.deepEqual(selected(multiple), ['b', 'c'])
  close()
})

test('an explicit option value matching its initial text remains an attribute until removed', () => {
  const root = container()
  let rename, clear
  function Select() {
    const [label, setLabel] = useCell('same')
    const [explicit, setExplicit] = useCell(true)
    rename = setLabel
    clear = () => setExplicit(false)
    return jsx('select', {
      children: jsx('option', mergeProps({ children: label }, () => explicit() && { value: 'same' })),
    })
  }
  const close = mount(root, jsx(Select, {}))
  const option = root.querySelector('option')
  assert.equal(option.getAttribute('value'), 'same')
  flushSync(() => rename('changed'))
  assert.equal(option.value, 'same')
  assert.equal(option.textContent, 'changed')
  flushSync(clear)
  assert.equal(option.hasAttribute('value'), false)
  assert.equal(option.value, 'changed')
  close()
})

test('removing controlled value stops recalibration and adding it back restores control', () => {
  const root = container()
  let change, replace
  function App() {
    const [controlled, set] = useCell(true)
    const [rows, write] = useCell(['a', 'b'])
    change = set
    replace = write
    return jsx('select', mergeProps({ get children() { return options(rows()) } },
      () => controlled() && { value: 'b' }))
  }
  const close = mount(root, jsx(App, {}))
  const select = root.firstChild
  assert.equal(select.value, 'b')
  flushSync(() => change(false))
  select.value = 'a'
  flushSync(() => replace(['a', 'b', 'c']))
  assert.equal(select.value, 'a')
  flushSync(() => change(true))
  assert.equal(select.value, 'b')
  close()
})

test('acquiring control in the same commit as a descendant adds options uses the final options', () => {
  const root = container()
  let enable, replace
  function Options() {
    const [rows, set] = useCell(['a'])
    replace = set
    return () => options(rows())
  }
  function App() {
    const [controlled, set] = useCell(false)
    enable = set
    return jsx('select', { children: jsx(Options, {}), get value() { return controlled() ? 'b' : undefined } })
  }
  const close = mount(root, jsx(App, {}))
  flushSync(() => { enable(true); replace(['a', 'b']) })
  assert.equal(root.firstChild.value, 'b')
  close()
})

test('adding a defaultValue after initialization preserves user selection', () => {
  const root = container()
  let publish
  function App() {
    const [defaults, set] = useCell(false)
    publish = set
    return jsx('select', mergeProps({ children: options(['a', 'b', 'c']) },
      () => defaults() && { defaultValue: 'b' }))
  }
  const close = mount(root, jsx(App, {}))
  root.firstChild.value = 'c'
  flushSync(() => publish(true))
  assert.equal(root.firstChild.value, 'c')
  close()
})
