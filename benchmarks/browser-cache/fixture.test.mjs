import { test } from '@crab-dev/wake/test'
import assert from 'node:assert/strict'
import { spawnSync } from 'node:child_process'
import { readFile, writeFile, mkdtemp, rm } from 'node:fs/promises'
import { join } from 'node:path'
import { tmpdir } from 'node:os'
import { fileURLToPath } from 'node:url'

test('P6 always measures the workspace DOM helpers and rejects a changed external copy', async () => {
  const fixture = fileURLToPath(new URL('./fixture.cjs', import.meta.url))
  const temporary = []
  const build = async (modules) => {
    const base = await mkdtemp(join(tmpdir(), 'wake-cache-fixture-'))
    temporary.push(base)
    const result = spawnSync('node', [fixture, base], {
      env: { ...process.env, WAKE_P6_MODULES: modules ?? '' },
      encoding: 'utf8',
    })
    return { root: join(base, 'app'), ...result }
  }
  try {
    const app = await build()
    assert.equal(app.status, 0, app.stderr)
    const modules = join(app.root, 'node_modules')
    const runtime = join(modules, '@crab-dev/aot-dom/dist/dom.mjs')
    const [actual, expected, entry] = await Promise.all([
      readFile(runtime, 'utf8'),
      readFile(fileURLToPath(new URL('../../npm/aot-dom/dist/dom.mjs', import.meta.url)), 'utf8'),
      readFile(join(app.root, 'src/main.js'), 'utf8'),
    ])
    assert.equal(actual, expected)
    assert.match(entry, /from '@crab-dev\/aot-dom'/)
    const copy = await build(modules)
    assert.equal(copy.status, 0, copy.stderr)
    await writeFile(runtime, 'throw new Error("modified runtime")')
    const invalid = await build(modules)
    assert.notEqual(invalid.status, 0)
    assert.match(invalid.stderr, /unexpected dependency bytes/)
  } finally {
    for (const base of temporary) await rm(base, { recursive: true, force: true })
  }
})
