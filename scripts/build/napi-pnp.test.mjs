import assert from 'node:assert/strict'
import { execFileSync } from 'node:child_process'
import { mkdir, mkdtemp, open, readFile, rename, rm, stat, writeFile } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import { basename, join } from 'node:path'
import { fileURLToPath } from 'node:url'
import test from 'node:test'
import { hostPlatform } from '../shared/native-platforms.mjs'

import './napi-pnp.mjs'

const windows = 'x86_64-pc-windows-msvc'
const shellConfig = ['--config', fileURLToPath(new URL('./npm-shell.toml', import.meta.url))]
const targetFlags = 'CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_RUSTFLAGS'

test('the MSVC test host must have a readable import table without dynamic CRT DLLs', async () => {
  const { assertStaticCrt } = await import('./build-test-host.mjs')
  const imports = '  Dump of file wake-test-host.exe\r\n    KERNEL32.dll\r\n    ws2_32.DLL\r\n'
  assertStaticCrt(imports)
  assert.throws(() => assertStaticCrt(''), /dependents/)
  for (const library of [
    'VCRUNTIME140.dll', 'VCRUNTIME140_1.dll', 'msvcp140.dll', 'msvcrt.dll',
    'ucrtbase.dll', 'api-ms-win-crt-runtime-l1-1-0.dll',
  ]) {
    assert.throws(() => assertStaticCrt(imports + '    ' + library), error => error.message.includes(library))
  }
})

test('only the Windows V8 host uses static CRT and rejects linker warnings', async () => {
  const { testHostBuild } = await import('./build-test-host.mjs')
  for (const [field, separator] of [
    [targetFlags, ' '], ['RUSTFLAGS', ' '], ['CARGO_ENCODED_RUSTFLAGS', '\x1f'],
  ]) {
    const original = ['-Cdebuginfo=1', '--cfg=checking'].join(separator)
    const env = Object.freeze({ [field]: original, RUSTY_V8_ARCHIVE: 'verified.lib.gz' })
    const build = testHostBuild(windows, env)
    assert.deepEqual(build.args, ['build', '-p', 'wake_test_host', '--profile', 'test-host', '--target', windows, '--locked', '--offline'])
    assert.deepEqual(build.env, {
      ...env, [field]: [original, '-Ctarget-feature=+crt-static', '-Dlinker-messages'].join(separator),
    })
  }
  const flags = testHostBuild(windows, { RUSTFLAGS: '-Copt-level=1', CARGO_ENCODED_RUSTFLAGS: '' }).env
  assert.equal(flags.CARGO_ENCODED_RUSTFLAGS, '-Ctarget-feature=+crt-static\x1f-Dlinker-messages')
  assert.equal(flags.RUSTFLAGS, '-Copt-level=1')
  assert.equal(testHostBuild(windows, {}).env[targetFlags], '-Ctarget-feature=+crt-static -Dlinker-messages')
  assert.equal(testHostBuild(windows, { CARGO_BUILD_RUSTFLAGS: '-Cdebuginfo=0' }).env[targetFlags],
    '-Cdebuginfo=0 -Ctarget-feature=+crt-static -Dlinker-messages')
  const target = 'aarch64-apple-darwin'
  assert.deepEqual(testHostBuild(target, {}), {
    args: ['build', '-p', 'wake_test_host', '--release', '--target', target, '--locked', '--offline'],
    env: {},
  })
  assert.throws(() => testHostBuild('unknown', {}), /target/)
})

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
  buildNative([], run, hostPlatform('linux', 'x64'))
  assert.equal(calls.length, 3)
  assert.deepEqual(calls[0], ['cargo', 'build', '-p', 'wake_test_host', '-p', 'wake_launcher', '--release', '--locked', '--offline'])
  assert.match(calls[2].at(-1), /stage-test-host\.mjs$/)
  const local = calls[1]
  assert.equal(local[0], process.execPath)
  assert.equal(local[1], '--import')
  assert.match(local[2], /napi-pnp\.mjs$/)
  assert.deepEqual(local.slice(-5), ['--', ...shellConfig, '--locked', '--offline'])
  const target = 'aarch64-unknown-linux-gnu'
  calls.length = 0
  buildNative(['--addon-only', '--target', target], run)
  assert.deepEqual(calls, [[...local.slice(0, -5), '--target', target, ...local.slice(-5)]])
  assert.throws(() => buildNative(['--target', target], run))
  assert.throws(() => buildNative(['--addon-only'], run))
  assert.equal(calls.length, 1)
})

test('Unix CI builds the shared engine, launcher and test host in one locked Cargo graph', async () => {
  const { buildNative } = await import('./build-native.mjs')
  const platform = hostPlatform('darwin', 'arm64')
  const { target } = platform
  const calls = []
  const run = (file, args) => calls.push([file, ...args])
  buildNative(['--ci'], run, platform)
  assert.equal(calls.length, 2)
  assert.ok(calls[0].includes('--strip'))
  assert.deepEqual(calls[0].slice(-13), [
    '--target', target, '--', ...shellConfig, '-p', 'wake_node', '-p', 'wake_launcher', '-p', 'wake_test_host', '--locked', '--offline',
  ])
  assert.deepEqual(calls[1], [process.execPath, 'scripts/build/stage-test-host.mjs', '--target', target])
  assert.throws(() => buildNative(['--ci', '--addon-only', '--target', target], run))
  assert.throws(() => buildNative(['--ci', '--target', target], run))
  assert.equal(calls.length, 2)
})

test('Windows local and CI builds keep the V8 host out of the engine and launcher graph', async () => {
  const { buildNative } = await import('./build-native.mjs')
  const host = hostPlatform('win32', 'x64')
  for (const extra of [[], ['--ci']]) {
    const calls = []
    buildNative(extra, (file, args) => calls.push([file, ...args]), host)
    assert.deepEqual(calls.shift(), [process.execPath, 'scripts/build/build-test-host.mjs', '--target', windows])
    if (!extra.length) {
      assert.deepEqual(calls.shift(), ['cargo', 'build', '-p', 'wake_launcher', '--release', '--locked', '--offline'])
    }
    const [addon, stage] = calls
    assert.equal(calls.length, 2)
    assert.deepEqual(addon.slice(addon.indexOf('--')), [
      '--', ...shellConfig, ...(extra.length ? ['-p', 'wake_node', '-p', 'wake_launcher'] : []), '--locked', '--offline',
    ])
    assert.deepEqual(stage, [process.execPath, 'scripts/build/stage-test-host.mjs', ...(extra.length ? ['--target', windows] : [])])
  }
  const calls = []
  buildNative(['--addon-only', '--target', windows], (file, args) => calls.push([file, ...args]), host)
  assert.equal(calls.length, 1)
  assert.ok(!calls[0].includes('wake_test_host'))
})

test('the distribution profile selects the engine and launcher output independently of the Windows host', async () => {
  const { buildNative } = await import('./build-native.mjs')
  for (const extra of [[], ['--addon-only', '--target', hostPlatform().target], ['--ci']]) {
    const calls = []
    buildNative([...extra, '--profile', 'distribution'], (_, args) => calls.push(args))
    for (const args of calls) {
      if (args[0] === 'scripts/build/build-test-host.mjs') {
        assert.deepEqual(args, ['scripts/build/build-test-host.mjs', '--target', windows])
        continue
      }
      assert.ok(!args.includes('--release'))
      assert.ok(!args.includes('--config'))
      const flag = args.indexOf('--profile')
      assert.ok(flag !== -1 && args[flag + 1] === 'distribution', args.join(' '))
    }
  }
})

test('local staging selects wake-launcher even if a standalone wake executable exists', async t => {
  const dir = await mkdtemp(join(tmpdir(), 'wake-launcher-'))
  t.after(() => rm(dir, { recursive: true, force: true }))
  const { target, suffix, cliPath, hostPath } = hostPlatform()
  const name = basename(cliPath)
  await mkdir(join(dir, 'dist'))
  await writeFile(join(dir, 'package.json'), JSON.stringify({ name: '@crab-dev/wake' }))
  await writeFile(join(dir, 'dist', 'wake.' + suffix + '.node'), 'engine')
  const staged = join(dir, 'dist', 'native-cli', name)
  for (const [profile, explicitTarget] of [['release', false], ['release', true], ['distribution', true]]) {
    const output = join(dir, explicitTarget ? target : '', profile)
    await mkdir(output, { recursive: true })
    await writeFile(join(output, basename(hostPath)), 'host-' + profile)
    if (target === windows) {
      await mkdir(join(dir, target, 'test-host'), { recursive: true })
      await writeFile(join(dir, target, 'test-host', basename(hostPath)), 'host-static')
    }
    await writeFile(join(output, name), 'standalone')
    await writeFile(join(output, name.replace('wake', 'wake-launcher')), 'launcher-' + profile)
    execFileSync(process.execPath, [
      join(import.meta.dirname, 'stage-test-host.mjs'), '--package-dir', dir,
      ...(explicitTarget ? ['--target', target] : []),
      ...(profile === 'release' ? [] : ['--profile', profile]),
    ], { env: { ...process.env, CARGO_TARGET_DIR: dir } })
    assert.equal(await readFile(staged, 'utf8'), 'launcher-' + profile)
    assert.equal(await readFile(join(dir, 'dist', hostPath), 'utf8'), target === windows ? 'host-static' : 'host-' + profile)
    if (process.platform !== 'win32') assert.equal((await stat(staged)).mode & 0o111, 0o111)
  }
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
