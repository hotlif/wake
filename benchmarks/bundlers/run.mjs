import assert from 'node:assert/strict'
import { execFileSync, spawnSync } from 'node:child_process'
import {
  copyFileSync, mkdirSync, mkdtempSync, readdirSync, readFileSync, realpathSync, rmSync, writeFileSync,
} from 'node:fs'
import { cpus, release, totalmem } from 'node:os'
import { dirname, join, resolve } from 'node:path'
import { options, parseResources, resourceCommand, schedule, sha256, snapshotWake, summarize, verify } from './benchmark.mjs'

const config = options(process.argv.slice(2))
const here = realpathSync(import.meta.dirname)
const repo = resolve(here, '../..')
const fixture = join(repo, 'fixtures/2k-modules')
const cpu = cpus()
const wakeName = process.platform === 'win32' ? 'wake.exe' : 'wake'
const dir = mkdtempSync(join(here, '.work-'))
const wake = join(dir, wakeName)
const node = process.execPath
const next = join(here, 'node_modules/next/dist/bin/next')
const bundle = join(here, 'bundle.mjs')
const commands = {
  Wake: [wake, 'bundle', 'input/entry.js', '--outfile', 'dist/bundle.js', '--platform', 'browser',
    '--format', 'iife', '--minify', '--cache', '--config', 'wake.config.toml'],
  Rspack: [node, bundle, 'Rspack'],
  webpack: [node, bundle, 'webpack'],
  'Next.js + webpack': [node, next, 'build', '--webpack'],
  'Next.js + Turbopack': [node, next, 'build', '--turbopack'],
}

function environment() {
  const versions = {}
  const { devDependencies } = JSON.parse(readFileSync(join(here, 'package.json')))
  for (const [name, expected] of Object.entries(devDependencies)) {
    const path = join(here, 'node_modules', name, 'package.json')
    versions[name] = JSON.parse(readFileSync(path)).version
    assert.equal(versions[name], expected, 'run npm ci --prefix benchmarks/bundlers --ignore-scripts')
  }
  if (config.suite !== 'next') {
    snapshotWake(join(repo, 'target/release', wakeName), wake)
    versions.wake = execFileSync(wake, ['--version'], { encoding: 'utf8', windowsHide: true }).trim()
    versions.wakeSha256 = sha256(wake)
  }
  if (config.suite !== 'bundle') {
    versions.nextWebpack = run(here, [node, '-p', "require('next/dist/compiled/webpack/webpack').webpack.version"]).trim()
  }
  if (config.resourceRuns) {
    const [python] = resourceCommand([])
    versions.python = run(here, [python, '-I', '--version']).trim()
  }
  const version = (cmd, args) => spawnSync(cmd, args, {
    cwd: repo, windowsHide: true, encoding: 'utf8',
  }).stdout?.trim() || null
  return {
    date: new Date().toISOString(), timeZone: Intl.DateTimeFormat().resolvedOptions().timeZone,
    command: process.argv, commit: version('git', ['rev-parse', 'HEAD']), notes: process.env.WAKE_BENCH_NOTES,
    platform: process.platform, os: release(), arch: process.arch, cpu: cpu[0]?.model,
    logicalCpus: cpu.length, ramBytes: totalmem(), node: process.version,
    npm: process.env.npm_config_user_agent ?? null, rustc: version('rustc', ['--version']),
    lockSha256: sha256(join(here, 'package-lock.json')), versions,
    compression: { gzip: 9, brotli: 11 },
    sampler: config.resourceRuns ? { intervalMs: 20, sha256: sha256(join(here, 'resources.py')) } : null,
  }
}

const env = { ...process.env, NODE_ENV: 'production', NEXT_TELEMETRY_DISABLED: '1' }
delete env.NEXT_RSPACK
delete env.NEXT_PRIVATE_LOCAL_WEBPACK
delete env.TURBOPACK

function run(cwd, [bin, ...args]) {
  const result = spawnSync(bin, args, {
    cwd, env, encoding: 'utf8', windowsHide: true, timeout: 300_000, maxBuffer: 16 * 1024 ** 2,
  })
  if (result.error || result.status !== 0 || /WAKE_CACHE|Caching failed/i.test(result.stderr)) {
    throw new Error([bin, ...args].join(' ') + ' failed\n' + result.stdout + result.stderr, { cause: result.error })
  }
  return result.stdout
}

function prepare(dir) {
  mkdirSync(join(dir, 'expected'))
  for (const file of ['generate.mjs', 'verify-project.mjs', 'wake.config.toml', 'expected/project.json', 'expected/checksum.txt']) {
    copyFileSync(join(fixture, file), join(dir, file))
  }
  const toml = readFileSync(join(dir, 'wake.config.toml'), 'utf8')
  const browserslist = JSON.parse(toml.match(/^browserslist\s*=\s*(\[.*\])/m)[1])
  const pkg = JSON.parse(readFileSync(join(here, 'package.json')))
  writeFileSync(join(dir, 'package.json'), JSON.stringify({ ...pkg, browserslist }))
  mkdirSync(join(dir, 'pages'))
  for (const file of ['next.config.mjs', 'pages/index.js']) copyFileSync(join(here, file), join(dir, file))
  console.log(run(dir, [node, 'verify-project.mjs']).trim())
  const project = JSON.parse(readFileSync(join(dir, 'expected/project.json')))
  const editPath = 'input/src/core/config.js'
  const path = join(dir, editPath)
  const original = readFileSync(path, 'utf8')
  const edited = original.replace("version: '2026.8'", "version: '2026.9'")
  const source = () => run(dir, [node, 'input/entry.js'])
  const cold = source()
  assert.equal(cold, readFileSync(join(dir, 'expected/checksum.txt'), 'utf8').replaceAll('\r\n', '\n'))
  writeFileSync(path, edited)
  const edit = source()
  assert.notEqual(edit, cold, 'the Northstar edit must change the business result')
  return {
    input: { source: project.source, graph: project.graph, browserslist, editPath, editSha256: sha256(path) },
    files: { cold: original, edit: edited }, oracle: { cold, edit },
  }
}

function build(dir, command, resources) {
  if (resources) {
    return parseResources(run(dir, resourceCommand(command)), cpu.length)
  }
  const start = performance.now()
  run(dir, command)
  return { ms: performance.now() - start }
}

function measure(dir, job, project, resources = false) {
  const standalone = job.suite === 'bundle'
  const output = join(dir, standalone ? 'dist' : '.next')
  const cache = standalone
    ? join(dir, job.tool === 'Wake' ? '.wake' : '.cache')
    : join(output, 'cache', job.tool === 'Next.js + webpack' ? 'webpack' : 'turbopack')
  const sample = { ...job }
  try {
    for (const phase of ['cold', 'edit']) {
      writeFileSync(join(dir, project.input.editPath), project.files[phase])
      const metrics = build(dir, commands[job.tool], resources)
      const size = verify(job.suite, output, project.oracle[phase])
      const cacheFiles = readdirSync(cache, { recursive: true, withFileTypes: true }).filter(f => f.isFile()).length
      assert.ok(cacheFiles > 0, job.tool + ' did not persist a cache')
      sample[phase] = { ...metrics, cacheFiles, ...size }
    }
  } finally {
    rmSync(output, { recursive: true, force: true, maxRetries: 5 })
    if (standalone) rmSync(cache, { recursive: true, force: true, maxRetries: 5 })
  }
  return sample
}

try {
  const metadata = environment()
  const project = prepare(dir)
  const samples = []
  for (const job of schedule(config)) {
    const sample = measure(dir, job, project)
    samples.push(sample)
    console.log(job.warmup ? 'warmup' : 'round', job.round, job.tool,
      'cold', sample.cold.ms.toFixed(1), 'ms, edit', sample.edit.ms.toFixed(1), 'ms')
  }
  const resourceSamples = []
  for (const job of schedule({ ...config, warmups: 0, runs: config.resourceRuns })) {
    const sample = measure(dir, job, project, true)
    resourceSamples.push(sample)
    const format = s => `${(s.peakRssBytes / 2 ** 20).toFixed(1)} MiB, ${s.cpuMs.toFixed(0)} CPU ms, ${s.cpuPercent.toFixed(1)}%`
    console.log('resources', job.round, job.tool, 'cold', format(sample.cold), 'edit', format(sample.edit))
  }
  const summary = summarize(samples, resourceSamples)
  if (metadata.versions.wakeSha256) {
    assert.equal(sha256(wake), metadata.versions.wakeSha256, 'Wake binary changed during measurement')
  }
  const output = join(repo, '.tmp/bundlers')
  mkdirSync(output, { recursive: true })
  const file = join(output, 'northstar-' + Date.now() + '.json')
  const report = { metadata, config, input: project.input, samples, resourceSamples, summary }
  writeFileSync(file, JSON.stringify(report, null, 2) + '\n', { flag: 'wx' })
  for (const suite of new Set(summary.map(row => row.suite))) {
    const rows = summary.filter(row => row.suite === suite)
    console.log(suite, '— relative to', rows[0].baseline)
    console.table(rows.map(row => ({
      tool: row.tool, phase: row.phase, medianMs: row.medianMs.toFixed(1), ratio: row.ratio.toFixed(2) + '×',
      peakMiB: row.resourceCount ? (row.peakRssBytes / 2 ** 20).toFixed(1) : 'n/a',
      cpuMs: row.cpuMs?.toFixed(1) ?? 'n/a', 'CPU %': row.cpuPercent?.toFixed(2) ?? 'n/a',
      rawBytes: row.rawBytes, gzipBytes: row.gzipBytes, brotliBytes: row.brotliBytes,
    })))
  }
  console.log('Report:', file)
} finally {
  if (dirname(dir) === here && realpathSync(dir) === dir) {
    rmSync(dir, { recursive: true, force: true, maxRetries: 5 })
  }
}
