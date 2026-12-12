import assert from 'node:assert/strict'
import { afterEach, test } from '@crab-dev/wake/test'
import { mount, useCell, useEffect, useRef, bind, flushSync } from '../dist/index.mjs'
import { derive, jsx, jsxs, jsxBasicAttrs } from '../dist/jsx-runtime.mjs'
import { jsxStatic, jsxStaticAttrs, mountStatic } from '@crab-dev/aot-dom/static'
import * as text from '@crab-dev/aot-dom/static'
import * as runtime from '../dist/jsx-runtime.mjs'
import { jsxDEV } from '../dist/jsx-dev-runtime.mjs'
import * as aot from '../dist/index.mjs'
import {
  Fragment, createContext, useContext, createPortal, ErrorBoundary, useId,
} from '../dist/index.mjs'

function container() {
  return document.body.appendChild(document.createElement('div'))
}
afterEach(() => document.body.replaceChildren())

test('fixed rows keep the original order of unchanged event listeners', () => {
  const h = runtime.jsxRows
  const root = container()
  const log = []
  let change
  const click = () => log.push('handler')
  function Row(props) {
    return h('button', { get onClick() { return props.item.click } })
  }
  function App() {
    const [read, set] = useCell({ click })
    change = set
    return () => h(Row, { item: read() }, 1)
  }
  const stop = mount(root, h(App, {}))
  const button = root.querySelector('button')
  button.addEventListener('click', () => log.push('after'))
  flushSync(() => change({ click }))
  button.click()
  stop()
  assert.deepEqual(log, ['handler', 'after'])
})

test('fixed component rows retain nodes, update getter props and release effects', () => {
  const h = runtime.jsxRows
  const root = container()
  let update, rename
  const clicks = [], disposed = []
  function Row(props) {
    const id = props.item.id
    useEffect(() => () => disposed.push(id), [])
    return h('button', {
      get onClick() { return props.select },
      get className() { return props.item.name },
      children: () => props.item.name + props.suffix,
    })
  }
  function App() {
    const [read, write] = useCell([{ id: 1, name: 'A' }, { id: 2, name: 'B' }])
    const [suffix, set] = useCell('!')
    update = write
    rename = set
    return h('main', { children: () => read().map(item => h(Row, {
      item, select: () => clicks.push(item.name), get suffix() { return suffix() },
    }, item.id)) })
  }
  const stop = mount(root, h(App, {}))
  const [a, b] = root.querySelectorAll('button')
  a.click()
  flushSync(() => update([{ id: 2, name: 'B' }, { id: 1, name: 'C' }]))
  assert.equal(root.querySelector('button'), b)
  assert.equal(root.querySelectorAll('button')[1], a)
  assert.equal(a.className, 'C')
  assert.equal(a.textContent, 'C!')
  flushSync(() => rename('?'))
  assert.equal(a.textContent, 'C?')
  a.click()
  flushSync(() => update([{ id: 2, name: 'B' }]))
  assert.deepEqual(disposed, [1])
  a.click()
  assert.deepEqual(clicks, ['A', 'C'])
  stop()
  assert.deepEqual(disposed, [1, 2])
})

test('direct text writes batch, preserve nodes and release pending work per mount', async () => {
  const root = container()
  const { jsxText: h, textState, mountText } = text
  let calls = 0
  function Pair() {
    const [read, set] = textState(1)
    const [label, rename] = textState('count')
    return h('button', { className: 'counter', 'aria-label': 'add',
      onClick: () => { calls++; set(read() + 1); set(n => n * 2); rename('total') },
      children: [label, ':', read, '/', h('b', { children: read })],
    })
  }
  const view = h(Pair, {})
  const stop = mountText(root, view)
  const second = mountText(root, view)
  const [one, two] = root.querySelectorAll('button')
  const first = one.firstChild
  const last = one.lastChild.firstChild
  assert.equal(one.textContent, 'count:1/1')
  assert.equal(one.getAttribute('class'), 'counter')
  assert.equal(one.getAttribute('aria-label'), 'add')
  one.dispatchEvent(new Event('click'))
  one.dispatchEvent(new Event('click'))
  assert.equal(one.textContent, 'count:1/1')
  await Promise.resolve()
  assert.equal(one.textContent, 'total:10/10')
  assert.equal(one.firstChild, first)
  assert.equal(one.lastChild.firstChild, last)
  assert.equal(two.textContent, 'count:1/1')
  one.dispatchEvent(new Event('click'))
  stop()
  stop()
  one.dispatchEvent(new Event('click'))
  await Promise.resolve()
  assert.equal(last.data, '10')
  assert.equal(calls, 3)
  assert.equal(root.firstChild, two)
  second()
  assert.equal(root.childNodes.length, 0)
})

test('direct text mounts keep the parent namespace and roll back a failed subtree', () => {
  const { jsxText: h, mountText } = text
  const svg = document.createElementNS('http://www.w3.org/2000/svg', 'svg')
  const close = mountText(svg, h('title', { children: 'chart' }))
  assert.equal(svg.firstChild.namespaceURI, svg.namespaceURI)
  close()
  const root = container()
  root.append('keep')
  const fail = () => { throw new Error('setup') }
  assert.throws(() => mountText(root, h('div', { children: [h('b', {}), h(fail, {})] })), /setup/)
  assert.equal(root.childNodes.length, 1)
  assert.equal(root.textContent, 'keep')
})

test('closed mounts preserve literal attributes, event cleanup and live text', () => {
  const tree = h => h('main', { id: 'page', className: 'hero', children: [
    h('label', { htmlFor: 'name', 'data-id': '42', children: 'Name' }),
    h('p', { title: '<Hello>', 'aria-live': 'polite', role: 'status', children: 'Ready' }),
  ] })
  const reference = container()
  const stop = mount(reference, tree(jsx))
  const root = container()
  for (const [create, render] of [[jsxStaticAttrs, mountStatic], [jsxBasicAttrs, mount]]) {
    const dispose = render(root, tree(create))
    assert.equal(root.innerHTML, reference.innerHTML)
    dispose()
    assert.equal(root.childNodes.length, 0)
  }
  stop()
  let clicks = 0
  function Counter() {
    const [read, set] = useCell(0)
    return jsxBasicAttrs('button', {
      className: 'primary', 'aria-label': 'Increment',
      onClick: () => set(++clicks), children: read,
    })
  }
  const dispose = mount(root, jsxBasicAttrs(Counter, {}))
  const button = root.firstChild
  flushSync(() => button.dispatchEvent(new Event('click')))
  assert.equal(button.textContent, '1')
  assert.equal(button.getAttribute('aria-label'), 'Increment')
  dispose()
  button.dispatchEvent(new Event('click'))
  assert.equal(clicks, 1)
})

test('static trees preserve text nodes, document ownership, namespace and independent disposal', () => {
  const root = container()
  root.append('before')
  const tree = h => h('main', { children: [
    h('h1', { children: '<Wake>' }), h('p', { children: [0, ['&', 42]] }), h('br', null),
  ] })
  const reference = container()
  mount(reference, tree(jsx))
  const value = tree(jsxStatic)
  const dispose = mountStatic(root, value)
  const first = root.querySelector('main')
  assert.equal(first.outerHTML, reference.innerHTML)
  assert.equal(first.querySelector('p').childNodes.length, 3)
  const fragment = document.createDocumentFragment()
  const second = mountStatic(fragment, value)
  assert.equal(fragment.firstChild.ownerDocument, fragment.ownerDocument)
  assert.notEqual(fragment.firstChild, first)
  root.append('after')
  dispose()
  dispose()
  assert.equal(root.textContent, 'beforeafter')
  assert.equal(fragment.textContent, '<Wake>0&42')
  second()
  assert.equal(fragment.childNodes.length, 0)
  const svg = document.createElementNS('http://www.w3.org/2000/svg', 'svg')
  const remove = mountStatic(svg, jsxStatic('title', { children: 'Chart' }))
  assert.equal(svg.firstChild.namespaceURI, svg.namespaceURI)
  remove()
})

test('failed static child creation rolls back only the current mount', () => {
  const root = container()
  root.append('before')
  const children = ['first', jsxStatic('h1', { children: 'Wake' })]
  Object.defineProperty(children, 2, { get() { throw new Error('child failure') } })
  assert.throws(() => mountStatic(root, jsxStatic('main', { children })), /child failure/)
  assert.equal(root.innerHTML, 'before')
})

test('two independent calls, synchronous reads and a single DOM/effect commit', async () => {
  const root = container()
  root.append('existing')
  const trace = []
  let runs = 0
  let button
  function Counter() {
    runs++
    const [read, set] = useCell(() => 0)
    const [other, setOther] = useCell(100)
    button = useRef(null)
    useEffect(() => { trace.push('mount:' + button.current.textContent) }, [])
    useEffect(() => {
      const value = read()
      trace.push('effect:' + button.current.textContent)
      return () => trace.push('cleanup:' + value)
    })
    useEffect(() => () => trace.push('unmount'), [])
    return jsxs('button', {
      ref: button, title: bind(() => String(read() * 2)),
      onClick() { set(read() + 1); set(n => n + 1); trace.push(read()) },
      onFocus: () => setOther(other() + 1),
      children: [read, '/', () => read() * 2, '/', other],
    })
  }
  const dispose = mount(root, jsx(Counter, {}))
  const element = button.current
  assert.equal(element.textContent, '0/0/100')
  element.click()
  assert.equal(element.textContent, '0/0/100')
  assert.deepEqual(trace, ['mount:0/0/100', 'effect:0/0/100', 2])
  await Promise.resolve()
  assert.equal(element.textContent, '2/4/100')
  assert.equal(element.title, '4')
  assert.deepEqual(trace.slice(-2), ['cleanup:0', 'effect:2/4/100'])
  element.focus()
  flushSync()
  assert.equal(element.textContent, '2/4/101')
  assert.equal(runs, 1)
  element.click()
  dispose()
  dispose()
  element.click()
  await Promise.resolve()
  assert.equal(button.current, null)
  assert.equal(root.textContent, 'existing')
  assert.deepEqual(trace.slice(-3), [4, 'unmount', 'cleanup:2'])
})

test('direct bindings share one update per text with arbitrary derived code evaluated separately', () => {
  const root = container()
  let setLeft, setRight
  function App() {
    const [left, writeLeft] = useCell(0)
    const [right, writeRight] = useCell(0)
    setLeft = writeLeft
    setRight = writeRight
    // A function proxy can change the returned value, so it must not inherit
    // the direct accessor's fast path just because it forwards symbol lookups.
    const sum = new Proxy(right, { apply: () => left() + right() })
    return [Object.freeze(left), '/', right, '/', sum, '/', right]
  }
  const dispose = mount(root, jsx(App, {}))
  for (let i = 1; i <= 512; i++) setLeft(i)
  flushSync()
  assert.equal(root.textContent, '512/0/512/0')
  setRight(2)
  flushSync()
  assert.equal(root.textContent, '512/2/514/2')
  dispose()
})

test('independent bindings read only changed inputs and write only changed text', () => {
  const root = container()
  let write
  const reads = [0, 0, 0]
  function App() {
    const [left, changeLeft] = useCell(1)
    const [right] = useCell('unchanged')
    write = changeLeft
    return [
      jsx('output', { children: bind(() => left() * 2, () => { reads[0]++; return [left()] }, true) }),
      jsx('output', { children: bind(() => right(), () => { reads[1]++; return [right()] }, true) }),
      jsx('output', { children: bind(() => left() > 0, () => { reads[2]++; return [left() > 0] }, true) }),
    ]
  }
  const dispose = mount(root, jsx(App, {}))
  const [changed, unrelated, equal] = root.querySelectorAll('output')
  const observer = new MutationObserver(() => {})
  observer.observe(root, { characterData: true, childList: true, subtree: true })
  flushSync(() => { write(2); write(3) })
  assert.deepEqual(reads, [2, 1, 2])
  assert.equal(changed.textContent, '6')
  assert.equal(unrelated.textContent, 'unchanged')
  assert.equal(equal.textContent, '')
  assert.deepEqual(observer.takeRecords().map(record => record.target), [changed.firstChild])
  observer.disconnect()
  dispose()
})

test('empty child transitions do not write the placeholder text', () => {
  const root = container()
  let write
  function App() {
    const [read, set] = useCell(false)
    write = set
    return jsx('output', { children: read })
  }
  const observer = new MutationObserver(() => {})
  observer.observe(root, { characterData: true, subtree: true })
  const dispose = mount(root, jsx(App, {}))
  flushSync(() => write(null))
  assert.equal(observer.takeRecords().length, 0)
  flushSync(() => write('hello'))
  flushSync(() => write(undefined))
  assert.equal(observer.takeRecords().length, 2)
  observer.disconnect()
  dispose()
})

test('moving a keyed window refreshes new rows and preserves retained local state and context', () => {
  const root = container()
  const reads = []
  const state = new Map()
  const Theme = createContext('light')
  let scroll, changeTheme, rename
  function Row(props) {
    const theme = aot.useContextReader(Theme)
    const [count, setCount] = useCell(0)
    state.set(props.id, setCount)
    return jsx('output', { children: () => {
      reads.push(props.id)
      return props.name + ':' + count() + ':' + theme()
    } })
  }
  const StableRow = aot.memo(Row, (a, b) => a.id === b.id && a.name === b.name)
  function Grid() {
    const [start, setStart] = useCell(1)
    const [label, setLabel] = useCell('two')
    scroll = setStart
    rename = setLabel
    return () => [start(), start() + 1].map(id => jsx(StableRow, { id, name: id === 2 ? label() : String(id), key: id }))
  }
  function App() {
    const [theme, setTheme] = useCell('light')
    changeTheme = setTheme
    return jsx(Theme.Provider, { get value() { return theme() }, children: jsx(Grid, {}) })
  }
  const dispose = mount(root, jsx(App, {}))
  const retained = root.querySelectorAll('output')[1]
  const observer = new MutationObserver(() => {})
  observer.observe(retained, { attributes: true, characterData: true, childList: true, subtree: true })
  reads.length = 0
  flushSync(() => scroll(2))
  assert.deepEqual(reads, [3])
  assert.equal(root.querySelector('output'), retained)
  assert.deepEqual(observer.takeRecords(), [])
  reads.length = 0
  flushSync(() => state.get(2)(1))
  assert.deepEqual(reads, [2])
  assert.equal(retained.textContent, 'two:1:light')
  reads.length = 0
  flushSync(() => rename('second'))
  assert.deepEqual(reads, [2])
  assert.equal(retained.textContent, 'second:1:light')
  reads.length = 0
  flushSync(() => changeTheme('dark'))
  assert.deepEqual(reads, [2, 3])
  assert.equal(retained.textContent, 'second:1:dark')
  observer.disconnect()
  dispose()
})

test('lazy JSX, getter props, context, portal and a conditional child share one owner', () => {
  const root = container()
  const portal = root.ownerDocument.createElement('aside')
  const context = createContext('missing')
  const seen = []
  let write
  function Field(props) {
    const label = useContext(context)
    const id = useId()
    useEffect(() => () => seen.push('field gone'), [])
    return jsxDEV('input', { id, title: () => label, value: () => props.value })
  }
  function App() {
    const [get, set] = useCell('A')
    write = set
    const memo = derive(() => { seen.push(get()); return get() + '!' })
    return jsx(context.Provider, {
      value: 'context',
      children: jsxs(Fragment, { children: [
        jsx(Field, { value: bind(memo) }),
        createPortal(jsx('output', { children: memo }), portal),
        bind(() => get() ? jsx(Field, { get value() { return get() } }) : null, () => [!!get()]),
      ] }),
    })
  }
  const dispose = mount(root, jsx(App, {}))
  const [a, b] = root.querySelectorAll('input')
  assert.notEqual(a.id, b.id)
  assert.equal(a.title, 'context')
  assert.equal(a.value, 'A!')
  assert.equal(b.value, 'A')
  write('B')
  flushSync()
  assert.equal(a.value, 'B!')
  assert.equal(b.value, 'B')
  assert.equal(portal.textContent, 'B!')
  assert.deepEqual(seen, ['A', 'B'])
  write('')
  flushSync()
  assert.equal(root.querySelectorAll('input').length, 1)
  assert.equal(seen.filter(v => v === 'field gone').length, 1)
  dispose()
  assert.equal(portal.childNodes.length, 0)
})

test('a lone bound child stays lazy through fragments, context providers and ordinary slots', () => {
  const root = container()
  const context = createContext('default')
  let change
  function Slot({ children }) { return jsx('section', { children }) }
  function App() {
    const [get, set] = useCell(false)
    change = set
    const child = bind(() => get() ? jsx('span', { children: 'page' }) : 'loading', () => [get()])
    return jsx(context.Provider, { value: 'root', children: jsx(Fragment, {
      children: jsx(Slot, { children: child }),
    }) })
  }
  const close = mount(root, jsx(App, {}))
  assert.equal(root.textContent, 'loading')
  change(true)
  flushSync()
  assert.equal(root.textContent, 'page')
  close()
})

test('keyed multi-node ranges retain independent states and accept new props', () => {
  const root = container()
  const gone = []
  let change
  function Row(props) {
    const [count, set] = useCell(0)
    useEffect(() => () => gone.push(props.id), [])
    return [jsx('button', { onClick: () => set(count() + 1), children: () => props.name }),
      jsx('b', { children: count })]
  }
  function App() {
    const [rows, set] = useCell(['A', 'B', 'C'])
    change = set
    return () => rows().map(name => jsx(Row, { name, id: name[0] }, name[0]))
  }
  const dispose = mount(root, jsx(App, {}))
  const original = root.querySelector('button')
  original.click()
  change(['C', 'A1', 'B'])
  flushSync()
  assert.equal(root.textContent, 'C0A11B0')
  assert.equal(root.querySelectorAll('button')[1], original)
  change(['B', 'C'])
  flushSync()
  assert.deepEqual(gone, ['A'])
  assert.equal(root.textContent, 'B0C0')
  change(['B', 'B'])
  assert.throws(() => flushSync(), /duplicate key/i)
  assert.equal(root.textContent, 'B0C0')
  dispose()
  assert.deepEqual(gone.sort(), ['A', 'B', 'C'])
})

test('attributes, style removal, raw text, SVG and event cleanup', () => {
  const root = container()
  let change
  const calls = []
  function App() {
    const [read, set] = useCell(true)
    change = set
    return [jsx('input', {
      'aria-hidden': read, disabled: read, className: () => read() ? 'red' : null,
      get style() { return read() ? { color: 'red', '--opacity': 0.3 } : { maxWidth: '1em' } },
      onInput: e => calls.push(e.target.value),
    }), jsx('svg', { children: jsx('path', { d: 'M0,0' }) }), '<em>escaped</em>']
  }
  const dispose = mount(root, jsx(App, {}))
  const input = root.querySelector('input')
  assert.equal(input.disabled, true)
  assert.equal(input.className, 'red')
  assert.equal(input.style.getPropertyValue('--opacity'), '0.3')
  assert.equal(root.querySelector('path').namespaceURI, 'http://www.w3.org/2000/svg')
  assert.equal(root.querySelector('em'), null)
  change(false)
  flushSync()
  assert.equal(input.disabled, false)
  assert.equal(input.getAttribute('aria-hidden'), 'false')
  assert.equal(input.hasAttribute('class'), false)
  assert.equal(input.style.color, '')
  assert.equal(input.style.maxWidth, '1em')
  input.value = 'typed'
  input.dispatchEvent(new root.ownerDocument.defaultView.Event('input'))
  assert.deepEqual(calls, ['typed'])
  dispose()
  input.dispatchEvent(new root.ownerDocument.defaultView.Event('input'))
  assert.deepEqual(calls, ['typed'])
})

test('controlled inputs restore live DOM drift without rewriting an equal value or moving the caret', () => {
  const root = container()
  let reset, update
  function Form() {
    const [title, setTitle] = useCell('')
    const [checked, setChecked] = useCell(false)
    const [value, setValue] = useCell('42')
    update = setValue
    reset = () => { setTitle(''); setChecked(false) }
    return [
      jsx('input', { value: title, onInput: event => setTitle(event.currentTarget.value) }),
      jsx('input', { type: 'checkbox', checked, onChange: event => setChecked(event.currentTarget.checked) }),
      jsx('input', { value }),
    ]
  }
  const close = mount(root, jsx(Form, {}))
  const [text, box, other] = root.querySelectorAll('input')
  text.value = 'Buy milk'
  text.dispatchEvent(new Event('input'))
  box.checked = true
  box.dispatchEvent(new Event('change'))
  reset()
  flushSync()
  assert.deepEqual([text.value, box.checked], ['', false])
  other.focus()
  other.setSelectionRange(0, 1)
  const value = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')
  let writes = 0
  Object.defineProperty(other, 'value', {
    get: value.get,
    set(next) { writes++; value.set.call(this, next) },
  })
  update(42)
  flushSync()
  assert.equal(writes, 0)
  assert.equal(document.activeElement, other)
  assert.deepEqual([other.selectionStart, other.selectionEnd], [0, 1])
  close()
})

test('mount and update errors release partial subtrees and respect the nearest boundary', () => {
  const root = container()
  let write
  function Broken() { throw new Error('mount failure') }
  function Later() {
    const [get, set] = useCell(0)
    write = set
    return () => { if (get()) throw new Error('update failure'); return 'ok' }
  }
  const fallback = e => jsx('strong', { children: e.message })
  assert.throws(() => mount(root, ['discarded', jsx(Broken, {})]), /mount failure/)
  assert.equal(root.childNodes.length, 0)
  const dispose = mount(root, [
    jsx(ErrorBoundary, { fallback, children: ['first', jsx(Broken, {})] }),
    jsx(ErrorBoundary, { fallback, children: jsx(Later, {}) }),
  ])
  assert.equal(root.textContent, 'mount failureok')
  write(1)
  flushSync()
  assert.equal(root.textContent, 'mount failureupdate failure')
  dispose()
  assert.equal(root.childNodes.length, 0)
})
