import assert from 'node:assert/strict'
import { createRequire } from 'node:module'
import { readFile } from 'node:fs/promises'
import { test } from '@crab-dev/wake/test'

import * as esm from '../dist/index.mjs'

const require = createRequire(import.meta.url)
const cjs = require('../dist/index.cjs')

const publicExports = [
  'createVar',
  'css',
  'cx',
  'globalStyle',
  'keyframes',
]

test('ESM and CommonJS expose the same public API', () => {
  assert.deepEqual(Object.keys(esm).sort(), publicExports)
  assert.deepEqual(Object.keys(cjs).sort(), publicExports)
})

test('compile-time tags fail clearly when Wake did not transform them', () => {
  for (const implementation of [esm, cjs]) {
    for (const name of ['css', 'keyframes', 'globalStyle']) {
      assert.throws(
        () => implementation[name]`color: red;`,
        (error) => {
          assert.equal(error.code, 'ERR_WAKE_CSS_NOT_COMPILED')
          assert.ok(error.message.includes(`@crab-dev/css: ${name}`))
          assert.ok(error.message.includes('compile-time template tag'))
          assert.ok(error.message.includes('Build this module with Wake'))
          return true
        },
      )
    }
  }
})

test('cx flattens nested arrays and conditional objects in source order', () => {
  assert.equal(
    esm.cx(
      'button',
      false,
      null,
      undefined,
      0,
      ['primary', ['', ['compact', { disabled: false, selected: 1 }]]],
      { loading: true, hidden: 0 },
      '  with-spacing  ',
    ),
    'button primary compact selected loading with-spacing',
  )
  assert.equal(cjs.cx(), '')
})

test('createVar returns raw keys without leaking defaults into names', () => {
  for (const implementation of [esm, cjs]) {
    const primary = implementation.createVar('tomato')
    const secondary = implementation.createVar(primary)
    const opacity = implementation.createVar(0)
    assert.match(primary, /^--crab-css-[a-z0-9-]+$/)
    assert.equal(primary.includes('tomato'), false)
    assert.equal(new Set([primary, secondary, opacity, implementation.createVar()]).size, 4)
    assert.equal({ [primary]: 'red' }[primary], 'red')
    for (const invalid of [Infinity, NaN, true, null, {}]) {
      assert.throws(() => implementation.createVar(invalid), TypeError)
    }
  }
})

test('package metadata has no runtime dependencies and publishes only artifacts', async () => {
  const packageJson = JSON.parse(
    await readFile(new URL('../package.json', import.meta.url), 'utf8'),
  )

  assert.equal(packageJson.name, '@crab-dev/css')
  const workspaceJson = JSON.parse(
    await readFile(new URL('../../../package.json', import.meta.url), 'utf8'),
  )
  assert.equal(packageJson.version, workspaceJson.version)
  assert.equal(packageJson.license, 'MIT')
  assert.equal(packageJson.sideEffects, false)
  assert.equal(packageJson.dependencies, undefined)
  assert.deepEqual(packageJson.files, [
    'dist/index.cjs',
    'dist/index.mjs',
    'dist/index.d.ts',
    'README.md',
    'LICENSE',
  ])
})
