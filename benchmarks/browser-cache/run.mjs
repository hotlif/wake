// node benchmarks/browser-cache/run.mjs .tmp/<new directory>
import { mkdirSync, mkdtempSync, realpathSync, rmSync } from 'node:fs'
import { dirname, join, resolve } from 'node:path'
import os from 'node:os'
import assert from 'node:assert/strict'
import { launch } from './chrome.mjs'
import { build, read, save, matrix, label } from './build.mjs'
import { deployment, serve } from './host.mjs'
import { paths, strategies, summarize } from './metrics.mjs'
import { measure } from './observe.mjs'
import { stress } from './retention.mjs'

const [output, mode] = process.argv.slice(2)
assert.ok(output && [undefined, '--browser-only'].includes(mode), 'supply a fresh output directory')
assert.ok(process.env.WAKE_SYSTEM_BROWSER_PATH, 'set WAKE_SYSTEM_BROWSER_PATH')
const root = resolve(output)
if (!mode) build(root)
const builds = read(join(root, 'builds.json'))
const records = join(root, 'observations')
mkdirSync(records)
const profile = mkdtempSync(join(realpathSync(root), 'profile-'))
const visits = [],
  memory = []
const host = await serve()
let browser
try {
  browser = await launch(profile)
  const environment = {
    chrome: browser.version,
    node: process.version,
    os: os.release(),
    platform: os.platform(),
    arch: os.arch(),
    model: os.cpus()[0].model,
    cpus: os.cpus().length,
    ram: os.totalmem(),
    network: 'loopback HTTP/1.1',
    gzip: 9,
    paths,
  }
  save(join(records, 'environment.json'), environment)
  function load(cell, version) {
    const dir = join(root, label(cell))
    const inventory = read(join(dir, version + '.inventory.json'))
    const location = join(dir, version)
    return { root: location, inventory, files: deployment(location, inventory) }
  }
  for (const cell of matrix()) {
    const releases = { a: load(cell, 'a'), b: load(cell, 'b') }
    for (const path of Object.keys(paths)) {
      for (const mode of ['cold', 'warm']) {
        const row = await measure(browser, host, releases, { ...cell, path, mode })
        const name = [label(cell), path, mode].join('-')
        save(join(records, name + '.json'), row)
        visits.push({ ...cell, path, mode, metrics: row.metrics, early: row.early, byKind: row.byKind })
        console.log(name, row.metrics.transfer, row.metrics.requests, row.metrics.depth)
      }
    }
  }
  for (const strategy of strategies) {
    const release = load({ strategy, pair: 'orders', round: 0 }, 'a')
    memory.push(...(await stress(browser, host, release, strategy)))
  }
  save(join(records, 'visits.json'), visits)
  save(join(records, 'memory.json'), memory)
  const result = summarize(visits, builds, memory)
  save(join(root, 'summary.json'), result)
  console.log(JSON.stringify({ passed: result.passed, weighted: result.weighted, failures: result.failures }))
  if (!result.passed) process.exitCode = 1
} finally {
  host.close()
  await browser?.close()
  // Only the fresh browser profile is disposable. Keep every trial and public artifact.
  if (dirname(profile) === realpathSync(root) && realpathSync(profile) === profile) {
    rmSync(profile, { recursive: true, force: true, maxRetries: 5 })
  }
}
