import assert from 'node:assert/strict'
import { test } from '@crab-dev/wake/test'
import { createPortal, ErrorBoundary, flushSync, mount, useCell, useEffect } from '../dist/index.mjs'
import { jsx, jsxTemplate } from '../dist/jsx-runtime.mjs'
import { cell } from '../dist/scope.mjs'

const countSubscribers = read => read[cell].subscribers ? Array.from(read[cell].subscribers).length : Number(!!read[cell].subscriber)

test('a commit merges pending and inherited work in order without copying queue sets', () => {
  const root = document.createElement('main')
  const calls = []
  let read, write
  function Child() {
    return [() => { calls.push('static'); return '-' }, () => { calls.push('child'); return read() }]
  }
  function App() {
    ;[read, write] = useCell('a')
    return [() => { calls.push('parent'); return read() }, jsx(Child, {})]
  }
  const stop = mount(root, jsx(App, {}))
  const NativeSet = globalThis.Set
  let copies = 0
  try {
    calls.length = 0
    globalThis.Set = class extends NativeSet {
      constructor(input) {
        super(input)
        if (input instanceof NativeSet) copies++
      }
    }
    flushSync(() => { write('b'); write('c') })
    globalThis.Set = NativeSet
    assert.deepEqual(calls, ['parent', 'static', 'child'])
    assert.equal(root.textContent, 'c-c')
    assert.equal(copies, 0)
  } finally { globalThis.Set = NativeSet; stop() }
})

test('plain keyed text skips row subscriptions and promotes in place when bindings appear', () => {
  const root = document.createElement('ul')
  let rows, replace, notify, clicks = 0
  function List() {
    ;[rows, replace] = useCell([['a', 'A'], ['c', 'C']])
    const [title, set] = useCell('first')
    notify = set
    return () => rows().map(([id, text, rich]) => jsx('li', rich
      ? { title, onClick: () => clicks++, children: text }
      : { children: text }, id))
  }
  const stop = mount(root, jsx(List, {}))
  const first = root.firstElementChild
  const third = root.lastElementChild
  const original = document.createDocumentFragment
  let fragments = 0
  try {
    document.createDocumentFragment = function () { fragments++; return original.call(this) }
    flushSync(() => replace([['a', 'AA'], ['b', 'B'], ['c', 'C']]))
    assert.equal(fragments, 0)
    assert.equal(root.textContent, 'AABC')
    assert.equal(root.lastElementChild, third)
    const owner = rows[cell].subscriber.root
    assert.equal(owner.children.size, 0)
    flushSync(() => replace([['a', '', true], ['c', 'C']]))
    assert.equal(root.firstElementChild, first)
    assert.equal(first.textContent, '')
    assert.equal(first.title, 'first')
    assert.equal(owner.children.size, 1)
    first.click()
    flushSync(() => notify('second'))
    assert.equal(first.title, 'second')
    flushSync(() => replace([['c', 'C'], ['a', 0]]))
    assert.equal(root.lastElementChild, first)
    assert.equal(first.textContent, '0')
    first.click()
    assert.equal(clicks, 1)
  } finally { document.createDocumentFragment = original; stop() }
  assert.equal(root.childNodes.length, 0)
})

test('the list owns plain text even when a row or its text moves outside the list', () => {
  const root = document.createElement('ul')
  const outside = document.createElement('aside')
  let write
  function List() {
    const [rows, set] = useCell([1, 2, 3])
    write = set
    return () => rows().map(key => jsx('li', { children: key }, key))
  }
  const stop = mount(root, jsx(List, {}))
  try {
    outside.appendChild(root.firstElementChild.firstChild)
    flushSync(() => write([2, 3]))
    assert.equal(outside.childNodes.length, 0)
    outside.appendChild(root.firstElementChild)
    outside.appendChild(root.lastElementChild.firstChild)
  } finally { stop() }
  assert.equal(root.childNodes.length, 0)
  assert.equal(outside.childNodes.length, 0)
})

test('an incoming row mounts before retained rows and the trailing spacer without moving them', () => {
  const root = document.createElement('main')
  let write
  function Grid() {
    const [read, set] = useCell(['b', 'c'])
    write = set
    return () => [
      jsx('div', { 'data-spacer': 'top' }, 'top'),
      ...read().map(key => jsx('div', { 'data-row': key }, key)),
      jsx('div', { 'data-spacer': 'bottom' }, 'bottom'),
    ]
  }
  const dispose = mount(root, jsx(Grid, {}))
  const observer = new MutationObserver(() => {})
  observer.observe(root, { childList: true })
  const retained = new Set(root.childNodes)
  try {
    flushSync(() => write(['a', 'b', 'c', 'd']))
    assert.deepEqual([...root.children].map(node => node.dataset.row ?? node.dataset.spacer),
      ['top', 'a', 'b', 'c', 'd', 'bottom'])
    const touched = observer.takeRecords().flatMap(record => [...record.addedNodes, ...record.removedNodes])
    assert.deepEqual(touched.filter(node => retained.has(node)).map(node => node.nodeName), [])
  } finally {
    observer.disconnect()
    dispose()
  }
})

test('appending preserves the existing keyed index without computing move positions', () => {
  const root = document.createElement('main')
  let update
  let positionScans = 0
  let retainedWrites = 0
  function Grid() {
    const [keys, write] = useCell(['a', 'b'])
    update = write
    return () => {
      const children = keys().map(key => jsx('article', { children: key }, key))
      children.map = function (fn) {
        positionScans++
        return Array.prototype.map.call(this, fn)
      }
      return children
    }
  }
  const dispose = mount(root, jsx(Grid, {}))
  const mapSet = Map.prototype.set
  Map.prototype.set = function (key, value) {
    if ((key === 'a' || key === 'b') && value?.type === 'article') retainedWrites++
    return mapSet.call(this, key, value)
  }
  try {
    const previous = [...root.children]
    assert.throws(() => flushSync(() => update(['a', 'b', 'a'])), /Duplicate key/)
    assert.deepEqual([...root.children], previous)
    assert.equal(retainedWrites, 0)
    flushSync(() => update(['a', 'b', 'c', 'd']))
    assert.equal(positionScans, 0)
    assert.equal(retainedWrites, 0)
    assert.deepEqual([...root.children].slice(0, 2), previous)
    flushSync(() => update(['b', 'a', 'c', 'd']))
    assert.equal(positionScans, 0)
    assert.deepEqual([...root.children].slice(0, 2), [previous[1], previous[0]])
    flushSync(() => update(['a', 'c', 'b', 'd']))
    assert.equal(positionScans, 1)
    assert.equal(root.textContent, 'acbd')
  } finally {
    Map.prototype.set = mapSet
    dispose()
  }
})

test('a failed append can retry without replacing existing keyed rows', () => {
  const root = document.createElement('main')
  const disposed = []
  let update
  function Row({ id }) {
    if (id === 'fail') throw new Error('row failed')
    useEffect(() => () => disposed.push(id), [])
    return jsx('span', { children: id })
  }
  function Grid() {
    const [keys, write] = useCell(['keep'])
    update = write
    return () => keys().map(id => jsx(Row, { id }, id))
  }
  const close = mount(root, jsx(Grid, {}))
  try {
    const original = root.firstElementChild
    assert.throws(() => flushSync(() => update(['keep', 'partial', 'fail'])), /row failed/)
    assert.deepEqual([...root.children], [original])
    assert.deepEqual(disposed, [])
    flushSync(() => update(['keep', 'retry']))
    assert.equal(root.firstElementChild, original)
    assert.equal(root.textContent, 'keepretry')
  } finally { close() }
  assert.deepEqual(disposed.sort(), ['keep', 'retry'])
})

test('a filtered-out row detaches its DOM subtree once and still releases nested components', () => {
  const root = document.createElement('main')
  let show
  let cleanups = 0
  function Nested() {
    useEffect(() => () => { cleanups++ }, [])
    return jsx('span', { children: jsx('em', { children: 'order' }) })
  }
  function Table() {
    const [visible, set] = useCell(true)
    show = set
    return () => visible() && jsx('article', { children: jsx(Nested, {}) })
  }
  const dispose = mount(root, jsx(Table, {}))
  const row = root.firstElementChild
  const observer = new MutationObserver(() => {})
  observer.observe(root, { childList: true, subtree: true })
  try {
    flushSync(() => show(false))
    assert.equal(root.firstElementChild, null)
    assert.equal(cleanups, 1)
    const removed = observer.takeRecords().flatMap(record => [...record.removedNodes])
    assert.deepEqual(removed.map(node => node.nodeName), [row.nodeName])
  } finally {
    observer.disconnect()
    dispose()
  }
})

for (const [operation, remaining, removedKeys] of [
  ['single deletion', ['a', 'c'], ['b']],
  ['clear', [], ['a', 'b', 'c']],
]) {
  test(operation + ' removes only stable row roots while disposing each binding', () => {
    const root = document.body.appendChild(document.createElement('main'))
    const portal = document.body.appendChild(document.createElement('aside'))
    let setRows, signal, setValue
    const clicks = []
    const refs = new Map()
    const released = []
    function Row({ id }) {
      return jsx('article', { children: [
        jsx('button', {
          onClick: () => clicks.push(id),
          ref(node) {
            refs.set(id, node)
            return () => { released.push(id); refs.delete(id) }
          },
          children: () => signal(),
        }),
        createPortal(jsx('span', { 'data-row': id }), portal),
      ] })
    }
    function Grid() {
      const [rows, write] = useCell(['a', 'b', 'c'])
      ;[signal, setValue] = useCell(0)
      setRows = write
      return () => rows().map(id => jsx(Row, { id }, id))
    }
    const dispose = mount(root, jsx(Grid, {}))
    const buttons = removedKeys.map(id => refs.get(id))
    const observer = new MutationObserver(() => {})
    observer.observe(root, { subtree: true, childList: true })
    try {
      assert.equal(countSubscribers(signal), 3)
      flushSync(() => setRows(remaining))
      const removed = observer.takeRecords().flatMap(record => [...record.removedNodes])
      assert.deepEqual([...refs.keys()], remaining)
      assert.deepEqual(released, removedKeys)
      assert.deepEqual([...portal.children].map(node => node.dataset.row), remaining)
      assert.equal(countSubscribers(signal), remaining.length)
      for (const button of buttons) button.click()
      assert.deepEqual(clicks, [])
      flushSync(() => setValue(1))
      assert.deepEqual([...root.querySelectorAll('button')].map(button => button.textContent),
        remaining.map(() => '1'))
      assert.equal(removed.filter(node => node.nodeName === 'ARTICLE').length, removedKeys.length)
      assert.equal(removed.length, removedKeys.length)
    } finally {
      observer.disconnect()
      try { dispose() } finally { root.remove(); portal.remove() }
    }
  })
}

test('swapping two nonadjacent rows moves only their ranges and retains row identity', () => {
  const root = document.body.appendChild(document.createElement('main'))
  const keys = Array.from({ length: 12 }, (_, index) => index)
  const order = keys.slice()
  ;[order[1], order[10]] = [order[10], order[1]]
  let write
  function Grid() {
    const [rows, set] = useCell(keys)
    write = set
    return () => rows().map(id => jsx('div', { children: id }, id))
  }
  const dispose = mount(root, jsx(Grid, {}))
  const before = [...root.children]
  const observer = new MutationObserver(() => {})
  observer.observe(root, { childList: true })
  try {
    flushSync(() => write(order))
    const added = observer.takeRecords().flatMap(record => [...record.addedNodes])
    assert.deepEqual([...root.children], order.map(id => before[id]))
    assert.equal(added.length, 2)
    assert.deepEqual(added.filter(node => node.nodeType === 1).sort((a, b) => +a.textContent - +b.textContent),
      [before[1], before[10]])
  } finally {
    observer.disconnect()
    try { dispose() } finally { root.remove() }
  }
})

test('every permutation of five rows preserves identity with the minimum number of moves', () => {
  function* permutations(keys) {
    if (!keys.length) yield []
    for (const key of keys) {
      for (const rest of permutations(keys.filter(id => id !== key))) yield [key, ...rest]
    }
  }
  // Enumerate all subsets that could stay in order, independently of the runtime's LIS.
  function minimumMoves(order) {
    let keep = 0
    for (let mask = 0; mask < 1 << order.length; mask++) {
      const subset = order.filter((_, i) => mask & (1 << i))
      if (subset.every((id, i) => !i || id > subset[i - 1])) keep = Math.max(keep, subset.length)
    }
    return order.length - keep
  }
  const root = document.body.appendChild(document.createElement('main'))
  const keys = [0, 1, 2, 3, 4]
  let write
  function Grid() {
    const [read, set] = useCell(keys)
    write = set
    return () => read().map(id => jsx('article', { children: id }, id))
  }
  const dispose = mount(root, jsx(Grid, {}))
  const original = [...root.children]
  const observer = new MutationObserver(() => {})
  observer.observe(root, { childList: true })
  try {
    for (const order of permutations(keys)) {
      const minimum = minimumMoves(order)
      // A permutation and its inverse have the same minimum.
      for (const target of [order, keys]) {
        flushSync(() => write(target))
        assert.deepEqual([...root.children], target.map(id => original[id]))
        assert.equal(observer.takeRecords().reduce((n, record) => n + record.addedNodes.length, 0), minimum)
      }
    }
  } finally {
    observer.disconnect()
    try { dispose() } finally { root.remove() }
  }
})

test('a transposition refreshes props in order without a positions array, including an adjacent swap', () => {
  const root = document.createElement('main')
  let write, scans = 0, version = 0
  const released = []
  function Row(props) {
    useEffect(() => () => released.push(props.id), [])
    return jsx('article', { children: () => props.label })
  }
  function Grid() {
    const [read, set] = useCell(['a', 'b', 'c', 'd'])
    write = set
    return () => {
      const items = read().map(id => jsx(Row, { id, label: id + version }, id))
      items.map = function (fn) { scans++; return Array.prototype.map.call(this, fn) }
      return items
    }
  }
  const stop = mount(root, jsx(Grid, {}))
  const original = [...root.children]
  const observer = new MutationObserver(() => {})
  observer.observe(root, { childList: true })
  try {
    for (const [order, moves] of [['dbca', 2], ['dcba', 1], ['acbd', 2]]) {
      version++
      flushSync(() => write([...order]))
      assert.deepEqual([...root.children], [...order].map(id => original['abcd'.indexOf(id)]))
      assert.equal(root.textContent, [...order].map(id => id + version).join(''))
      assert.equal(observer.takeRecords().flatMap(record => [...record.addedNodes]).length, moves)
    }
    assert.equal(scans, 0)
    assert.throws(() => flushSync(() => write(['c', 'c', 'b', 'd'])), /Duplicate key/)
    assert.deepEqual(released, [])
    flushSync(() => write([]))
    assert.deepEqual(released, ['a', 'c', 'b', 'd'])
  } finally { observer.disconnect(); stop() }
})

test('entirely new keys and clearing an exclusive list detach its roots in one batch', () => {
  const root = document.createElement('main')
  let write, batches = 0, clicks = 0
  const released = []
  function Row({ id }) {
    useEffect(() => () => released.push(id), [])
    return jsx('button', { children: id, onClick: () => clicks++ })
  }
  function Grid() {
    const [read, set] = useCell([1, 2, 3])
    write = set
    return () => read().map(id => jsx(Row, { id }, id))
  }
  const stop = mount(root, jsx(Grid, {}))
  const marker = root.lastChild
  const original = root.replaceChildren
  root.replaceChildren = function (...nodes) {
    batches++
    assert.equal(released.length, batches * 3)
    return original.apply(this, nodes)
  }
  try {
    const buttons = [...root.children]
    flushSync(() => write([4, 5, 6]))
    assert.equal(root.textContent, '456')
    assert.equal(root.lastChild, marker)
    assert.equal(batches, 1)
    buttons.push(...root.children)
    flushSync(() => write([]))
    assert.equal(batches, 2)
    assert.deepEqual(released, [1, 2, 3, 4, 5, 6])
    assert.deepEqual([...root.childNodes], [marker])
    for (const button of buttons) button.click()
    assert.equal(clicks, 0)
  } finally { stop() }
})

test('batch removal rechecks sibling ownership after cleanup and preserves partial overlap', () => {
  const root = document.createElement('main')
  const outside = document.createElement('aside')
  const keep = document.createElement('footer')
  let write
  function Row({ id }) {
    useEffect(() => () => {
      if (id === 2) {
        outside.appendChild(root.querySelector('b'))
        root.insertBefore(keep, root.lastChild)
      }
    }, [])
    return jsx('article', { children: jsx('b', { children: id }) })
  }
  function Grid() {
    const [read, set] = useCell([1, 2, 3])
    write = set
    return () => read().map(id => jsx(Row, { id }, id))
  }
  const stop = mount(root, jsx(Grid, {}))
  try {
    const second = root.children[1]
    flushSync(() => write([2, 4, 5]))
    assert.equal(root.firstChild, second)
    flushSync(() => write([]))
    assert.equal(outside.childNodes.length, 0)
    assert.deepEqual([...root.children], [keep])
  } finally { stop() }
  assert.equal(root.firstChild, keep)
})

test('later cleanups cannot strand nodes from earlier rows during a bulk release', () => {
  const root = document.createElement('main')
  const outside = document.createElement('aside')
  let write
  function Row({ id }) {
    useEffect(() => () => {
      if (id === 2) {
        const first = root.querySelector('b')
        if (first) outside.appendChild(first)
      }
    }, [])
    return jsx('article', { children: jsx('b', { children: id }) })
  }
  function Grid() {
    const [read, set] = useCell([1, 2])
    write = set
    return () => read().map(id => jsx(Row, { id }, id))
  }
  const stop = mount(root, jsx(Grid, {}))
  try {
    flushSync(() => write([]))
    assert.equal(root.children.length, 0)
    assert.equal(outside.childNodes.length, 0)
  } finally { stop() }
})

test('a node moved out during cleanup still detaches from its new container', () => {
  const root = document.createElement('main')
  const outside = document.createElement('aside')
  const button = document.createElement('button')
  function Leaf() { return button }
  function Branch() {
    useEffect(() => () => { outside.appendChild(button) }, [])
    return jsx('article', { children: jsx(Leaf, {}) })
  }
  const dispose = mount(root, jsx(Branch, {}))
  dispose()
  assert.equal(root.childNodes.length, 0)
  assert.equal(outside.childNodes.length, 0)
})

for (const [operation, initial] of [['create', []], ['append', ['a', 'b']]]) {
  test(operation + ' inserts a completed fragment and publishes only the new row refs', () => {
    const root = document.body.appendChild(document.createElement('main'))
    const refs = new Map()
    const publications = []
    const calls = []
    let write
    function Row({ id }) {
      return jsx('article', { children: jsx('button', {
        onClick: () => calls.push(id),
        children: id,
        ref(node) {
          publications.push([id, node.isConnected, node.textContent])
          refs.set(id, node)
          node.click()
          return () => refs.delete(id)
        },
      }) })
    }
    function Grid() {
      const [read, set] = useCell(initial)
      write = set
      return jsx('section', { children: () => read().map(id => jsx(Row, { id }, id)) })
    }
    const dispose = mount(root, jsx(Grid, {}))
    const host = root.firstElementChild
    const retained = [...host.children]
    const insertBefore = host.insertBefore
    const insertions = []
    let inserting = false
    host.insertBefore = function (node, target) {
      if (inserting) return insertBefore.call(this, node, target)
      insertions.push([node.nodeType, node.childNodes.length,
        [...(node.querySelectorAll?.('button') ?? [])].map(button => button.textContent)])
      inserting = true
      try { return insertBefore.call(this, node, target) } finally { inserting = false }
    }
    try {
      publications.length = calls.length = 0
      flushSync(() => write([...initial, 'c', 'd']))
      assert.deepEqual([...host.children].slice(0, retained.length), retained)
      assert.deepEqual(publications, [['c', true, 'c'], ['d', true, 'd']])
      assert.deepEqual(calls, ['c', 'd'])
      for (const [id, node] of refs) {
        assert.equal(node.textContent, id)
        node.click()
      }
      assert.deepEqual(calls, ['c', 'd', ...initial, 'c', 'd'])
      assert.deepEqual(insertions, [[11, 2, ['c', 'd']]])
    } finally {
      dispose()
      root.remove()
    }
    assert.equal(refs.size, 0)
  })
}

test('a failed new range leaves no partially published refs', () => {
  const root = document.body.appendChild(document.createElement('main'))
  const seen = []
  function Fails() { throw new Error('row failed') }
  const dispose = mount(root, ErrorBoundary({
    children: () => [
      jsx('div', { ref: () => { seen.push('ref') }, children: 'first' }, 'first'),
      jsx(Fails, {}, 'second'),
    ],
    fallback: error => error.message,
  }))
  try {
    assert.equal(root.textContent, 'row failed')
    assert.deepEqual(seen, [])
  } finally {
    dispose()
    root.remove()
  }
})

test('staged rows create text bindings with their initial values', () => {
  const root = document.body.appendChild(document.createElement('main'))
  let add
  function Row(props) {
    return jsx('article', { children: [
      jsx('span', { className: 'fixed', children: () => props.id }),
      jsx('span', { get className() { return props.id }, children: () => props.id }),
    ] })
  }
  function Grid() {
    const [rows, write] = useCell([])
    add = write
    return () => rows().map(item => jsx(Row, { id: item.value }, item.key))
  }
  const dispose = mount(root, jsx(Grid, {}))
  const data = Object.getOwnPropertyDescriptor(CharacterData.prototype, 'data')
  let textWrites = 0
  Object.defineProperty(CharacterData.prototype, 'data', {
    ...data,
    set(value) { textWrites++; data.set.call(this, value) },
  })
  try {
    flushSync(() => add([{ key: 'a', value: 'a' }, { key: 'b', value: 'b' }, { key: 'c', value: 'c' }]))
    const nodes = [...root.querySelectorAll('span')]
    assert.equal(textWrites, 0)
    assert.deepEqual(nodes.map(node => [node.className, node.textContent]), [
      ['fixed', 'a'], ['a', 'a'], ['fixed', 'b'], ['b', 'b'], ['fixed', 'c'], ['c', 'c'],
    ])
    const original = nodes[0].firstChild
    flushSync(() => add([{ key: 'a', value: 'updated' }, { key: 'b', value: 'b' }, { key: 'c', value: 'c' }]))
    assert.equal(nodes[0].firstChild, original)
    assert.equal(original.data, 'updated')
    assert.equal(nodes[1].className, 'updated')
    assert.equal(textWrites, 2)
  } finally {
    Object.defineProperty(CharacterData.prototype, 'data', data)
    try { dispose() } finally { root.remove() }
  }
})

test('a production host plan clones each staged subtree once and binds independent rows', () => {
  const root = document.body.appendChild(document.createElement('main'))
  const plan = ['article', ['class', 'host-plan-fixture'], [
    ['a', ['onClick', 0], 3],
    ['span', ['className', 4], 7],
  ]]
  let add
  function Row(props) {
    const [label, write] = useCell('')
    return jsxTemplate(plan, {
      s0: () => write('clicked'), s3: () => props.id,
      get s4() { return label() }, s7: label,
    })
  }
  function Grid() {
    const [rows, write] = useCell([])
    add = write
    return () => rows().map(id => id === 'plain'
      ? jsx('article', { children: id }, id) : jsx(Row, { id }, id))
  }
  const dispose = mount(root, jsx(Grid, {}))
  const clone = Node.prototype.cloneNode
  const insert = Node.prototype.insertBefore
  const createText = document.createTextNode
  const setAttribute = Element.prototype.setAttribute
  const getDescriptor = Object.getOwnPropertyDescriptor
  let clones = 0
  let textNodes = 0
  let individualStagedRoots = 0
  let emptyClassWrites = 0
  let listenerDescriptors = 0
  let childDescriptors = 0
  Node.prototype.cloneNode = function (deep) {
    if (this.localName === 'article' && deep) clones++
    return clone.call(this, deep)
  }
  Node.prototype.insertBefore = function (node, next) {
    if (this.nodeType === 11 && node.localName === 'article') individualStagedRoots++
    return insert.call(this, node, next)
  }
  document.createTextNode = function (text) {
    textNodes++
    return createText.call(this, text)
  }
  Element.prototype.setAttribute = function (name, value) {
    if (this.localName === 'span' && name === 'class' && value === '') emptyClassWrites++
    return setAttribute.call(this, name, value)
  }
  Object.getOwnPropertyDescriptor = function (object, name) {
    if (name === 'onClick') listenerDescriptors++
    if (name === 'children') childDescriptors++
    return getDescriptor(object, name)
  }
  try {
    flushSync(() => add(['one', 'two']))
    const rows = [...root.children]
    assert.equal(clones, 2)
    assert.equal(textNodes, 3)
    assert.equal(individualStagedRoots, 0)
    assert.equal(emptyClassWrites, 1)
    assert.equal(listenerDescriptors, 0)
    assert.equal(childDescriptors, 0)
    assert.deepEqual(rows.map(row => row.className), ['host-plan-fixture', 'host-plan-fixture'])
    rows[1].firstElementChild.click()
    flushSync()
    assert.deepEqual(rows.map(row => [row.lastElementChild.className, row.textContent]), [
      ['', 'one'], ['clicked', 'twoclicked'],
    ])
    assert.equal(rows[0].lastElementChild.getAttribute('class'), '')
    flushSync(() => add(['one', 'two', 'three', 'plain', 'four']))
    assert.deepEqual([...root.children].slice(0, 2), rows)
    assert.deepEqual([...root.children].map(row => row.textContent), ['one', 'twoclicked', 'three', 'plain', 'four'])
    assert.equal(clones, 4)
    assert.equal(textNodes, 5)
    assert.equal(individualStagedRoots, 1)
    assert.equal(emptyClassWrites, 1)
    flushSync(() => add([]))
    rows[1].firstElementChild.click()
    flushSync()
    assert.equal(root.childElementCount, 0)
  } finally {
    Node.prototype.cloneNode = clone
    Node.prototype.insertBefore = insert
    delete document.createTextNode
    Element.prototype.setAttribute = setAttribute
    Object.getOwnPropertyDescriptor = getDescriptor
    try { dispose() } finally { root.remove() }
  }
})

test('refs inside cloned templates publish after connection and clean up outside the row', () => {
  const root = document.body.appendChild(document.createElement('main'))
  const outside = document.body.appendChild(document.createElement('aside'))
  const plan = ['article', [], ['span', [], 1]]
  const calls = []
  let add, button
  function Row() {
    return jsxTemplate(plan, {
      s1: () => jsx('button', {
        onClick: () => calls.push('click'),
        ref(node) {
          button = node
          calls.push(node.isConnected)
          return () => calls.push('dispose')
        },
      }),
    })
  }
  function Grid() {
    const [rows, write] = useCell([])
    add = write
    return () => rows().map(id => jsx(Row, {}, id))
  }
  const close = mount(root, jsx(Grid, {}))
  try {
    flushSync(() => add(['row']))
    outside.appendChild(button)
    button.click()
    flushSync(() => add([]))
    button.click()
    assert.equal(outside.childElementCount, 0)
    assert.deepEqual(calls, [true, 'click', 'dispose'])
  } finally {
    try { close() } finally { root.remove(); outside.remove() }
  }
})

test('repeated templates transfer cloned fragments as a unit and discard unused rows', () => {
  const root = document.body.appendChild(document.createElement('main'))
  const plan = ['article', [], ['span', [], 1]]
  const keys = Array.from({ length: 64 }, (_, index) => String(index))
  const refs = []
  let change
  function Row(props) {
    return jsxTemplate(plan, {
      s1: () => jsx('button', {
        children: props.id,
        ref(node) { if (node) refs.push([node.textContent, node.isConnected]) },
      }),
    })
  }
  function Grid() {
    const [rows, set] = useCell([])
    change = set
    return () => rows().map(id => id === 'plain'
      ? jsx('article', { children: id }, id) : jsx(Row, { id }, id))
  }
  const close = mount(root, jsx(Grid, {}))
  const clone = Node.prototype.cloneNode
  const append = DocumentFragment.prototype.append
  let fragmentClones = 0
  let transferred = 0
  try {
    flushSync(() => change(keys))
    flushSync(() => change([]))
    refs.length = 0
    Node.prototype.cloneNode = function (deep) {
      if (deep && this.nodeType === 11) fragmentClones++
      return clone.call(this, deep)
    }
    DocumentFragment.prototype.append = function (...children) {
      transferred += children.filter(node => node.nodeType === 11).length
      return append.apply(this, children)
    }
    flushSync(() => change(keys))
    assert.equal(fragmentClones, 2)
    assert.equal(transferred, 2)
    assert.deepEqual(refs, keys.map(id => [id, true]))
    flushSync(() => change([]))
    const mixed = ['0', '1', 'plain', ...keys.slice(2)]
    refs.length = 0
    flushSync(() => change(mixed))
    assert.deepEqual([...root.children].map(node => node.textContent), mixed)
    assert.deepEqual(refs, keys.map(id => [id, true]))
  } finally {
    Node.prototype.cloneNode = clone
    DocumentFragment.prototype.append = append
    try { close() } finally { root.remove() }
  }
})

test('uncommitted rows release subscriptions without starting effects', () => {
  const root = document.body.appendChild(document.createElement('main'))
  const detached = []
  const cleanups = []
  let read, write
  function Row({ id }) {
    if (id === 'bad') throw new Error('row failed')
    const button = document.createElement('button')
    detached.push(button)
    useEffect(() => { cleanups.push(id); return () => cleanups.push('release') }, [])
    return jsx('div', { children: [button, () => read()] })
  }
  function Grid() {
    const [rows, set] = useCell([])
    ;[read] = useCell(0)
    write = set
    return () => rows().map(id => jsx(Row, { id }, id))
  }
  const dispose = mount(root, jsx(Grid, {}))
  try {
    assert.throws(() => flushSync(() => write(['first', 'second', 'bad'])), /row failed/)
    assert.deepEqual(cleanups, [])
    assert.equal(countSubscribers(read), 0)
    assert.equal(root.childElementCount, 0)
    assert.ok(detached.every(node => !node.isConnected))
  } finally {
    try { dispose() } finally { root.remove() }
  }
})

test('a staged SVG range uses its real namespace and keeps updating after insertion', () => {
  const root = document.createElement('main')
  let replace
  function Mark() {
    const [read, set] = useCell(false)
    replace = set
    return () => read() ? jsx('rect', { width: 4 }) : jsx('circle', { r: 3 })
  }
  const dispose = mount(root, jsx('svg', { children: () => [jsx(Mark, {}, 'mark')] }))
  try {
    const svg = root.firstElementChild
    assert.equal(svg.firstElementChild.namespaceURI, svg.namespaceURI)
    assert.equal(svg.firstElementChild.localName, 'circle')
    flushSync(() => replace(true))
    assert.equal(svg.firstElementChild.namespaceURI, svg.namespaceURI)
    assert.equal(svg.firstElementChild.localName, 'rect')
  } finally { dispose() }
})

test('a retained keyed input skips reconciliation and survives transitions through text', () => {
  const root = document.createElement('main')
  let write, reads = 0
  const row = jsx('span', { children: 'a' }, 1)
  // Count access to the row itself, independent of the traversal method.
  const input = []
  Object.defineProperty(input, 0, { get() { reads++; return row } })
  function List() {
    const [current, set] = useCell(0)
    write = set
    return () => [input, input, row, 'text', input, null][current()]
  }
  const stop = mount(root, jsx(List, {}))
  try {
    const first = root.firstElementChild
    const initialReads = reads
    assert.ok(initialReads > 0)
    flushSync(() => write(1))
    assert.equal(reads, initialReads)
    flushSync(() => write(2))
    assert.equal(root.firstElementChild, first)
    flushSync(() => write(3))
    assert.equal(root.textContent, 'text')
    const beforeReturn = reads
    flushSync(() => write(4))
    assert.equal(root.textContent, 'a')
    assert.ok(reads > beforeReturn)
    flushSync(() => write(5))
    assert.equal(root.textContent, '')
  } finally { stop() }
})

test('effect jobs share their scheduler and keep independent cleanup state', () => {
  const host = document.createElement('main')
  const inputs = [], releases = []
  function Row({ id }) {
    const [read, write] = useCell(0)
    inputs.push([read, write])
    useEffect(() => {
      const version = read()
      return () => { releases.push([id, version]) }
    })
    return null
  }
  function List() { return () => [1, 2].map(id => jsx(Row, { id }, id)) }
  const stop = mount(host, jsx(List, {}))
  try {
    const [left, right] = inputs.map(([read]) => read[cell].subscriber.job)
    assert.equal(left.run, right.run)
    flushSync(() => { inputs[1][1](1); inputs[1][1](2) })
    assert.deepEqual(releases, [[2, 0]])
  } finally { stop() }
  assert.deepEqual(releases, [[2, 0], [1, 0], [2, 2]])
})

test('retained rows write only changed attributes and release listeners on every unmount', () => {
  const root = document.createElement('main')
  let replace, clicks = 0
  function App() {
    const [items, set] = useCell([])
    replace = set
    return () => items().map(({ id, title }) => jsx('button', {
      title, onClick: () => { clicks++ },
    }, id))
  }
  for (let round = 0; round < 10; round++) {
    const stop = mount(root, jsx(App, {}))
    const a = { id: 1, title: 'a' }, b = { id: 2, title: 'b' }
    const set = rows => flushSync(() => replace(rows))
    let first
    try {
      set([a, b])
      first = root.firstElementChild
      const last = root.lastElementChild
      const writes = []
      for (const node of [first, last]) {
        const original = node.setAttribute
        node.setAttribute = function (name, value) {
          writes.push([name, value])
          return original.call(this, name, value)
        }
      }
      set([{ ...a }, { ...b }])
      set([b, a])
      assert.equal(root.firstElementChild, last)
      assert.equal(root.lastElementChild, first)
      assert.deepEqual(writes, [])
      set([{ ...a, title: 'next' }])
      assert.equal(root.firstElementChild, first)
      assert.deepEqual(writes, [['title', 'next']])
      last.click()
      first.click()
      replace([b])
    } finally { stop() }
    first.click()
    flushSync()
    assert.equal(clicks, round + 1)
    assert.equal(root.childNodes.length, 0)
  }
})
