// Usage: node scripts/conformance/check-transform-typescript.mjs /path/to/tsc
// TypeScript runs only as the reference compiler, never in Wake's build path.
import assert from 'node:assert/strict'
import { spawnSync } from 'node:child_process'
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'

const compiler = process.argv[2] ?? 'tsc'
const cases = JSON.parse(readFileSync(new URL('../../crates/wake_compiler/tests/typescript-7.1.2.json', import.meta.url), 'utf8'))
function run(...args) {
  const result = spawnSync(compiler, args, { encoding: 'utf8' })
  if (result.error) throw result.error
  assert.equal(result.signal, null)
  return result
}

assert.equal(run('--version').stdout.trim(), 'Version 7.1.2')
const dir = mkdtempSync(join(tmpdir(), 'wake-transform-'))
try {
  const compilerOptions = { strictNullChecks: true, noEmit: true, skipLibCheck: true, target: 'ESNext', types: [] }
  writeFileSync(join(dir, 'tsconfig.json'), JSON.stringify({ compilerOptions }))
  for (const [index, test] of cases.entries()) {
    writeFileSync(join(dir, `case${index}.ts`), test.source + '\nexport {};')
  }
  const args = ['--project', dir, '--pretty', 'false', '--locale', 'en']
  const result = run(...args)
  const actual = cases.map(() => [])
  for (const line of result.stdout.trim().split(/\r?\n/)) {
    const match = /case(\d+)\.ts\(1,(\d+)\): error (TS\d+): (.*)/.exec(line)
    assert(match, line)
    const [, index, column, code, message] = match
    const start = Buffer.byteLength(cases[index].source.slice(0, Number(column) - 1))
    actual[index].push({ start, code, message })
  }
  assert.deepEqual(actual, cases.map(test => test.diagnostics))
  const unchecked = run(...args, '--noCheck')
  assert.equal(unchecked.status, 0, unchecked.stdout + unchecked.stderr)
  const checks = JSON.parse(readFileSync(new URL('../../crates/wake_compiler/tests/checker-7.1.2.json', import.meta.url), 'utf8'))
  const files = checks.map(([source], index) => {
    const name = `test${index}.ts`
    writeFileSync(join(dir, name), source + '\nexport {};')
    return name
  })
  writeFileSync(join(dir, 'tsconfig.json'), JSON.stringify({ compilerOptions, files }))
  const codes = checks.map(() => [])
  for (const line of run(...args).stdout.trim().split(/\r?\n/)) {
    if (/^\s/.test(line)) continue
    const match = /test(\d+)\.ts\(\d+,\d+\): error (TS\d+):/.exec(line)
    assert(match, line)
    codes[match[1]].push(match[2])
  }
  assert.deepEqual(codes.map(list => list.join(',')), checks.map(([, code]) => code))
  const graph = ['index.ts', 'dep.ts', 'barrel.ts']
  writeFileSync(join(dir, 'index.ts'), "import {get as read} from './barrel'; export const value:number=read();")
  writeFileSync(join(dir, 'barrel.ts'), "export {get} from './dep';")
  writeFileSync(join(dir, 'tsconfig.json'), JSON.stringify({
    compilerOptions: { ...compilerOptions, module: 'ESNext', moduleResolution: 'Bundler' }, files: graph
  }))
  for (const value of ['1', "'bad'", '42']) {
    writeFileSync(join(dir, 'dep.ts'), `export function get(){return ${value}}`)
    const result = run(...args)
    if (value === "'bad'") assert.match(result.stdout, /index\.ts.*error TS2322/)
    else assert.equal(result.status, 0, result.stdout)
  }
  console.log(`Verified ${checks.length} additional checker cases and a three-module update with TypeScript 7.1.2.`)
  writeFileSync(join(dir, 'tsconfig.json'), JSON.stringify({
    compilerOptions: { ...compilerOptions, module: 'ESNext', moduleResolution: 'Bundler' },
    files: ['index.ts', 'lib.ts', 'model.ts']
  }))
  writeFileSync(join(dir, 'model.ts'), 'export interface Box<T> { item: T }')
  writeFileSync(join(dir, 'lib.ts'), "import type {Box} from './model'; export function unwrap<T>(box:Box<T>):T{return box.item}")
  for (const item of ["'bad'", '42']) {
    writeFileSync(join(dir, 'index.ts'), `import {unwrap} from './lib'; export const value:number=unwrap({item:${item}});`)
    const result = run(...args)
    if (item === "'bad'") assert.match(result.stdout, /index\.ts.*error TS2322/)
    else assert.equal(result.status, 0, result.stdout)
  }
  // Same TSX source and output properties as independent_jsx_modes_and_no_check.
  const view = 'export function View(n: number) {const s: string = n; return <><b id={s}>{n}</b></>}'
  writeFileSync(join(dir, 'view.tsx'), view)
  for (const jsx of ['preserve', 'react', 'react-jsx']) {
    const options = { ...compilerOptions, jsx, noEmit: false, noCheck: true, module: 'ESNext' }
    writeFileSync(join(dir, 'tsconfig.json'), JSON.stringify({ compilerOptions: options, files: ['view.tsx'] }))
    const output = run(...args)
    assert.equal(output.status, 0, output.stdout + output.stderr)
    const js = readFileSync(join(dir, jsx === 'preserve' ? 'view.jsx' : 'view.js'), 'utf8')
    assert.doesNotMatch(js, /: number|: string/)
    assert.equal(js.includes('jsx-runtime'), jsx === 'react-jsx')
    if (jsx === 'preserve') assert.match(js, /<>.*<\/b><\/>/s)
    if (jsx === 'react') assert.match(js, /React.createElement\(React.Fragment/)
  }
  console.log(`Verified ${cases.length} diagnostic cases, imported generics and 3 JSX modes with TypeScript 7.1.2, checked and unchecked.`)
} finally {
  rmSync(dir, { recursive: true, force: true })
}
