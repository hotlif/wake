import assert from 'node:assert/strict'
import { execFileSync } from 'node:child_process'
import { createHash } from 'node:crypto'
import { appendFileSync, constants as fsConstants, copyFileSync, mkdirSync, readdirSync, readFileSync, writeFileSync } from 'node:fs'
import { dirname, join, relative, sep } from 'node:path'
import { parseArgs } from 'node:util'
import { brotliCompressSync, constants, gzipSync } from 'node:zlib'

// Only expect a cache from builds configured to persist one across processes.
export const bundlers = {
  Wake: { version: 'wake', cache: '.wake' },
  esbuild: { version: 'esbuild' },
  Bun: { version: 'bun' },
  Rolldown: { version: 'rolldown' },
  Vite: { version: 'vite' },
  Rspack: { version: '@rspack/core', cache: '.cache' },
  Rsbuild: { version: '@rsbuild/core', cache: '.cache' },
  Parcel: { version: '@parcel/core', cache: '.cache' },
  Rollup: { version: 'rollup' },
  webpack: { version: 'webpack', cache: '.cache' },
}

// The first entry in each suite is its denominator. Never compare across suites.
const suites = {
  bundle: Object.keys(bundlers),
  next: ['Next.js + webpack', 'Next.js + Turbopack'],
}

export function sha256(path) {
  return createHash('sha256').update(readFileSync(path)).digest('hex')
}

export function recordSamples(path, header) {
  writeFileSync(path, JSON.stringify(header) + '\n', { flag: 'wx' })
  return (kind, sample) => appendFileSync(path, JSON.stringify({ kind, sample }) + '\n')
}

export function snapshotWake(source, destination) {
  const expected = sha256(source)
  copyFileSync(source, destination, fsConstants.COPYFILE_EXCL)
  assert.equal(sha256(destination), expected, 'Wake changed while copying the release binary')
}

// Read the verified tree only once. Restoring bytes into a fresh directory
// must not open any of the new modules for reading before the measured CLI.
export function snapshotInputs(root, expected) {
  const src = join(root, 'input/src')
  const names = readdirSync(src, { recursive: true, withFileTypes: true })
    .filter(file => !file.isDirectory())
    .map(file => {
      assert.ok(file.isFile() && file.name.endsWith('.js'), 'unexpected source file')
      return relative(src, join(file.parentPath, file.name)).split(sep).join('/')
    }).sort()
  assert.equal(names.length, expected.files, 'unexpected source file count')
  const entries = ['package.json', 'wake.config.toml', 'input/package.json', 'input/entry.js']
    .map(name => [name, readFileSync(join(root, name))])
  const hash = createHash('sha256')
  for (const name of names) {
    const data = readFileSync(join(src, name))
    hash.update(name).update('\0').update(data).update('\0')
    entries.push(['input/src/' + name, data])
  }
  assert.equal(hash.digest('hex'), expected.treeHash, 'source tree changed before snapshot')
  const parents = new Set(entries.map(([name]) => dirname(name)))
  return dir => {
    for (const parent of parents) mkdirSync(join(dir, parent), { recursive: true })
    for (const [name, bytes] of entries) writeFileSync(join(dir, name), bytes, { flag: 'wx' })
  }
}

export function options(args) {
  const { values } = parseArgs({
    args,
    options: {
      suite: { type: 'string', default: 'all' },
      runs: { type: 'string' },
      warmups: { type: 'string' },
      fresh: { type: 'boolean' },
      'resource-runs': { type: 'string' },
    },
  })
  assert.ok(['all', 'first', ...Object.keys(suites)].includes(values.suite), '--suite must be bundle, next, first or all')
  if (values.fresh) assert.equal(values.suite, 'first', '--fresh requires --suite first')
  values.warmups ??= values.fresh ? '0' : '1'
  values.runs ??= values.suite === 'first' ? '6' : '5'
  for (const key of ['runs', 'warmups', 'resource-runs']) {
    if (values[key] === undefined) continue
    assert.match(values[key], /^\d+$/, '--' + key + ' must be a non-negative integer')
    values[key] = Number(values[key])
    assert.ok(Number.isSafeInteger(values[key]), '--' + key + ' is too large')
  }
  assert.ok(values.runs > 0, '--runs must be positive')
  const { suite, runs, warmups } = values
  if (suite === 'first') {
    assert.ok(!values['resource-runs'], 'use --suite bundle for separate resource measurements')
    if (values.fresh) {
      assert.equal(warmups, 0, 'fresh directories cannot have warmups')
      return { suite, runs, warmups, resourceRuns: 0, fresh: true }
    }
    return { suite, runs, warmups, resourceRuns: 0 }
  }
  return { suite, runs, warmups, resourceRuns: values['resource-runs'] ?? Math.min(3, runs) }
}

export function resourceCommand(command) {
  const python = process.env.WAKE_BENCH_PYTHON || (process.platform === 'win32' ? 'python' : 'python3')
  return [python, '-I', join(import.meta.dirname, 'resources.py'), ...command]
}

export function parseResources(stdout, logicalCpus) {
  const match = stdout.trimEnd().match(/(?:^|\n)__WAKE_RESOURCES__(\{[^\r\n]+\})$/)
  assert.ok(match, 'missing resource measurements')
  const data = JSON.parse(match[1])
  for (const key of ['userMs', 'systemMs', 'elapsedMs', 'peakRssBytes', 'observations', 'peakProcesses']) {
    assert.ok(Number.isFinite(data[key]) && data[key] >= 0, 'invalid resource metric ' + key)
  }
  assert.ok(data.elapsedMs && data.peakRssBytes && data.observations && data.peakProcesses && logicalCpus,
    'empty resource sample')
  const cpuMs = data.userMs + data.systemMs
  const avgCores = cpuMs / data.elapsedMs
  return { ...data, cpuMs, avgCores, cpuPercent: avgCores * 100 / logicalCpus }
}

export function schedule({ suite, warmups, runs }) {
  const jobs = []
  for (let i = -warmups; i < runs; i++) {
    if (suite === 'first') {
      // Reverse three of six pairs. Keep this dedicated comparison out of "all".
      const order = i >= 0 && [0, 3, 5].includes(i % 6) ? ['Bun', 'Wake'] : ['Wake', 'Bun']
      for (const tool of order) {
        jobs.push({ suite: 'bundle', tool, warmup: i < 0, round: i < 0 ? i + warmups + 1 : i + 1 })
      }
      continue
    }
    for (const [name, tools] of Object.entries(suites)) {
      if (suite !== 'all' && suite !== name) continue
      const offset = Math.max(i, 0) % tools.length
      for (const tool of [...tools.slice(offset), ...tools.slice(0, offset)]) {
        jobs.push({ suite: name, tool, warmup: i < 0, round: i < 0 ? i + warmups + 1 : i + 1 })
      }
    }
  }
  return jobs
}

function median(values) {
  const sorted = values.toSorted((a, b) => a - b)
  const i = Math.floor(sorted.length / 2)
  return sorted.length % 2 ? sorted[i] : (sorted[i - 1] + sorted[i]) / 2
}

export function firstBuildSummary(samples, config, directories = new Set()) {
  assert.equal(config.suite, 'first')
  const jobs = schedule(config)
  assert.equal(samples.length, jobs.length, 'missing first-build samples')
  const times = { Wake: [], Bun: [] }
  const hashes = new Map()
  for (const [index, { cold, ...job }] of samples.entries()) {
    assert.deepEqual(job, jobs[index], 'unexpected first-build order')
    if (config.fresh) {
      assert.match(cold.directory ?? '', /^\.work-[a-zA-Z0-9-]+$/, 'missing or invalid fresh directory')
      assert.ok(!directories.has(cold.directory), 'reused source directory')
      directories.add(cold.directory)
    } else {
      assert.equal(cold.directory, undefined, 'unexpected fresh directory in a warm-source sample')
    }
    assert.ok(Number.isFinite(cold.ms) && cold.ms > 0)
    assert.ok(cold.sha256 && (job.tool !== 'Wake' || cold.cacheSha256))
    const digest = [cold.sha256, cold.cacheSha256]
    if (!hashes.has(job.tool)) hashes.set(job.tool, digest)
    assert.deepEqual(digest, hashes.get(job.tool), job.tool + ' output or cache changed between builds')
    if (!job.warmup) times[job.tool].push(cold.ms)
  }
  const ratios = times.Wake.map((ms, i) => ms / times.Bun[i])
  const wakeMs = median(times.Wake)
  const bunMs = median(times.Bun)
  return { wakeMs, bunMs, ratio: wakeMs / bunMs, wins: ratios.filter(r => r < 1).length, ratios }
}

export function summarize(samples, resourceSamples = []) {
  const rows = []
  const toolCount = new Set(samples.map(s => s.tool)).size
  for (const [suite, tools] of Object.entries(suites)) {
    const measured = samples.filter(s => s.suite === suite && !s.warmup)
    if (!measured.length) continue
    for (const phase of ['cold', 'edit']) {
      let baseline
      for (const tool of tools) {
        const group = measured.filter(s => s.tool === tool).map(s => s[phase])
        assert.ok(group.length, 'missing samples for ' + tool)
        const medianMs = median(group.map(s => s.ms))
        baseline ??= medianMs
        const resources = resourceSamples.filter(s => s.tool === tool).map(s => s[phase])
        const resourceCount = resources.length
        assert.equal(resourceCount * toolCount, resourceSamples.length, 'incomplete resource samples for ' + tool)
        const metric = key => resourceCount ? median(resources.map(s => s[key])) : null
        rows.push({
          suite, phase, tool, count: group.length, medianMs, baseline: tools[0], ratio: medianMs / baseline,
          resourceCount, peakRssBytes: metric('peakRssBytes'), cpuMs: metric('cpuMs'),
          avgCores: metric('avgCores'), cpuPercent: metric('cpuPercent'),
          rawBytes: median(group.map(s => s.raw)),
          gzipBytes: median(group.map(s => s.gzip)),
          brotliBytes: median(group.map(s => s.brotli)),
        })
      }
    }
  }
  return rows
}

// The same content often recurs in both phases and in every round.
const compressed = new Map()

export function verify(suite, dir, oracle, { compress = true } = {}) {
  const standalone = suite === 'bundle'
  const root = standalone ? dir : join(dir, 'static')
  const files = readdirSync(root, { recursive: true, withFileTypes: true })
    .filter(file => file.isFile()).map(file => join(file.parentPath, file.name))
  const scripts = files.filter(file => /\.[cm]?js$/.test(file)).sort()
  if (standalone) {
    assert.equal(scripts.length, 1, 'expected one JavaScript bundle')
    assert.ok(!files.some(file => file.endsWith('.map')), 'unexpected source map')
    const stdout = execFileSync(process.execPath, [scripts[0]], {
      cwd: dir, encoding: 'utf8', timeout: 30_000, windowsHide: true,
    })
    assert.equal(stdout, oracle, 'Northstar bundle output differs from source')
  } else {
    assert.ok(scripts.length, 'missing Next.js static JavaScript')
    const html = readFileSync(join(dir, 'server/pages/index.html'), 'utf8')
    const match = html.match(/<main id="northstar">([^<]+)<\/main>/)
    assert.equal(match?.[1], encodeURIComponent(oracle), 'Northstar rendered page differs from source')
  }
  let raw = 0
  let gzip = 0
  let brotli = 0
  const inventory = createHash('sha256')
  for (const file of scripts) {
    const bytes = readFileSync(file)
    inventory.update(relative(root, file).split(sep).join('/') + '\0')
    const digest = createHash('sha256').update(bytes).digest()
    inventory.update(digest)
    raw += bytes.length
    if (!compress) continue
    const key = digest.toString('hex')
    if (!compressed.has(key)) {
      compressed.set(key, {
        gzip: gzipSync(bytes, { level: 9 }).length,
        brotli: brotliCompressSync(bytes, { params: { [constants.BROTLI_PARAM_QUALITY]: 11 } }).length,
      })
    }
    gzip += compressed.get(key).gzip
    brotli += compressed.get(key).brotli
  }
  return { files: scripts.length, raw, ...(compress && { gzip, brotli }), sha256: inventory.digest('hex') }
}
