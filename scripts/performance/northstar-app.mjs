// Independent process measurements. Never sample RSS during a timed build.
import assert from 'node:assert/strict'
import { execFileSync, spawn } from 'node:child_process'
import { once } from 'node:events'
import { copyFileSync, cpSync, mkdtempSync, readFileSync, statSync, writeFileSync } from 'node:fs'
import { createServer } from 'node:net'
import { join, resolve } from 'node:path'
import { setTimeout as sleep } from 'node:timers/promises'
import { gzipSync } from 'node:zlib'

const root = resolve(import.meta.dirname, '../..')
const sampler = join(root, 'benchmarks/bundlers/resources.py')
const args = ['bundle', 'input/entry.js', '--outfile', 'dist/out.js', '--platform', 'browser',
  '--format', 'iife', '--config', 'wake.config.toml', '--minify']
const text = file => readFileSync(file, 'utf8')
const ns = () => performance.now() * 1e6

function project(parent, input, exe) {
  const cwd = mkdtempSync(join(parent, 'app-'))
  cpSync(input, join(cwd, 'input'), { recursive: true })
  copyFileSync(join(root, 'fixtures/2k-modules/wake.config.toml'), join(cwd, 'wake.config.toml'))
  writeFileSync(join(cwd, 'package.json'), '{"private":true}')
  const pkg = join(cwd, 'input/package.json')
  writeFileSync(pkg, JSON.stringify({ ...JSON.parse(text(pkg)), sideEffects: ['entry.js'] }))
  return { cwd, exe, options: { cwd, windowsHide: true, timeout: 120000, stdio: ['ignore','pipe','pipe'] },
    oracle: text(join(input, '../expected/checksum.txt')).trim() }
}

async function live({ cwd, exe }, samples) {
  const probe = createServer().listen(0, '127.0.0.1')
  await once(probe, 'listening')
  const { port } = probe.address()
  await new Promise(resolve => probe.close(resolve))
  const address = '127.0.0.1:' + port
  const config = join(cwd, 'input/src/core/config.js')
  const initial = text(config)
  assert.ok(initial.includes('2026.8'))
  const child = spawn(exe, ['dev', '--port', String(port), '--ui', 'plain', '--entry', 'input/entry.js'],
    { cwd, windowsHide: true, stdio: 'ignore' })
  const stopped = once(child, 'exit').catch(() => {})
  const script = () => fetch('http://' + address + '/bundle.js',
    { signal: AbortSignal.timeout(10000) }).then(r => r.text())
  let socket
  const next = async () => JSON.parse((await once(socket, 'message',
    { signal: AbortSignal.timeout(15000) }))[0].data)
  try {
    const deadline = performance.now() + 60000
    while (!(await script().catch(() => '')).includes('2026.8')) {
      assert.ok(child.exitCode === null && performance.now() < deadline, 'Wake dev did not serve Northstar')
      await sleep(80)
    }
    socket = new WebSocket('ws://' + address + '/__wake_live_reload')
    assert.equal((await next()).type, 'ready')
    for (let i = 0; i < 9; i++) {
      const version = '2026.' + (100 + i)
      const code = initial.replace('2026.8', version)
      const message = next()
      const start = ns()
      writeFileSync(config, code)
      const event = await message
      const notify = ns() - start
      assert.equal(event.type, 'reload')
      const js = await script()
      const elapsed = ns() - start
      assert.ok(js.includes(version), 'reload exposed an old script')
      if (i >= 2) {
        samples.reload.push(notify)
        samples.updated_script.push(elapsed)
      }
      await sleep(120)
    }
  } finally {
    socket?.close()
    if (child.exitCode === null) child.kill('SIGKILL')
    await stopped
    writeFileSync(config, initial)
  }
}

function build({ exe, options, oracle, cwd }, samples, mode, round) {
  const command = mode === 'cached' ? [...args, '--cache'] : args
  const start = ns()
  execFileSync(exe, command, options)
  const duration = ns() - start
  const out = join(cwd, 'dist/out.js')
  const bytes = readFileSync(out)
  if (round === -2) {
    assert.equal(execFileSync(process.execPath, [out], options).toString().trim(), oracle)
    samples.output ??= bytes
  }
  assert.ok(bytes.equals(samples.output), 'cache or repeated build changed output')
  if (round >= 0) samples[mode].push(duration)
}

function rss({ exe, options, cwd }, samples) {
  const python = process.env.WAKE_BENCH_PYTHON ?? (process.platform === 'win32' ? 'python' : 'python3')
  const log = execFileSync(python, [sampler, exe, ...args], options).toString()
  const { peakRssBytes } = JSON.parse(log.split('__WAKE_RESOURCES__').at(-1))
  assert.ok(peakRssBytes > 0 && readFileSync(join(cwd, 'dist/out.js')).equals(samples.output))
  samples.peak_rss_bytes.push(peakRssBytes)
}

export function sampleEstimate(samples) {
  assert.ok(samples.length && samples.every(n => Number.isFinite(n) && n > 0))
  const sorted = samples.toSorted((a, b) => a - b)
  const mid = Math.floor(sorted.length / 2)
  const median = sorted.length % 2 ? sorted[mid] : (sorted[mid - 1] + sorted[mid]) / 2
  return { median, min: sorted[0], max: sorted.at(-1) }
}

// Both revisions use isolated files and caches. Reverse process order on each round.
export async function measureApplications(parent, input, binaries, reverse = false) {
  const projects = binaries.map(exe => project(parent, input, exe))
  const results = binaries.map(exe => ({ uncached: [], cached: [], reload: [], updated_script: [],
    peak_rss_bytes: [], cli_bytes: [statSync(exe).size] }))
  const order = i => (i % 2 !== 0) !== reverse ? [1,0] : [0,1]
  for (const mode of ['uncached','cached']) {
    for (let i = -2; i < 7; i++) for (const j of order(i)) build(projects[j], results[j], mode, i)
  }
  for (let i = 0; i < 3; i++) for (const j of order(i)) rss(projects[j], results[j])
  for (const j of order(0)) {
    await live(projects[j], results[j])
    results[j].gzip_bytes = [gzipSync(results[j].output, { level: 9 }).length]
    delete results[j].output
  }
  return results
}

export function applicationEntries([base, head]) {
  return Object.keys(base).map(key => ({
    id: 'northstar_app/' + key, gate: true, unit: key.endsWith('_bytes') ? 'bytes' : 'ns',
    statistic: 'median-range', base: sampleEstimate(base[key]), head: sampleEstimate(head[key]),
  }))
}
