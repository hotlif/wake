import assert from 'node:assert/strict'
import { test } from '@crab-dev/wake/test'
import { mount, useCell, flushSync } from '../dist/index.mjs'
import { jsx, jsxFields } from '../dist/jsx-runtime.mjs'

for (const [factory, h] of [['general', jsx], ['closed', jsxFields]]) {
  test(factory + ' controlled fields share composition, selection, and disposal rules', async () => {
    const root = document.body.appendChild(document.createElement('main'))
    let update, calls = 0
    function Form() {
      const [read, set] = useCell('hello')
      update = set
      return h('div', { children: [
        h('input', { get value() { return read() }, onInput: e => { calls++; set(e.currentTarget.value) } }),
        h('textarea', { get value() { return read() } }),
        h('input', { type: 'checkbox', get checked() { return read() === 'live' } }),
        h('label', { children: read }),
      ] })
    }
    const close = mount(root, h(Form, {}))
    try {
      const [input, area, checkbox, label] = root.firstChild.children
      input.focus()
      input.setSelectionRange(1, 3, 'backward')
      flushSync(() => update('live'))
      assert.equal(input.value, 'live')
      assert.equal(input.selectionStart, 1)
      assert.equal(input.selectionEnd, 3)
      assert.equal(area.value, 'live')
      assert.equal(checkbox.checked, true)
      input.dispatchEvent(new Event('compositionstart'))
      input.value = 'draft'
      flushSync(() => update('remote'))
      assert.equal(input.value, 'draft')
      assert.equal(label.textContent, 'remote')
      input.dispatchEvent(new Event('compositionend'))
      await Promise.resolve()
      assert.equal(input.value, 'remote')
      input.value = 'local'
      input.dispatchEvent(new Event('input'))
      await Promise.resolve()
      assert.equal(area.value, 'local')
      assert.equal(checkbox.checked, false)
      close()
      input.dispatchEvent(new Event('input'))
      assert.equal(calls, 1)
    } finally { close(); root.remove() }
  })
}
