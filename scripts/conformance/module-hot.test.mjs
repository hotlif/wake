import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import { test } from 'node:test'
import { setImmediate as tick } from 'node:timers/promises'
import { runInNewContext } from 'node:vm'

const client = readFileSync(new URL('../../crates/wake_dev_server/src/module_hot.js', import.meta.url), 'utf8')

for (const mode of ['success', 'reject', 'renamed export', 'overlapping saves']) {
  test('async module update handles ' + mode, async () => {
    const window = {}
    let script
    let paints = 0
    let reloads = 0
    let disposals = 0
    const location = {
      href: 'http://localhost/',
      origin: 'http://localhost',
      reload() { reloads++ }
    }
    const document = {
      createElement() { return { remove() {} } },
      head: { appendChild(tag) { script = tag } }
    }
    runInNewContext(client, { window, location, document, URL, console: { error() {} } })
    const runtime = window.before = {
      c: {}, m: {}, p: {},
      require(id) {
        const mod = this.c[id] = { exports: {}, hot: window.__wakeCreateHot(this, id) }
        return mod.p = this.m[id](mod).then(() => {
          mod.hot.discover(mod.exports)
          return mod.exports
        })
      }
    }
    runtime.m[1] = async mod => {
      mod.exports.Counter = function Counter() {}
      mod.hot.dispose(data => { data.revision = ++disposals })
    }
    const old = await runtime.require(1)
    const boundary = old.Counter[Symbol.for('wake.aot.hot')]
    boundary.mounts.add(() => paints++)
    window.__wakeUpdate({ from: 'before', to: 'after', id: 1, url: '/patch.js' })
    await tick()
    let resolve
    const ready = new Promise(done => { resolve = done })
    window.__wakeApply('before', 'after', 1, {}, async mod => {
      await ready
      if (mode === 'reject') throw Error('failed dependency')
      mod.exports[mode === 'renamed export' ? 'Other' : 'Counter'] = function Counter() {}
    })
    script.onload()
    await tick()
    assert.deepEqual([reloads, paints, disposals, runtime.c[1].hot.data.revision], [0, 0, 1, 1])
    if (mode === 'overlapping saves') {
      for (const to of ['next', 'latest']) {
        window.__wakeUpdate({ from: 'after', to, id: 1, url: '/new.js' })
      }
    }
    resolve()
    await tick()
    assert.deepEqual([reloads, paints], mode === 'success' ? [0, 1] : [1, 0])
  })
}
