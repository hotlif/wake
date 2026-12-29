
import assert from 'node:assert/strict'
import { execFileSync, fork } from 'node:child_process'
import { on, once } from 'node:events'
import { existsSync, readFileSync, rmSync, statSync, writeFileSync } from 'node:fs'
import { join } from 'node:path'
import { pathToFileURL } from 'node:url'
import { consumerEnvironment } from '../release/npm-consumer-lint-smoke.mjs'
import { project as northstarProject } from './northstar-app.mjs'

const entry = 'input/entry.js'
const source = 'input/src/core/config.js'
// Resolve once per installation outside the timed samples. The baseline
// predates versioned startup assets; a mixed output tree is a build failure.
export function singleBundle(cwd) {
  const paths = ['dist/bundle.js', 'dist/assets/startup/bundle.js']
    .map(path => join(cwd, path)).filter(path => existsSync(path))
  assert.equal(paths.length, 1, 'Expected one Northstar application bundle')
  return paths[0]
}
const rounds = 2
const count = 7

// Keep each revision's native module, thread pool and retained graph in its
// own process. The parent alternates revisions, outside the timing window.
async function serveContext(modulePath) {
  const { createBuildContext } = await import(pathToFileURL(modulePath))
  const ctx = await createBuildContext({ cwd: process.cwd(), entry, outdir: 'dist', cache: false })
  try {
    const initial = await ctx.rebuild([])
    assert.equal(initial.moduleCount, 2001)
    const output = singleBundle(process.cwd())
    const messages = on(process, 'message', { close: ['disconnect'] })
    process.send('ready')
    for await (const [message] of messages) {
      if (message === 'stop') break
      const { code, version, warm } = message
      const samples = {}
      let edited
      for (const op of ['editMs', 'sameMs', 'rescanMs']) {
        const paths = op === 'rescanMs' ? [] : [source]
        if (paths.length) writeFileSync(source, code)
        const start = performance.now()
        const result = await ctx.rebuild(paths)
        const built = performance.now()
        const bytes = readFileSync(output)
        const end = performance.now()
        samples[op] = built - start
        assert.equal(result.moduleCount, 2001)
        if (!warm) {
          const updated = op === 'editMs' ? 1 : 0
          assert.equal(result.updatedModuleCount, updated)
          assert.equal(result.cachedModuleCount, 2001 - updated)
        }
        if (op === 'editMs') {
          samples.readMs = end - built
          samples.readyMs = end - start
          assert.ok(bytes.includes(version), 'Context returned a stale bundle')
          edited = bytes
        } else {
          assert.ok(edited.equals(bytes), 'Replaying identical inputs changed the bundle')
        }
      }
      process.send(samples)
    }
  } finally {
    await ctx.close()
  }
}

function startContext(app) {
  const child = fork(import.meta.filename, [join(app.dist, 'index.mjs')], {
    cwd: app.cwd, env: app.options.env, execArgv: [], timeout: 600_000,
  })
  const stopped = once(child, 'exit')
  const replies = on(child, 'message', { close: ['exit', 'disconnect'] })
  return {
    async next(message) {
      if (message) child.send(message)
      const reply = await replies.next()
      assert.ok(!reply.done, 'Northstar consumer exited before returning a sample')
      return reply.value[0]
    },
    async close() {
      if (child.connected) child.send('stop')
      const [code, signal] = await stopped
      assert.equal(code, 0, 'Northstar consumer failed: ' + (signal ?? code))
    },
  }
}

function build(app, cache) {
  const args = [join(app.dist, 'bin/wake.mjs'), 'build', entry, '--outdir', 'dist']
  if (cache) args.push('--cache')
  const start = performance.now()
  execFileSync(process.execPath, args, app.options)
  const ms = performance.now() - start
  app.output ??= singleBundle(app.cwd)
  const bytes = readFileSync(app.output)
  return { ms, bytes }
}

function sampleBuilds(app, code, version) {
  const cache = join(app.cwd, '.wake/cache.bin')
  rmSync(cache, { force: true })
  writeFileSync(app.config, app.original)
  const cold = build(app, false)
  const seed = build(app, true)
  assert.ok(statSync(cache).size > 0)
  const hit = build(app, true)
  assert.ok(cold.bytes.equals(seed.bytes) && cold.bytes.equals(hit.bytes), 'Cache changed production JS')
  writeFileSync(app.config, code)
  const edit = build(app, true)
  assert.ok(edit.bytes.includes(version), 'Restored stale application after editing')
  return { buildMs: cold.ms, fillMs: seed.ms, restoreMs: hit.ms, restoreEditMs: edit.ms }
}

function record(app, index, sample) {
  if (index < 0) return
  for (const [key, ms] of Object.entries(sample)) {
    assert.ok(Number.isFinite(ms) && ms > 0, 'Invalid timing for ' + key)
    const values = app.samples[key] ??= [[], []]
    values[Math.floor(index / count)].push(ms)
  }
}

function checkExecution(app) {
  const run = file => execFileSync(process.execPath, [file], app.options).toString().trim()
  assert.equal(run(app.output), run(entry))
}

export async function measureConsumers(root, input, installations) {
  const apps = installations.map(({ cwd, name }) => {
    const dist = join(cwd, 'node_modules', name, 'dist')
    const app = northstarProject(root, input)
    app.options.env = consumerEnvironment()
    const config = join(app.cwd, source)
    const original = readFileSync(config, 'utf8')
    assert.ok(original.includes('2026.8'))
    return { ...app, dist, config, original, samples: {} }
  })
  const order = i => i % 2 ? [...apps].reverse() : apps
  const edit = (app, i) => {
    const version = '2026.' + (102 + i)
    return { version, code: app.original.replace('2026.8', version), warm: i < 0 }
  }
  for (let i = -2; i < rounds * count; i++) {
    for (const app of order(i)) {
      const { code, version } = edit(app, i)
      record(app, i, sampleBuilds(app, code, version))
    }
  }
  for (const app of apps) {
    checkExecution(app)
    const cached = readFileSync(app.output)
    assert.ok(cached.equals(build(app, false).bytes), 'Cache edit differs from a clean build')
    writeFileSync(app.config, app.original)
  }
  try {
    for (const app of apps) {
      app.worker = startContext(app)
      assert.equal(await app.worker.next(), 'ready')
    }
    for (let i = -2; i < rounds * count; i++) {
      for (const app of order(i)) record(app, i, await app.worker.next(edit(app, i)))
    }
    for (const app of apps) checkExecution(app)
    return apps.map(app => app.samples)
  } finally {
    await Promise.all(apps.map(app => app.worker?.close()))
  }
}

if (import.meta.main) await serveContext(process.argv[2])
