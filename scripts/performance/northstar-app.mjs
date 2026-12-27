// Independent process measurements. Never sample RSS during a timed build.
import assert from 'node:assert/strict'
import { execFileSync, spawn, spawnSync } from 'node:child_process'
import { EventEmitter, once } from 'node:events'
import { copyFileSync, cpSync, mkdirSync, mkdtempSync, readFileSync, rmSync, statSync, writeFileSync } from 'node:fs'
import { createServer } from 'node:net'
import { join, resolve } from 'node:path'
import { setTimeout as sleep } from 'node:timers/promises'
import { brotliCompressSync, crc32, gzipSync } from 'node:zlib'

export const applicationLabels = {
  updated_script: 'Live Reload · 读到新脚本', reload: 'Live Reload · 刷新通知',
  uncached: 'CLI · 无持久缓存', cached: 'CLI · 缓存命中',
  peak_rss_bytes: 'CLI · 采样峰值 RSS', cli_bytes: 'CLI · 二进制体积',
  gzip_bytes: 'Northstar · gzip 体积', version: 'CLI · 启动并输出版本',
  boot: '开发服务 · 启动至脚本可读', fetch_script: '开发服务 · 刷新后读取脚本',
  pnp349_boot: 'PnP 349 ZIP · 启动至脚本可读',
  pnp349_reload: 'PnP 349 ZIP · 刷新通知',
  pnp349_updated_script: 'PnP 349 ZIP · 读到新脚本',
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

export function project(parent, input, exe) {
  const cwd = mkdtempSync(join(parent, 'app-'))
  cpSync(input, join(cwd, 'input'), { recursive: true })
  copyFileSync(join(root, 'fixtures/2k-modules/wake.config.toml'), join(cwd, 'wake.config.toml'))
  writeFileSync(join(cwd, 'package.json'), '{"private":true}')
  const pkg = join(cwd, 'input/package.json')
  writeFileSync(pkg, JSON.stringify({ ...JSON.parse(text(pkg)), sideEffects: ['entry.js'] }))
  return { cwd, exe, options: { cwd, windowsHide: true, timeout: 120000, stdio: ['ignore','pipe','pipe'] } }
}

// One stored package.json per archive. No external zip utility, variable
// timestamps or dependencies on the repository's own Yarn cache.
function packageZip(name, version) {
  const path = Buffer.from('node_modules/' + name + '/package.json')
  const content = Buffer.from(JSON.stringify({ name, version }))
  const header = Buffer.alloc(30)
  header.writeUInt32LE(0x04034b50)
  header.writeUInt16LE(20, 4)
  header.writeUInt16LE(33, 12) // 1980-01-01
  header.writeUInt32LE(crc32(content), 14)
  header.writeUInt32LE(content.length, 18)
  header.writeUInt32LE(content.length, 22)
  header.writeUInt16LE(path.length, 26)
  const central = Buffer.alloc(46)
  central.writeUInt32LE(0x02014b50)
  central.writeUInt16LE(20, 4)
  header.copy(central, 6, 4)
  const end = Buffer.alloc(22)
  end.writeUInt32LE(0x06054b50)
  end.writeUInt16LE(1, 8)
  end.writeUInt16LE(1, 10)
  end.writeUInt32LE(central.length + path.length, 12)
  end.writeUInt32LE(header.length + path.length + content.length, 16)
  return Buffer.concat([header, path, content, central, path, end])
}

export function installWatchFixture(cwd, count) {
  const dependencies = []
  const root = { packageLocation: './', packageDependencies: dependencies, linkType: 'SOFT' }
  const packageRegistryData = [[null, [[null, root]]]]
  mkdirSync(join(cwd, '.yarn/cache'), { recursive: true })
  // Only vary the number of resource watches. Both revisions build the same
  // relative-import graph, including versions predating PnP resource watches.
  for (let i = 0; i < count; i++) {
    const name = 'watch-fixture-' + i
    const archive = './.yarn/cache/' + name + '.zip'
    const locator = [name, 'npm:1.0.0']
    writeFileSync(join(cwd, archive), packageZip(name, '1.0.0'))
    dependencies.push(locator)
    packageRegistryData.push([name, [[locator[1], {
      packageLocation: archive + '/node_modules/' + name + '/',
      packageDependencies: [locator], linkType: 'HARD',
    }]]])
  }
  writeFileSync(join(cwd, '.pnp.data.json'), JSON.stringify({ packageRegistryData }))
  writeFileSync(join(cwd, '.pnp.cjs'), "module.exports = require('./.pnp.data.json')\n")
}

function verifyMap(map, code) {
  const { version, sources, sourcesContent } = JSON.parse(map)
  assert.equal(version, 3)
  const config = sources.findIndex(path => /(?:^|\/)core\/config\.js$/.test(path.replaceAll('\\', '/')))
  assert.ok(config >= 0 && sourcesContent?.[config] === code, 'Source Map does not match the edited config')
}

function containsVersion(script, version) {
  return script.includes("'" + version + "'") || script.includes('"' + version + '"')
}

// Keep receiving during HTTP requests and between edits. Frames have no
// generation id, so only a response containing this edit can finish a sample.
export function watchNotifications(socket) {
  const queue = []
  const events = new EventEmitter()
  const diagnostics = { duplicateReloads: 0, staleReloads: 0 }
  let failure
  function fail(error) {
    failure ??= error
    events.emit('change')
  }
  socket.addEventListener('error', () => fail(Error('Live Reload connection error')))
  socket.addEventListener('close', () => fail(Error('Live Reload connection closed')))
  socket.addEventListener('message', ({ data }) => {
    const at = ns()
    try {
      const { type, message } = JSON.parse(data)
      if (type !== 'ready' && type !== 'reload') throw Error('Live Reload ' + type + ': ' + message)
      queue.push({ type, at })
      events.emit('change')
    } catch (error) { fail(error) }
  })
  async function next(type, signal) {
    if (!failure && !queue.length) await once(events, 'change', { signal })
    if (failure) throw failure
    signal.throwIfAborted()
    const frame = queue.shift()
    assert.equal(frame.type, type)
    return frame.at
  }
  return {
    diagnostics,
    ready: () => next('ready', AbortSignal.timeout(15000)),
    drain() {
      if (failure) throw failure
      for (const frame of queue) assert.equal(frame.type, 'reload')
      diagnostics.duplicateReloads += queue.length
      queue.length = 0
    },
    async updated(server, version, code) {
      const signal = AbortSignal.timeout(15000)
      for (;;) {
        const notified = await next('reload', signal)
        const script = await server.script()
        const fetched = ns()
        if (!containsVersion(script, version)) {
          diagnostics.staleReloads++
          continue
        }
        verifyMap(await server.map(), code)
        return { notified, fetched }
      }
    },
  }
}

async function startDev({ cwd, exe }) {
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
    // Both revisions must publish full reloads. A module patch has a different
    // payload and does not measure the full-script fetch below.
    { cwd, windowsHide: true, stdio: 'ignore', env: { ...process.env, WAKE_DEV_MODULE_HOT: '0' } })
  const stopped = once(child, 'exit').catch(() => {})
  const read = async path => {
    const response = await fetch('http://' + address + path, { signal: AbortSignal.timeout(10000) })
    assert.ok(response.ok, path + ' returned ' + response.status)
    return response.text()
  }
  const script = () => read('/bundle.js')
  const map = () => read('/bundle.js.map')
  let socket
  async function close() {
    socket?.close()
    if (child.exitCode === null) child.kill('SIGKILL')
    await stopped
    if (socket) writeFileSync(config, initial)
  }
  try {
    const deadline = performance.now() + 60000
    let initialScript
    while (!containsVersion(initialScript = await script().catch(() => ''), '2026.8')) {
      assert.ok(child.pid && child.exitCode === null && !child.signalCode && performance.now() < deadline,
        'Wake dev did not serve Northstar: ' + exe)
      await sleep(10)
    }
    const boot = ns() - started
    const initialMap = await map()
    verifyMap(initialMap, initial)
    const connect = () => {
      socket = new WebSocket('ws://' + address + '/__wake_live_reload')
      return watchNotifications(socket)
    }
    return { boot, pid: child.pid, config, initial, script, map, connect, close,
      jsBytes: Buffer.byteLength(initialScript), mapBytes: Buffer.byteLength(initialMap) }
  } catch (error) {
    await close()
    throw error
  }
}

export function pairOrder(round, reverse = false) {
  return (round % 2 !== 0) !== reverse ? [1, 0] : [0, 1]
}

async function developmentPair(projects, { count = 20, reverse = false, archives = [0, 349] }) {
  assert.equal(projects.length, 2)
  assert.ok(Number.isSafeInteger(count) && count > 0)
  assert.ok(archives.length && archives.every(n => n === 0 || n === 349))
  const rows = projects.map(() => ({ watch: {} }))
  for (const size of archives) {
    const prefix = size ? 'pnp349_' : ''
    for (const [side, project] of projects.entries()) {
      installWatchFixture(project.cwd, size)
      rows[side][prefix + 'boot'] = []
    }
    const pairs = []
    try {
      // Retain the third startup of each revision for the interleaved edits.
      for (let boot = 0; boot < 3; boot++) for (const side of pairOrder(boot, reverse)) {
        const server = await startDev(projects[side])
        const row = rows[side]
        row[prefix + 'boot'].push(server.boot)
        if (boot < 2) {
          await server.close()
          continue
        }
        pairs[side] = { server }
        row[prefix + 'reload'] = []
        row[prefix + 'updated_script'] = []
        if (!size) {
          row.fetch_script = []
          row.dev_start_bytes = [residentBytes(server.pid)]
          row.dev_js_bytes = [server.jsBytes]
          row.map_bytes = [server.mapBytes]
        }
        const frames = server.connect()
        pairs[side].frames = frames
        row.watch[size] = frames.diagnostics
        await frames.ready()
      }
      for (let i = -2; i < count; i++) {
        const version = '2026.' + (102 + i)
        for (const side of pairOrder(i, reverse)) {
          const { server, frames } = pairs[side]
          const code = server.initial.replace('2026.8', version)
          frames.drain()
          const start = ns()
          writeFileSync(server.config, code)
          const { notified, fetched } = await frames.updated(server, version, code)
          if (i < 0) continue
          const row = rows[side]
          row[prefix + 'reload'].push(notified - start)
          row[prefix + 'updated_script'].push(fetched - start)
          if (!size) row.fetch_script.push(fetched - notified)
        }
        await sleep(120)
      }
      for (const [side, { server, frames }] of pairs.entries()) {
        frames.drain()
        if (!size) rows[side].dev_end_bytes = [residentBytes(server.pid)]
      }
    } finally {
      await Promise.all(pairs.map(({ server }) => server.close()))
    }
  }
  return rows
}

// Run only the dev comparison against prebuilt binaries and a generated input.
export async function measureDevelopment(parent, input, binaries, options = {}) {
  const temporary = mkdtempSync(join(parent, 'dev-pair-'))
  try {
    return await developmentPair(binaries.map(exe => project(temporary, input, exe)), options)
  } finally {
    rmSync(temporary, { force: true, recursive: true })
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
  const oracle = text(join(input, '../expected/checksum.txt')).trim()
  const projects = binaries.map(exe => ({ ...project(parent, input, exe), oracle }))
  const results = binaries.map(() => Object.fromEntries(Object.keys(applicationLabels).map(key => [key, []])))
  const order = i => pairOrder(i, reverse)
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
  const development = await developmentPair(projects, { reverse, count })
  for (const j of order(0)) {
    Object.assign(results[j], development[j])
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
  return Object.keys(base).filter(key => key !== 'watch').map(key => ({
    id: 'northstar_app/' + key, gate: gates.has(key), unit: key.endsWith('_bytes') ? 'bytes' : 'ns',
    statistic: 'median-range', base: sampleEstimate(base[key]), head: sampleEstimate(head[key]),
  }))
}
