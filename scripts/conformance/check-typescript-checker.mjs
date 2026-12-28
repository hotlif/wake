import assert from 'node:assert/strict'
import { spawnSync } from 'node:child_process'
import { cpSync, mkdtempSync, readFileSync, realpathSync, rmSync, writeFileSync } from 'node:fs'
import { createRequire } from 'node:module'
import { tmpdir } from 'node:os'
import { basename, isAbsolute, join, relative, resolve } from 'node:path'
import { fileURLToPath } from 'node:url'
import { checkerCompiler } from '../shared/native-typescript.mjs'
import { cases } from '../../conformance/typescript-checker/cases.mjs'

const root = fileURLToPath(new URL('../../', import.meta.url))
const require = createRequire(import.meta.url)
const packages = resolve(root, process.env.WAKE_MATRIX_PACKAGES || 'npm')
if (!process.env.WAKE_MATRIX_PACKAGES) await import('../../npm/wake/test/select-built-native.mjs')
const wake = require(join(packages, 'wake/dist/index.cjs'))
const tsc = checkerCompiler()
const baseline = join(root, 'conformance/typescript-checker/baseline.json')
const update = process.argv.includes('--update')
assert.ok(!update || !process.argv.includes('--strict'), 'Use --strict or --update separately')
const expected = update ? {} : JSON.parse(readFileSync(baseline, 'utf8'))
const results = {}
// Wake reports canonical paths. Expand Windows short names and temp directory
// symlinks before deriving any project directories for relative comparisons.
const workspace = realpathSync.native(mkdtempSync(join(tmpdir(), 'wake-checker-')))

function reference(cwd) {
  const result = spawnSync(tsc, ['-p', '.', '--pretty', 'false'], { cwd, encoding: 'utf8', timeout: 30000 })
  if (result.error) throw result.error
  const output = result.stdout + result.stderr
  const errors = [...output.matchAll(/^(.+?)\((\d+),\d+\): error (TS\d+):/gm)]
  assert.ok(
    [0, 1, 2].includes(result.status) &&
      (result.status === 0) === !errors.length &&
      errors.length === (output.match(/error TS\d+:/g) || []).length,
    output,
  )
  return errors.map(([, file, line, code]) => file.replaceAll('\\', '/') + ':' + line + ':' + code).sort()
}

async function diagnostics(cwd, run) {
  try {
    const output = await run()
    assert.equal(output.success, true)
    return []
  } catch (error) {
    if (error.code !== 'WAKE_BUILD' || !error.diagnostics?.length) throw error
    const errors = error.diagnostics.filter((d) => d.severity === 'error')
    assert.ok(errors.length, error.message)
    return errors
      .map((d) => {
        assert.ok(d.path && /^TS[0-9]+$/.test(d.code) && d.location?.line, JSON.stringify(d))
        const file = relative(cwd, resolve(cwd, d.path)).replaceAll('\\', '/')
        assert.ok(!isAbsolute(file) && !file.startsWith('..'), JSON.stringify({ cwd, file, diagnostic: d }))
        return file + ':' + d.location.line + ':' + d.code
      })
      .sort()
  }
}

function record(id, ts, actual) {
  assert.ok(!Object.hasOwn(results, id), id)
  const reference = ts.join(',')
  const observed = actual.join(',')
  results[id] = reference === observed ? reference : { ts: reference, wake: observed }
  if (!update && JSON.stringify(results[id]) !== JSON.stringify(expected[id])) {
    console.error(id, 'expected', expected[id], 'observed', results[id])
  }
}

function project(files, flags) {
  const cwd = mkdtempSync(join(workspace, 'case-'))
  for (const [file, text] of Object.entries(files)) writeFileSync(join(cwd, file), text)
  writeConfig(cwd, Object.keys(files), flags)
  return cwd
}

function writeConfig(cwd, files, flags) {
  const compilerOptions = {
    noEmit: true,
    strict: true,
    skipLibCheck: true,
    types: [],
    module: 'ESNext',
    target: 'ESNext',
    moduleResolution: 'Bundler',
    moduleDetection: 'force',
    jsx: 'react-jsx',
    jsxImportSource: '@crab-dev/aot-dom',
    ...flags,
  }
  writeFileSync(join(cwd, 'tsconfig.json'), JSON.stringify({ compilerOptions, files }))
}

async function incremental() {
  const cwd = project({
    'main.ts': 'import type {User} from "./model.js"; export const user:User={id:1}',
    'model.ts': 'export interface User {id:number}',
  })
  writeFileSync(join(cwd, 'wake.config.toml'), '[html]\nentry = "main.ts"\n')
  const context = await wake.createBuildContext({ cwd, entry: 'main.ts' })
  try {
    for (const [step, type] of [
      ['cold', 'number'],
      ['edit', 'string'],
      ['restore', 'number'],
    ]) {
      writeFileSync(join(cwd, 'model.ts'), 'export interface User {id:' + type + '}')
      const ts = reference(cwd)
      assert.equal(ts.length, step === 'edit' ? 1 : 0)
      const hot = await diagnostics(cwd, () => context.rebuild(step === 'cold' ? [] : ['model.ts']))
      const cold = await diagnostics(cwd, () => wake.bundle({ cwd, entry: join(cwd, 'main.ts'), cache: false }))
      assert.deepEqual(hot, cold, step)
      record('incremental/' + step, ts, hot)
    }
  } finally {
    await context.close()
  }
}

try {
  const dom = join(workspace, 'node_modules/@crab-dev/aot-dom')
  for (const item of ['package.json', 'types', 'dist']) {
    cpSync(join(packages, 'aot-dom', item), join(dom, item), { recursive: true })
  }
  // Share tsc's standard library parse across isolated external modules.
  // Option-specific cases keep their own project and resolution root.
  const projects = cases.map((test) => ({ ...test, cwd: project(test.files, test.flags) }))
  const shared = projects.filter((test) => !test.flags)
  writeConfig(
    workspace,
    shared.flatMap(({ cwd, files }) => Object.keys(files).map((file) => basename(cwd) + '/' + file)),
  )
  const byDir = new Map(shared.map(({ cwd }) => [basename(cwd), []]))
  for (const error of reference(workspace)) {
    const slash = error.indexOf('/')
    const errors = byDir.get(error.slice(0, slash))
    assert.ok(errors, 'Unattributed tsc diagnostic: ' + error)
    errors.push(error.slice(slash + 1))
  }
  for (const { id, entry, cwd, flags, valid } of projects) {
    const ts = flags ? reference(cwd) : byDir.get(basename(cwd))
    assert.ok(
      ts.every((d) => d.startsWith(entry + ':')),
      id + ' unexpected dependency error: ' + ts,
    )
    assert.equal(ts.length === 0, valid, id + ' unexpected tsc result ' + ts)
    const actual = await diagnostics(cwd, () => wake.bundle({ cwd, entry: join(cwd, entry), cache: false }))
    record(id, ts, actual)
  }
  await incremental()
  const gaps = Object.entries(results).filter(([, value]) => typeof value !== 'string')
  const totals = {}
  for (const [id, value] of Object.entries(results)) {
    const group = id.split('/')[0]
    const row = (totals[group] ??= { match: 0, missed: 0, unexpected: 0, different: 0 })
    if (typeof value === 'string') row.match++
    else if (!value.wake) row.missed++
    else if (!value.ts) row.unexpected++
    else row.different++
  }
  console.table(totals)
  console.log(
    'Wake',
    wake.version(),
    'TypeScript 7.1.2',
    Object.keys(results).length,
    'cases,',
    gaps.length,
    'differences',
  )
  if (process.argv.includes('--report')) for (const [id, value] of gaps) console.log(id, value)
  if (update) writeFileSync(baseline, JSON.stringify(results, null, 2) + '\n')
  else {
    for (const id of Object.keys(expected)) if (!Object.hasOwn(results, id)) console.error('Removed case:', id)
    assert.deepEqual(results, expected, 'TypeScript checker baseline changed')
  }
  if (process.argv.includes('--strict')) assert.equal(gaps.length, 0)
} finally {
  rmSync(workspace, { recursive: true, force: true })
}
