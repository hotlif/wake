import assert from 'node:assert/strict'
import { afterEach, test } from '@crab-dev/wake/test'
import { createPortal, ErrorBoundary, Fragment, isMountable, flushSync, mergeProps, mergeRefs, mount, useCell, useEffect } from '../dist/index.mjs'
import * as runtime from '../dist/jsx-runtime.mjs'

const { jsx } = runtime

const container = () => document.body.appendChild(document.createElement('main'))
afterEach(() => document.body.replaceChildren())

test('mountable checks distinguish JSX, portals and boundaries from unexecuted accessors', () => {
  const keyed = jsx('span', {}, 0)
  const read = () => { throw new Error('must not evaluate children') }
  for (const child of [
    keyed, jsx(Fragment, {}), runtime.jsxBasic('div', {}), createPortal(null, container()),
    ErrorBoundary({ fallback: read }),
  ]) assert.equal(isMountable(child), true)
  for (const child of [read, Fragment, container(), null, 0, [keyed], undefined, { key: 1 }]) {
    assert.equal(isMountable(child), false)
  }
  assert.equal(keyed.key, 0)
  assert.equal(jsx('div', {}).key, undefined)
})

test('basic JSX preserves native events, dynamic children, namespace and shared scopes', () => {
  const { jsxBasic } = runtime
  const root = container()
  const count = []
  function Counter() {
    const [value, set] = useCell(0)
    useEffect(() => () => count.push('gone'), [])
    return jsxBasic('button', {
      onDoubleClick: () => { count.push('event'); set(n => n + 1) },
      children: [value, '/', () => value() * 2],
    })
  }
  const close = mount(root, jsxBasic('main', { children: [jsxBasic(Counter, {}), jsxBasic(Counter, {})] }))
  const button = root.querySelector('button')
  flushSync(() => button.dispatchEvent(new Event('dblclick')))
  assert.equal(root.textContent, '1/20/0')
  assert.equal(root.querySelector('button'), button)
  close()
  button.dispatchEvent(new Event('dblclick'))
  assert.deepEqual(count, ['event', 'gone', 'gone'])
  const svg = document.createElementNS('http://www.w3.org/2000/svg', 'svg')
  const dispose = mount(svg, jsxBasic('title', { children: 'chart' }))
  assert.equal(svg.firstChild.namespaceURI, svg.namespaceURI)
  dispose()
  assert.equal(svg.childNodes.length, 0)
})

test('HTML void elements stay childless with live spreads and keyed updates', () => {
  const root = container()
  let set
  function Controls() {
    const [value, change] = useCell('30')
    set = change
    return [
      jsx('input', mergeProps(() => ({ value: value(), disabled: true }))),
      () => jsx('img', { alt: value() }, 'icon'),
      jsx('br', { get children() { return null } }),
      jsx('output', mergeProps(() => value() === '30' ? {} : { children: value() })),
    ]
  }
  const dispose = mount(root, jsx(Controls, {}))
  const [input, img, br, output] = root.children
  for (const node of [input, img, br]) assert.equal(node.childNodes.length, 0)
  flushSync(() => set('40'))
  for (const node of [input, img, br]) assert.equal(node.childNodes.length, 0)
  assert.equal(img.getAttribute('alt'), '40')
  assert.equal(input.value, '40')
  assert.equal(output.textContent, '40')
  dispose()
})

test('input and change remain separate, composition defers writes and transforms preserve the caret', async () => {
  const root = container()
  let change
  const events = []
  function Search() {
    const [text, set] = useCell('hello')
    change = set
    return jsx('input', {
      value: text,
      onInput(event) {
        events.push(event.type)
        set(event.currentTarget.value.toUpperCase())
      },
      onChange: event => events.push(event.type),
    })
  }
  const close = mount(root, jsx(Search, {}))
  const input = root.firstChild
  input.focus()
  input.value = 'typing'
  input.setSelectionRange(2, 4, 'backward')
  flushSync(() => input.dispatchEvent(new Event('input')))
  assert.deepEqual(events, ['input'])
  assert.equal(input.value, 'TYPING')
  assert.deepEqual([input.selectionStart, input.selectionEnd, input.selectionDirection], [2, 4, 'backward'])
  input.dispatchEvent(new Event('compositionstart'))
  input.value = '拼'
  flushSync(() => change('pending'))
  assert.equal(input.value, '拼')
  input.dispatchEvent(new Event('compositionend'))
  await Promise.resolve()
  assert.equal(input.value, 'pending')
  assert.equal(document.activeElement, input)
  input.dispatchEvent(new Event('change'))
  assert.deepEqual(events, ['input', 'change'])
  close()
})

test('controlled multiple select follows value arrays and restores browser drift', () => {
  const root = container()
  let choose
  function Form() {
    const [values, set] = useCell(['a', 'c'])
    choose = set
    return jsx('select', {
      value: values, multiple: true,
      children: ['a', 'b', 'c'].map(value => jsx('option', { value, children: value })),
    })
  }
  const close = mount(root, jsx(Form, {}))
  const selected = () => Array.from(root.querySelectorAll('option'), option => option.selected)
  assert.deepEqual(selected(), [true, false, true])
  root.querySelector('option').selected = false
  flushSync(() => choose(['a', 'b']))
  assert.deepEqual(selected(), [true, true, false])
  flushSync(() => choose([]))
  assert.deepEqual(selected(), [false, false, false])
  close()
})

test('SVG presentation aliases, native case, namespaced links and foreignObject survive updates', () => {
  const root = container()
  const xlink = 'http://www.w3.org/1999/xlink'
  const xml = 'http://www.w3.org/XML/1998/namespace'
  let change
  function Icon() {
    const [read, set] = useCell(true)
    change = set
    return jsx('svg', { viewBox: '0 0 32 32', preserveAspectRatio: 'xMidYMid meet', children: [
      jsx('use', mergeProps({ strokeLinecap: 'round', fillRule: 'evenodd' },
        () => read() && { strokeWidth: 2, xlinkHref: '#tick', xmlSpace: 'preserve' })),
      jsx('foreignObject', { children: jsx('input', { value: 'native' }) }),
    ] })
  }
  const close = mount(root, jsx(Icon, {}))
  const icon = root.firstChild
  const use = icon.firstChild
  assert.equal(icon.getAttribute('viewBox'), '0 0 32 32')
  assert.equal(icon.getAttribute('preserveAspectRatio'), 'xMidYMid meet')
  assert.equal(use.getAttribute('stroke-width'), '2')
  assert.equal(use.getAttribute('stroke-linecap'), 'round')
  assert.equal(use.getAttribute('fill-rule'), 'evenodd')
  assert.equal(use.getAttributeNS(xlink, 'href'), '#tick')
  assert.equal(use.getAttributeNS(xml, 'space'), 'preserve')
  assert.equal(icon.querySelector('input').namespaceURI, 'http://www.w3.org/1999/xhtml')
  flushSync(() => change(false))
  assert.equal(use.hasAttribute('stroke-width'), false)
  assert.equal(use.hasAttributeNS(xlink, 'href'), false)
  assert.equal(use.hasAttributeNS(xml, 'space'), false)
  close()
})

test('style nonces are present at insertion and refs observe the completed stylesheet', () => {
  const root = container()
  const before = []
  const seen = []
  const insert = root.insertBefore.bind(root)
  root.insertBefore = (node, end) => {
    if (node.localName === 'style') before.push(node.getAttribute('nonce'))
    return insert(node, end)
  }
  let update
  let reads = 0
  function Sheet() {
    const [read, set] = useCell('red')
    update = set
    return jsx('style', mergeProps({
      get nonce() { reads++; return 'scoped' },
      children: () => 'p { color: ' + read() + ' }',
      ref(node) { if (node) seen.push([node.parentNode === root, node.textContent]) },
    }))
  }
  const dispose = mount(root, [jsx('style', { nonce: 'direct', children: 'p {}' }), jsx(Sheet, {})])
  assert.deepEqual(before, ['direct', 'scoped'])
  assert.equal(reads, 1)
  assert.deepEqual(seen, [[true, 'p { color: red }']])
  flushSync(() => update('blue'))
  assert.equal(root.querySelectorAll('style')[1].textContent, 'p { color: blue }')
  assert.equal(reads, 2)
  assert.equal(before.length, 2)
  dispose()
})

test('object styles remove stale keys without erasing unrelated inline styles', () => {
  const root = container()
  let change
  function Box() {
    const [read, set] = useCell({ color: 'red', '--size': 2, 'padding-top': '2px' })
    change = set
    return jsx('div', { style: read })
  }
  const close = mount(root, jsx(Box, {}))
  const box = root.firstChild
  box.style.margin = '1px'
  flushSync(() => change({ '--size': 4, 'padding-top': null, opacity: 0.5 }))
  assert.equal(box.style.margin, '1px')
  assert.equal(box.style.color, '')
  assert.equal(box.style.paddingTop, '')
  assert.equal(box.style.getPropertyValue('--size'), '4')
  assert.equal(box.style.opacity, '0.5')
  flushSync(() => change('color: blue;'))
  assert.equal(box.style.margin, '')
  assert.equal(box.style.color, 'blue')
  flushSync(() => change({ maxWidth: '2em' }))
  assert.equal(box.style.color, '')
  assert.equal(box.style.maxWidth, '2em')
  close()
})

test('a keyed branch updates props without losing input identity and releases old instances', () => {
  const root = container()
  let change, runs = 0
  const events = []
  const ref = { current: null }
  function Field(props) {
    runs++
    useEffect(() => () => events.push('gone'), [])
    return jsx('input', {
      ref: mergeRefs(ref, node => { events.push(node ? 'ref' : 'clear') }),
      title: () => props.title, get onInput() { return props.onInput },
    })
  }
  function Form() {
    const [read, set] = useCell('a')
    change = set
    return () => {
      const title = read()
      return title && jsx(title === 'other' ? 'textarea' : Field,
        { title, onInput: () => events.push(title) }, title === 'new' ? 2 : 1)
    }
  }
  const close = mount(root, jsx(Form, {}))
  const first = ref.current
  first.value = 'local'
  first.focus()
  first.setSelectionRange(1, 3)
  flushSync(() => change('b'))
  assert.equal(runs, 1)
  assert.equal(ref.current, first)
  assert.equal(first.title, 'b')
  assert.equal(first.value, 'local')
  assert.equal(document.activeElement, first)
  assert.deepEqual([first.selectionStart, first.selectionEnd], [1, 3])
  first.dispatchEvent(new Event('input'))
  assert.deepEqual(events, ['ref', 'b'])
  flushSync(() => change('new'))
  assert.notEqual(ref.current, first)
  first.dispatchEvent(new Event('input'))
  flushSync(() => change('b'))
  flushSync(() => change('other'))
  assert.equal(ref.current, null)
  assert.equal(root.querySelector('textarea').title, 'other')
  flushSync(() => change(null))
  assert.equal(root.childElementCount, 0)
  close()
  assert.deepEqual(events, ['ref', 'b', 'clear', 'gone', 'ref', 'clear', 'gone', 'ref', 'clear', 'gone'])
})

test('moving a keyed range keeps a focused nested input, removing the range releases it', () => {
  const root = container()
  const calls = []
  let change
  function Form() {
    const [rows, set] = useCell(['a', 'b'])
    change = set
    return () => rows().map(id => jsx('section', {
      children: jsx('input', { title: id, onInput: () => calls.push(id) }, id),
    }, id))
  }
  const close = mount(root, jsx(Form, {}))
  const field = root.querySelector('input')
  field.value = 'edit'
  field.focus()
  field.setSelectionRange(1, 3)
  flushSync(() => change(['b', 'a']))
  assert.equal(root.querySelectorAll('input')[1], field)
  assert.equal(document.activeElement, field)
  assert.deepEqual([field.selectionStart, field.selectionEnd], [1, 3])
  field.dispatchEvent(new Event('input'))
  flushSync(() => change(['b']))
  field.dispatchEvent(new Event('input'))
  assert.deepEqual(calls, ['a'])
  close()
})
