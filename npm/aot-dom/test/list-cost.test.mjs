import assert from 'node:assert/strict'
import { test } from '@crab-dev/wake/test'
import { createPortal, createTextCell, flushSync, keyed, mount, useCell, useList, useSyncExternalStore } from '../dist/index.mjs'
import { jsx, jsxRows, jsxTemplate } from '../dist/jsx-runtime.mjs'
import { cell } from '../dist/scope.mjs'

test('clearing settled rows skips empty queues and drops nested ownership sets together', () => {
  const root = document.createElement('main')
  let items, replace, calls = 0
  const data = Array.from({ length: 64 }, (_, id) => id)
  function App() {
    ;[items, replace] = useCell(data)
    return keyed(items, {
      key: id => id,
      render: id => jsx('article', { title: String(id), children: [
        jsx('button', { onClick: () => calls++, children: String(id) }),
        jsx('input', { defaultValue: String(id) }),
      ] }),
    })
  }
  const stop = mount(root, jsx(App, {}))
  const button = root.querySelector('button')
  const remove = Map.prototype.delete, unlink = Set.prototype.delete
  let misses = 0, nested = 0
  try {
    flushSync(() => replace([...data].reverse()))
    button.click()
    Map.prototype.delete = function (key) {
      const deleted = remove.call(this, key)
      if (!deleted && key?.active === false && key.children) misses++
      return deleted
    }
    Set.prototype.delete = function (key) {
      if (key?.parent?.active === false && key.parent.children === this) nested++
      return unlink.call(this, key)
    }
    flushSync(() => replace([]))
  } finally {
    Map.prototype.delete = remove
    Set.prototype.delete = unlink
    stop()
  }
  button.click()
  assert.equal(calls, 1)
  assert.equal(misses, 0)
  assert.equal(nested, 0)
})

test('a failed commit drops queue membership without losing a pending write', async () => {
  const root = document.createElement('main')
  let read, set
  function App() {
    ;[read, set] = useCell(0)
    return () => {
      if (read() === 1) {
        set(2)
        throw Error('retry')
      }
      return read()
    }
  }
  const stop = mount(root, jsx(App, {}))
  try {
    const owner = read[cell].subscriber.root
    assert.throws(() => flushSync(() => set(1)), /retry/)
    assert.equal(owner.queued, 1)
    await Promise.resolve()
    assert.equal(root.textContent, '2')
    assert.equal(owner.queued, 0)
    set(3)
    stop()
    assert.equal(owner.queued, 0)
    await Promise.resolve()
    assert.equal(root.textContent, '')
  } finally { stop() }
})

test('reorders do not schedule unchanged attributes or miss edits to a reused props object', () => {
  const root = document.createElement('main')
  const data = Array.from({ length: 64 }, (_, id) => ({ id, props: { title: String(id) } }))
  let items, set
  function App() {
    ;[items, set] = useCell(data)
    return keyed(items, { key: item => item.id, render: item => jsx('input', item.props) })
  }
  const stop = mount(root, jsx(App, {}))
  try {
    const rows = items[cell].subscriber.root.snapshots
    let scheduled = 0
    for (const row of rows.values()) {
      const job = row.scope.observers
      const notify = job.notify
      job.notify = function (...args) { scheduled++; return notify.apply(this, args) }
    }
    const first = root.firstElementChild
    flushSync(() => set([...data].reverse()))
    assert.equal(first, root.lastElementChild)
    assert.equal(scheduled, 0)
    data[0].props.title = 'new'
    flushSync(() => set(data))
    assert.equal(scheduled, 1)
    assert.equal(first.getAttribute('title'), 'new')
  } finally { stop() }
})

test('plain keyed attributes share one observer and promote on a live binding', () => {
  const root = document.createElement('main')
  let items, replace, title, change
  const clicks = []
  function App() {
    ;[title, change] = useCell('live')
    ;[items, replace] = useCell([{ className: 'a', title: 'one', 'data-id': 1, onClick: () => clicks.push(1) }])
    return keyed(items, { key: () => 1, render: props => jsx('input', props) })
  }
  const stop = mount(root, jsx(App, {}))
  const node = root.firstElementChild
  try {
    const scope = items[cell].subscriber.root.snapshots.get(1).scope
    let count = 0
    for (let job = scope.observers; job; job = job.nextObserver) count++
    assert.equal(count, 1)
    assert.equal(Object.hasOwn(scope.observers, 'dependencies'), false)
    assert.equal(Object.hasOwn(scope.observers, 'job'), false)
    node.click()
    flushSync(() => replace([{ className: 'b', title: 'two', 'data-id': 2, onClick: () => clicks.push(2) }]))
    node.click()
    assert.equal(node.getAttribute('title'), 'two')
    assert.equal(node.getAttribute('data-id'), '2')
    flushSync(() => replace([{ className: 'b', title, 'data-id': 3, onClick: () => clicks.push(3) }]))
    node.click()
    assert.equal(node.getAttribute('title'), 'live')
    flushSync(() => change('changed'))
    assert.equal(node.getAttribute('title'), 'changed')
    flushSync(() => replace([{ value: 'controlled', class: 'c' }]))
    node.click()
    assert.equal(node.hasAttribute('title'), false)
    assert.equal(node.hasAttribute('data-id'), false)
    assert.equal(node.value, 'controlled')
    assert.equal(node.className, 'c')
    assert.equal(root.firstElementChild, node)
    assert.deepEqual(clicks, [1, 2, 3])
  } finally { stop() }
})

test('retained hosts never read a getter hidden by a later alias', () => {
  const root = document.createElement('main')
  const stop = mount(root, keyed(() => [1, 2], {
    key: id => id, render: id => jsx('div', {
      'data-order': id, get className() { throw Error('covered') }, title: 'record', class: 'ready',
    }),
  }))
  try {
    assert.equal(root.lastElementChild.className, 'ready')
    assert.equal(root.lastElementChild.getAttribute('data-order'), '2')
  } finally { stop() }
})

test('plain data hosts register cleanup only once an attachment is present', () => {
  let items, set, clicks = 0
  const root = document.createElement('main')
  function App() {
    ;[items, set] = useCell([{ title: 'plain' }])
    return keyed(items, { key: () => 1, render: props => jsx('button', props) })
  }
  const stop = mount(root, jsx(App, {}))
  const node = root.firstElementChild
  try {
    const scope = items[cell].subscriber.root.snapshots.get(1).scope
    assert.equal(scope.cleanups, undefined)
    for (let i = 0; i < 3; i++) {
      flushSync(() => set([{ title: 'click', onClick: () => clicks++ }]))
      node.click()
    }
    assert.equal(typeof scope.cleanups, 'function')
    flushSync(() => set([]))
    node.click()
    assert.equal(clicks, 3)
  } finally { stop() }
})

function fixture(count = 128) {
  const root = document.createElement('main')
  const data = Array.from({ length: count }, (_, id) => ({ id, label: createTextCell(String(id)) }))
  const shape = ['button', ['className', 0, 'onClick', 1], 2]
  let items, set, swap, keys = 0
  function App() {
    ;[items, set, swap] = useList(data)
    const [selected, select] = useCell(-1)
    return keyed(items, {
      key: item => { keys++; return item.id },
      selected,
      render: (item, active) => jsxTemplate(shape, {
        s0: active ? 'active' : '', s1: () => select(item.id), s2: item.label,
      }, true),
    })
  }
  const stop = mount(root, jsx(App, {}))
  return { root, data, items, set, swap, stop, keys: () => keys }
}

test('a cold template group builds its 32-row seed in logarithmically many clone calls', () => {
  const clone = Node.prototype.cloneNode
  let calls = 0, depth = 0, list
  try {
    Node.prototype.cloneNode = function (deep) {
      // The fast DOM implements deep cloning by recursively calling cloneNode.
      if (!depth && deep && (this.nodeType === 11 || this.localName === 'button')) calls++
      depth++
      try { return clone.call(this, deep) } finally { depth-- }
    }
    list = fixture(64)
  } finally { Node.prototype.cloneNode = clone }
  try {
    assert.equal(list.root.children.length, 64)
    assert.equal(list.root.lastElementChild.textContent, '63')
    // One prototype, five doublings and two copies of the complete seed.
    assert.equal(calls, 8)
  } finally { list.stop() }
})

test('two full template groups and a tail commit together with independent text bindings', () => {
  const { root, set, stop } = fixture(0)
  const data = Array.from({ length: 65 }, (_, id) => ({ id, label: createTextCell(String(id)) }))
  const marker = root.lastChild
  const before = marker.before
  const batches = []
  try {
    marker.before = function (...roots) {
      batches.push(roots.map(node => node.nodeType === 11 ? node.childNodes.length : 1))
      return before.apply(this, roots)
    }
    flushSync(() => set(data))
    assert.deepEqual(batches, [[32, 32, 1]])
    const nodes = Array.from(root.children)
    const replacement = createTextCell('new')
    flushSync(() => set(data.map(item => item.id === 32 ? { id: 32, label: replacement } : item)))
    flushSync(() => {
      data[31].label.set('left')
      data[32].label.set('stale')
      data[64].label.set('tail')
    })
    assert.equal(nodes[31].textContent, 'left')
    assert.equal(nodes[32].textContent, 'new')
    assert.equal(nodes[64].textContent, 'tail')
    assert.equal(root.children[32], nodes[32])
    assert.equal(batches.length, 1)
    assert.ok(!data[32].label[cell].subscriber)
    flushSync(() => set([]))
    assert.ok(!replacement[cell].subscriber)
    assert.ok(data.every(item => !item.label[cell].subscriber))
  } finally {
    marker.before = before
    stop()
  }
})

test('template rows share mounting and click operations across bulk and individual mounts', () => {
  const { items, root, set, data, stop } = fixture(32)
  try {
    const owner = items[cell].subscriber.root
    const extra = { id: 40, label: createTextCell('extra') }
    flushSync(() => set([...data, extra]))
    const last = root.lastElementChild
    flushSync(() => last.click())
    assert.equal(last.className, 'active')
    flushSync(() => extra.label.set('changed'))
    assert.equal(last.textContent, 'changed')
    for (const row of owner.snapshots.values()) {
      const methods = Object.values(row).filter(value => typeof value === 'function')
      assert.deepEqual(methods, [row.refresh])
    }
  } finally { stop() }
})

test('snapshot groups and staged rows reuse one HTML skeleton with independent slots', () => {
  const shape = ['article', [], 1]
  const group = document.createElement('main'), staged = document.createElement('main')
  const create = document.createElement
  let built = 0, stopGroup, stopStaged
  function Row() { return jsxTemplate(shape, { s1: 'staged' }, true) }
  try {
    document.createElement = function (name, ...args) {
      if (name === 'article') built++
      return create.call(this, name, ...args)
    }
    stopGroup = mount(group, keyed(() => Array.from({ length: 32 }, (_, i) => i), {
      key: i => i, render: i => jsxTemplate(shape, { s1: i }, true),
    }))
    stopStaged = mount(staged, () => [jsx(Row, {}, 1)])
    assert.equal(staged.textContent, 'staged')
    assert.equal(group.firstElementChild.textContent, '0')
    assert.notEqual(staged.firstElementChild, group.firstElementChild)
    assert.equal(built, 1)
  } finally {
    document.createElement = create
    stopStaged?.()
    stopGroup?.()
  }
})

test('the document cache evicts old shapes without changing mounted rows or crossing documents', () => {
  const shapes = Array.from({ length: 65 }, (_, i) => ['article', ['title', String(i)], 1])
  const create = document.createElement
  let built = 0
  const instances = []
  function show(doc, index, label) {
    const root = doc.createElement('main')
    instances.push(mount(root, keyed(() => [label], {
      key: value => value, render: value => jsxTemplate(shapes[index], { s1: value }, true),
    })))
    assert.equal(root.firstElementChild.getAttribute('title'), String(index))
    assert.equal(root.firstElementChild.ownerDocument, doc)
    return root.firstElementChild
  }
  try {
    document.createElement = function (name, ...args) {
      if (name === 'article') built++
      return create.call(this, name, ...args)
    }
    const original = show(document, 0, 'original')
    for (let i = 1; i < shapes.length; i++) show(document, i, 'filler')
    show(document, 64, 'hit')
    assert.equal(built, 65)
    const fresh = show(document, 0, 'new')
    assert.equal(built, 66)
    assert.equal(original.textContent, 'original')
    assert.equal(fresh.textContent, 'new')
    if (document.implementation?.createHTMLDocument) {
      const other = document.implementation.createHTMLDocument()
      const clone = other.defaultView?.Node?.prototype ?? Node.prototype
      const originalClone = clone.cloneNode
      try {
        clone.cloneNode = function (deep) {
          if (this.localName === 'article') assert.equal(this.ownerDocument, other)
          return originalClone.call(this, deep)
        }
        show(other, 0, 'other')
      } finally { clone.cloneNode = originalClone }
    }
  } finally {
    document.createElement = create
    for (const stop of instances) stop()
  }
})

test('immutable single deletions preserve the row index after swaps without rekeying survivors', () => {
  const { root, data, items, set, swap, stop, keys } = fixture()
  const nodes = Array.from(root.children)
  const original = Map.prototype.set
  let writes = 0
  try {
    flushSync(() => swap(1, 126))
    flushSync(() => nodes[126].click())
    const before = keys()
    try {
      Map.prototype.set = function (k, v) {
        if (typeof k === 'number' && v?.type) writes++
        return original.call(this, k, v)
      }
      for (const id of [64, 0, 127, 126]) {
        flushSync(() => set(old => old.filter(item => item.id !== id)))
        assert.equal(nodes[id].parentNode, null)
        assert.equal(!!data[id].label[cell]?.subscriber, false)
      }
    } finally { Map.prototype.set = original }
    assert.equal(writes, 0)
    assert.equal(keys(), before)
    flushSync(() => swap(0, items().length - 1))
    flushSync(() => nodes[1].click())
    assert.equal(nodes[1].className, 'active')
    for (const [i, item] of items().entries()) assert.equal(root.children[i], nodes[item.id])
    flushSync(() => set(old => [...old, data[64]]))
    assert.notEqual(root.lastElementChild, nodes[64])
    flushSync(() => data[64].label.set('back'))
    assert.equal(root.lastElementChild.textContent, 'back')
    assert.equal(nodes[64].textContent, '64')
  } finally { stop() }
  assert.equal(root.childNodes.length, 0)
})

test('a shorter list still validates the suffix and preserves high keys after a gap', () => {
  const { root, data, set, stop } = fixture()
  const last = root.lastElementChild
  try {
    flushSync(() => set(data.slice(1)))
    const duplicate = [...data.slice(2, -1), data[2]]
    assert.throws(() => flushSync(() => set(duplicate)), /Duplicate key/)
    assert.equal(root.children.length, 127)
    assert.equal(root.lastElementChild, last)
    const next = Array.from({ length: 64 }, (_, i) => ({ id: i + 127, label: createTextCell('new') }))
    flushSync(() => set(next))
    assert.equal(root.firstElementChild, last)
    assert.equal(last.textContent, 'new')
  } finally { stop() }
})

test('a failed activated row cleanup leaves the sparse index usable on retry', () => {
  const { root, data, set, stop } = fixture()
  const removed = root.children[4], last = root.lastElementChild
  const original = removed.removeEventListener
  try {
    flushSync(() => removed.click())
    removed.removeEventListener = function (...args) {
      original.apply(this, args)
      throw Error('detach')
    }
    const next = data.filter(item => item.id !== 4)
    assert.throws(() => flushSync(() => set(next)), /detach/)
    assert.equal(removed.parentNode, null)
    assert.equal(!!data[4].label[cell].subscriber, false)
    flushSync(() => set(next.slice()))
    assert.equal(root.lastElementChild, last)
    flushSync(() => last.click())
    assert.equal(last.className, 'active')
    assert.equal(root.children.length, next.length)
  } finally { removed.removeEventListener = original; stop() }
})

test('a sparse clear cancels pending text writes and preserves unrelated DOM', () => {
  const { root, data, set, stop } = fixture()
  const last = root.lastElementChild
  const foreign = document.createElement('aside')
  try {
    flushSync(() => set(data.slice(1)))
    root.insertBefore(foreign, last)
    flushSync(() => {
      data[127].label.set('late')
      set([])
    })
    assert.equal(last.textContent, '127')
    assert.equal(root.children.length, 1)
    assert.equal(root.firstElementChild, foreign)
    for (const item of data) assert.equal(!!item.label[cell].subscriber, false)
  } finally { stop() }
  assert.equal(root.firstChild, foreign)
})

test('a certified deletion and activated clicks keep a single clear without descendant checks', async () => {
  if (typeof MutationObserver !== 'function') return
  for (const activated of [false, true]) {
    const { root, items, set, data, stop } = fixture()
    const owner = items[cell].subscriber.root
    const first = root.firstElementChild
    let checks = 0, clears = 0
    const replace = root.replaceChildren
    try {
      if (activated) flushSync(() => first.click())
      flushSync(() => set(data.filter(item => item.id !== 10)))
      await Promise.resolve()
      for (const row of root.children) {
        row.contains = function (node) { checks++; return Node.prototype.contains.call(this, node) }
      }
      root.replaceChildren = function (...nodes) { clears++; return replace.apply(this, nodes) }
      flushSync(() => { data[0].label.set('late'); set([]) })
      assert.equal(first.textContent, '0')
      assert.equal(root.children.length, 0)
      assert.equal(owner.children.size, 0)
      assert.equal(owner.textBindings, 0)
      assert.equal(clears, 1)
      assert.equal(checks, 0)
    } finally { stop() }
  }
})

test('a deletion cannot certify unrelated moves or a DOM edit during listener cleanup', async () => {
  for (const phase of ['before', 'after', 'cleanup']) {
    const { root, data, set, stop } = fixture()
    const first = root.firstElementChild
    const last = root.lastElementChild
    const outside = document.createElement('aside')
    const foreign = document.createElement('i')
    const change = () => {
      outside.appendChild(last.firstChild)
      root.insertBefore(foreign, first)
    }
    try {
      flushSync(() => first.click())
      if (phase === 'before') change()
      flushSync(() => set(data.filter(item => item.id !== 10)))
      if (phase === 'after') { change(); await Promise.resolve() }
      if (phase === 'cleanup') {
        const remove = first.removeEventListener
        first.removeEventListener = function (...args) {
          change()
          return remove.apply(this, args)
        }
      }
      flushSync(() => set([]))
      assert.equal(outside.childNodes.length, 0)
      assert.deepEqual([...root.children], [foreign])
    } finally { stop() }
  }
})

test('a two-field host resolves event aliases before reading either value', () => {
  const root = document.createElement('main')
  let clicks = 0
  const stop = mount(root, jsxRows('button', {
    get onDoubleClick() { throw Error('shadowed') },
    onDblclick: () => clicks++,
  }))
  try {
    root.firstElementChild.dispatchEvent(new Event('dblclick'))
    assert.equal(clicks, 1)
  } finally { stop() }
})

test('two distinct host fields need no per-component Set and a single cleanup needs no array', () => {
  const root = document.createElement('main')
  const NativeSet = globalThis.Set
  let childKeys = 0, clicks = 0, first, stop
  function Counter() {
    const [value] = useCell(0)
    first ??= value
    return jsxRows('button', { onClick: () => clicks++, children: value })
  }
  const rows = Array.from({ length: 100 }, (_, i) => jsxRows(Counter, {}, i))
  try {
    globalThis.Set = class extends NativeSet {
      add(value) {
        if (value === 'children') childKeys++
        return super.add(value)
      }
    }
    stop = mount(root, () => rows)
  } finally { globalThis.Set = NativeSet }
  const button = root.firstElementChild
  try {
    button.click()
    assert.equal(clicks, 1)
    assert.equal(childKeys, 0)
    assert.equal(Array.isArray(first[cell].subscriber.root.cleanups), false)
  } finally { stop() }
  button.click()
  assert.equal(clicks, 1)
})

test('a leaf write needs one queue per ancestor and no empty sibling queues', () => {
  const root = document.createElement('main')
  const NativeSet = globalThis.Set
  let write, sets = 0
  function Layer({ depth }) {
    if (depth) return jsx(Layer, { depth: depth - 1 })
    const [value, set] = useCell('a')
    write = set
    return value
  }
  const stop = mount(root, jsx(Layer, { depth: 16 }))
  try {
    globalThis.Set = class extends NativeSet {
      constructor(...args) { super(...args); sets++ }
    }
    flushSync(() => write('b'))
    assert.equal(root.textContent, 'b')
  } finally { globalThis.Set = NativeSet; stop() }
  // 17 child queues, one job queue and the next scheduler's roots and dirty sets.
  assert.ok(sets <= 20)
})

test('promoting a single cleanup preserves reverse order and releases every callback on error', () => {
  const calls = []
  function App() {
    for (let i = 0; i < 3; i++) {
      useSyncExternalStore(() => () => {
        calls.push(i)
        if (i === 1) throw Error('dispose')
      }, () => i)
    }
    return 'ok'
  }
  const stop = mount(document.createElement('main'), jsx(App, {}))
  assert.throws(stop, /dispose/)
  stop()
  assert.deepEqual(calls, [2, 1, 0])
})

test('portal disposal collapses contiguous subtrees and preserves escaped nodes for removal', () => {
  const host = document.createElement('main')
  const panel = document.createElement('aside')
  const foreign = document.createElement('div')
  const sibling = panel.appendChild(document.createElement('hr'))
  const rows = Array.from({ length: 64 }, (_, id) => jsx('button', { children: String(id) }))
  function App() {
    const ref = node => () => foreign.appendChild(node.lastChild)
    return [jsx('h1', { children: 'outside' }), createPortal(jsx('section', { ref, children: rows }), panel)]
  }
  const stop = mount(host, jsx(App, {}))
  const NativeSet = globalThis.Set
  let indexed = 0
  try {
    globalThis.Set = class extends NativeSet {
      constructor(values) {
        super(values)
        if (Array.isArray(values) && values[0]?.nodeType) indexed += values.length
      }
    }
    stop()
  } finally { globalThis.Set = NativeSet }
  assert.equal(host.childNodes.length, 0)
  assert.equal(foreign.childNodes.length, 0)
  assert.equal(panel.childNodes.length, 1)
  assert.equal(panel.firstChild, sibling)
  assert.ok(indexed <= 4)
})

test('a bulk removal probe leaves later rows intact if an earlier removal moves a child', () => {
  const host = document.createElement('main')
  const foreign = document.createElement('aside')
  let clear
  function App() {
    const [items, set] = useCell([1, 2])
    clear = () => set([])
    return keyed(items, {
      key: id => id,
      render: id => jsx('section', { children: jsx('b', { children: String(id) }) }),
    })
  }
  const stop = mount(host, jsx(App, {}))
  try {
    const [first, second] = host.children
    const sibling = document.createElement('hr')
    host.insertBefore(sibling, host.lastChild)
    const remove = first.remove
    first.remove = function () {
      foreign.appendChild(second.firstChild)
      remove.call(this)
    }
    flushSync(clear)
    assert.equal(host.firstChild, sibling)
    assert.equal(foreign.childNodes.length, 0)
  } finally { stop() }
})
