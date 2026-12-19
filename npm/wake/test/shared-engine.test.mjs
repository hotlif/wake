import assert from 'node:assert/strict'
import { spawnSync } from 'node:child_process'
import { copyFileSync, mkdirSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { basename, join } from 'node:path'
import { test } from 'node:test'
import { fileURLToPath } from 'node:url'

test('the packaged Rust launcher requires its own engine and preserves OS arguments', t => {
  const root = mkdtempSync(join(tmpdir(), 'wake 引擎 '))
  t.after(() => rmSync(root, { recursive: true, force: true }))
  const name = process.platform === 'win32' ? 'wake.exe' : 'wake'
  const cli = join(root, 'bin', name)
  const library = process.env.WAKE_NATIVE_PATH
  mkdirSync(join(root, 'bin'))
  copyFileSync(fileURLToPath(new URL('../dist/native-cli/' + name, import.meta.url)), cli)
  const run = (...args) => spawnSync(cli, args, { cwd: root, encoding: 'utf8' })
  // The parent's WAKE_NATIVE_PATH still points at a valid binding. It must
  // never redirect a native launcher to another installation.
  const missing = run('--version')
  assert.equal(missing.status, 2, missing.stderr)
  assert.equal(missing.stdout, '')
  assert.match(missing.stderr, /WAKE_CLI_ENGINE/)
  assert.ok(missing.stderr.includes(basename(library)))
  writeFileSync(join(root, basename(library)), 'invalid native engine')
  const invalid = run('--version')
  assert.equal(invalid.status, 2)
  assert.equal(invalid.stdout, '')
  assert.match(invalid.stderr, /WAKE_CLI_ENGINE/)
  copyFileSync(library, join(root, basename(library)))
  const source = '带空格 & emoji 🦀.tsx'
  writeFileSync(join(root, source), 'const element = <span>Hello</span>')
  const parsed = run('parse', source, '--format', 'json')
  assert.equal(parsed.status, 0, parsed.stderr)
  assert.equal(parsed.stderr, '')
  assert.deepEqual(JSON.parse(parsed.stdout).diagnostics, [])
  assert.equal(run('lint', '--unknown').status, 2)
  assert.equal(run('test', '--help').status, 0)
})

test('the native launcher resolves the bundled test host and respects explicit overrides', t => {
  const root = mkdtempSync(join(tmpdir(), 'wake direct '))
  t.after(() => rmSync(root, { recursive: true, force: true }))
  const name = process.platform === 'win32' ? 'wake.exe' : 'wake'
  const cli = fileURLToPath(new URL('../dist/native-cli/' + name, import.meta.url))
  const env = { ...process.env }
  delete env.WAKE_TEST_HOST_PATH
  writeFileSync(join(root, 'package.json'), '{}')
  writeFileSync(join(root, 'direct.test.mjs'),
    "import {test, expect} from '@crab-dev/wake/test'; test('direct', () => expect(42).toBe(42))")
  const run = () => spawnSync(cli, ['test', 'direct.test.mjs', '--serial', '--reporter', 'json'],
    { cwd: root, env, encoding: 'utf8', timeout: 60000 })
  const result = run()
  assert.equal(result.status, 0, result.stderr)
  assert.equal(JSON.parse(result.stdout).counts.tests.passed, 1)
  env.WAKE_TEST_HOST_PATH = join(root, 'missing')
  const missing = run()
  assert.notEqual(missing.status, 0)
  assert.match(missing.stderr + missing.stdout, /WAKE_TEST_HOST/)
})

test('the CLI entry stays private to the native launcher', async () => {
  const api = await import('../dist/index.mjs')
  const { createRequire } = await import('node:module')
  const binding = createRequire(import.meta.url)(process.env.WAKE_NATIVE_PATH)
  assert.equal(api.version(), binding.version())
  for (const entry of [api, binding]) {
    assert.equal('wake_cli_main_v1' in entry, false)
    assert.equal('wakeCliMainV1' in entry, false)
  }
})

test('Windows npm entry launches a platform executable beyond MAX_PATH', {
  skip: process.platform !== 'win32',
}, t => {
  const root = mkdtempSync(join(tmpdir(), 'wake-pnp-'))
  t.after(() => rmSync(root, { recursive: true, force: true }))
  const platform = join(root, 'deep-directory/'.repeat(18), 'node_modules', '@crab-dev', 'wake-win32-x64-msvc')
  const cli = join(platform, 'bin', 'wake.exe')
  const binding = process.env.WAKE_NATIVE_PATH
  assert.ok(cli.length > 260)
  mkdirSync(join(platform, 'bin'), { recursive: true })
  copyFileSync(fileURLToPath(new URL('../dist/native-cli/wake.exe', import.meta.url)), cli)
  copyFileSync(binding, join(platform, basename(binding)))
  const entry = fileURLToPath(new URL('../dist/bin/wake.mjs', import.meta.url))
  const result = spawnSync(process.execPath, [entry, '--version'], {
    encoding: 'utf8',
    env: { ...process.env, WAKE_CLI_PATH: cli },
  })
  assert.equal(result.status, 0, result.stderr)
  assert.match(result.stdout, /^\d+\.\d+\.\d+/)
})
