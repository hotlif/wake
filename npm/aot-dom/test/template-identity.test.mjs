import assert from 'node:assert/strict'
import { test } from '@crab-dev/wake/test'
import { createTextCell, flushSync, keyed, mount, useCell, useEffect } from '../dist/index.mjs'
import { jsx, jsxTemplate } from '../dist/jsx-runtime.mjs'
import { cell } from '../dist/scope.mjs'

const shape = ['article', ['className', 0], [
  ['input', []], ['button', ['onClick', 2], 1],
]]

test('ordinary keyed hosts retain fixed editor slots when their sibling becomes a subtree', () => {
  const root = document.body.appendChild(document.createElement('section'))
  const log = []
  let replace
  function App() {
    const [rows, set] = useCell([{ id: 1, label: 'old' }])
    replace = label => flushSync(() => set([{ id: 1, label }]))
    return keyed(rows, { key: row => row.id, render: row => jsx('article', {
      children: [jsx('input', { title: typeof row.label, onClick: () => log.push(row.label) }),
        jsx('span', { children: row.label })],
    }) })
  }
  const stop = mount(root, jsx(App, {}))
  const editor = root.querySelector('input')
  const sibling = root.querySelector('span')
  try {
    editor.value = 'draft'
    editor.focus()
    editor.setSelectionRange(1, 4, 'backward')
    const label = jsx('i', { children: 'new' })
    replace(label)
    assert.equal(root.querySelector('input'), editor)
    assert.equal(root.querySelector('span'), sibling)
    assert.equal(sibling.querySelector('i').textContent, 'new')
    assert.equal(editor.title, 'function')
    assert.equal(document.activeElement, editor)
    assert.deepEqual([editor.value, editor.selectionStart, editor.selectionEnd, editor.selectionDirection], ['draft', 1, 4, 'backward'])
    editor.click()
    replace('done')
    assert.equal(sibling.textContent, 'done')
    editor.click()
    assert.deepEqual(log, [label, 'done'])
  } finally { stop(); root.remove() }
  editor.click()
  assert.equal(log.length, 2)
})

function list(initial) {
  const root = document.body.appendChild(document.createElement('section'))
  const clicks = []
  let set
  function App() {
    const [read, write] = useCell(initial)
    set = write
    return keyed(read, {
      key: item => item.id,
      render: item => jsxTemplate(shape, {
        s0: item.style, s1: item.child,
        s2() { clicks.push([this, item.id, item.label]) },
      }, true),
    })
  }
  const stop = mount(root, jsx(App, {}))
  return { root, set, clicks, close() { stop(); root.remove() } }
}

for (const warm of [false, true]) {
  test('a keyed template keeps its root and ' + (warm ? 'activated' : 'deferred') + ' click when a text slot becomes a subtree', async () => {
    const data = Array.from({ length: 40 }, (_, id) => ({ id, child: id, style: 'row', label: 'before' }))
    const { root, set, clicks, close } = list(data)
    const row = root.children[3]
    const input = row.firstElementChild
    const button = row.lastElementChild
    const cleanups = []
    function Details() {
      useEffect(() => () => cleanups.push('removed'), [])
      return jsx('i', { children: 'details' })
    }
    try {
      if (warm) button.click()
      input.value = 'draft'
      input.focus()
      input.setSelectionRange?.(1, 4)
      const next = data.slice()
      next[3] = { id: 3, child: jsx(Details, {}), style: '', label: 'during' }
      set(next)
      await Promise.resolve()
      assert.equal(root.children[3], row)
      assert.equal(row.className, '')
      assert.equal(row.lastElementChild, button)
      assert.equal(button.querySelector('i').textContent, 'details')
      assert.equal(row.firstElementChild, input)
      assert.equal(input.value, 'draft')
      assert.equal(document.activeElement, input)
      if (input.setSelectionRange) assert.deepEqual([input.selectionStart, input.selectionEnd], [1, 4])
      button.click()
      const final = next.slice()
      final[3] = { id: 3, child: 'back', style: 'final', label: 'after' }
      flushSync(() => set(final))
      assert.equal(root.children[3], row)
      assert.equal(row.className, 'final')
      assert.equal(button.textContent, 'back')
      assert.deepEqual(cleanups, ['removed'])
      button.click()
      flushSync(() => set([]))
      button.click()
      const expected = warm ? ['before', 'during', 'after'] : ['during', 'after']
      assert.deepEqual(clicks.map(hit => hit[2]), expected)
      for (const [node, key] of clicks) {
        assert.equal(node, button)
        assert.equal(key, 3)
      }
      assert.equal(root.children.length, 0)
    } finally { close() }
    assert.deepEqual(cleanups, ['removed'])
  })
}

test('mixed rows skip bulk cloning and live rows survive a return to fixed fields', () => {
  const data = Array.from({ length: 40 }, (_, id) => ({ id, child: id }))
  data[10].child = jsx('i', { children: 'nested' })
  const { root, set, close } = list(data)
  try {
    const live = root.children[10], fixed = root.children[11]
    assert.equal(live.querySelector('i').textContent, 'nested')
    flushSync(() => set([{ id: 11, child: jsx('i', { children: 'moved' }) }, { id: 10, child: 'ten' }]))
    assert.equal(root.children[1], live)
    assert.equal(live.textContent, 'ten')
    assert.equal(root.children[0], fixed)
    assert.equal(fixed.textContent, 'moved')
    flushSync(() => set([{ id: 11, child: 'eleven' }, { id: 10, child: 'ten' }]))
    assert.equal(root.children[0], fixed)
    assert.equal(fixed.textContent, 'eleven')
  } finally { close() }
})

test('promoting a template cancels queued direct text writes and releases subsequent readers', () => {
  const old = createTextCell('old'), current = createTextCell('new')
  const { root, set, close } = list([{ id: 1, child: old }])
  try {
    const row = root.firstElementChild
    flushSync(() => {
      old.set('stale')
      set([{ id: 1, child: () => jsx('i', { children: current }), style: () => current() }])
    })
    assert.equal(root.firstElementChild, row)
    assert.equal(row.textContent, 'new')
    assert.equal(row.className, 'new')
    assert.equal(old[cell].subscriber, undefined)
    flushSync(() => current.set('next'))
    assert.equal(row.textContent, 'next')
    assert.equal(row.className, 'next')
    flushSync(() => set([{ id: 1, child: current, style: 'fixed' }]))
    assert.equal(root.firstElementChild, row)
    assert.equal(row.querySelector('i'), null)
    flushSync(() => current.set('last'))
    assert.equal(row.textContent, 'last')
    assert.equal(row.className, 'fixed')
  } finally { close() }
  assert.equal(current[cell].subscriber, undefined)
  assert.equal(current[cell].subscribers, undefined)
})

test('upgrading a sibling slot does not commit a stale direct text write', () => {
  const label = createTextCell('start')
  const { root, set, close } = list([{ id: 1, child: label }])
  const text = root.querySelector('button').firstChild
  const writes = []
  let data = text.data
  Object.defineProperty(text, 'data', {
    configurable: true,
    get() { return data },
    set(value) { data = value; writes.push(value) },
  })
  try {
    flushSync(() => {
      label.set('stale')
      set([{ id: 1, style: () => 'live', child: 'start' }])
    })
    assert.equal(root.querySelector('button').firstChild, text)
    assert.deepEqual(writes, [])
    assert.equal(label[cell].subscriber, undefined)
  } finally { close() }
})

test('a failed nested mount can return to snapshot data without losing the original editor', () => {
  const initial = [{ id: 1, child: 'one' }]
  const { root, set, close } = list(initial)
  const editor = root.querySelector('input')
  editor.value = 'draft'
  function Broken() { throw new Error('details failed') }
  try {
    assert.throws(() => flushSync(() => set([{ id: 1, child: jsx(Broken, {}) }])), /details failed/)
    flushSync(() => set(initial))
    assert.equal(root.querySelector('input'), editor)
    assert.equal(editor.value, 'draft')
    assert.equal(root.textContent, 'one')
  } finally { close() }
})
