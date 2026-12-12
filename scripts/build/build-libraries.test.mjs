import assert from 'node:assert/strict'
import { spawnSync } from 'node:child_process'
import { mkdtempSync, mkdirSync, readdirSync, readFileSync, rmSync, writeFileSync } from 'node:fs'
import { createRequire } from 'node:module'
import { tmpdir } from 'node:os'
import { join, resolve } from 'node:path'
import { test } from 'node:test'
import { pathToFileURL } from 'node:url'

const binary = process.env.WAKE_CLI
  ? resolve(process.env.WAKE_CLI)
  : resolve(process.env.CARGO_TARGET_DIR || 'target', 'debug', process.platform === 'win32' ? 'wake.exe' : 'wake')

test('each npm module has a single TypeScript implementation', () => {
  for (const name of ['css', 'aot-dom', 'wake']) {
    const directory = resolve(import.meta.dirname, '../../npm', name)
    const src = join(directory, 'src')
    const misplaced = readdirSync(directory).filter(file => /\.(?:[cm]js|d\.ts|node)$/.test(file))
    assert.deepEqual(misplaced, [], `unexpected artifacts at the root of ${name}`)
    const manifest = JSON.parse(readFileSync(join(directory, 'package.json'), 'utf8'))
    assert.match(manifest.main, /^\.\/dist\//)
    assert.equal(manifest.types, name === 'css' ? './dist/index.d.ts' : './types/index.d.ts')
    for (const entry of readdirSync(src, { recursive: true, withFileTypes: true })) {
      if (entry.isFile()) assert.match(entry.name, /\.ts$/, join(entry.parentPath, entry.name))
    }
  }
})

test('outDir keeps generated modules and declarations away from package sources', t => {
  const cwd = mkdtempSync(join(tmpdir(), 'wake-library-out-'))
  t.after(() => rmSync(cwd, { recursive: true, force: true }))
  const build = outDir => {
    writeFileSync(join(cwd, 'wake.library.json'), JSON.stringify({ outDir, format: 'dual' }))
    return spawnSync(binary, ['library', 'build', '.', '--modules'], { cwd, encoding: 'utf8' })
  }
  mkdirSync(join(cwd, 'src'))
  writeFileSync(join(cwd, 'src/index.ts'), 'export const count: number = 2')
  writeFileSync(join(cwd, 'index.d.ts'), 'handwritten')
  const result = build('dist')
  assert.equal(result.status, 0, result.stderr)
  assert.deepEqual(readdirSync(join(cwd, 'dist')).sort(), ['index.cjs', 'index.d.ts', 'index.mjs'])
  assert.equal(readFileSync(join(cwd, 'index.d.ts'), 'utf8'), 'handwritten')
  for (const outDir of ['src', 'src/nested', '../outside', cwd]) {
    assert.notEqual(build(outDir).status, 0, outDir)
  }
})

test('library modules share state, preserve CLI and declarations, and publish together', async t => {
  const cwd = mkdtempSync(join(tmpdir(), 'wake-library-'))
  t.after(() => rmSync(cwd, { recursive: true, force: true }))
  const build = (...args) => spawnSync(binary, ['library', 'build', '.', '--modules', ...args], { cwd, encoding: 'utf8' })
  const write = (file, text) => writeFileSync(join(cwd, file), text)
  const read = file => readFileSync(join(cwd, file), 'utf8')
  mkdirSync(join(cwd, 'src/bin'), { recursive: true })
  write('package.json', '{"name":"demo","type":"module"}')
  write('wake.library.json', JSON.stringify({ overrides: {
    'helper.ts': 'cjs', 'dual.ts': 'dual', 'index.ts': 'node-default', 'shared.ts': 'node',
  } }))
  write('src/shared.ts', 'export const id: symbol = Symbol()')
  write('src/index.ts', "export { id } from './shared.js'")
  write('src/bin/run.ts', "#!/usr/bin/env node\nexport { id } from '../shared.js'; await Promise.resolve()")
  write('src/index.d.ts', 'export declare const id: unique symbol')
  write('src/helper.ts', 'const n: number = 3; module.exports = n')
  write('src/dual.ts', 'export function size(s: string): number { return s.length }')
  const result = build()
  assert.equal(result.status, 0, result.stderr)
  const load = file => import(pathToFileURL(join(cwd, file)))
  const require = createRequire(join(cwd, 'package.json'))
  assert.equal((await load('index.mjs')).id, (await load('bin/run.mjs')).id)
  assert.equal((await load('index.mjs')).default, require('./index.cjs'))
  assert.equal(require('./shared.cjs').id, (await load('index.mjs')).id)
  assert.deepEqual(Object.keys(await load('shared.mjs')), ['id'])
  assert.match(read('bin/run.mjs'), /^#!\/usr\/bin\/env node\r?\n/)
  assert.equal(require('./helper.cjs'), 3)
  assert.equal((await load('dual.mjs')).size('abc'), require('./dual.cjs').size('abc'))
  assert.match(read('dual.d.ts'), /size\(s: string\): number/)
  assert.equal(read('index.d.ts'), read('src/index.d.ts'))
  assert.notEqual(build('--entry', 'src/index.ts').status, 0)
  const original = read('index.mjs')
  write('src/index.ts', "export { id } from './missing.js'")
  assert.notEqual(build().status, 0)
  write('src/index.ts', "export * from './shared.js'")
  assert.notEqual(build().status, 0)
  assert.equal(read('index.mjs'), original)
  write('src/index.ts', 'export const id = 1')
  write('src/helper.ts', 'await Promise.resolve()')
  assert.notEqual(build().status, 0)
  assert.equal(read('index.mjs'), original)
  write('src/helper.ts', 'module.exports = 1')
  write('src/dual.d.ts', 'export declare const collision: number')
  assert.notEqual(build().status, 0)
  assert.equal(read('index.mjs'), original)
})
