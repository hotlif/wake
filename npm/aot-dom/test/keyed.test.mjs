import assert from 'node:assert/strict'
import { test } from '@crab-dev/wake/test'
import { createTextCell, flushSync, keyed, mount, useCell, useEffect, useList } from '../dist/index.mjs'
import { jsx, jsxTemplate } from '../dist/jsx-runtime.mjs'
import { cell } from '../dist/scope.mjs'

test('keyed rejects unsupported keys before rendering the row and recovers on the next write', () => {
  const root = document.createElement('main')
  const rendered = []
  let write
  function App() {
    const [items, set] = useCell([1, '1', 1n])
    write = set
    return keyed(items, {
      key: id => id,
      render: id => { rendered.push(id); return jsx('b', { children: typeof id }) },
    })
  }
  const stop = mount(root, jsx(App, {}))
  try {
    const first = root.firstChild
    for (const value of [{}, false, Symbol(), () => {}, null, undefined]) {
      assert.throws(() => flushSync(() => write([value])), /Expected a list key/)
      assert.equal(root.firstChild, first)
    }
    assert.deepEqual(rendered, [1, '1', 1n])
    for (const pair of [[0, -0], [NaN, NaN]]) {
      assert.throws(() => flushSync(() => write(pair)), /Duplicate key/)
    }
    flushSync(() => write([1n, '1', 1]))
    assert.equal(root.querySelectorAll('b')[2], first)
    assert.equal(root.textContent, 'bigintstringnumber')
  } finally { stop() }
})

const shape = ['article', ['className', 0], [
  ['b', [], 1], ['a', ['onClick', 2], 3],
]]

test('compiler-proven data slots skip descriptors on both mount and same-key refresh', () => {
  const root = document.createElement('section')
  const descriptor = Object.getOwnPropertyDescriptor
  const instances = new Set()
  let set, checks = 0, stop
  function App() {
    const [items, write] = useCell(['one'])
    set = write
    return keyed(items, {
      key: () => 1,
      render: label => {
        const slots = { s0: '', s1: 1, s2() {}, s3: label }
        instances.add(slots)
        return jsxTemplate(shape, slots, true)
      },
    })
  }
  try {
    Object.getOwnPropertyDescriptor = (target, name) => {
      if (instances.has(target)) checks++
      return descriptor(target, name)
    }
    stop = mount(root, jsx(App, {}))
    const link = root.querySelector('a')
    flushSync(() => set(['two']))
    assert.equal(root.querySelector('a'), link)
    assert.equal(link.textContent, 'two')
    assert.equal(instances.size, 2)
    assert.equal(checks, 0)
  } finally {
    Object.getOwnPropertyDescriptor = descriptor
    stop?.()
  }
})

test('consecutive template rows share a plan lookup but validate each binding', () => {
  const root = document.createElement('main')
  const first = ['b', [], 1]
  const second = ['i', [], 1]
  const get = WeakMap.prototype.get
  const keys = Array.from({ length: 64 }, (_, i) => i)
  let replace, change, stop, lookups = 0
  function App() {
    const [items, write] = useCell(keys)
    const [label, update] = useCell('live')
    replace = write
    change = update
    return keyed(items, {
      key: id => id,
      render: id => jsxTemplate(id < 96 ? first : second, { s1: id === 80 ? label : id }, true),
    })
  }
  try {
    WeakMap.prototype.get = function (key) {
      if (key === first || key === second) lookups++
      return get.call(this, key)
    }
    stop = mount(root, jsx(App, {}))
    assert.equal(root.children.length, 64)
    assert.equal(lookups, 1)
    lookups = 0
    flushSync(() => replace(keys.map(id => id + 64)))
    assert.equal(root.querySelectorAll('i').length, 32)
    assert.equal(root.children[16].textContent, 'live')
    flushSync(() => change('changed'))
    assert.equal(root.children[16].textContent, 'changed')
    assert.equal(root.children[17].textContent, '81')
    assert.equal(lookups, 1)
  } finally {
    WeakMap.prototype.get = get
    stop?.()
  }
})

test('a template used in HTML still creates SVG nodes in a different list', () => {
  const spec = ['text', [], 1]
  const ns = 'http://www.w3.org/2000/svg'
  const list = keyed(() => [1, 2], {
    key: id => id, render: id => jsxTemplate(spec, { s1: id }, true),
  })
  const root = document.createElement('main')
  const svg = document.createElementNS(ns, 'svg')
  const stop = mount(root, list)
  const unmount = mount(svg, list)
  try {
    assert.equal(root.children[1].namespaceURI, root.namespaceURI)
    assert.equal(svg.children[1].namespaceURI, ns)
    assert.equal(svg.textContent, '12')
  } finally {
    unmount()
    stop()
  }
})

test('text cells carry their own sources without a second lookup table', () => {
  const set = WeakMap.prototype.set
  let registrations = 0
  try {
    WeakMap.prototype.set = function (read, source) {
      if (typeof read === 'function' && read[cell] === source) registrations++
      return set.call(this, read, source)
    }
    const values = Array.from({ length: 64 }, (_, id) => createTextCell(String(id)))
    assert.equal(values[63](), '63')
  } finally { WeakMap.prototype.set = set }
  assert.equal(registrations, 0)
})

test('text cell updates preserve the row and skip the list reader, keys and views', async () => {
  const root = document.createElement('section')
  const a = createTextCell('a'), b = createTextCell('b')
  const items = [{ id: 1, title: a }, { id: 2, title: b }]
  let set, reads = 0, keys = 0, views = 0
  const clicks = []
  function App() {
    const [read, write] = useCell(items)
    set = write
    return keyed(() => { reads++; return read() }, {
      key: item => { keys++; return item.id },
      render: item => {
        views++
        return jsxTemplate(shape, { s0: '', s1: item.id, s2: () => clicks.push(item.title()), s3: item.title })
      },
    })
  }
  const stop = mount(root, jsx(App, {}))
  const first = root.firstElementChild
  const link = first.querySelector('a')
  const text = link.firstChild
  try {
    a.set('draft')
    a.set('saved')
    assert.equal(a(), 'saved')
    assert.equal(text.data, 'a')
    await Promise.resolve()
    assert.equal(text.data, 'saved')
    assert.deepEqual([reads, keys, views], [1, 2, 2])
    link.click()
    flushSync(() => { set([items[1], items[0]]); a.set('moved') })
    assert.equal(root.lastElementChild, first)
    assert.equal(link.firstChild, text)
    assert.equal(text.data, 'moved')
    link.click()
    assert.deepEqual(clicks, ['saved', 'moved'])
    flushSync(() => { a.set('removed'); set([items[1]]) })
    assert.equal(text.data, 'moved')
    assert.equal(a[cell].subscriber, undefined)
  } finally { stop() }
  assert.equal(b[cell].subscriber, undefined)
})

test('ordered text writes skip hashing and still coalesce repeats after an inversion', () => {
  const root = document.createElement('main')
  const labels = ['a', 'b', 'c'].map(createTextCell)
  const stop = mount(root, keyed(() => labels, {
    key: label => labels.indexOf(label),
    render: label => jsxTemplate(shape, { s0: '', s1: '', s2() {}, s3: label }),
  }))
  const jobs = labels.map(label => label[cell].subscriber)
  const writes = []
  const add = Set.prototype.add
  const set = Map.prototype.set
  let hashes = 0, entries = 0
  try {
    jobs.forEach((job, i) => {
      const run = job.run
      job.run = function () { writes.push(i); run.call(this) }
    })
    Set.prototype.add = function (job) {
      if (jobs.includes(job)) hashes++
      return add.call(this, job)
    }
    Map.prototype.set = function (scope, value) {
      if (scope === jobs[0].root) entries++
      return set.call(this, scope, value)
    }
    flushSync(() => {
      labels[0].set('x'); labels[0].set('A')
      labels[1].set('B'); labels[2].set('C')
    })
    assert.equal(hashes, 0)
    assert.equal(entries, 0)
    assert.equal(root.textContent, 'ABC')
    flushSync(() => {
      labels[0].set('x'); labels[2].set('3')
      labels[0].set('1'); labels[1].set('2')
    })
    assert.equal(root.textContent, '123')
    assert.deepEqual(writes, [0, 1, 2, 0, 1, 2])
    assert.equal(hashes, 0)
    assert.equal(entries, 0)
  } finally {
    Set.prototype.add = add
    Map.prototype.set = set
    stop()
  }
})

test('a distant inversion promotes a repaired text queue without losing or repeating writes', async () => {
  const root = document.createElement('main')
  const labels = Array.from({ length: 12 }, (_, i) => createTextCell(String(i)))
  const stop = mount(root, keyed(() => labels, {
    key: label => labels.indexOf(label),
    render: label => jsxTemplate(shape, { s0: '', s1: '', s2() {}, s3: label }),
  }))
  const calls = []
  try {
    labels.forEach((label, i) => {
      const job = label[cell].subscriber
      const run = job.run
      job.run = function () { calls.push(i); run.call(this) }
    })
    for (const i of [2, 4, 5, 6, 7, 8, 9, 10, 11, 3, 3, 0, 11, 1, 2]) labels[i].set('v' + i)
    labels[3].set('final')
    assert.deepEqual(calls, [])
    await Promise.resolve()
    assert.deepEqual(calls, labels.map((_, i) => i))
    assert.deepEqual([...root.children].map(row => row.textContent), labels.map(read => read()))
  } finally { stop() }
})

test('text-only commits retain scheduling order with other roots and cancel pending writes on release', async () => {
  const calls = []
  function list(name) {
    const label = createTextCell(name)
    const root = document.createElement('main')
    const stop = mount(root, keyed(() => [label], {
      key: () => name,
      render: () => jsxTemplate(shape, { s0: '', s1: '', s2() {}, s3: label }),
    }))
    const job = label[cell].subscriber
    const run = job.run
    job.run = function () { calls.push(name); run.call(this) }
    return { label, stop, root }
  }
  const a = list('a'), b = list('b')
  try {
    a.label.set('A')
    b.label.set('B')
    a.label.set('A2')
    await Promise.resolve()
    assert.deepEqual(calls, ['a', 'b'])
    assert.equal(a.root.textContent, 'A2')
    assert.equal(b.root.textContent, 'B')
    a.label.set('late')
    a.stop()
    b.label.set('new')
    await Promise.resolve()
    assert.deepEqual(calls, ['a', 'b', 'b'])
    assert.equal(b.root.textContent, 'new')
  } finally { a.stop(); b.stop() }
})

test('text jobs in mount order skip sorting and never probe the fallback set', () => {
  const root = document.createElement('main')
  const labels = ['a', 'b', 'c'].map(createTextCell)
  const stop = mount(root, keyed(() => labels, {
    key: label => labels.indexOf(label),
    render: label => jsxTemplate(shape, { s0: '', s1: '', s2() {}, s3: label }),
  }))
  const jobs = labels.map(label => label[cell].subscriber)
  const calls = []
  const sort = Array.prototype.sort
  const has = Set.prototype.has
  let sorts = 0, checks = 0
  try {
    jobs.forEach((job, i) => {
      const run = job.run
      job.run = function () { calls.push(i); run.call(this) }
    })
    Array.prototype.sort = function (compare) {
      if (this[0] === jobs[0]) sorts++
      return sort.call(this, compare)
    }
    Set.prototype.has = function (entry) {
      if (this === jobs[0].root.fallback && jobs.includes(entry)) checks++
      return has.call(this, entry)
    }
    flushSync(() => { labels[0].set('A'); labels[1].set('B'); labels[2].set('C') })
    assert.equal(sorts, 0)
    flushSync(() => { labels[0].set('1'); labels[2].set('3'); labels[1].set('2') })
  } finally {
    Array.prototype.sort = sort
    Set.prototype.has = has
    stop()
  }
  assert.deepEqual(calls, [0, 1, 2, 0, 1, 2])
  assert.equal(checks, 0)
})

test('shared text cells can change sources, become plain text, and detach a whole group', () => {
  const root = document.createElement('section')
  const a = createTextCell('A'), b = createTextCell('B')
  const spec = ['article', [], [['b', [], 1], ['i', [], 3]]]
  const data = Array.from({ length: 64 }, (_, id) => ({ id, name: a, detail: a }))
  let set
  function App() {
    const [read, write] = useCell(data)
    set = write
    return keyed(read, {
      key: item => item.id,
      render: item => jsxTemplate(spec, { s1: item.name, s3: item.detail }),
    })
  }
  const stop = mount(root, jsx(App, {}))
  const first = root.firstElementChild
  const detail = first.lastChild.firstChild
  try {
    const next = data.slice()
    next[0] = { id: 0, name: 'fixed', detail: b }
    flushSync(() => { a.set('a'); set(next); b.set('b') })
    assert.equal(first.textContent, 'fixedb')
    assert.equal(first.lastChild.firstChild, detail)
    assert.equal(root.lastElementChild.textContent, 'aa')
    flushSync(() => set([...next, { id: 65, name: b, detail: a }]))
    flushSync(() => { a.set('1'); b.set('2') })
    assert.equal(root.lastElementChild.textContent, '21')
    assert.equal(first.textContent, 'fixed2')
    flushSync(() => set(data))
    assert.equal(first.textContent, '11')
    assert.equal(b[cell].subscriber, undefined)
    flushSync(() => set(data.map(item => ({ ...item, id: item.id + 100, name: b, detail: b }))))
    assert.equal(a[cell].subscribers, undefined)
    assert.equal(a[cell].subscriber, undefined)
    assert.equal(root.firstElementChild.textContent, '22')
    flushSync(() => { b.set('late'); set([]) })
    assert.equal(b[cell].subscriber, undefined)
    assert.equal(b[cell].subscribers, undefined)
    assert.equal(root.children.length, 0)
  } finally { stop() }
})

test('a failed group commit drops staged text bindings but keeps the mounted group live', () => {
  if (typeof MutationObserver !== 'function') return
  const root = document.createElement('section')
  const old = createTextCell('old'), staged = createTextCell('staged')
  const initial = Array.from({ length: 64 }, (_, id) => ({ id, label: old }))
  let set
  function App() {
    const [read, write] = useCell(initial)
    set = write
    return keyed(read, {
      key: item => item.id,
      render: item => jsxTemplate(shape, { s0: '', s1: item.id, s2() {}, s3: item.label }),
    })
  }
  const stop = mount(root, jsx(App, {}))
  const replace = root.replaceChildren
  try {
    root.replaceChildren = () => { throw new Error('rejected insertion') }
    const next = initial.map(({ id }) => ({ id: id + 64, label: staged }))
    assert.throws(() => flushSync(() => set(next)), /rejected insertion/)
    assert.ok(!staged[cell].subscriber && !staged[cell].subscribers, 'staged text is still subscribed')
    flushSync(() => old.set('live'))
    assert.equal(root.firstElementChild.textContent, '0live')
  } finally {
    root.replaceChildren = replace
    stop()
  }
})

test('text reads also work in ordinary JSX and effects across independent mounts', () => {
  const value = createTextCell('one')
  const left = document.createElement('main')
  const right = document.createElement('aside')
  const seen = []
  function Title() {
    useEffect(() => { seen.push(value()) })
    return jsx('p', { children: value })
  }
  const unmount = mount(left, jsx(Title, {}))
  const stop = mount(right, keyed(() => [1], {
    key: id => id,
    render: () => jsxTemplate(shape, { s0: '', s1: '', s2() {}, s3: value }),
  }))
  const original = right.querySelector('a').firstChild
  try {
    flushSync(() => value.set('two'))
    assert.equal(left.textContent, 'two')
    assert.equal(right.textContent, 'two')
    value.set('three')
    stop()
    flushSync()
    assert.equal(left.textContent, 'three')
    assert.equal(original.data, 'two')
    assert.deepEqual(seen, ['one', 'two', 'three'])
  } finally { unmount(); stop() }
  assert.equal(value[cell].subscriber, undefined)
  assert.equal(value[cell].subscribers, undefined)
})

test('inert groups need no per-row click map or per-fragment batch records', () => {
  const root = document.createElement('main')
  const clicks = []
  const set = WeakMap.prototype.set
  let rows = 0, groups = 0
  const list = tag => keyed(() => Array.from({ length: 65 }, (_, i) => i), {
    key: id => id,
    render: id => jsxTemplate(shape, { s0: '', s1: id, s2: () => clicks.push(tag + id), s3: tag }),
  })
  let stop
  try {
    WeakMap.prototype.set = function (key, value) {
      if (key?.localName === 'article' && typeof value === 'number') rows++
      if (key?.nodeType === 11 && value?.roots) groups++
      return set.call(this, key, value)
    }
    stop = mount(root, [list('first'), list('second')])
  } finally {
    WeakMap.prototype.set = set
  }
  try {
    assert.equal(root.children.length, 130)
    const links = root.querySelectorAll('a')
    links[0].click()
    links[129].click()
    links[65].click()
    links[64].click()
    assert.deepEqual(clicks, ['first0', 'second64', 'second0', 'first64'])
    assert.deepEqual([rows, groups], [0, 0])
  } finally { stop() }
  assert.equal(root.childNodes.length, 0)
})

test('snapshot lists share a capture listener, preserve native bubbling and forget released nodes', () => {
  const root = document.body.appendChild(document.createElement('main'))
  const calls = []
  let write, read, registrations = 0
  const spec = ['article', ['onClick', 0], ['span', ['onClick', 2], ['b', [], 1]]]
  const original = Element.prototype.addEventListener
  Element.prototype.addEventListener = function (name, ...args) {
    if (name === 'click') registrations++
    return original.call(this, name, ...args)
  }
  function App() {
    const [items, set] = useCell([1, 2, 3])
    read = items
    write = set
    return keyed(items, {
      key: value => value,
      render: value => jsxTemplate(spec, {
        s0: () => calls.push(value),
        s1: value,
        s2(event) {
          calls.push(this === event.currentTarget && this === event.target.parentNode)
          if (value === 2) event.stopPropagation()
        },
      }),
    })
  }
  const dispose = mount(root, jsx(App, {}))
  try {
    assert.equal(registrations, 1)
    const owner = read[cell].subscriber.root
    assert.equal(owner.children.size, 0)
    const [one, two, three] = root.querySelectorAll('b')
    one.click()
    one.click()
    two.click()
    assert.deepEqual(calls, [true, 1, true, 1, true])
    assert.equal(owner.children.size, 2)
    flushSync(() => write([]))
    assert.equal(owner.children.size, 0)
    flushSync(() => write([1, 2, 3]))
    root.appendChild(three.parentNode.parentNode)
    three.click()
    one.click()
    assert.deepEqual(calls, [true, 1, true, 1, true])
  } finally {
    Element.prototype.addEventListener = original
    dispose()
    root.remove()
  }
})

test('untouched snapshot rows detach even when a nested node left the container', () => {
  const root = document.createElement('section')
  const outside = document.createElement('aside')
  const rows = keyed(() => [0, 1, 2], {
    key: x => x,
    render: x => jsxTemplate(shape, { s0: '', s1: x, s2: () => {}, s3: 'label' }),
  })
  const stop = mount(root, rows)
  outside.appendChild(root.querySelector('a'))
  stop()
  assert.equal(root.childNodes.length, 0)
  assert.equal(outside.childNodes.length, 0)
})

test('clearing an exclusive group visits its text subscriptions without scanning static rows', () => {
  if (typeof MutationObserver !== 'function') return
  const root = document.createElement('main')
  const label = createTextCell('saved')
  const outside = document.createElement('aside')
  const other = mount(outside, keyed(() => [label], {
    key: () => 1,
    render: item => jsxTemplate(shape, { s0: '', s1: '', s2() {}, s3: item }),
  }))
  let read, set, scans = 0
  function App() {
    ;[read, set] = useCell(Array.from({ length: 64 }, (_, i) => i))
    return keyed(read, {
      key: x => x,
      render: x => jsxTemplate(shape, { s0: '', s1: x, s2() {}, s3: x % 31 ? 'fixed' : label }),
    })
  }
  const stop = mount(root, jsx(App, {}))
  try {
    const scope = read[cell].subscriber.root
    const rows = scope.snapshots
    const values = rows.values
    rows.values = function () { scans++; return values.call(this) }
    const first = root.firstChild.lastChild
    flushSync(() => { label.set('next'); set([]) })
    assert.equal(first.textContent, 'saved')
    assert.equal(root.children.length, 0)
    assert.equal(scope.textBindings, 0)
    assert.equal(scope.observers, read[cell].subscriber)
    assert.equal(outside.textContent, 'next')
    assert.equal(label[cell].subscribers, undefined)
    assert.equal(scans, 0)
    flushSync(() => set([1, 31]))
    flushSync(() => label.set('again'))
    assert.equal(root.lastElementChild.lastChild.textContent, 'again')
    assert.equal(outside.textContent, 'again')
  } finally { stop(); other() }
  assert.equal(label[cell].subscriber, undefined)
})

test('clearing an untouched exclusive group does not have to recheck every descendant', () => {
  const root = document.createElement('main')
  let set, read, checks = 0
  function App() {
    const [items, write] = useCell(Array.from({ length: 64 }, (_, i) => i))
    read = items
    set = write
    return keyed(read, {
      key: x => x,
      render: x => jsxTemplate(shape, { s0: '', s1: x, s2: () => {}, s3: 'x' }),
    })
  }
  const stop = mount(root, jsx(App, {}))
  try {
    const group = read[cell].subscriber.root.snapshots
    const values = group.values
    group.values = function () { checks++; return values.call(this) }
    const contains = Node.prototype.contains
    for (const row of root.children) {
      row.contains = function (child) { checks++; return contains.call(this, child) }
    }
    flushSync(() => set([]))
    assert.equal(root.children.length, 0)
    assert.equal(checks, 0)
  } finally { stop() }
})

test('same-parent swaps preserve a single group commit for the next replacement and clear', async () => {
  if (typeof MutationObserver !== 'function') return
  const range = first => Array.from({ length: 64 }, (_, i) => first + i)
  const root = document.body.appendChild(document.createElement('main'))
  let read, set, swap, checks = 0
  const commits = []
  function App() {
    ;[read, set, swap] = useList(range(0))
    return keyed(read, {
      key: id => id,
      render: id => jsxTemplate(shape, { s0: '', s1: id, s2() {}, s3: 'x' }),
    })
  }
  const stop = mount(root, jsx(App, {}))
  try {
    const replace = root.replaceChildren
    root.replaceChildren = function (...args) {
      replace.apply(this, args)
      commits.push(root.children.length)
    }
    for (const delay of [false, true]) {
      const before = [...root.children]
      flushSync(() => swap(1, 62))
      flushSync(() => swap(2, 3))
      assert.equal(root.children[1], before[62])
      assert.equal(root.children[3], before[2])
      const owner = read[cell].subscriber.root
      assert.equal(owner.exclusive, root)
      assert.equal(owner.groupObserver.takeRecords().length, 0)
      if (delay) await Promise.resolve()
      for (const row of before) {
        row.contains = function (child) { checks++; return Node.prototype.contains.call(this, child) }
      }
      flushSync(() => set(delay ? [] : range(64)))
      assert.ok(before.every(row => !row.isConnected))
    }
    assert.deepEqual(commits, [64, 0])
    assert.equal(checks, 0)
  } finally { stop(); root.remove() }
})

test('a swap cannot hide a pending foreign replacement or an escaped descendant', async () => {
  const root = document.createElement('section')
  const outside = document.createElement('aside')
  const original = Array.from({ length: 64 }, (_, i) => i)
  let write, swap
  function App() {
    const [items, set, exchange] = useList(original)
    write = set
    swap = exchange
    return keyed(items, {
      key: id => id,
      render: id => jsxTemplate(shape, { s0: '', s1: id, s2() {}, s3: 'x' }),
    })
  }
  const stop = mount(root, jsx(App, {}))
  try {
    for (const delay of [false, true]) {
      const next = root.children[1]
      outside.appendChild(root.firstChild)
      const foreign = root.insertBefore(document.createElement('article'), next)
      if (delay) await Promise.resolve()
      flushSync(() => swap(1, 62))
      flushSync(() => write([]))
      assert.equal(outside.childNodes.length, 0)
      assert.deepEqual([...root.children], [foreign])
      foreign.remove()
      flushSync(() => write(original))
      outside.appendChild(root.querySelector('a'))
      flushSync(() => swap(1, 62))
      if (delay) await Promise.resolve()
      flushSync(() => write([]))
      assert.equal(outside.childNodes.length, 0)
      assert.equal(root.children.length, 0)
      flushSync(() => write(original))
    }
  } finally { stop() }
})

test('external edits invalidate exclusive ownership before and after observer delivery', async () => {
  const root = document.createElement('main')
  const other = document.createElement('aside')
  const keep = document.createElement('footer')
  let set
  const initial = Array.from({ length: 64 }, (_, i) => i)
  function App() {
    const [read, write] = useCell(initial)
    set = write
    return keyed(read, {
      key: x => x,
      render: x => jsxTemplate(shape, { s0: '', s1: x, s2: () => {}, s3: 'ok' }),
    })
  }
  const stop = mount(root, jsx(App, {}))
  try {
    for (const delay of [false, true]) {
      other.appendChild(root.querySelector('a'))
      other.appendChild(root.firstElementChild)
      root.insertBefore(keep, root.lastChild)
      if (delay) await Promise.resolve()
      flushSync(() => set([]))
      assert.equal(other.childNodes.length, 0)
      assert.deepEqual([...root.children], [keep])
      keep.remove()
      flushSync(() => set(initial))
    }
  } finally { stop() }
})

test('an exclusive disjoint replacement commits both groups in one operation', () => {
  if (typeof MutationObserver !== 'function') return
  const root = document.createElement('section')
  let set, sizes = []
  const initial = Array.from({ length: 64 }, (_, i) => i)
  function App() {
    const [read, write] = useCell(initial)
    set = write
    return keyed(read, {
      key: x => x,
      render: x => jsxTemplate(shape, { s0: '', s1: x, s2: () => {}, s3: 'ok' }),
    })
  }
  const stop = mount(root, jsx(App, {}))
  try {
    const replace = root.replaceChildren
    root.replaceChildren = function (...args) {
      replace.apply(this, args)
      sizes.push(root.children.length)
    }
    flushSync(() => set(initial.map(x => x + 100)))
    assert.deepEqual(sizes, [64])
    assert.equal(root.firstElementChild.textContent, '100ok')
    flushSync(() => set([]))
    assert.deepEqual(sizes, [64, 0])
  } finally { stop() }
})

test('disjoint consecutive keys need no per-row hash entries and retain the right nodes after edits', () => {
  const root = document.createElement('main')
  const range = start => Array.from({ length: 64 }, (_, i) => start + i)
  let set, read, writes = 0
  const clicks = []
  function App() {
    ;[read, set] = useCell(range(-32))
    return keyed(read, {
      key: id => id,
      render: id => jsxTemplate(shape, { s0: '', s1: id, s2: () => clicks.push(id), s3: 'label' }),
    })
  }
  const put = Map.prototype.set
  let stop
  try {
    Map.prototype.set = function (key, row) {
      if (typeof key === 'number' && row?.plan && row.key === key) writes++
      return put.call(this, key, row)
    }
    stop = mount(root, jsx(App, {}))
    const old = root.children[32]
    const fresh = range(32)
    flushSync(() => set(fresh))
    assert.equal(old.parentNode, null)
    const original = [...root.children]
    const swapped = fresh.slice()
    ;[swapped[1], swapped[62]] = [fresh[62], fresh[1]]
    flushSync(() => set(swapped))
    assert.equal(root.children[1], original[62])
    root.children[1].querySelector('a').click()
    root.children[62].querySelector('a').click()
    assert.deepEqual(clicks, [94, 33])
    assert.equal(writes, 0)
    Map.prototype.set = put
    // A string and its numeric spelling must stay distinct even after a swap.
    const more = [...swapped, '33', 96n, -4]
    flushSync(() => set(more))
    assert.equal(root.children[62], original[1])
    assert.notEqual(root.children[64], original[1])
    const link = root.children[64].querySelector('a')
    flushSync(() => set(['33', 33, 94, -4]))
    assert.equal(root.children[0].querySelector('a'), link)
    assert.equal(root.children[1], original[1])
    assert.equal(root.children[2], original[62])
    link.click()
    assert.deepEqual(clicks, [94, 33, '33'])
  } finally {
    Map.prototype.set = put
    stop?.()
  }
})

test('overlap, holes and unsafe integer keys cannot certify an all-new range', () => {
  const root = document.createElement('main')
  let set
  function App() {
    const [items, write] = useCell(Array.from({ length: 64 }, (_, i) => i))
    set = write
    return keyed(items, {
      key: id => id,
      render: id => jsxTemplate(shape, { s0: '', s1: id, s2() {}, s3: 'label' }),
    })
  }
  const stop = mount(root, jsx(App, {}))
  try {
    const old = [...root.children]
    const high = Array.from({ length: 64 }, (_, i) => Number.MAX_SAFE_INTEGER - 61 + i)
    assert.throws(() => flushSync(() => set(high)), /Duplicate key/)
    const fresh = Array.from({ length: 64 }, (_, i) => 100 + i)
    const duplicate = fresh.slice()
    duplicate[37] = duplicate[2]
    assert.throws(() => flushSync(() => set(duplicate)), /Duplicate key/)
    assert.deepEqual([...root.children], old)
    fresh[51] = 32
    flushSync(() => set(fresh))
    assert.equal(root.children[51], old[32])
    const last = root.lastElementChild
    flushSync(() => set(Array.from({ length: 64 }, (_, i) => 163 + i)))
    assert.equal(root.firstElementChild, last)
  } finally { stop() }
})

test('a local immutable edit skips refresh for unchanged rows', () => {
  const root = document.createElement('main')
  const data = Array.from({ length: 40 }, (_, id) => ({ id, text: 'old' }))
  let write, read
  function List() {
    ;[read, write] = useCell(data)
    return keyed(read, {
      key: item => item.id,
      render: item => jsxTemplate(shape, { s0: '', s1: item.id, s2: () => {}, s3: item.text }),
    })
  }
  const stop = mount(root, jsx(List, {}))
  try {
    const rows = read[cell].subscriber.root.snapshots
    const old = rows.get(0)
    const refresh = old.refresh
    let calls = 0
    old.refresh = function (...args) { calls++; return refresh.apply(this, args) }
    let lookups = 0
    const get = rows.get
    rows.get = function (key) { lookups++; return get.call(this, key) }
    const changed = data.slice()
    changed[35] = { id: 35, text: 'new' }
    flushSync(() => write(changed))
    assert.equal(root.children[35].textContent, '35new')
    const again = changed.slice()
    again[35] = { id: 35, text: 'twice' }
    flushSync(() => write(again))
    assert.equal(root.children[35].textContent, '35twice')
    assert.equal(lookups, 0)
    assert.equal(calls, 0)
    assert.equal(read[cell].subscriber.root.snapshots, rows)
    assert.equal(root.children.length, 40)
    const swapped = again.slice()
    ;[swapped[1], swapped[38]] = [changed[38], changed[1]]
    flushSync(() => write(swapped))
    delete rows.get
    assert.ok(lookups <= 4, 'unexpected key lookups for two changes: ' + lookups)
    assert.equal(calls, 0)
    assert.equal(root.children[1].textContent, '38old')
    assert.equal(read[cell].subscriber.root.snapshots, rows)
    const first = root.children[1]
    flushSync(() => write([...swapped, { id: 40, text: 'tail' }]))
    assert.equal(root.children[1], first)
    assert.equal(root.lastElementChild.textContent, '40tail')
    flushSync(() => write(swapped.slice(1)))
    assert.equal(root.children[0], first)
    flushSync(() => write([]))
    assert.equal(root.children.length, 0)
  } finally { stop() }
})

test('a later reorder or duplicate validates earlier patches before writing them', () => {
  const root = document.createElement('main')
  const data = Array.from({ length: 4 }, (_, id) => ({ id, text: 'old' }))
  let set
  const calls = []
  function List() {
    const [read, write] = useCell(data)
    set = write
    return keyed(read, {
      key: item => item.id,
      render: item => jsxTemplate(shape, {
        s0: '', s1: item.id, s2: () => calls.push(item.text), s3: item.text,
      }),
    })
  }
  const stop = mount(root, jsx(List, {}))
  const [a, b, c, d] = data
  const first = root.firstElementChild
  const link = first.querySelector('a')
  const next = { ...a, text: 'new' }
  try {
    assert.throws(() => flushSync(() => set([next, b, c, c])), /Duplicate key/)
    assert.equal(first.textContent, '0old')
    link.click()
    flushSync(() => set([next, d, c, b]))
    assert.equal(first.textContent, '0new')
    assert.equal(first.querySelector('a'), link)
    assert.equal(root.children[1].textContent, '3old')
    link.click()
    assert.deepEqual(calls, ['old', 'new'])
  } finally { stop() }
})

test('a fixed row swap reads each insertion point only once', () => {
  const root = document.body.appendChild(document.createElement('main'))
  let swap
  function App() {
    const [read, , exchange] = useList([1, 2, 3, 4])
    swap = exchange
    return keyed(read, {
      key: id => id,
      render: id => jsxTemplate(shape, { s0: '', s1: id, s2() {}, s3: '' }),
    })
  }
  const stop = mount(root, jsx(App, {}))
  const rows = [...root.children]
  const reads = []
  let moving = false
  try {
    // The DOM emulator reads nextSibling inside its insertion primitive.
    // Only count lookups performed by the list algorithm itself.
    for (const method of ['moveBefore', 'insertBefore']) {
      const move = root[method]
      if (move) root[method] = function (...args) {
        const previous = moving
        moving = true
        try { return move.apply(this, args) } finally { moving = previous }
      }
    }
    const get = Object.getOwnPropertyDescriptor(Node.prototype, 'nextSibling').get
    for (const row of rows) Object.defineProperty(row, 'nextSibling', {
      configurable: true,
      get() { if (!moving) reads.push(row); return get.call(row) },
    })
    flushSync(() => swap(0, 3))
    assert.deepEqual(reads, [rows[0], rows[3]])
    reads.length = 0
    flushSync(() => swap(1, 2))
    assert.deepEqual(reads, [rows[1], rows[2]])
    assert.deepEqual([...root.children], rows.reverse())
  } finally {
    for (const row of rows) delete row.nextSibling
    stop()
    root.remove()
  }
})

test('a single list swap moves the same nodes in every mount without re-reading keys or views', () => {
  const root = document.createElement('main')
  const data = Array.from({ length: 64 }, (_, id) => ({ id }))
  let read, swap, keys = 0, views = 0
  function App() {
    ;[read, , swap] = useList(data)
    const list = keyed(read, {
      key: item => { keys++; return item.id },
      render: item => {
        views++
        return jsxTemplate(shape, { s0: '', s1: item.id, s2() {}, s3: 'name' })
      },
    })
    return [jsx('section', { children: list }), jsx('aside', { children: list })]
  }
  const stop = mount(root, jsx(App, {}))
  const hosts = [...root.children]
  const expected = hosts.map(host => [...host.children])
  try {
    keys = views = 0
    flushSync(() => swap(60, 2))
    assert.equal(data[2].id, 2)
    assert.equal(read()[2], data[60])
    flushSync(() => swap(1, 2))
    const current = read()
    flushSync(() => {
      swap(0, 0); swap(-1, 1); swap(0, 64); swap(0.5, 1)
    })
    assert.equal(read(), current)
    for (const [i, rows] of expected.entries()) {
      ;[rows[2], rows[60]] = [rows[60], rows[2]]
      ;[rows[1], rows[2]] = [rows[2], rows[1]]
      assert.deepEqual([...hosts[i].children], rows)
    }
    assert.deepEqual([keys, views], [0, 0])
  } finally { stop() }
  const last = read()
  swap(1, 2)
  assert.equal(read(), last)
})

test('each mount reduces exchanges of the same pair by parity without a list scan', () => {
  const root = document.createElement('main')
  const data = Array.from({ length: 64 }, (_, id) => ({ id }))
  let read, write, swap
  function App() {
    ;[read, write, swap] = useList(data)
    const list = keyed(read, {
      key: item => item.id,
      render: item => jsxTemplate(shape, { s0: '', s1: item.id, s2() {}, s3: '' }),
    })
    return [jsx('section', { children: list }), jsx('aside', { children: list })]
  }
  const stop = mount(root, jsx(App, {}))
  const before = [...root.children].map(host => [...host.children])
  const is = Object.is
  let compares = 0
  try {
    Object.is = (a, b) => {
      if (a === data[12]) compares++
      return is(a, b)
    }
    flushSync(() => { swap(2, 60); swap(60, 2) })
    for (const [i, rows] of before.entries()) assert.deepEqual([...root.children[i].children], rows)
    flushSync(() => { swap(60, 2); swap(2, 60); swap(2, 60) })
    for (const [i, rows] of before.entries()) {
      ;[rows[2], rows[60]] = [rows[60], rows[2]]
      assert.deepEqual([...root.children[i].children], rows)
    }
    assert.equal(compares, 0)
    flushSync(() => { write(data); swap(2, 60); swap(60, 2) })
    assert.equal(root.firstChild.children[2].textContent, '2')
  } finally { Object.is = is; stop() }
})

test('a list mounted between exchanges uses its own committed version at the next microtask', async () => {
  const early = document.createElement('main')
  const late = document.createElement('aside')
  let swap, list
  function App() {
    const [read, , exchange] = useList([1, 2, 3, 4])
    swap = exchange
    list = keyed(read, {
      key: x => x,
      render: x => jsxTemplate(shape, { s0: '', s1: x, s2() {}, s3: '' }),
    })
    return list
  }
  const stop = mount(early, jsx(App, {}))
  let release
  try {
    const first = early.firstChild
    swap(0, 3)
    release = mount(late, list)
    const fourth = late.firstChild
    swap(3, 0)
    assert.equal(early.textContent, '1234')
    assert.equal(late.textContent, '4231')
    await Promise.resolve()
    assert.equal(early.textContent, '1234')
    assert.equal(late.textContent, '1234')
    assert.equal(early.firstChild, first)
    assert.equal(late.children[3], fourth)
  } finally { release?.(); stop() }
})

test('batched swaps, replacements and selection changes reconcile the final list', () => {
  const root = document.createElement('main')
  let write, swap, select
  function App() {
    const [read, set, exchange] = useList([1, 2, 3, 4, 5])
    const [active, choose] = useCell()
    write = set
    swap = exchange
    select = choose
    return keyed(read, {
      key: id => id,
      selected: active,
      render: (id, selected) => jsxTemplate(shape, { s0: selected ? 'active' : '', s1: id, s2() {}, s3: '' }),
    })
  }
  const stop = mount(root, jsx(App, {}))
  const [a, b, c, d, e] = root.children
  try {
    flushSync(() => { swap(0, 2); swap(1, 4) })
    assert.deepEqual([...root.children], [c, e, a, d, b])
    flushSync(() => { swap(0, 4); select(2) })
    assert.deepEqual([...root.children], [b, e, a, d, c])
    assert.equal(b.className, 'active')
    flushSync(() => { write([4, 5, 2, 3, 1]); swap(1, 3) })
    assert.deepEqual([...root.children], [d, c, b, e, a])
    assert.throws(() => flushSync(() => { write([4, 4, 2, 3, 1]); swap(2, 3) }), /Duplicate key/)
    assert.deepEqual([...root.children], [d, c, b, e, a])
    flushSync(() => { swap(3, 4); write([3, 5, 1, 4, 2]) })
    assert.deepEqual([...root.children], [c, e, a, d, b])
  } finally { stop() }
})

test('a crossed pair is not a pure swap if another item changes or a key repeats', () => {
  const root = document.createElement('main')
  const data = Array.from({ length: 5 }, (_, id) => ({ id, text: 'old' }))
  let set
  function App() {
    const [read, write] = useCell(data)
    set = write
    return keyed(read, {
      key: item => item.id,
      render: item => jsxTemplate(shape, { s0: '', s1: item.id, s2() {}, s3: item.text }),
    })
  }
  const stop = mount(root, jsx(App, {}))
  const original = [...root.children]
  const [a, b, c, d, e] = data
  try {
    assert.throws(() => flushSync(() => set([e, b, b, d, a])), /Duplicate key/)
    assert.deepEqual([...root.children], original)
    flushSync(() => set([e, b, { ...c, text: 'new' }, d, a]))
    assert.deepEqual([...root.children], [original[4], original[1], original[2], original[3], original[0]])
    assert.equal(original[2].textContent, '2new')
    flushSync(() => set([e, d, c, b, a]))
    assert.equal(original[2].textContent, '2old')
    assert.deepEqual([...root.children], original.reverse())
  } finally { stop() }
})

test('live slots keep their nested nodes and refresh the current event and bindings', () => {
  const root = document.createElement('section')
  const events = []
  let set, change
  const spec = ['div', ['className', 0], ['button', ['onMouseDown', 2], 1]]
  function App() {
    const [read, write] = useCell(['a'])
    const [suffix, update] = useCell('!')
    set = write
    change = update
    return keyed(read, {
      key: () => 1,
      render: value => jsxTemplate(spec, {
        get s0() { return value + suffix() },
        s1: () => value + suffix(),
        s2() { events.push([this, value]) },
      }),
    })
  }
  const stop = mount(root, jsx(App, {}))
  const button = root.querySelector('button')
  try {
    assert.equal(root.textContent, 'a!')
    flushSync(() => set(['b']))
    assert.equal(root.querySelector('button'), button)
    assert.equal(button.textContent, 'b!')
    flushSync(() => change('?'))
    assert.equal(button.textContent, 'b?')
    assert.equal(root.firstElementChild.className, 'b?')
    button.dispatchEvent(new Event('mousedown'))
    assert.deepEqual(events, [[button, 'b']])
  } finally { stop() }
  button.dispatchEvent(new Event('mousedown'))
  assert.equal(events.length, 1)
})

test('the template determines which slots write text and which write classes', () => {
  const root = document.createElement('main')
  const spec = ['article', ['className', 0], ['a', ['className', 2], 1]]
  let set, reads = 0
  function App() {
    const [items, write] = useCell(['old'])
    set = write
    return keyed(items, {
      key: () => 0,
      render: value => jsxTemplate(spec, { s0: value, s2: 'link-' + value, s1: value }),
    })
  }
  const stop = mount(root, jsx(App, {}))
  const row = root.firstElementChild
  const link = row.firstChild
  const text = link.firstChild
  try {
    assert.equal(link.className, 'link-old')
    for (const node of [row, link, text]) {
      const type = node.nodeType
      Object.defineProperty(node, 'nodeType', { configurable: true, get() { reads++; return type } })
    }
    flushSync(() => set(['new']))
    assert.equal(reads, 0)
    assert.equal(row.className, 'new')
    assert.equal(link.className, 'link-new')
    assert.equal(text.data, 'new')
  } finally { stop() }
})

test('an optional value does not replace the keyed template or its text node', () => {
  const root = document.createElement('main')
  let set
  function App() {
    const [items, write] = useCell(['old'])
    set = write
    return keyed(items, {
      key: () => 0,
      render: value => jsxTemplate(shape, { s0: value, s1: 1, s2() {}, s3: value }),
    })
  }
  const stop = mount(root, jsx(App, {}))
  const row = root.firstElementChild
  const text = row.querySelector('a').firstChild
  try {
    for (const value of [null, 0, undefined, false, true, 'new']) {
      flushSync(() => set([value]))
      assert.equal(root.firstElementChild, row)
      assert.equal(row.querySelector('a').firstChild, text)
      assert.equal(text.data, value == null || typeof value === 'boolean' ? '' : String(value))
      assert.equal(row.getAttribute('class'), value == null || value === false ? null : value === true ? '' : String(value))
    }
  } finally { stop() }
})

for (const compiled of [false, true]) {
  test('immutable rows refresh only changed inputs and use current handlers ' + (compiled ? 'with a template' : 'with JSX'), () => {
    const a = { id: 0, text: 'A' }
    const b = { id: 1, text: 'B' }
    const c = { id: 2, text: 'C' }
    const root = document.body.appendChild(document.createElement('section'))
    const views = [], clicks = []
    let items, set, selected, select
    function App() {
      ;[items, set] = useCell([a, b, c])
      ;[selected, select] = useCell()
      return keyed(items, {
        key: item => item.id,
        selected,
        render(item, active) {
          views.push(item.id)
          const className = active ? 'selected' : ''
          const onClick = () => { clicks.push(item.text); select(item.id) }
          if (compiled) return jsxTemplate(shape, { s0: className, s1: item.id, s2: onClick, s3: item.text })
          return jsx('article', { className, children: [
            jsx('b', { children: item.id }), jsx('a', { onClick, children: item.text }),
          ] })
        },
      })
    }
    const dispose = mount(root, jsx(App, {}))
    const original = [...root.children]
    const firstLink = original[0].querySelector('a')
    try {
      assert.deepEqual(views.splice(0), [0, 1, 2])
      flushSync(() => set([c, b, a]))
      assert.deepEqual(views, [])
      assert.deepEqual([...root.children], original.slice().reverse())
      flushSync(() => firstLink.click())
      assert.deepEqual(views.splice(0), [0])
      assert.equal(original[0].className, 'selected')
      flushSync(() => select(1))
      assert.deepEqual(views.splice(0), [1, 0])
      assert.equal(original[1].className, 'selected')
      assert.equal(original[0].className, '')
      const next = { id: 0, text: 'new' }
      flushSync(() => set([c, b, next]))
      assert.deepEqual(views.splice(0), [0])
      assert.equal(original[0].textContent, '0new')
      assert.equal(root.lastElementChild, original[0])
      if (compiled) assert.equal(original[0].querySelector('a'), firstLink)
      const link = original[0].querySelector('a')
      flushSync(() => link.click())
      assert.deepEqual(clicks, ['A', 'new'])
      assert.throws(() => flushSync(() => set([a, a, c])), /Duplicate key/)
      assert.deepEqual([...root.children], original.slice().reverse())
      flushSync(() => set([next]))
      assert.equal(root.firstElementChild, original[0])
      flushSync(() => set([]))
      assert.equal(root.children.length, 0)
      link.click()
      firstLink.click()
      assert.deepEqual(clicks, ['A', 'new'])
      flushSync(() => set([a, b, c]))
      assert.notEqual(root.firstElementChild, original[0])
    } finally { dispose(); root.remove() }
    assert.equal(items[cell].subscriber, undefined)
    assert.equal(selected[cell].subscriber, undefined)
    assert.equal(root.childNodes.length, 0)
  })
}

test('keyed component rows retain their instance on updates and release once on removal', () => {
  const root = document.createElement('section')
  const events = []
  let write
  function Row(props) {
    const id = props.data.id
    useEffect(() => { events.push(id); return () => events.push(-id) }, [])
    return jsx('span', { children: () => props.data.value })
  }
  function App() {
    const [read, set] = useCell([{ id: 1, value: 'a' }])
    write = set
    return keyed(read, { key: item => item.id, render: data => jsx(Row, { data }) })
  }
  const dispose = mount(root, jsx(App, {}))
  try {
    const first = root.firstElementChild
    flushSync(() => write([{ id: 1, value: 'b' }, { id: 2, value: 'c' }]))
    assert.equal(root.textContent, 'bc')
    assert.equal(root.firstElementChild, first)
    assert.deepEqual(events, [1, 2])
    flushSync(() => write([{ id: 2, value: 'd' }]))
    assert.deepEqual(events, [1, 2, -1])
    assert.equal(root.textContent, 'd')
  } finally { dispose() }
  assert.deepEqual(events, [1, 2, -1, -2])
})
