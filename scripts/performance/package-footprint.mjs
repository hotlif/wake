import assert from 'node:assert/strict'
import { appendFileSync, readdirSync, statSync } from 'node:fs'
import { extname, join } from 'node:path'
import { assertLauncherSize } from '../shared/native-platforms.mjs'

export function packageFootprint(packages, archives) {
  const bytes = { packed: 0, installed: 0, napi: 0, cli: 0, host: 0, wasm: 0, css: 0, js: 0 }
  const kinds = new Map([['.node', 'napi'], ['.wasm', 'wasm'], ['.css', 'css'],
    ['.js', 'js'], ['.cjs', 'js'], ['.mjs', 'js']])
  for (const archive of new Set(archives)) bytes.packed += statSync(archive).size
  function visit(dir) {
    for (const entry of readdirSync(dir, { withFileTypes: true })) {
      const path = join(dir, entry.name)
      // Nested packages have their own entry in the installed lockfile.
      if (entry.isDirectory() && entry.name !== 'node_modules') visit(path)
      if (!entry.isFile()) continue
      const size = statSync(path).size
      bytes.installed += size
      const kind = /^wake(?:\.exe)?$/.test(entry.name) ? 'cli'
        : /^wake-test-host(?:\.exe)?$/.test(entry.name) ? 'host' : kinds.get(extname(entry.name))
      if (kind) bytes[kind] += size
    }
  }
  for (const pkg of packages) visit(pkg)
  return bytes
}

const MiB = 1024 * 1024
export function assertReleaseBudget(suffix, name, bytes) {
  assert.ok(['@crab-dev/wake', '@crab-dev/wake-core'].includes(name))
  assertLauncherSize(bytes.cli)
  if (suffix !== 'win32-x64-msvc') return
  const core = name === '@crab-dev/wake-core'
  if (core) assert.equal(bytes.host, 0, 'Wake Core test host budget is zero')
  const limits = core ? { packed: 15, installed: 40 } : { packed: 41, installed: 111, host: 60 }
  for (const [key, limit] of Object.entries(limits)) {
    assert.ok(bytes[key] > 0 && bytes[key] <= limit * MiB,
      name + ' ' + key + ' budget ' + limit + ' MiB, measured ' + bytes[key] + ' bytes')
  }
}

export function recordInstallation(project, packages, archives, elapsed, label) {
  const bytes = packageFootprint(packages.map(name => join(project, 'node_modules', name)), archives)
  console.log('Wake npm measurement', JSON.stringify({ label, packages, bytes, elapsedMs: elapsed }))
  if (!process.env.GITHUB_STEP_SUMMARY) return bytes
  const lines = ['## ' + label, '', 'Measured packages ' + packages.join(', '), '',
    'Local npm install command took ' + elapsed.toFixed(1) + ' ms.', '',
    '| File group | Bytes |', '| --- | ---: |',
    ...Object.entries(bytes).map(([kind, size]) => '| ' + kind + ' | ' + size + ' |'), '']
  appendFileSync(process.env.GITHUB_STEP_SUMMARY, lines.join('\n'))
  return bytes
}
