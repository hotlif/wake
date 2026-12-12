import { test, expect } from '@crab-dev/wake/test'
import { assertWorkbenchExports } from './components-runtime-smoke.mjs'

const controls = [
  'Alert', 'Button', 'Dialog', 'Drawer', 'Empty', 'LineEdit', 'NumberEdit',
  'Segmented', 'Select', 'Switch', 'Tag', 'TextEdit', 'Tooltip', 'Tree',
  'Check', 'Code2', 'Copy', 'Menu', 'Monitor', 'Moon', 'RotateCcw', 'SlidersHorizontal', 'Sun',
]

test('workbench checks every native control and icon', () => {
  const exports = Object.fromEntries(controls.map(name => [name, () => null]))
  assertWorkbenchExports(exports)
  for (const name of controls) {
    expect(() => assertWorkbenchExports({ ...exports, [name]: undefined })).toThrow(name)
  }
})

test('workbench rejects non-callable control objects', () => {
  const exports = Object.fromEntries(controls.map(name => [name, () => null]))
  expect(() => assertWorkbenchExports({ ...exports, Tree: {} })).toThrow('Tree')
})
