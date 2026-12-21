import assert from 'node:assert/strict'
import { test } from '@crab-dev/wake/test'
import { flushSync, keyed, mapElement, mount, useCell } from '../dist/index.mjs'
import { jsx, jsxRecord } from '../dist/jsx-runtime.mjs'

const shape = ['div', ['className', 0, 'role', 2, 'data-id', 4], [
  ['button', ['type', 'button', 'aria-pressed', 6], 9],
  ['span', [], 11], ['span', [], 13], ['strong', [], 15],
  ['input', ['aria-label', 16, 'defaultValue', 18], 0],
]]

function slots(id, label) {
  return { s0: '', s2: 'row', s4: id, s6: false, s9: id, s11: label, s13: id, s15: id, s16: '', s18: label }
}

test('mixed insertion clones only missing rows, keeping full groups inside long gaps', () => {
  const root = document.createElement('main')
  const all = Array.from({ length: 96 }, (_, id) => id)
  let set
  function List() {
    const [read, write] = useCell(all)
    set = write
    return keyed(read, { key: id => id, render: id => jsxRecord(shape, slots(id, String(id)), true) })
  }
  const stop = mount(root, jsx(List, {}))
  const clone = Node.prototype.cloneNode
  let depth = 0, roots = 0, groups = 0
  try {
    Node.prototype.cloneNode = function (deep) {
      if (!depth++ && deep) {
        roots += this.nodeType === 11 ? this.children.length : 1
        if (this.nodeType === 11) groups++
      }
      try { return clone.call(this, deep) } finally { depth-- }
    }
    for (const kept of [all.filter(id => id % 3 === 0), [0, 35, 95], [95, 0, 35]]) {
      flushSync(() => set(kept))
      const inputs = [...root.querySelectorAll('input')]
      inputs[0].value = 'draft'
      roots = groups = 0
      flushSync(() => set(all))
      assert.equal(roots, all.length - kept.length)
      assert.equal(groups, 2)
      const restored = root.querySelectorAll('input')
      for (const [index, id] of kept.entries()) assert.equal(restored[id], inputs[index])
      assert.equal(inputs[0].value, 'draft')
    }
  } finally {
    Node.prototype.cloneNode = clone
    stop()
  }
})

test('splitting a template group respects the missing row count, template and retained positions', () => {
  const root = document.createElement('main')
  const all = Array.from({ length: 96 }, (_, id) => id)
  const alternate = ['article', ...shape.slice(1)]
  let set
  function List() {
    const [read, write] = useCell(all)
    set = write
    return keyed(read, {
      key: id => id,
      render: id => jsxRecord(id === 100 ? alternate : shape, slots(id, String(id)), true),
    })
  }
  const stop = mount(root, jsx(List, {}))
  const clone = Node.prototype.cloneNode
  let depth = 0, calls = 0
  try {
    Node.prototype.cloneNode = function (deep) {
      if (!depth++ && deep) calls++
      try { return clone.call(this, deep) } finally { depth-- }
    }
    for (const count of [31, 32, 33, 63, 64]) {
      const missing = new Set(all.filter(i => i % 3 !== 0).slice(0, count))
      const kept = all.filter(i => !missing.has(i)).reverse()
      flushSync(() => set(kept))
      const nodes = [...root.children]
      calls = 0
      flushSync(() => set(all))
      assert.equal(calls, Math.floor(count / 32) + count % 32)
      for (const [i, id] of kept.entries()) assert.equal(root.children[id], nodes[i])
    }
    flushSync(() => set(all.filter(id => id % 3 === 0)))
    calls = 0
    flushSync(() => set([...all, 100]))
    assert.equal(calls, 65)
    assert.equal(root.lastElementChild.localName, 'article')
  } finally {
    Node.prototype.cloneNode = clone
    stop()
  }
})

test('a failed gap discards unbound siblings and rolls back only newly inserted rows', () => {
  const root = document.createElement('main')
  const all = Array.from({ length: 64 }, (_, i) => i)
  const kept = all.filter(i => i % 3 === 0)
  let set
  function List() {
    const [read, write] = useCell(all)
    set = write
    return keyed(read, { key: id => id, render: id => jsxRecord(shape, slots(id, String(id)), true) })
  }
  const stop = mount(root, jsx(List, {}))
  try {
    flushSync(() => set(kept))
    const retained = [...root.children]
    const anchor = retained[2]
    const editor = anchor.querySelector('input')
    editor.value = 'draft'
    let failed
    const insert = anchor.before
    anchor.before = function (...nodes) {
      failed = nodes[0]
      insert.apply(this, nodes)
      throw Error('partial gap')
    }
    assert.throws(() => flushSync(() => set(all)), /partial gap/)
    delete anchor.before
    assert.deepEqual([...root.children], retained)
    flushSync(() => set(all.slice()))
    assert.notEqual(root.children[4], failed)
    assert.equal(root.children[6].querySelector('input'), editor)
    assert.equal(editor.value, 'draft')
    assert.deepEqual([...root.children].map(n => n.getAttribute('data-id')), all.map(String))
  } finally { stop() }
})

test('restoring short gaps between snapshot rows needs no staging fragments or text anchors', () => {
  const root = document.createElement('main')
  const all = Array.from({ length: 96 }, (_, i) => i)
  const kept = all.filter(i => i % 3 === 0)
  let set
  function List() {
    const [read, write] = useCell(all)
    set = write
    return keyed(read, { key: id => id, render: id => jsxRecord(shape, slots(id, String(id)), true) })
  }
  const stop = mount(root, jsx(List, {}))
  const fragment = document.createDocumentFragment
  const text = document.createTextNode
  let staging = 0
  try {
    flushSync(() => set(kept))
    const first = root.firstElementChild
    document.createDocumentFragment = function () { staging++; return fragment.call(this) }
    document.createTextNode = function (data) {
      if (data === '') staging++
      return text.call(this, data)
    }
    flushSync(() => set(all))
    assert.equal(root.firstElementChild, first)
    assert.equal(root.children.length, all.length)
    assert.equal(staging, 0)
  } finally {
    document.createDocumentFragment = fragment
    document.createTextNode = text
    stop()
  }
})

test('a failed second gap releases staged snapshots and a retry keeps both live anchors', () => {
  const root = document.createElement('main')
  let set
  function List() {
    const [read, write] = useCell([2, 5])
    set = write
    return keyed(read, { key: id => id, render: id => jsxRecord(shape, slots(id, String(id)), true) })
  }
  const stop = mount(root, jsx(List, {}))
  const [left, right] = root.children
  const edit = right.querySelector('input')
  edit.value = 'draft'
  const all = [0, 1, 2, 3, 4, 5]
  try {
    const insert = right.before
    right.before = function (...nodes) {
      insert.apply(this, nodes)
      throw Error('failed insertion')
    }
    assert.throws(() => flushSync(() => set(all)), /failed insertion/)
    assert.equal(root.children.length, 2)
    assert.equal(root.children[0], left)
    assert.equal(root.children[1], right)
    delete right.before
    flushSync(() => set(all.slice()))
    assert.equal(root.children.length, 6)
    assert.equal(root.children[2], left)
    assert.equal(root.children[5], right)
    assert.equal(right.querySelector('input'), edit)
    assert.equal(edit.value, 'draft')
  } finally { stop() }
})

test('editable rows clone inert structure and keep drafts across refresh and promotion', () => {
  const root = document.createElement('main')
  const data = Array.from({ length: 64 }, (_, id) => ({ id, label: 'initial' + id }))
  let write, update, stop, created = 0
  const create = document.createElement
  function App() {
    const [items, set] = useCell(data)
    const [read, change] = useCell('live')
    write = set
    update = change
    return keyed(items, {
      key: row => row.id,
      render({ id, label }) {
        const props = slots(id, label)
        if (label === null) return jsxRecord(shape, { ...props, get s18() { return read() }, s6: () => true, s16: null })
        return jsxRecord(shape, props, true)
      },
    })
  }
  try {
    document.createElement = function (...args) {
      created++
      return create.apply(this, args)
    }
    stop = mount(root, jsx(App, {}))
    const row = root.querySelector('div')
    const input = row.querySelector('input')
    const button = row.querySelector('button')
    assert.ok(created <= 6, String(created))
    assert.equal(button.getAttribute('type'), 'button')
    assert.equal(button.getAttribute('aria-pressed'), 'false')
    assert.equal(row.getAttribute('data-id'), '0')
    assert.equal(input.getAttribute('aria-label'), '')
    assert.equal(input.defaultValue, 'initial0')
    input.value = 'draft'
    flushSync(() => write([...data.slice(1).reverse(), { id: 0, label: 'next' }]))
    assert.equal(root.querySelectorAll('input')[63], input)
    assert.equal(input.defaultValue, 'next')
    flushSync(() => write([{ id: 0, label: null }]))
    assert.equal(input.defaultValue, 'live')
    assert.equal(button.getAttribute('aria-pressed'), 'true')
    assert.equal(input.getAttribute('aria-label'), null)
    flushSync(() => update('edited'))
    assert.equal(input.defaultValue, 'edited')
    assert.equal(input.value, 'draft')
    assert.equal(root.querySelector('input'), input)
  } finally {
    document.createElement = create
    stop?.()
  }
})

test('standalone and mapped records both bind native defaultValue and named attributes', () => {
  const root = document.createElement('main')
  let set
  function App() {
    const [read, write] = useCell('first')
    set = write
    const original = jsxRecord(shape, { ...slots(1, 'label'), s18: read, s4: read })
    return [original, mapElement(original, () => ({ title: 'mapped' }))]
  }
  const stop = mount(root, jsx(App, {}))
  try {
    flushSync(() => set('second'))
    const rows = root.querySelectorAll('div')
    assert.equal(rows.length, 2)
    for (const row of rows) {
      assert.equal(row.querySelector('input').defaultValue, 'second')
      assert.equal(row.getAttribute('data-id'), 'second')
    }
  } finally { stop() }
})
