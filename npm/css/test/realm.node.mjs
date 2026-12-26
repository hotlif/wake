import assert from 'node:assert/strict'
import { createRequire } from 'node:module'
import test from 'node:test'
import { createVar } from '../dist/index.mjs'

test('ESM and CommonJS allocate distinct keys in the same realm', () => {
  const cjs = createRequire(import.meta.url)('../dist/index.cjs')
  assert.notEqual(createVar('red'), cjs.createVar('red'))
  assert.match(createVar(), /^--crab-css-/)
})
