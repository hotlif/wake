import { spawnSync } from 'node:child_process'
import { readFileSync } from 'node:fs'
import { performance } from 'node:perf_hooks'
import { resolve } from 'node:path'
import { pathToFileURL } from 'node:url'

const root = resolve(import.meta.dirname, '../..')
const cli = resolve(root, 'npm/wake/dist/bin/wake.mjs')
const pnpRequire = resolve(root, '.pnp.cjs')
const pnpLoader = pathToFileURL(resolve(root, '.pnp.loader.mjs')).href
const expectedVersion = JSON.parse(
  readFileSync(resolve(root, 'npm/wake/package.json'), 'utf8'),
).version
const samples = []

for (let index = 0; index < 5; index += 1) {
  const started = performance.now()
  const result = spawnSync(process.execPath, [
    '--require',
    pnpRequire,
    '--experimental-loader',
    pnpLoader,
    cli,
    '--version',
  ], {
    cwd: root,
    env: process.env,
    encoding: 'utf8',
  })
  const elapsed = performance.now() - started
  if (result.status !== 0 || result.stdout.trim() !== expectedVersion) {
    throw new Error(
      `wake --version failed: ${result.stderr || result.stdout || result.status}`,
    )
  }
  samples.push(elapsed)
}

samples.sort((left, right) => left - right)
const median = samples[Math.floor(samples.length / 2)]
console.log(`wake --version median: ${median.toFixed(1)}ms`)
if (median > 500) {
  throw new Error(`Wake startup median ${median.toFixed(1)}ms exceeds 500ms`)
}
