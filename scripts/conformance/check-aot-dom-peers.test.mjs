import assert from 'node:assert/strict'
import { spawnSync } from 'node:child_process'
import { mkdirSync, mkdtempSync, realpathSync, rmSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { test } from 'node:test'
import { pathToFileURL } from 'node:url'

const checker = join(import.meta.dirname, 'check-aot-dom-peers.mjs')
const name = '@crab-dev/aot-dom'
const env = { ...process.env, NODE_OPTIONS: '', NODE_PATH: '' }
function check(...dirs) {
  const run = spawnSync(process.execPath, [checker, ...dirs], { env, encoding: 'utf8', windowsHide: true })
  if (run.error) throw run.error
  return run
}

function install(dir, version, scheduler = false) {
  const root = join(dir, 'node_modules', name)
  mkdirSync(root, { recursive: true })
  const exports = {
    '.': { import: './esm.mjs', require: './absent.cjs' },
    './jsx-runtime': './jsx.mjs',
    './jsx-dev-runtime': './dev.mjs',
    ...scheduler && { './scheduler': './scheduler.mjs' },
    './package.json': './package.json',
  }
  writeFileSync(join(root, 'package.json'), JSON.stringify({ name, version, exports }))
  for (const file of ['esm.mjs', 'jsx.mjs', 'dev.mjs', 'scheduler.mjs']) {
    writeFileSync(join(root, file), "throw Error('Do not execute this package')")
  }
  return pathToFileURL(root).href
}

function fixture(t) {
  const app = realpathSync(mkdtempSync(join(tmpdir(), 'wake peers-')))
  t.after(() => rmSync(app, { recursive: true, force: true }))
  const lib = join(app, 'node_modules', 'panel')
  mkdirSync(lib, { recursive: true })
  return { app, lib, host: install(app, '1.0.0') }
}

test('the scheduler is checked only on request and is never executed', t => {
  const { app, lib, host } = fixture(t)
  assert.equal(check(app, lib).status, 0)
  const missing = check('--scheduler', app, lib)
  assert.equal(missing.status, 1)
  assert.match(missing.stderr, /@crab-dev\/aot-dom\/scheduler/)
  install(app, '1.0.0', true)
  const installed = check('--scheduler', app, lib)
  assert.equal(installed.status, 0, installed.stderr)
  assert.ok(installed.stdout.includes(host + '/scheduler.mjs'))
})

test('only explicit ESM consumers are checked and no entry is evaluated', t => {
  const { app, lib, host } = fixture(t)
  const other = join(app, 'node_modules', 'other')
  install(join(app, 'isolated'), '2.0.0')
  mkdirSync(other)
  const { status, stdout, stderr } = check(app, lib, other)
  assert.equal(status, 0, stderr)
  assert.ok(stdout.includes(host + '/esm.mjs'))
  assert.match(stdout, /1\.0\.0/)
  assert.ok(stdout.includes(other))
})

for (const version of ['1.0.0', '2.0.0']) {
  test('a private copy at ' + version + ' identifies both issuers and their targets', t => {
    const { app, lib, host } = fixture(t)
    const other = install(lib, version)
    const { status, stderr } = check(app, lib)
    assert.equal(status, 1)
    for (const value of [app, lib, '1.0.0', version, 'peerDependencies', 'external']) {
      assert.ok(stderr.includes(value), stderr)
    }
    for (const root of [host, other]) {
      for (const file of ['esm.mjs', 'jsx.mjs', 'dev.mjs', 'package.json']) {
        assert.ok(stderr.includes(root + '/' + file), stderr)
      }
    }
  })
}

test('an exported but absent file fails even if all consumers resolve the same URL', t => {
  const { app, lib, host } = fixture(t)
  rmSync(join(app, 'node_modules', name, 'dev.mjs'))
  const { status, stderr } = check(app, lib)
  assert.equal(status, 1)
  assert.ok(stderr.includes(name + '/jsx-dev-runtime'))
  assert.ok(stderr.includes(host + '/dev.mjs'))
  assert.match(stderr, /ENOENT/)
})

test('an unresolvable issuer cannot fall back to the checker directory', t => {
  const { app, host } = fixture(t)
  const missing = join(app, 'not-installed')
  const { status, stderr } = check(app, missing)
  assert.equal(status, 1)
  assert.ok(stderr.includes(missing))
  assert.ok(stderr.includes(host + '/package.json'))
})

test('the package manifest itself must have a readable version', t => {
  const { app, lib, host } = fixture(t)
  install(app, undefined)
  const { status, stderr } = check(app, lib)
  assert.equal(status, 1)
  assert.ok(stderr.includes(host + '/package.json'))
  assert.match(stderr, /Invalid package name or version/)
})

test('checking requires a host and at least one library', () => {
  const { status, stderr } = check('.')
  assert.equal(status, 1)
  assert.match(stderr, /<app-dir> <lib-dir>/)
})
