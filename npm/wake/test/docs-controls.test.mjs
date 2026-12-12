import { test, expect } from '@crab-dev/wake/test'
import { jsx } from '@crab-dev/aot-dom/jsx-runtime'
import { mount, flushSync, useCell, bind } from '@crab-dev/aot-dom'
import { Button, Switch, Tree, NodeType } from '../dist/internal/components-runtime.mjs'

test('workbench controls update native DOM and preserve unrelated input state', () => {
  const host = document.createElement('main')
  const picked = []
  const folder = { id: 'group', title: 'Group', type: NodeType.FOLDER }
  const file = { id: 'item', parent: folder, title: 'Item', type: NodeType.FILE }
  function Controls() {
    const [expanded, setExpanded] = useCell(false)
    return [
      jsx(Button, { 'aria-expanded': bind(expanded), children: 'Open' }),
      jsx(Switch, { 'aria-label': 'Published', checked: false, onChange: checked => picked.push(checked) }),
      jsx(Tree, {
        treeData: [folder, file], expandedKeys: bind(() => expanded() ? ['group'] : []),
        selectKeys: [], onExpanded: () => setExpanded(!expanded()),
        onSelect: ({ node }) => picked.push(node.id)
      })
    ]
  }
  const dispose = mount(host, jsx(Controls, {}))
  const toggle = host.querySelector('[role=switch]')
  toggle.checked = true
  toggle.dispatchEvent(new Event('change', { bubbles: true }))
  expect(host.querySelectorAll('[role=treeitem]').length).toBe(1)
  flushSync(() => host.querySelector('[role=treeitem]').click())
  expect(host.querySelectorAll('[role=treeitem]').length).toBe(2)
  expect(host.querySelector('button').getAttribute('aria-expanded')).toBe('true')
  host.querySelectorAll('[role=treeitem]')[1].click()
  expect(picked).toEqual([true, 'item'])
  expect(host.querySelector('[role=switch]')).toBe(toggle)
  dispose()
  expect(host.childElementCount).toBe(0)
})
