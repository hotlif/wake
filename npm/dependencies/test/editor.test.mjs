import { createRequire } from 'node:module'
import assert from 'node:assert/strict'
import { execFileSync } from 'node:child_process'
import { cpSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import test from 'node:test'

test('generate issuer-local names and exact versions without running package code', t => {
  const root = mkdtempSync(join(tmpdir(), 'wake-types-'))
  t.after(() => rmSync(root, { recursive: true, force: true }))
  const pkg = join(root, 'node_modules/@acme/button')
  mkdirSync(pkg, { recursive: true })
  const name = '@acme/button'
  writeFileSync(join(root, 'package.json'), JSON.stringify({ dependencies: { [name]: '^1' } }))
  writeFileSync(join(pkg, 'package.json'), JSON.stringify({ name, version: '1.2.3', exports: './index.js' }))
  writeFileSync(join(pkg, 'index.js'), 'throw Error()')
  const run = () => execFileSync(process.execPath, [join(import.meta.dirname, '../generate-types.mjs')],
    { cwd: root, env: { ...process.env, NODE_OPTIONS: '' }, stdio: 'pipe' })
  run()
  run()
  const file = join(root, 'wake-dependencies.d.ts')
  const types = readFileSync(file, 'utf8')
  for (const key of [name, name + '@1.2.3']) assert.ok(types.includes(`"${key}": typeof import("@acme/button")`))
  const lib = join(root, 'node_modules/@crab-dev/dependencies')
  mkdirSync(lib, { recursive: true })
  cpSync(join(import.meta.dirname, '../package.json'), join(lib, 'package.json'))
  cpSync(join(import.meta.dirname, '../types'), join(lib, 'types'), { recursive: true })
  writeFileSync(join(pkg, 'index.d.ts'), 'export const button: 1')
  writeFileSync(join(root, 'package.json'), '{"type":"module"}')
  const probe = join(root, 'types.ts')
  cpSync(join(import.meta.dirname, 'types.ts'), probe)
  const rootRequire = createRequire(new URL('../../../package.json', import.meta.url))
  execFileSync(process.execPath, [rootRequire.resolve('typescript/bin/tsc'), '--ignoreConfig',
    '--module', 'nodenext', '--target', 'es2024', '--strict', '--noEmit', file, probe],
    { stdio: 'inherit' })
  writeFileSync(file, 'custom')
  assert.throws(run, /Refusing to overwrite/)
  assert.equal(readFileSync(file, 'utf8'), 'custom')
})
