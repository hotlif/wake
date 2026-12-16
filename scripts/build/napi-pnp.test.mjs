import assert from 'node:assert/strict'
import { mkdtemp, open, readFile, rename, rm } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import test from 'node:test'

import './napi-pnp.mjs'

test('native builds reject inconsistent Windows file identities before taking NAPI locks', async () => {
  const { checkFileIdentity } = await import('./build-native.mjs')
  const handle = { dev: 42n, ino: 9007199254740993n }
  checkFileIdentity({ ...handle }, handle)
  assert.throws(() => checkFileIdentity({ ...handle, dev: 0n }, handle), /Node 24/)
  assert.throws(() => checkFileIdentity({ ...handle, ino: handle.ino - 1n }, handle), /file identity/)
})

test('local and release builds use the same offline addon build without staging a cross target', async () => {
  const { buildNative } = await import('./build-native.mjs')
  const calls = []
  const run = (file, args) => calls.push([file, ...args])
  buildNative([], run)
  assert.equal(calls.length, 3)
  assert.deepEqual(calls[0], ['cargo', 'build', '-p', 'wake_test_host', '-p', 'wake_cli', '--release', '--locked', '--offline'])
  assert.match(calls[2].at(-1), /stage-test-host\.mjs$/)
  const local = calls[1]
  assert.equal(local[0], process.execPath)
  assert.equal(local[1], '--import')
  assert.match(local[2], /napi-pnp\.mjs$/)
  assert.deepEqual(local.slice(-3), ['--', '--locked', '--offline'])
  const target = 'aarch64-unknown-linux-gnu'
  calls.length = 0
  buildNative(['--addon-only', '--target', target], run)
  assert.deepEqual(calls, [[...local.slice(0, -3), '--target', target, ...local.slice(-3)]])
  assert.throws(() => buildNative(['--target', target], run))
  assert.throws(() => buildNative(['--addon-only'], run))
  assert.equal(calls.length, 1)
})

test('CI builds the addon, CLI and test host in one locked Cargo graph for the host', async () => {
  const { buildNative } = await import('./build-native.mjs')
  const { hostPlatform } = await import('../shared/native-platforms.mjs')
  const target = hostPlatform().target
  const calls = []
  const run = (file, args) => calls.push([file, ...args])
  buildNative(['--ci'], run)
  assert.equal(calls.length, 2)
  assert.ok(calls[0].includes('--strip'))
  assert.deepEqual(calls[0].slice(-11), [
    '--target', target, '--', '-p', 'wake_node', '-p', 'wake_cli', '-p', 'wake_test_host', '--locked', '--offline',
  ])
  assert.deepEqual(calls[1], [process.execPath, 'scripts/build/stage-test-host.mjs', '--target', target])
  assert.throws(() => buildNative(['--ci', '--addon-only', '--target', target], run))
  assert.throws(() => buildNative(['--ci', '--target', target], run))
  assert.equal(calls.length, 2)
})

test('NAPI can sync staged files under PnP and sync errors still propagate', async t => {
  const directory = await mkdtemp(join(tmpdir(), 'wake-napi-'))
  t.after(() => rm(directory, { recursive: true, force: true }))
  const staged = join(directory, 'staged')
  const output = join(directory, 'native.d.ts')
  const handle = await open(staged, 'wx')
  try {
    await handle.writeFile('export declare function answer(): number')
    await handle.sync()
  } finally {
    await handle.close()
  }
  await assert.rejects(handle.sync())
  await rename(staged, output)
  assert.equal(await readFile(output, 'utf8'), 'export declare function answer(): number')
})
