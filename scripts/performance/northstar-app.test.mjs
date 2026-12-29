import assert from 'node:assert/strict'
import { mkdirSync, mkdtempSync, readFileSync, readdirSync, rmSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import test from 'node:test'
import { crc32 } from 'node:zlib'
import * as app from './northstar-app.mjs'
import { singleBundle } from './northstar-consumer.mjs'

test('Northstar compares legacy and versioned builds without accepting stale outputs', t => {
  const cwd = mkdtempSync(join(tmpdir(), 'wake-layout-'))
  t.after(() => rmSync(cwd, { recursive: true, force: true }))
  mkdirSync(join(cwd, 'dist/assets/startup'), { recursive: true })
  const legacy = join(cwd, 'dist/bundle.js')
  const current = join(cwd, 'dist/assets/startup/bundle.js')
  assert.throws(() => singleBundle(cwd), /Expected one/)
  writeFileSync(legacy, '')
  assert.equal(singleBundle(cwd), legacy)
  writeFileSync(current, '')
  assert.throws(() => singleBundle(cwd), /Expected one/)
  rmSync(legacy)
  assert.equal(singleBundle(cwd), current)
})

test('minimal and 349-archive PnP inputs are local, deterministic and isolated from application imports', t => {
  const manifests = []
  for (const count of [0, 349, 349]) {
    const dir = mkdtempSync(join(tmpdir(), 'wake-archives-'))
    t.after(() => rmSync(dir, { recursive: true, force: true }))
    app.installWatchFixture(dir, count)
    assert.match(readFileSync(join(dir, '.pnp.cjs'), 'utf8'), /\.pnp\.data\.json/)
    const manifest = readFileSync(join(dir, '.pnp.data.json'), 'utf8')
    manifests.push(manifest)
    const { packageRegistryData: [root, ...registry] } = JSON.parse(manifest)
    assert.equal(root[1][0][1].packageLocation, './')
    assert.equal(registry.length, count)
    if (!count) continue
    const names = new Set(readdirSync(join(dir, '.yarn/cache')))
    for (const [name, [[, pkg]]] of registry) {
      const [archive, file] = pkg.packageLocation.slice('./.yarn/cache/'.length).split('.zip/')
      assert.ok(names.delete(archive + '.zip'))
      const zip = readFileSync(join(dir, '.yarn/cache', archive + '.zip'))
      assert.equal(zip.readUInt32LE(0), 0x04034b50)
      const offset = 30 + zip.readUInt16LE(26)
      assert.equal(zip.toString('utf8', 30, offset), file + 'package.json')
      const content = zip.subarray(offset, offset + zip.readUInt32LE(18))
      assert.equal(JSON.parse(content).name, name)
      assert.equal(crc32(content), zip.readUInt32LE(14))
      assert.equal(zip.readUInt32LE(zip.length - 22), 0x06054b50)
    }
    assert.equal(names.size, 0)
  }
  assert.equal(manifests[1], manifests[2])
})

const code = "export const config = { version: '2026.100' }\n"
const map = (source = code) => JSON.stringify({ version: 3, sources: ['unrelated.js', 'input\\src\\core\\config.js'],
  sourcesContent: ['irrelevant', source], mappings: 'AAAA' })
const send = (socket, type) => socket.dispatchEvent(new MessageEvent('message', { data: JSON.stringify({ type }) }))

test('continuous frame handling rejects stale reloads and records duplicates outside a timed edit', async () => {
  const socket = new EventTarget()
  const frames = app.watchNotifications(socket)
  send(socket, 'ready')
  send(socket, 'reload')
  await frames.ready()
  frames.drain()
  let reads = 0
  send(socket, 'reload')
  send(socket, 'reload')
  const sample = await frames.updated({
    script: async () => ++reads === 1 ? code.replace('2026.100', '2026.1000') : code,
    map: async () => { send(socket, 'reload'); return map() },
  }, '2026.100', code)
  assert.ok(sample.notified <= sample.fetched)
  assert.equal(reads, 2)
  frames.drain()
  assert.deepEqual(frames.diagnostics, { duplicateReloads: 2, staleReloads: 1 })
})

test('standalone dev input needs no benchmark oracle and cleans up after a failed launch', async t => {
  const parent = mkdtempSync(join(tmpdir(), 'wake-missing-dev-'))
  t.after(() => rmSync(parent, { recursive: true, force: true }))
  const input = join(parent, 'input')
  mkdirSync(join(input, 'src/core'), { recursive: true })
  writeFileSync(join(input, 'package.json'), '{}')
  writeFileSync(join(input, 'src/core/config.js'), code.replace('2026.100', '2026.8'))
  const missing = join(parent, 'missing-wake')
  await assert.rejects(app.measureDevelopment(parent, input, [missing, missing],
    { count: 1, archives: [0] }), /missing-wake/)
  assert.deepEqual(readdirSync(parent), ['input'])
})

test('a stale map, a build error between edits or a dropped connection invalidates the run', async () => {
  const socket = new EventTarget()
  const frames = app.watchNotifications(socket)
  send(socket, 'ready')
  await frames.ready()
  send(socket, 'reload')
  await assert.rejects(frames.updated({ script: async () => code, map: async () => map('2026.8') },
    '2026.100', code), /Source Map/)
  send(socket, 'error')
  assert.throws(() => frames.drain(), /error/)
  const disconnected = new EventTarget()
  const ready = app.watchNotifications(disconnected).ready()
  disconnected.dispatchEvent(new Event('close'))
  await assert.rejects(ready, /closed/)
})

test('development pairs reverse order and diagnostic counters never become latency metrics', () => {
  assert.deepEqual([0, 1, 2, 3].map(i => app.pairOrder(i, false)), [[0, 1], [1, 0], [0, 1], [1, 0]])
  assert.deepEqual(app.pairOrder(0, true), [1, 0])
  const rows = { reload: [1, 2], updated_script: [2, 3], watch: { duplicateReloads: 0 } }
  for (const label of ['pnp349_reload', 'pnp349_updated_script', 'pnp349_boot']) {
    assert.ok(app.applicationLabels[label])
    rows[label] = [1, 2]
  }
  const entries = app.applicationEntries([rows, rows])
  assert.equal(entries.length, 5)
  assert.deepEqual(entries.map(row => row.gate), [true, true, false, false, false])
})
