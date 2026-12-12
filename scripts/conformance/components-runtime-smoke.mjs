import assert from 'node:assert/strict'
import { readFile } from 'node:fs/promises'
import { runInNewContext } from 'node:vm'

const controls = [
  'Alert', 'Button', 'Dialog', 'Drawer', 'Empty', 'LineEdit', 'NumberEdit',
  'Segmented', 'Select', 'Switch', 'Tag', 'TextEdit', 'Tooltip', 'Tree',
  'Check', 'Code2', 'Copy', 'Menu', 'Monitor', 'Moon', 'RotateCcw', 'SlidersHorizontal', 'Sun',
]

export function assertWorkbenchExports(exports) {
  for (const name of controls) {
    assert.equal(typeof exports[name], 'function', `Workbench must export a callable ${name}`)
  }
}

function exposeRuntime(source) {
  const legacyMarker = 'var __wake_entry__ = __wake__.require(0);'
  if (source.includes(legacyMarker)) {
    assert.equal(
      source.split(legacyMarker).length - 1,
      1,
      'Components entry must contain exactly one Wake entry bootstrap',
    )
    return source.replace(
      legacyMarker,
      'g.__wake_runtime_smoke__ = __wake__; var __wake_entry__ = {};',
    )
  }

  const compactBootstrap = /([$\w]+)\.m=([$\w]+);\1\.c=([$\w]+);var ([$\w]+)=\1\(0\);/g
  const matches = [...source.matchAll(compactBootstrap)]
  assert.equal(
    matches.length,
    1,
    'Components entry must contain exactly one Wake entry bootstrap',
  )
  const [marker, requireName, modulesName, cacheName, entryName] = matches[0]
  return source.replace(
    marker,
    `${requireName}.m=${modulesName};${requireName}.c=${cacheName};` +
      `g.__wake_runtime_smoke__={m:${modulesName},require:${requireName}};var ${entryName}={};`,
  )
}

export async function assertComponentsRuntime(entryPath) {
  const source = await readFile(entryPath, 'utf8')
  const smokeSource = exposeRuntime(source)
  // Some component dependencies probe browser globals while their module factory initializes.
  // The smoke only inspects exports, so a minimal self-referential window/document is sufficient
  // and keeps the check independent from a full DOM implementation.
  const document = {}
  const window = { document }
  window.window = window
  const context = { document, window, queueMicrotask() {} }
  runInNewContext(smokeSource, context, {
    filename: entryPath,
    timeout: 10_000,
  })

  const runtime = context.__wake_runtime_smoke__
  assert.ok(runtime?.m && typeof runtime.require === 'function', 'Wake runtime was not registered')

  // The workbench's own bindings distinguish its module from the consuming application.
  const candidates = Object.entries(runtime.m).filter(([, factory]) => {
    const source = Function.prototype.toString.call(factory)
    return ['SlidersHorizontal', 'LineEdit', 'RotateCcw'].every(name => source.includes(name))
  })
  assert.ok(candidates.length, 'Components entry has no workbench bindings')
  for (const [id] of candidates) {
    if (Number(id) === 0) continue
    const exports = runtime.require(Number(id))
    if (exports && Object.hasOwn(exports, 'SlidersHorizontal')) {
      assertWorkbenchExports(exports)
      return
    }
  }
  assert.fail('The bundled AOT DOM workbench control exports were not found')
}
