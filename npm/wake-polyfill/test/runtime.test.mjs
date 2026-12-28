import test from 'node:test'
import assert from 'node:assert/strict'
import { readFile, readdir } from 'node:fs/promises'
import { createRequire } from 'node:module'
const require = createRequire(import.meta.url)
const root = new URL('../modules/', import.meta.url)
test('no aggregate entry and exactly one pinned patch per public subpath', async () => {
  const names = await readdir(root)
  assert.equal(names.length, 109)
  assert.throws(() => require.resolve('@crab-dev/wake-polyfill'))
  for (const file of names) {
    const entry = require.resolve('@crab-dev/wake-polyfill/' + file.slice(0, -3))
    assert.equal(await readFile(entry, 'utf8'), `import 'core-js/modules/${file}'\n`)
    require.resolve('core-js/modules/' + file)
  }
})
test('loading one patch leaves unrelated missing APIs alone', async () => {
  const a = Array.prototype.toSorted
  const b = Object.groupBy
  try {
    delete Array.prototype.toSorted
    delete Object.groupBy
    await import('@crab-dev/wake-polyfill/es.array.to-sorted')
    const xs = [2,1]
    assert.deepEqual(xs.toSorted(), [1,2])
    assert.deepEqual(xs, [2,1])
    assert.equal(Object.groupBy, undefined)
  } finally {
    if (a) Object.defineProperty(Array.prototype,'toSorted',{value:a,writable:true,configurable:true})
    if (b) Object.defineProperty(Object,'groupBy',{value:b,writable:true,configurable:true})
  }
})
