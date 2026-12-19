// Independent process measurements. Never sample RSS during a timed build.
import assert from 'node:assert/strict'
import { execFileSync, spawn, spawnSync } from 'node:child_process'
import { once } from 'node:events'
import { copyFileSync, cpSync, mkdtempSync, readFileSync, statSync, writeFileSync } from 'node:fs'
import { createServer } from 'node:net'
import { join, resolve } from 'node:path'
import { setTimeout as sleep } from 'node:timers/promises'
import { brotliCompressSync, gzipSync } from 'node:zlib'

export const applicationLabels = {
  updated_script: 'Live Reload · 读到新脚本', reload: 'Live Reload · 刷新通知',
  uncached: 'CLI · 无持久缓存', cached: 'CLI · 缓存命中',
  peak_rss_bytes: 'CLI · 采样峰值 RSS', cli_bytes: 'CLI · 二进制体积',
  gzip_bytes: 'Northstar · gzip 体积', version: 'CLI · 启动并输出版本',
  boot: '开发服务 · 启动至脚本可读', fetch_script: '开发服务 · 刷新后读取脚本',
  dev_start_bytes: '开发服务 · 启动常驻 RSS', dev_end_bytes: '开发服务 · 连续编辑后常驻 RSS',
  cache_bytes: '磁盘缓存文件', dev_js_bytes: '开发脚本', map_bytes: 'Source Map',
  js_bytes: '生产脚本', brotli_bytes: '生产脚本 · Brotli', cpu: 'CLI · 进程组 CPU 时间',
  scan: '扫描与解析', link: '链接', codegen: '代码生成（含优化）', optimize: '优化器',
  emit: '生成产物', finish: 'CLI · 输出与收尾',
}
const gates = new Set(['uncached', 'cached', 'reload', 'updated_script', 'peak_rss_bytes', 'cli_bytes', 'gzip_bytes'])

export function parseTimings(trace) {
  const lines = trace.split(/\r?\n/)
  const units = { s: 1e9, ms: 1e6, 'µs': 1e3, us: 1e3, ns: 1 }
  const phases = {}
  for (const key of ['scan', 'link', 'codegen', 'optimize', 'emit', 'finish']) {
    const prefix = key === 'finish' ? '[wake-app-timing]' : '[wake-timing]'
    const line = lines.find(row => row.includes(prefix))
    const match = line?.match(new RegExp('\\b' + key + '=([0-9.]+)(ms|µs|us|ns|s)'))
    assert.ok(match && Number(match[1]) > 0, 'missing timing for ' + key)
    phases[key] = Math.round(Number(match[1]) * units[match[2]])
  }
  return phases
}

function residentBytes(pid) {
  if (process.platform === 'linux') {
    return Number(text('/proc/' + pid + '/status').match(/^VmRSS:\s+(\d+)/m)?.[1]) * 1024
  }
  const options = { encoding: 'utf8', windowsHide: true, timeout: 15000 }
  if (process.platform === 'win32') {
    return Number(execFileSync('powershell.exe', ['-NoProfile', '-Command', '(Get-Process -Id ' + pid + ').WorkingSet64'], options))
  }
  return Number(execFileSync('ps', ['-o', 'rss=', '-p', String(pid)], options)) * 1024
}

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

async function live({ cwd, exe }, samples, edits) {
  const probe = createServer().listen(0, '127.0.0.1')
  await once(probe, 'listening')
  const { port } = probe.address()
  await new Promise(resolve => probe.close(resolve))
  const address = '127.0.0.1:' + port
  const config = join(cwd, 'input/src/core/config.js')
  const initial = text(config)
  assert.ok(initial.includes('2026.8'))
  const started = ns()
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
    let initialScript
    while (!(initialScript = await script().catch(() => '')).includes('2026.8')) {
      assert.ok(child.exitCode === null && performance.now() < deadline, 'Wake dev did not serve Northstar')
      await sleep(10)
    }
    samples.boot.push(ns() - started)
    if (!edits) return
    samples.dev_js_bytes.push(Buffer.byteLength(initialScript))
    const response = await fetch('http://' + address + '/bundle.js.map', { signal: AbortSignal.timeout(10000) })
    assert.ok(response.ok)
    const map = await response.text()
    assert.equal(JSON.parse(map).version, 3)
    samples.map_bytes.push(Buffer.byteLength(map))
    samples.dev_start_bytes.push(residentBytes(child.pid))
    socket = new WebSocket('ws://' + address + '/__wake_live_reload')
    assert.equal((await next()).type, 'ready')
    for (let i = 0; i < edits + 2; i++) {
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
        samples.fetch_script.push(elapsed - notify)
      }
      await sleep(120)
    }
    samples.dev_end_bytes.push(residentBytes(child.pid))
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
  const { peakRssBytes, userMs, systemMs } = JSON.parse(log.split('__WAKE_RESOURCES__').at(-1))
  assert.ok(peakRssBytes > 0 && readFileSync(join(cwd, 'dist/out.js')).equals(samples.output))
  samples.peak_rss_bytes.push(peakRssBytes)
  samples.cpu.push(Math.round((userMs + systemMs) * 1e6))
}

function profile({ exe, options, cwd }, samples) {
  // Keep instrumentation out of both the timed builds and the RSS sampling process.
  const trace = spawnSync(exe, args, { ...options, env: { ...process.env, WAKE_TIMING: '1' }, encoding: 'utf8' })
  assert.equal(trace.status, 0, trace.error?.message ?? trace.stderr)
  assert.ok(readFileSync(join(cwd, 'dist/out.js')).equals(samples.output))
  for (const [phase, time] of Object.entries(parseTimings(trace.stderr + '\n' + trace.stdout))) {
    samples[phase].push(time)
  }
}

export function sampleEstimate(samples) {
  assert.ok(samples.length && samples.every(n => Number.isFinite(n) && n > 0))
  const sorted = samples.toSorted((a, b) => a - b)
  const mid = Math.floor(sorted.length / 2)
  const median = sorted.length % 2 ? sorted[mid] : (sorted[mid - 1] + sorted[mid]) / 2
  const mean = sorted.reduce((sum, value) => sum + value, 0) / sorted.length
  const variance = sorted.reduce((sum, value) => sum + (value - mean) ** 2, 0) / sorted.length
  const stats = { n: sorted.length, p50: median }
  if (sorted.length >= 2) stats.cv = Math.sqrt(variance) / mean * 100
  if (sorted.length >= 20) stats.p95 = sorted[Math.ceil(sorted.length * 0.95) - 1]
  if (sorted.length >= 100) stats.p99 = sorted[Math.ceil(sorted.length * 0.99) - 1]
  return { median, min: sorted[0], max: sorted.at(-1), stats }
}

// Both revisions use isolated files and caches. Reverse process order on each round.
export async function measureApplications(parent, input, binaries, reverse = false, count = 20) {
  const projects = binaries.map(exe => project(parent, input, exe))
  const results = binaries.map(() => Object.fromEntries(Object.keys(applicationLabels).map(key => [key, []])))
  const order = i => (i % 2 !== 0) !== reverse ? [1,0] : [0,1]
  for (const mode of ['uncached','cached']) {
    for (let i = -2; i < count; i++) for (const j of order(i)) build(projects[j], results[j], mode, i)
  }
  for (let i = 0; i < 3; i++) for (const j of order(i)) rss(projects[j], results[j])
  for (let i = 0; i < 5; i++) for (const j of order(i)) profile(projects[j], results[j])
  for (let i = -2; i < count; i++) for (const j of order(i)) {
    const start = ns()
    const version = execFileSync(projects[j].exe, ['--version'], projects[j].options)
    const elapsed = ns() - start
    assert.match(version.toString(), /\d+\.\d+\.\d+/)
    if (i >= 0) results[j].version.push(elapsed)
  }
  for (let i = 0; i < 2; i++) for (const j of order(i)) await live(projects[j], results[j], 0)
  for (const j of order(0)) {
    await live(projects[j], results[j], count)
    results[j].cli_bytes.push(statSync(binaries[j]).size)
    results[j].cache_bytes.push(statSync(join(projects[j].cwd, '.wake/bundle-cache.bin')).size)
    results[j].js_bytes.push(results[j].output.length)
    results[j].brotli_bytes.push(brotliCompressSync(results[j].output).length)
    results[j].gzip_bytes = [gzipSync(results[j].output, { level: 9 }).length]
    delete results[j].output
  }
  return results
}

export function applicationEntries([base, head]) {
  return Object.keys(base).map(key => ({
    id: 'northstar_app/' + key, gate: gates.has(key), unit: key.endsWith('_bytes') ? 'bytes' : 'ns',
    statistic: 'median-range', base: sampleEstimate(base[key]), head: sampleEstimate(head[key]),
  }))
}
