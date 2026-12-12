import { test } from '@crab-dev/wake/test'
import assert from 'node:assert/strict'
import { compare, classify, serialDepth, validateInventory } from './report.mjs'

const file = (group, hash, gzip = 50, bytes = 100, extra = {}) => ({
  group,
  hash,
  gzip,
  bytes,
  url: '/' + group + '.' + hash + '.js',
  kind: 'js',
  variant: 'gzip',
  reusable: true,
  modules: [{ id: group, hash, bytes: 20 }],
  ...extra,
})
const mapping = (hash) => file('entry', hash, 20, 100, { kind: 'entry', modules: [] })
const path = (...files) => files.map((f, step) => ({ url: f.url, step }))
test('whole output vs observed path, compressed reuse and linked UTF-8 amplification', () => {
  const same = file('shared', 'a', 80),
    removed = file('old', 'x'),
    lazy = file('other', 'x')
  const a = [mapping('a'), same, file('page', 'a'), removed, lazy]
  const page = file('page', 'b', 100, 51100, { modules: [{ id: 'page', hash: 'b', bytes: 10240 }] })
  const b = [mapping('b'), same, page, lazy]
  const r = compare(a, b, { old: path(...a.slice(0, 4)), next: path(...b.slice(0, 3), page) })
  assert.equal(r.scope, 'path')
  assert.equal(r.gzip, 200)
  assert.equal(r.reuse, 0.4)
  assert.equal(r.invalidatedJS, 51200)
  assert.equal(r.changedModules, 10240)
  assert.equal(r.amplification, 5)
  assert.equal(r.rows.find((x) => x.group === 'old').status, 'removed')
  assert.ok(r.rows.every((x) => x.reason && x.group !== 'other'))
  assert.equal(compare(a, b).scope, 'inventory')
  assert.equal(compare(a, b).gzip, 250)
  assert.throws(() => compare(a, b, { next: path(...b) }))
  assert.throws(() => compare(a, b, { old: [], next: [{ url: '/missing.js', step: 0 }] }))
})
test('URL, variant, bytes, actual prior access and cache permission are all necessary', () => {
  const a = file('feature', 'a')
  for (const change of [{ variant: 'br' }, { url: '/new.js' }, { hash: 'b' }, { reusable: false }]) {
    const b = { ...a, ...change }
    assert.equal(compare([a], [b]).reuse, 0)
    assert.equal(compare([b], [a]).reuse, 0)
  }
  assert.equal(compare([a], [a], { old: [], next: path(a) }).reuse, 0)
  const late = compare([], [a], { old: [], next: path(a), expected: { feature: 2 } })
  assert.equal(late.rows[0].early, true)
  assert.equal(late.rows[0].step, 0)
  assert.equal(late.rows[0].status, 'added')
  assert.throws(() => validateInventory([a, a]))
})
test('no estimates on deletion, address changes, missing attribution, empty output or CSS alone', () => {
  const a = file('page', 'a')
  for (const b of [
    [],
    [mapping('b')],
    [{ ...a, url: '/renamed.js' }],
    [{ ...a, modules: null, hash: 'changed' }],
  ]) {
    const r = compare([a], b)
    assert.equal(r.amplification, null)
    assert.ok(r.unavailable)
  }
  assert.equal(compare([], []).reuse, null)
  const css = file('sheet', 'b', 5, 15, { kind: 'css' }),
    asset = file('logo', 'c', 9, 18, { kind: 'asset' })
  const separate = compare([], [css, asset])
  assert.equal(separate.invalidatedJS, 0)
  assert.equal(separate.byKind.css.gzip, 5)
  assert.equal(separate.byKind.asset.gzip, 9)
  const physical = compare(
    [a],
    [{ ...a, hash: 'new', modules: [{ id: 'page', hash: 'b', bytes: 8, addressOnly: true }] }],
  )
  assert.equal(physical.amplification, null)
  assert.equal(physical.invalidatedJS, 100)
})
test('network provenance does not conflate 304, local, service worker and downloaded responses', () => {
  assert.equal(classify({ fromServiceWorker: true, fromDiskCache: true }, 200), 'worker')
  assert.equal(classify({ fromDiskCache: true }, 304), 'revalidated')
  assert.equal(classify({ fromDiskCache: true }), 'local')
  assert.equal(classify({}, 200), 'download')
  assert.throws(() => classify({}))
  assert.equal(
    serialDepth([
      [1, 9],
      [2, 5],
      [5, 7],
      [9, 11],
    ]),
    3,
  )
})

test('saved visits use document routes and never reuse a different compressed response', () => {
  const html = file('document', 'a', 19, 30, { kind: 'html', url: '/index.html', reusable: false })
  const doc = { url: '/orders', step: 0 }
  const r = compare([html], [html], { old: [doc], next: [doc], documentURL: '/orders' })
  assert.equal(r.rows[0].url, '/orders')
  const a = file('one', 'a')
  assert.equal(compare([a], [{ ...a, gzip: 51 }]).reuse, 0)
  assert.equal(compare([a], [{ ...a, wireHash: 'different' }]).reuse, 0)
})
test('changed fingerprints without body attribution have an explicit reason', () => {
  const a = file('x', 'a')
  const b = file('x', 'b', 58, 114, { modules: [{ id: 'x', bytes: 23, hash: 'b', unattributed: true }] })
  const r = compare([a], [b])
  assert.match(r.unavailable, /unattributed/)
  assert.equal(r.invalidatedJS, 114)
})
