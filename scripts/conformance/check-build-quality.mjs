import assert from 'node:assert/strict'
import { execFileSync, spawnSync } from 'node:child_process'
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join, resolve } from 'node:path'

const wake = resolve(process.argv[2] ?? 'target/debug/wake')
const cwd = mkdtempSync(join(tmpdir(), 'wake-quality-'))
const write = (path, text) => writeFileSync(join(cwd, path), text)
const read = path => readFileSync(join(cwd, path))
const run = (args, success = true) => {
  const result = spawnSync(wake, args, { cwd, encoding: 'utf8', timeout: 30000 })
  assert.ifError(result.error)
  assert.equal(result.signal, null)
  assert.equal(result.status === 0, success, result.stderr)
  return result
}
const execute = path => execFileSync(process.execPath, [path], { cwd, encoding: 'utf8' })

try {
  write('barrel.mjs', "export { count, inc } from './counter.mjs'; import './effects.mjs';")
  // Dead exports may still trigger observable reads, initialization and finally.
  // Compare the entire ordered trace against native ESM, including a cache hit.
  write('effects.mjs', `
    const trace = []
    const source = { get value() { trace.push('get'); return 42 } }
    export const { value } = source
    export class Unused { static { trace.push('static') } }
    function initialize() {
      try { trace.push('try'); return 0 }
      finally { trace.push('finally') }
    }
    export const ignored = initialize()
    console.log(JSON.stringify(trace))
  `)
  write('entry.mjs', `import {count, inc} from './barrel.mjs'
    import './effects.mjs'
    const obj = { x: 3, get() { return this.x } }
    console.log(count, obj.get?.() ?? 0)
    inc()
    console.log(count)`)
  for (const flags of [[], ['--minify']]) {
    const args = ['bundle', 'entry.mjs', '--platform', 'node', '--format', 'cjs',
      '--outfile', 'out.cjs', '--sourcemap', '--cache', ...flags]
    for (const n of [17, 23]) {
      write('counter.mjs', `export let count = ${n}; export function inc(){ count++ }
        export function unused(){ return 'UNUSED_SENTINEL' }`)
      const expected = execute('entry.mjs')
      run(args)
      const code = read('out.cjs')
      const map = read('out.cjs.map')
      assert.equal(execute('out.cjs'), expected)
      if (flags.includes('--minify')) assert.ok(!code.includes('UNUSED_SENTINEL'))
      run(args)
      assert.deepEqual(read('out.cjs'), code)
      assert.deepEqual(read('out.cjs.map'), map)
      assert.equal(execute('out.cjs'), expected)
    }
  }

  // The cycle reads the live binding after both modules have initialized.
  write('left.mjs', `import { read } from './right.mjs'
    export let value = 'before'
    console.log(read())
    value = 'after'
    console.log(read())`)
  write('right.mjs', "import { value } from './left.mjs'; export function read(){ return value }")
  const cycle = ['bundle', 'left.mjs', '--platform', 'node', '--format', 'cjs',
    '--outfile', 'cycle.cjs', '--minify', '--cache']
  run(cycle)
  assert.equal(execute('cycle.cjs'), execute('left.mjs'))
  rmSync(join(cwd, 'right.mjs'))
  assert.match(run(cycle, false).stderr, /right\.mjs/)
  write('right.mjs', "import { value } from './left.mjs'; export function read(){ return value.length }")
  run(cycle)
  assert.equal(execute('cycle.cjs'), execute('left.mjs'))

  write('wake.config.toml', '[html]\nentry = "main.ts"\n')
  write('main.ts', 'export function check(value: unknown){ const x: string = value; return x }')
  const args = ['build', '--cache', '--sourcemap']
  const bad = run([...args, '--analyze'], false)
  assert.equal(bad.stdout, '')
  assert.match(bad.stderr, /unknown/)
  write('tsconfig.json', '{"compilerOptions":{"noCheck":true}}')
  run(args)
  write('tsconfig.json', '{"compilerOptions":{"noCheck":false}}')
  run(args, false)
  write('main.ts', `export function check(value: unknown) {
    if (typeof value === 'string') { const x: string = value; return x }
    return ''
  }`)
  const ordinary = run(args)
  assert.equal(ordinary.stdout, '')
  const html = read('dist/index.html')
  assert.throws(() => read('dist/manifest.json'), { code: 'ENOENT' })
  const result = JSON.parse(run([...args, '--analyze']).stdout)
  assert.deepEqual(read('dist/index.html'), html)
  assert.throws(() => read('dist/manifest.json'), { code: 'ENOENT' })
  assert.equal(result.schema, 'wake.build.analysis.v1')
  assert.ok(result.files.length >= 2)
  const totals = {}
  const outputs = result.files.map(({ path, kind, bytes }) => {
    const contents = read(join('dist', path))
    assert.equal(contents.length, bytes)
    totals[kind] = (totals[kind] ?? 0) + bytes
    return contents
  })
  assert.deepEqual(result.bytesByKind, totals)
  assert.equal(result.totalBytes, outputs.reduce((sum, buf) => sum + buf.length, 0))
  assert.deepEqual(result.files, [...result.files].sort((a, b) =>
    b.bytes - a.bytes || Buffer.compare(Buffer.from(a.path), Buffer.from(b.path))))
  run(args)
  assert.deepEqual(result.files.map(file => read(join('dist', file.path))), outputs)
  assert.match(run(['build', '--watch', '--analyze'], false).stderr, /cannot be used/)
  console.log('Build conformance passed')
} finally {
  rmSync(cwd, { recursive: true, force: true })
}
