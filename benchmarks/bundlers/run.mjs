import assert from 'node:assert/strict'
import { execFileSync, spawnSync } from 'node:child_process'
import {
  copyFileSync, mkdirSync, mkdtempSync, readdirSync, readFileSync, realpathSync, rmSync, writeFileSync,
} from 'node:fs'
import { cpus, release, totalmem } from 'node:os'
import { basename, dirname, join, resolve } from 'node:path'
import { bundlers, firstBuildSummary, options, parseResources, recordSamples, resourceCommand, schedule, sha256, snapshotInputs, snapshotWake, summarize, verify } from './benchmark.mjs'
import { target } from '../../fixtures/2k-modules/profile.mjs'

const config = options(process.argv.slice(2))
const firstOnly = config.suite === 'first'
const here = realpathSync(import.meta.dirname)
const repo = resolve(here, '../..')
const fixture = join(repo, 'fixtures/2k-modules')
const cpu = cpus()
const wakeName = process.platform === 'win32' ? 'wake.exe' : 'wake'
const dir = mkdtempSync(join(here, '.work-'))
const wake = join(dir, wakeName)
const node = process.execPath
const next = join(here, 'node_modules/next/dist/bin/next')
const commands = {
  Wake: [wake, 'bundle', 'input/entry.js', '--outfile', 'dist/bundle.js', '--platform', 'browser',
    '--format', 'iife', '--minify', '--cache', '--config', 'wake.config.toml'],
  Bun: [bunBinary(), 'build', 'input/entry.js', '--target=browser', '--format=iife',
    '--minify', '--outfile=dist/bundle.js'],
  'Next.js + webpack': [node, next, 'build', '--webpack'],
  'Next.js + Turbopack': [node, next, 'build', '--turbopack'],
}

// npm ci --ignore-scripts leaves bun/bin as a placeholder. Use its pinned optional binary directly.
function bunBinary() {
  const os = process.platform === 'win32' ? 'windows' : process.platform
  const arch = process.arch === 'arm64' ? 'aarch64' : process.arch
  const musl = os === 'linux' && !process.report.getReport().header.glibcVersionRuntime
  const pkg = `bun-${os}-${arch}${musl ? '-musl' : ''}`
  return join(here, 'node_modules/@oven', pkg, 'bin', os === 'windows' ? 'bun.exe' : 'bun')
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
    assert.equal(run(here, [commands.Bun[0], '--version']).trim(), versions.bun)
  }
  if (firstOnly) versions.bunSha256 = sha256(commands.Bun[0])
  if (config.suite !== 'bundle' && !firstOnly) {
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
    npm: process.env.npm_config_user_agent ?? null, nodeOptions: env.NODE_OPTIONS, rustc: version('rustc', ['--version']),
    lockSha256: sha256(join(here, 'package-lock.json')), versions,
    bundleSideEffects: config.suite === 'next' ? undefined : bundleSideEffects,
    compression: firstOnly ? null : { gzip: 9, brotli: 11 },
    sampler: config.resourceRuns ? { intervalMs: 20, sha256: sha256(join(here, 'resources.py')) } : null,
  }
}

const env = { ...process.env, NODE_ENV: 'production', NEXT_TELEMETRY_DISABLED: '1' }
const bundleSideEffects = ['entry.js']
delete env.NEXT_RSPACK
delete env.NEXT_PRIVATE_LOCAL_WEBPACK
delete env.TURBOPACK
if (firstOnly) delete env.WAKE_TIMING

function run(cwd, [bin, ...args]) {
  const result = spawnSync(bin, args, {
    cwd, env, encoding: 'utf8', windowsHide: true, timeout: 1800_000, maxBuffer: 16 * 1024 ** 2,
  })
  if (result.error || result.status !== 0 || /WAKE_CACHE|Caching failed/i.test(result.stderr)) {
    throw new Error([bin, ...args].join(' ') + ' failed\n' + result.stdout + result.stderr, { cause: result.error })
  }
  return result.stdout
}

function prepare(dir) {
  mkdirSync(join(dir, 'expected'))
  for (const file of ['generate.mjs', 'verify-project.mjs', 'wake.config.toml', 'profile.mjs', 'expected/project.json', 'expected/checksum.txt']) {
    copyFileSync(join(fixture, file), join(dir, file))
  }
  const toml = readFileSync(join(dir, 'wake.config.toml'), 'utf8')
  const browserslist = JSON.parse(toml.match(/^browserslist\s*=\s*(\[.*\])/m)[1])
  const pkg = JSON.parse(readFileSync(join(here, 'package.json')))
  writeFileSync(join(dir, 'package.json'), JSON.stringify({ ...pkg, browserslist }))
  mkdirSync(join(dir, 'pages'))
  for (const file of ['next.config.mjs', 'pages/index.js']) {
    copyFileSync(join(here, file), join(dir, file))
  }
  console.log(run(dir, [node, 'verify-project.mjs']).trim())
  if (config.suite !== 'next') {
    // The entry prints the oracle. Parcel correctly drops it with blanket sideEffects: false.
    const manifest = join(dir, 'input/package.json')
    const pkg = JSON.parse(readFileSync(manifest))
    writeFileSync(manifest, JSON.stringify({ ...pkg, sideEffects: bundleSideEffects }))
  }
  const project = JSON.parse(readFileSync(join(dir, 'expected/project.json')))
  assert.equal(project.graph.reachable, target, 'unexpected Northstar benchmark size')
  const editPath = 'input/src/core/config.js'
  const path = join(dir, editPath)
  const original = readFileSync(path, 'utf8')
  const edited = original.replace("version: '2026.8'", "version: '2026.9'")
  // Node's asynchronous ESM loader can open thousands of leaf files at once.
  const source = () => run(dir, [node, '-e', "require('./input/entry.js')"])
  const cold = source()
  assert.equal(cold, readFileSync(join(dir, 'expected/checksum.txt'), 'utf8').replaceAll('\r\n', '\n'))
  if (firstOnly) {
    return {
      input: { source: project.source, graph: project.graph, browserslist, editPath },
      files: { cold: original }, oracle: { cold },
    }
  }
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
  const command = commands[job.tool] ?? [node, join(here, 'bundle.mjs'), job.tool]
  const output = join(dir, standalone ? 'dist' : '.next')
  const cacheDir = bundlers[job.tool]?.cache
  const cache = standalone
    ? cacheDir && join(dir, cacheDir)
    : join(output, 'cache', job.tool === 'Next.js + webpack' ? 'webpack' : 'turbopack')
  const sample = { ...job }
  try {
    for (const phase of firstOnly ? ['cold'] : ['cold', 'edit']) {
      if (!config.fresh) writeFileSync(join(dir, project.input.editPath), project.files[phase])
      const metrics = build(dir, command, resources)
      const size = verify(job.suite, output, project.oracle[phase], { compress: !firstOnly })
      const cacheFiles = cache
        ? readdirSync(cache, { recursive: true, withFileTypes: true }).filter(f => f.isFile()).length
        : 0
      if (cache) assert.ok(cacheFiles > 0, job.tool + ' did not persist a cache')
      sample[phase] = { ...metrics, cacheFiles, ...size }
      if (firstOnly && job.tool === 'Wake') {
        sample.cold.cacheSha256 = sha256(join(cache, 'bundle-cache.bin'))
      }
    }
  } finally {
    rmSync(output, { recursive: true, force: true, maxRetries: 5 })
    if (standalone && cache) rmSync(cache, { recursive: true, force: true, maxRetries: 5 })
  }
  return sample
}

function measureFresh(job, project, restore) {
  const sampleDir = mkdtempSync(join(here, '.work-'))
  try {
    restore(sampleDir)
    const sample = measure(sampleDir, job, project)
    sample.cold.directory = basename(sampleDir)
    return sample
  } finally {
    if (dirname(sampleDir) === here && realpathSync(sampleDir) === sampleDir) {
      rmSync(sampleDir, { recursive: true, maxRetries: 5 })
    }
  }
}

try {
  const metadata = environment()
  const project = prepare(dir)
  const restore = config.fresh && snapshotInputs(dir, project.input.source)
  // Keep just one on-disk copy of the generated tree at a time.
  if (restore) rmSync(join(dir, 'input'), { recursive: true, maxRetries: 5 })
  const output = join(repo, '.tmp/bundlers')
  mkdirSync(output, { recursive: true })
  const prefix = config.fresh ? 'northstar-fresh-' : firstOnly ? 'northstar-first-' : 'northstar-'
  const base = join(output, prefix + Date.now())
  const partial = base + '.partial.jsonl'
  const header = { metadata, config, input: project.input }
  const record = recordSamples(partial, header)
  console.log('In progress:', partial)
  const samples = []
  for (const job of schedule(config)) {
    const sample = restore ? measureFresh(job, project, restore) : measure(dir, job, project)
    record('samples', sample)
    samples.push(sample)
    console.log(job.warmup ? 'warmup' : 'round', job.round, job.tool,
      'cold', sample.cold.ms.toFixed(1), 'ms', ...(firstOnly ? [] : ['edit', sample.edit.ms.toFixed(1), 'ms']))
  }
  const resourceSamples = []
  for (const job of schedule({ ...config, warmups: 0, runs: config.resourceRuns })) {
    const sample = measure(dir, job, project, true)
    record('resourceSamples', sample)
    resourceSamples.push(sample)
    const format = s => `${(s.peakRssBytes / 2 ** 20).toFixed(1)} MiB, ${s.cpuMs.toFixed(0)} CPU ms, ${s.cpuPercent.toFixed(1)}%`
    console.log('resources', job.round, job.tool, 'cold', format(sample.cold), 'edit', format(sample.edit))
  }
  const summary = firstOnly ? firstBuildSummary(samples, config) : summarize(samples, resourceSamples)
  if (firstOnly) {
    assert.equal(sha256(commands.Bun[0]), metadata.versions.bunSha256, 'Bun changed during measurement')
    console.log('Wake / Bun', summary.ratio.toFixed(3), 'wins', summary.wins, 'of', config.runs)
    console.table({ Wake: { medianMs: summary.wakeMs }, Bun: { medianMs: summary.bunMs } })
  }
  if (metadata.versions.wakeSha256) {
    assert.equal(sha256(wake), metadata.versions.wakeSha256, 'Wake binary changed during measurement')
  }
  const file = base + '.json'
  const report = { ...header, samples, resourceSamples, summary }
  writeFileSync(file, JSON.stringify(report, null, 2) + '\n', { flag: 'wx' })
  rmSync(partial)
  for (const suite of new Set(firstOnly ? [] : summary.map(row => row.suite))) {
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
