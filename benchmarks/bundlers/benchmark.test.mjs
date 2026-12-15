import assert from 'node:assert/strict'
import { execFileSync } from 'node:child_process'
import { mkdtempSync, mkdirSync, readFileSync, rmSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { createHash } from 'node:crypto'
import { join } from 'node:path'
import { test } from 'node:test'
import { brotliCompressSync, constants, gzipSync } from 'node:zlib'
import { bundlers, firstBuildSummary, options, parseResources, recordSamples, resourceCommand, schedule, snapshotWake, summarize, verify } from './benchmark.mjs'
import { docsData } from './docs.mjs'
import nextConfig from './next.config.mjs'

const brotliSize = text => brotliCompressSync(text, {
  params: { [constants.BROTLI_PARAM_QUALITY]: 11 },
}).length

const standalone = ['Wake', 'esbuild', 'Bun', 'Rolldown', 'Vite', 'Rspack', 'Rsbuild', 'Parcel', 'Rollup', 'webpack']
const frameworks = ['Next.js + webpack', 'Next.js + Turbopack']

test('Next.js keeps both disk caches and compresses only webpack cache packs', () => {
  assert.equal(nextConfig.experimental.turbopackFileSystemCacheForBuild, true)
  assert.equal(nextConfig.experimental.webpackBuildWorker, true)
  const cache = { type: 'filesystem', cacheDirectory: '.next/cache/webpack', compression: false }
  assert.deepEqual(nextConfig.webpack({ cache: { ...cache } }), { cache: { ...cache, compression: 'gzip' } })
  assert.deepEqual(nextConfig.webpack({ cache: false }), { cache: false })
})

test('both suites rotate complete cold/edit pairs and mark warmups', () => {
  const jobs = schedule(options(['--runs', '2']))
  assert.equal(jobs.length, 3 * (standalone.length + frameworks.length))
  assert.deepEqual(jobs.filter(job => job.warmup).map(job => job.tool),
    [...standalone, ...frameworks])
  assert.deepEqual(jobs.filter(job => job.suite === 'bundle' && job.round === 2).map(job => job.tool),
    [...standalone.slice(1), 'Wake'])
  const next = schedule(options(['--suite', 'next', '--warmups', '0', '--runs', '2']))
  assert.deepEqual(next.map(job => job.tool), [
    'Next.js + webpack', 'Next.js + Turbopack', 'Next.js + Turbopack', 'Next.js + webpack',
  ])
  assert.equal(options([]).resourceRuns, 3)
  assert.equal(options(['--runs', '1']).resourceRuns, 1)
  assert.equal(options(['--resource-runs', '0']).resourceRuns, 0)
  for (const args of [['--runs', '0'], ['--warmups', '0.5'], ['--suite', 'unknown'], ['--run', '1'], ['--resource-runs', 'a']]) {
    assert.throws(() => options(args))
  }
})

test('first builds balance six Wake/Bun pairs and never count warmups or ties as wins', () => {
  const config = options(['--suite', 'first'])
  const jobs = schedule(config)
  assert.deepEqual(config, { suite: 'first', runs: 6, warmups: 1, resourceRuns: 0 })
  assert.equal(jobs.map(job => job.tool[0]).join(''), 'WBBWWBWBBWWBBW')
  const samples = jobs.map(job => ({
    ...job,
    cold: {
      ms: job.warmup ? 500 : job.tool === 'Bun' ? 10 : job.round + 5,
      sha256: job.tool, cacheSha256: job.tool === 'Wake' ? 'cache' : undefined,
    },
  }))
  const result = firstBuildSummary(samples, config)
  assert.equal(result.wakeMs, 8.5)
  assert.equal(result.bunMs, 10)
  assert.equal(result.wins, 4)
  assert.deepEqual(result.ratios, [0.6, 0.7, 0.8, 0.9, 1, 1.1])
  assert.throws(() => firstBuildSummary(samples.slice(1), config), /missing/)
  samples.at(-1).cold.cacheSha256 = 'stale'
  assert.throws(() => firstBuildSummary(samples, config), /cache changed/)
  samples.at(-1).cold.cacheSha256 = 'cache'
  samples.at(-1).cold.sha256 = 'changed'
  assert.throws(() => firstBuildSummary(samples, config), /output or cache changed/)
})

test('fresh inputs are byte-for-byte copies and exclude previous products', async t => {
  const { snapshotInputs } = await import('./benchmark.mjs')
  const root = mkdtempSync(join(tmpdir(), 'wake-fresh-'))
  t.after(() => rmSync(root, { recursive: true, force: true }))
  mkdirSync(join(root, 'input/src/a'), { recursive: true })
  const source = "export const value = '甲';\n"
  const module = 'input/src/a/one.js'
  for (const name of ['package.json', 'wake.config.toml', 'input/package.json', 'input/entry.js', module, 'out.js']) {
    writeFileSync(join(root, name), name === module ? source : name)
  }
  const treeHash = createHash('sha256').update('a/one.js\0' + source + '\0').digest('hex')
  const restore = snapshotInputs(root, { files: 1, treeHash })
  writeFileSync(join(root, module), 'tampered')
  assert.throws(() => snapshotInputs(root, { files: 1, treeHash }), /source/)
  for (const output of ['a', 'b']) {
    const dir = join(root, output)
    mkdirSync(dir)
    restore(dir)
    assert.equal(readFileSync(join(dir, module), 'utf8'), source)
    assert.equal(readFileSync(join(dir, 'input/entry.js'), 'utf8'), 'input/entry.js')
    assert.throws(() => readFileSync(join(dir, 'out.js')), /ENOENT/)
    writeFileSync(join(dir, module), 'modified')
    assert.throws(() => restore(dir), /EEXIST/)
  }
})

test('fresh builds require unique source directories and no warmups', () => {
  const config = options(['--suite', 'first', '--fresh'])
  assert.deepEqual(config, { suite: 'first', runs: 6, warmups: 0, resourceRuns: 0, fresh: true })
  assert.throws(() => options(['--suite', 'bundle', '--fresh']), /first/)
  assert.throws(() => options(['--suite', 'first', '--fresh', '--warmups', '1']), /warmup/)
  const samples = schedule(config).map((job, i) => ({
    ...job, cold: { directory: '.work-' + i, ms: 1, sha256: job.tool, cacheSha256: 'cache' },
  }))
  assert.equal(samples.length, 12)
  assert.equal(firstBuildSummary(samples, config).wins, 0)
  delete samples[0].cold.directory
  assert.throws(() => firstBuildSummary(samples, config), /directory/)
  samples[0].cold.directory = samples[1].cold.directory
  assert.throws(() => firstBuildSummary(samples, config), /directory/)
})

test('five first-build groups require twenty wins and a lead in every group', async () => {
  const { firstGoal } = await import('./first-goal.mjs')
  const { source, graph } = JSON.parse(readFileSync(new URL('../../fixtures/2k-modules/expected/project.json', import.meta.url)))
  const config = options(['--suite', 'first'])
  const reports = Array.from({ length: 5 }, (_, i) => ({
    input: { source, graph }, config,
    metadata: {
      date: new Date(100000 * i).toISOString(), platform: 'win32', os: 'test', arch: 'x64',
      cpu: 'test', logicalCpus: 8, ramBytes: 16000000000, node: 'v22', lockSha256: 'test',
      versions: { wakeSha256: 'a'.repeat(64), bunSha256: 'b'.repeat(64) },
    },
    samples: schedule(config).map(job => ({ ...job, cold: {
      ms: job.tool === 'Bun' ? 100 : job.round <= 4 ? 80 + i : 105,
      sha256: job.tool, cacheSha256: job.tool === 'Wake' ? 'cache' : undefined,
    } })),
  }))
  const result = firstGoal(reports)
  assert.equal(result.wins, 20)
  assert.equal(result.met, true)
  assert.equal(result.twentieth, 0.84)
  const archived = JSON.parse(readFileSync(new URL('./archive/50k/expected/project.json', import.meta.url)))
  const previous = reports.map(report => ({ ...report, input: { source: archived.source, graph: archived.graph } }))
  assert.equal(firstGoal(previous).met, true)
  assert.throws(() => firstGoal([previous[0], ...reports.slice(1)]), /different Northstar inputs/)
  const fresh = structuredClone(reports)
  for (const [group, report] of fresh.entries()) {
    report.config = options(['--suite', 'first', '--fresh'])
    report.samples = report.samples.filter(s => !s.warmup)
    for (const [i, s] of report.samples.entries()) s.cold.directory = `.work-${group}-${i}`
  }
  assert.equal(firstGoal(fresh).met, true)
  assert.throws(() => firstGoal([reports[0], ...fresh.slice(1)]))
  fresh[4].samples[0].cold.directory = fresh[0].samples[0].cold.directory
  assert.throws(() => firstGoal(fresh), /directory/)
  assert.throws(() => firstGoal([...reports.slice(0, 4), reports[0]]), /duplicate/)
  const changed = structuredClone(reports)
  changed[2].metadata.versions.wakeSha256 = 'c'.repeat(64)
  assert.throws(() => firstGoal(changed), /wakeSha256/)
  const wake = reports[0].samples.filter(s => s.tool === 'Wake' && !s.warmup)
  wake[0].cold.ms = 100
  assert.equal(firstGoal(reports).met, false)
  for (const report of reports.slice(1)) {
    for (const sample of report.samples.filter(s => s.tool === 'Wake')) sample.cold.ms = 70
  }
  wake[1].cold.ms = 120
  assert.equal(firstGoal(reports).met, false)
})

test('medians exclude warmups and compare only the same suite and phase', () => {
  const samples = []
  for (const job of schedule(options(['--runs', '2']))) {
    const base = job.suite === 'bundle' ? 10 : 100
    const ms = job.warmup ? 9999 : base + job.round
    const cold = job.tool === 'Next.js + Turbopack' ? ms * 2 : ms
    const bytes = { raw: 10, gzip: 5, brotli: 4 }
    samples.push({ ...job, cold: { ms: cold, ...bytes }, edit: { ms: ms / 2, ...bytes } })
  }
  const rows = summarize(samples)
  assert.equal(rows.length, 2 * (standalone.length + frameworks.length))
  for (const tool of standalone) {
    assert.deepEqual(rows.filter(row => row.tool === tool).map(row => [row.phase, row.baseline]),
      [['cold', 'Wake'], ['edit', 'Wake']])
  }
  const get = (tool, phase) => rows.find(row => row.tool === tool && row.phase === phase)
  assert.equal(get('Wake', 'cold').medianMs, 11.5)
  assert.equal(get('Next.js + Turbopack', 'cold').ratio, 2)
  assert.equal(get('Next.js + Turbopack', 'edit').ratio, 1)
  assert.equal(get('Rspack', 'cold').count, 2)
  assert.equal(get('Rspack', 'cold').rawBytes, 10)
  assert.equal(get('Rspack', 'cold').brotliBytes, 4)
  assert.equal(get('Wake', 'cold').peakRssBytes, null)
  assert.throws(() => summarize(samples.filter(s => s.tool !== 'Wake')), /missing samples/)
})

test('docs keep verified rounds and versions separate and reject mismatched reports', () => {
  const config = options(['--runs', '6'])
  const versions = { next: '16.5.1', nextWebpack: '5.98.0', wakeSha256: 'wake-build' }
  for (const { version } of Object.values(bundlers)) versions[version] = '1.2.3'
  const samples = schedule(config).map(job => {
    const cold = { ms: job.warmup ? 999 : job.round, raw: 100, gzip: 50, brotli: 40 }
    return { ...job, cold, edit: { ...cold, ms: cold.ms * 2 } }
  })
  const resourceSamples = schedule({ ...config, warmups: 0, runs: 3 }).map(job => ({
    ...job, cold: { peakRssBytes: 100 + job.round }, edit: { peakRssBytes: 50 + job.round },
  }))
  const input = JSON.parse(readFileSync(new URL('../../fixtures/2k-modules/expected/project.json', import.meta.url)))
  const report = { config, input, metadata: { versions, lockSha256: 'abc' }, samples, resourceSamples }
  assert.equal(input.source.files, 2_000)
  assert.equal(input.graph.reachable, 2_000)
  assert.equal(input.graph.bundlerModules, 2_001)
  assert.equal(input.graph.staticEdges, 5_072)
  const large = JSON.parse(readFileSync(new URL('./archive/50k/expected/project.json', import.meta.url)))
  assert.throws(() => docsData({ ...report, input: large }), /Northstar/)
  assert.throws(() => docsData({ ...report, input: { ...input, graph: { ...input.graph, reachable: 1_999 } } }), /Northstar/)
  assert.throws(() => docsData({ ...report, input: { ...input, source: { ...input.source, treeHash: 'stale' } } }), /Northstar/)
  const { results, frameworks: next } = docsData(report)
  assert.deepEqual(results.map(row => row.name), standalone)
  assert.deepEqual(results[0].cold, [1, 2, 3, 4, 5, 6])
  assert.deepEqual(results[0].edit, [2, 4, 6, 8, 10, 12])
  assert.deepEqual(results[0].peakRssBytes, { cold: [101, 102, 103], edit: [51, 52, 53] })
  assert.equal(results[0].raw, 100)
  assert.deepEqual(next.map(row => row.name), ['webpack', 'Turbopack'])
  assert.equal(next[0].version, versions.next)
  assert.deepEqual(next[0].peakRssBytes, { cold: [101, 102, 103], edit: [51, 52, 53] })
  assert.throws(() => docsData(report, { ...report, metadata: { ...report.metadata, lockSha256: 'xyz' } }))
  assert.throws(() => docsData({ ...report, samples: samples.slice(0, -1) }))

  const timings = { ...report, config: { ...config, resourceRuns: 0 }, resourceSamples: [] }
  const memory = { ...report, samples: [], resourceSamples: resourceSamples.filter(s => s.suite === 'bundle') }
  const nextMemory = { ...report, samples: [], resourceSamples: resourceSamples.filter(s => s.suite === 'next') }
  const split = docsData(timings, timings, memory, nextMemory)
  assert.deepEqual(split, { results, frameworks: next })
  assert.throws(() => docsData(timings, timings, memory), /resource/)
  assert.throws(() => docsData(timings, timings, memory, { ...nextMemory, resourceSamples: nextMemory.resourceSamples.slice(1) }), /schedule/)
  for (const key of ['next', 'nextWebpack']) {
    const metadata = { ...nextMemory.metadata, versions: { ...versions, [key]: 'other' } }
    assert.throws(() => docsData(timings, timings, memory, { ...nextMemory, metadata }), /different next/)
  }
  const single = {
    ...report, config: options(['--suite', 'next', '--runs', '1', '--resource-runs', '0']),
    samples: samples.filter(s => s.suite === 'next' && s.round === 1), resourceSamples: [],
  }
  assert.deepEqual(docsData(report, single, report, nextMemory).frameworks.map(t => t.cold), [[1], [1]])
  assert.throws(() => docsData(report, { ...single, samples: single.samples.slice(0, -1) }, report, nextMemory), /schedule/)
  assert.throws(() => docsData({ ...report, config: { ...config, runs: 1 } }), /6/)
  const otherHeap = { ...report, metadata: { ...report.metadata, nodeOptions: '--max-old-space-size=6144' } }
  assert.throws(() => docsData(timings, otherHeap, memory), /nodeOptions/)
  assert.throws(() => docsData(timings, timings, otherHeap), /nodeOptions/)
  assert.throws(() => docsData(timings), /resource/)
  assert.throws(() => docsData({ ...report, resourceSamples: resourceSamples.slice(1) }), /resource/)
  const metadata = { ...report.metadata, versions: { ...versions, wakeSha256: 'other-build' } }
  assert.throws(() => docsData(timings, timings, { ...memory, metadata }), /wakeSha256/)
  resourceSamples[0].edit.peakRssBytes = 0
  assert.throws(() => docsData(report), /peakRssBytes/)
})

test('resource medians use separate samples and normalize each CPU time by its own wall time', () => {
  const measured = (elapsedMs, userMs, peakRssBytes) => parseResources(
    'build output\n__WAKE_RESOURCES__' + JSON.stringify({
      elapsedMs, userMs, systemMs: 10, peakRssBytes, observations: 4, peakProcesses: 2,
    }) + '\n', 4)
  const jobs = schedule(options(['--suite', 'bundle', '--warmups', '0', '--runs', '1']))
  const timing = { ms: 10, raw: 123, gzip: 75, brotli: 60 }
  const samples = jobs.map(job => ({ ...job, cold: timing, edit: timing }))
  const resources = jobs.flatMap(job => [[100, 190, 80], [400, 390, 100], [150, 40, 20]].map(args => ({
    ...job, cold: measured(...args), edit: measured(50, 15, 99),
  })))
  const rows = summarize(samples, resources)
  const cold = rows.find(row => row.tool === 'Wake' && row.phase === 'cold')
  assert.equal(cold.medianMs, 10)
  assert.equal(cold.count, 1)
  assert.equal(cold.resourceCount, 3)
  assert.equal(cold.peakRssBytes, 80)
  assert.equal(cold.cpuMs, 200)
  assert.equal(cold.avgCores, 1)
  assert.equal(cold.cpuPercent, 25)
  assert.equal(rows.find(row => row.tool === 'Wake' && row.phase === 'edit').cpuPercent, 12.5)
  assert.throws(() => parseResources('missing', 4))
  assert.throws(() => measured(0, 1, 2))
  assert.throws(() => measured(10, 1, 0))
  assert.throws(() => summarize(samples, resources.slice(1)), /resource/)
})

test('the sampler observes a busy child while its parent waits and propagates build failures', () => {
  const worker = `globalThis.data = Buffer.alloc(40 * 1024 * 1024, 1)
    const end = performance.now() + 350
    while (performance.now() < end) Math.sqrt(performance.now())`
  const parent = `require('node:child_process').execFileSync(process.execPath, ['-e', ${JSON.stringify(worker)}])`
  const sample = script => {
    const [command, ...args] = resourceCommand([process.execPath, '-e', script])
    return execFileSync(command, args, { encoding: 'utf8', windowsHide: true, timeout: 15000, stdio: 'pipe' })
  }
  const result = parseResources(sample(parent), 4)
  assert.ok(result.peakProcesses >= 2)
  assert.ok(result.peakRssBytes >= 40 * 1024 * 1024)
  assert.ok(result.cpuMs > 0)
  assert.throws(() => sample('process.exit(7)'), { status: 7 })
})

function temporary(t, root = tmpdir()) {
  const dir = mkdtempSync(join(root, '.work-'))
  t.after(() => rmSync(dir, { recursive: true, force: true }))
  return dir
}

test('a failed build leaves only completed cold/edit pairs for diagnosis', t => {
  const path = join(temporary(t), 'run.partial.jsonl')
  const header = { input: { graph: { reachable: 2_000 } } }
  const record = recordSamples(path, header)
  const pair = { tool: 'Wake', cold: { ms: 123 }, edit: { ms: 45 } }
  record('samples', pair)
  assert.throws(() => recordSamples(path, header), { code: 'EEXIST' })
  assert.deepEqual(readFileSync(path, 'utf8').trim().split('\n').map(line => JSON.parse(line)),
    [header, { kind: 'samples', sample: pair }])
})

test('a concurrent release rebuild cannot replace the measured Wake executable', t => {
  const dir = temporary(t)
  const source = join(dir, 'wake')
  const copy = join(dir, 'snapshot')
  writeFileSync(source, 'version A')
  snapshotWake(source, copy)
  writeFileSync(source, 'version B')
  assert.equal(readFileSync(copy, 'utf8'), 'version A')
  assert.throws(() => snapshotWake(source, copy), { code: 'EEXIST' })
})

test('standalone checks execute the only script and reject stale, extra and mapped output', t => {
  const dir = temporary(t)
  const script = "console.log('northstar=A')"
  writeFileSync(join(dir, 'bundle.js'), script)
  const result = verify('bundle', dir, 'northstar=A\n')
  const plain = verify('bundle', dir, 'northstar=A\n', { compress: false })
  assert.deepEqual(plain, { files: 1, raw: result.raw, sha256: result.sha256 })
  assert.equal(result.raw, Buffer.byteLength(script))
  assert.equal(result.gzip, gzipSync(script, { level: 9 }).length)
  assert.equal(result.brotli, brotliSize(script))
  assert.match(result.sha256, /^[a-f0-9]{64}$/)
  assert.throws(() => verify('bundle', dir, 'northstar=B\n'), /Northstar/)
  for (const name of ['extra.js', 'bundle.js.map']) {
    writeFileSync(join(dir, name), '')
    assert.throws(() => verify('bundle', dir, 'northstar=A\n'))
    rmSync(join(dir, name))
  }
})

test('Rollup and webpack minify through esbuild and keep a runnable browser script', t => {
  // Use the runner's layout. A system temp path containing "!" is invalid in webpack.
  const dir = temporary(t, import.meta.dirname)
  mkdirSync(join(dir, 'input'))
  writeFileSync(join(dir, 'package.json'), JSON.stringify({ browserslist: ['chrome 120'] }))
  writeFileSync(join(dir, 'input/entry.js'), "import { businessValue } from './data.js'; console.log(businessValue)")
  writeFileSync(join(dir, 'input/data.js'), "export const businessValue = 'northstar=A'")
  const { devDependencies } = JSON.parse(readFileSync(new URL('./package.json', import.meta.url)))
  assert.ok(devDependencies['minimizer-webpack-plugin'])
  for (const tool of ['Rollup', 'webpack']) {
    execFileSync(process.execPath, [join(import.meta.dirname, 'bundle.mjs'), tool], { cwd: dir, windowsHide: true })
    const output = join(dir, 'dist')
    verify('bundle', output, 'northstar=A\n')
    assert.doesNotMatch(readFileSync(join(output, 'bundle.js'), 'utf8'), /businessValue/)
    rmSync(output, { recursive: true })
  }
})

test('Next.js verifies the rendered result and counts only static JS, compressed per file', t => {
  const dir = temporary(t)
  const oracle = 'northstar={"version":"A"}\n'
  mkdirSync(join(dir, 'server/pages'), { recursive: true })
  mkdirSync(join(dir, 'static/chunks'), { recursive: true })
  const page = join(dir, 'server/pages/index.html')
  writeFileSync(page, `<main id="northstar">${encodeURIComponent(oracle)}</main>`)
  writeFileSync(join(dir, 'server/other.js'), 'server')
  writeFileSync(join(dir, 'static/chunks/first.js'), 'a')
  writeFileSync(join(dir, 'static/second.js'), 'bc')
  writeFileSync(join(dir, 'static/style.css'), 'css')
  const result = verify('next', dir, oracle)
  assert.equal(result.raw, 3)
  assert.equal(result.files, 2)
  assert.equal(result.gzip, gzipSync('a', { level: 9 }).length + gzipSync('bc', { level: 9 }).length)
  assert.equal(result.brotli, brotliSize('a') + brotliSize('bc'))
  writeFileSync(join(dir, 'static/second.js'), 'cd')
  assert.notEqual(verify('next', dir, oracle).sha256, result.sha256)
  assert.throws(() => verify('next', dir, oracle.replace('A', 'B')), /Northstar/)
  writeFileSync(page, `<script>"${encodeURIComponent(oracle)}"</script>`)
  assert.throws(() => verify('next', dir, oracle), /Northstar/)
})
