import assert from 'node:assert/strict'
import { test } from '@crab-dev/wake/test'
import { flushSync, mount, useCell } from '../dist/index.mjs'
import { jsx, jsxBasic, jsxHtml, jsxRows, mergeProps } from '../dist/jsx-runtime.mjs'
import { jsxText, mountText } from '../dist/static.mjs'

function fixture(render, initial) {
  const root = document.createElement('main')
  let update
  function App() {
    const [read, set] = useCell(initial)
    update = value => flushSync(() => set(value))
    return render(read)
  }
  const close = mount(root, jsx(App, {}))
  return { node: root.firstElementChild, update, close }
}

test('host aliases keep their last source and skip covered getters', () => {
  let reads = 0
  const defaults = { get className() { reads++; return 'base' }, htmlFor: 'a' }
  const { node, update, close } = fixture(read => jsx('label',
    mergeProps(defaults, { class: 'middle' }, read)), { className: 'last', for: 'b' })
  assert.equal(node.getAttribute('class'), 'last')
  assert.equal(node.getAttribute('for'), 'b')
  update(null)
  assert.equal(node.getAttribute('class'), 'middle')
  assert.equal(node.getAttribute('for'), 'a')
  update({ className: undefined })
  assert.equal(node.hasAttribute('class'), false)
  assert.equal(reads, 0)
  close()
})

test('keyed hosts change alias precedence even if only key order changes', () => {
  const a = { className: 'a', class: 'b' }
  const { node, update, close } = fixture(read => () => jsx('div', read(), 'x'), a)
  assert.equal(node.getAttribute('class'), 'b')
  update({ class: 'b', className: 'a' })
  assert.equal(node.getAttribute('class'), 'a')
  update({ class: 'b' })
  assert.equal(node.getAttribute('class'), 'b')
  close()
})

test('a retained host can switch from plain values to getters, spreads and refs', () => {
  const events = []
  let reads = 0
  const listener = () => events.push('first')
  const { node, update, close } = fixture(read => () => jsx('button', read(), 1),
    { className: 'idle', title: 'old', onDblclick: listener })
  node.addEventListener('dblclick', () => events.push('second'))
  update({ class: 'new', onDoubleClick: listener, get className() { reads++; return 'ready' } })
  assert.equal(reads, 1)
  assert.equal(node.hasAttribute('title'), false)
  assert.equal(node.className, 'ready')
  node.dispatchEvent(new Event('dblclick'))
  update(mergeProps({ className: 'expanded', ref: el => events.push(el ? el.className : 'clear') }))
  node.dispatchEvent(new Event('dblclick'))
  close()
  assert.deepEqual(events, ['first', 'second', 'expanded', 'second', 'clear'])
})

test('a forwarding component keeps both JS keys and forwards host precedence', () => {
  let view
  function Forward(props) {
    view = props
    return jsx('div', mergeProps(props))
  }
  const { node, update, close } = fixture(read => jsx(Forward,
    mergeProps({ className: 'base' }, { class: 'middle' }, read)), null)
  assert.deepEqual([view.className, view.class], ['base', 'middle'])
  assert.equal(node.getAttribute('class'), 'middle')
  update({ className: 'last' })
  assert.deepEqual([view.className, view.class], ['last', 'middle'])
  assert.equal(node.getAttribute('class'), 'last')
  update(null)
  assert.equal(node.getAttribute('class'), 'middle')
  close()
})

test('SVG aliases share one writer per namespace and preserve mixed case', () => {
  const xlink = 'http://www.w3.org/1999/xlink'
  const xml = 'http://www.w3.org/XML/1998/namespace'
  const { node, update, close } = fixture(read => jsx('svg', mergeProps({
    strokeWidth: 2, xlinkHref: '#a', xmlSpace: 'preserve', viewBox: '0 0 4 4', href: '#native',
  }, read)), { 'stroke-width': 5, 'xlink:href': '#b', 'xml:space': 'default' })
  assert.equal(node.getAttribute('stroke-width'), '5')
  assert.equal(node.getAttributeNS(xlink, 'href'), '#b')
  update(null)
  assert.equal(node.getAttribute('stroke-width'), '2')
  assert.equal(node.getAttributeNS(xlink, 'href'), '#a')
  assert.equal(node.getAttributeNS(xml, 'space'), 'preserve')
  assert.equal(node.getAttribute('href'), '#native')
  assert.equal(node.getAttribute('viewBox'), '0 0 4 4')
  close()
})

test('event aliases share a single listener per event and phase on every host path', () => {
  for (const create of [jsx, jsxHtml, jsxBasic, jsxRows]) {
    const calls = []
    const { node, close } = fixture(() => create('button', {
      onDoubleClick() { calls.push('shadowed') },
      onDblclick() { calls.push('bubble') },
      onDoubleClickCapture() { calls.push('capture') },
    }))
    node.dispatchEvent(new Event('dblclick'))
    close()
    node.dispatchEvent(new Event('dblclick'))
    assert.deepEqual(calls.sort(), ['bubble', 'capture'])
  }
})

test('the direct text path collapses event names with different casing', () => {
  const root = document.createElement('main')
  const calls = []
  const close = mountText(root, jsxText('button', {
    onKeyDown() { calls.push('shadowed') },
    onKeydown() { calls.push('last') },
  }))
  const node = root.firstElementChild
  node.dispatchEvent(new Event('keydown'))
  close()
  node.dispatchEvent(new Event('keydown'))
  assert.deepEqual(calls, ['last'])
})

test('an unchanged listener keeps its registration when only its spelling changes', () => {
  const calls = []
  const listener = () => calls.push('first')
  const { node, update, close } = fixture(read => jsx('button', mergeProps(read)), { onDblclick: listener })
  node.addEventListener('dblclick', () => calls.push('second'))
  update({ onDoubleClick: listener })
  node.dispatchEvent(new Event('dblclick'))
  close()
  assert.deepEqual(calls, ['first', 'second'])
})

test('covered host listeners and getters stay inactive until their source wins', () => {
  const calls = []
  const { node, update, close } = fixture(read => jsx('button', mergeProps({
    get onDoubleClick() { calls.push('read'); return () => calls.push('base') },
    get className() { calls.push('class'); return 'base' },
  }, read)), { onDblclick() { calls.push('override') }, class: 'override' })
  node.dispatchEvent(new Event('dblclick'))
  assert.deepEqual(calls, ['override'])
  update(null)
  assert.equal(node.getAttribute('class'), 'base')
  node.dispatchEvent(new Event('dblclick'))
  assert.deepEqual(calls, ['override', 'read', 'class', 'base'])
  close()
})

test('enumerated HTML attributes preserve both boolean values', () => {
  const { node, update, close } = fixture(read => jsx('div', {
    contentEditable: read, draggable: read, spellCheck: read, hidden: read,
  }), false)
  for (const state of [false, true, null]) {
    update(state)
    for (const name of ['contenteditable', 'draggable', 'spellcheck']) {
      assert.equal(node.getAttribute(name), state == null ? null : String(state))
    }
    assert.equal(node.hidden, !!state)
  }
  close()
})

test('incremental style declarations match a fresh mount and keep unrelated external values', () => {
  const { node, update, close } = fixture(read => jsx('div', { style: read }),
    { margin: '2px', marginLeft: '1px', color: 'red' })
  node.style.opacity = '0.3'
  for (const style of [
    { margin: '3px', marginLeft: '1px', color: 'red' },
    { margin: '3px', color: 'red' },
    { marginLeft: '1px', margin: '3px', color: 'red' },
    { margin: '3px', marginLeft: '1px', color: 'red' },
    { marginLeft: '1px', color: 'red' },
    { marginLeft: '1px', 'margin-left': '2px' },
    { marginLeft: '1px' },
  ]) {
    update(style)
    const fresh = fixture(() => jsx('div', { style }))
    assert.equal(node.style.marginLeft, fresh.node.style.marginLeft)
    assert.equal(node.style.marginTop, fresh.node.style.marginTop)
    assert.equal(node.style.opacity, '0.3')
    fresh.close()
  }
  close()
})
