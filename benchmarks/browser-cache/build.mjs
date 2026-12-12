import { execFileSync } from 'node:child_process'
import { mkdirSync, readFileSync, writeFileSync } from 'node:fs'
import { join, resolve } from 'node:path'
import { fileURLToPath } from 'node:url'
import assert from 'node:assert/strict'
import { pairs, rounds, strategies } from './metrics.mjs'
import { compare, inventory } from './report.mjs'

const dir = fileURLToPath(new URL('.', import.meta.url))
export const save = (path, value) => writeFileSync(path, JSON.stringify(value, null, 2))
export const read = (path) => JSON.parse(readFileSync(path, 'utf8'))
export const label = ({ pair, strategy, round }) => [pair, strategy, round].join('-')
export function matrix() {
  const cells = []
  for (let round = 0; round < rounds; round++) {
    for (const [i, pair] of pairs.entries()) {
      for (const strategy of (round + i) % 2 ? [...strategies].reverse() : strategies)
        cells.push({ pair, strategy, round })
    }
  }
  return cells
}
function compiler() {
  if (process.env.WAKE_P6_WORKER) return resolve(process.env.WAKE_P6_WORKER)
  const out = execFileSync(
    'cargo',
    [
      '+1.95.0',
      'test',
      '--locked',
      '--offline',
      '-p',
      'wake_app',
      '--features',
      'experimental-isolated-chunks',
      '--lib',
      '--no-run',
      '--message-format=json',
    ],
    { encoding: 'utf8', maxBuffer: 32 * 1024 ** 2 },
  )
  const bin = out
    .trim()
    .split('\n')
    .map((line) => JSON.parse(line))
    .find((m) => m.executable && m.target?.name === 'wake_app')
  assert.ok(bin, 'missing wake_app test worker')
  return bin.executable
}

export function build(root) {
  const worker = compiler()
  mkdirSync(root)
  const builds = []
  let pinnedRuntime
  for (const cell of matrix()) {
    const base = join(root, label(cell))
    mkdirSync(base)
    execFileSync(process.execPath, [join(dir, 'fixture.cjs'), base], { stdio: 'inherit' })
    const runtime = readFileSync(join(base, 'aot-dom.sha256'), 'utf8')
    pinnedRuntime ??= runtime
    assert.equal(runtime, pinnedRuntime, 'AOT DOM changed during the benchmark')
    execFileSync(worker, ['--exact', 'cache_measurement::p6_worker', '--ignored', '--nocapture'], {
      stdio: 'inherit',
      env: { ...process.env, WAKE_P6_DIR: base, WAKE_P6_STRATEGY: cell.strategy, WAKE_P6_PAIR: cell.pair },
    })
    const releases = {}
    for (const version of ['a', 'b']) {
      const path = join(base, version)
      const files = inventory(path, read(path + '.json'), (_, kind) => !['html', 'manifest'].includes(kind))
      for (const copy of ['plain-' + version, ...(version === 'b' ? ['restore'] : [])]) {
        const original = inventory(join(base, copy))
        assert.deepEqual(
          original.map((x) => x.url),
          files.map((x) => x.url),
        )
        for (const { url } of files)
          assert.ok(
            readFileSync(join(path, url.slice(1))).equals(readFileSync(join(base, copy, url.slice(1)))),
            label(cell) + ' differs: ' + copy + '/' + url,
          )
      }
      releases[version] = files
      save(join(base, version + '.inventory.json'), files)
    }
    const diff = compare(releases.a, releases.b)
    assert.ok(diff.invalidatedJS > 0 && diff.changedModules > 0, 'edit did not reach the linked output')
    save(join(base, 'inventory-diff.json'), diff)
    const row = { ...cell, ...read(join(base, 'build.json')) }
    builds.push(row)
    console.log(label(cell), row.edit.recomputed, 'edited modules,', row.restore.cached, 'restored')
  }
  save(join(root, 'builds.json'), builds)
}
