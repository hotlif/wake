import { appendFileSync, readdirSync, statSync } from 'node:fs'
import { extname, join } from 'node:path'

export function packageFootprint(packages, archives) {
  const bytes = { packed: 0, installed: 0, napi: 0, wasm: 0, css: 0, js: 0 }
  const kinds = new Map([['.node', 'napi'], ['.wasm', 'wasm'], ['.css', 'css'],
    ['.js', 'js'], ['.cjs', 'js'], ['.mjs', 'js']])
  for (const archive of archives) bytes.packed += statSync(archive).size
  function visit(dir) {
    for (const entry of readdirSync(dir, { withFileTypes: true })) {
      const path = join(dir, entry.name)
      if (entry.isDirectory()) visit(path)
      if (!entry.isFile()) continue
      const size = statSync(path).size
      bytes.installed += size
      const kind = kinds.get(extname(entry.name))
      if (kind) bytes[kind] += size
    }
  }
  for (const pkg of packages) visit(pkg)
  return bytes
}

export function recordInstallation(project, packages, archives, elapsed, label) {
  const bytes = packageFootprint(packages.map(name => join(project, 'node_modules', name)), archives)
  console.log('Wake npm measurement', JSON.stringify({ label, packages, bytes, elapsedMs: elapsed }))
  if (!process.env.GITHUB_STEP_SUMMARY) return
  const lines = ['## ' + label, '', 'Measured packages ' + packages.join(', '), '',
    'Local npm install command took ' + elapsed.toFixed(1) + ' ms.', '',
    '| File group | Bytes |', '| --- | ---: |',
    ...Object.entries(bytes).map(([kind, size]) => '| ' + kind + ' | ' + size + ' |'), '']
  appendFileSync(process.env.GITHUB_STEP_SUMMARY, lines.join('\n'))
}
