import { execFileSync, spawn } from 'node:child_process'
import { createHash } from 'node:crypto'
import { once } from 'node:events'
import { closeSync, copyFileSync, mkdirSync, mkdtempSync, openSync, readFileSync, statSync, writeFileSync } from 'node:fs'
import { createServer } from 'node:net'
import { cpus, platform, release, totalmem } from 'node:os'
import { join, resolve } from 'node:path'
import { setTimeout as delay } from 'node:timers/promises'
import { fileURLToPath, pathToFileURL } from 'node:url'
import { parseArgs } from 'node:util'
import { comparisonEntries, productionScript } from './bundle.mjs'
import { runInterleaved } from './interleave.mjs'

const revision = 'e18468299ade0fee7724ca2bc807faf7a191084e'
const root = fileURLToPath(new URL('../../../../', import.meta.url))
const { positionals, values: options } = parseArgs({
  allowPositionals: true,
  options: {
    before: { type: 'string' }, case: { type: 'string', multiple: true },
    react: { type: 'boolean' }, frameworks: { type: 'boolean' }, interleave: { type: 'string' },
  },
})
const [upstreamArg, wakeArg, chromeArg, requested = '20'] = positionals
const smoke = requested === 'smoke'
const count = smoke ? 1 : Number(requested)
if (!upstreamArg || !wakeArg || !chromeArg || !Number.isSafeInteger(count) || count < 1) {
  throw new Error('Usage: node run.mjs <upstream> <wake> <chrome> [count|smoke] [--before <bundle>] [--react] [--frameworks] [--case <id> ...] [--interleave <batch-size>]')
}
const batchSize = options.interleave === undefined ? undefined : Number(options.interleave)
if (batchSize !== undefined && (smoke || !Number.isSafeInteger(batchSize) || batchSize < 1 || batchSize >= count)) {
  throw new Error('An interleaved batch size must be positive and smaller than the sample count')
}
const upstream = resolve(upstreamArg)
const wake = resolve(wakeArg)
const chrome = resolve(chromeArg)
const webdriver = join(upstream, 'webdriver-ts')
const serverDir = join(upstream, 'server')
const react = join(upstream, 'frameworks/keyed/react-hooks')
const aot = join(upstream, 'frameworks/keyed/aot-dom')
const before = options.before && resolve(options.before)
const reference = before ? 'aot-dom-before' : 'react-hooks'
const includeReact = !before || options.react || options.frameworks
const platforms = options.frameworks
  ? Object.keys(comparisonEntries).map(name => 'keyed/' + name)
  : ['keyed/aot-dom', ...(includeReact ? ['keyed/react-hooks'] : [])]
if (before) platforms.splice(1, 0, 'keyed/' + reference)
const scratch = join(root, '.tmp/aot-dom-js-framework-benchmark')
mkdirSync(scratch, { recursive: true })
const output = mkdtempSync(join(scratch, smoke ? 'smoke-' : 'run-'))
console.log('Benchmark artifacts:', output)

const json = path => JSON.parse(readFileSync(path, 'utf8'))
const save = (path, data) => writeFileSync(path, JSON.stringify(data, null, 2) + '\n')
const gitHead = cwd => execFileSync('git', ['rev-parse', 'HEAD'], { cwd, encoding: 'utf8' }).trim()
const hash = file => createHash('sha256').update(readFileSync(file)).digest('hex')

if (gitHead(upstream) !== revision) throw new Error('Check out upstream tag chrome158 at ' + revision)
const runtime = json(join(root, 'npm/aot-dom/package.json'))
const entry = join(output, 'app.tsx')

function launch(command, args, { cwd, env = process.env, log }) {
  const file = openSync(log, 'w')
  try {
    return spawn(command, args, { cwd, env, stdio: ['ignore', file, file], windowsHide: true })
  } finally {
    closeSync(file)
  }
}

async function run(command, args, { cwd, env, name }) {
  const log = join(output, name + '.log')
  console.log(name)
  const child = launch(command, args, { cwd, env, log })
  const [code, signal] = await once(child, 'exit')
  if (code !== 0) throw new Error(name + ' failed (' + (signal ?? code) + '). See ' + log)
  return log
}

async function localPort() {
  const listener = createServer()
  listener.listen(0, 'localhost')
  await once(listener, 'listening')
  const { port } = listener.address()
  listener.close()
  await once(listener, 'close')
  return port
}

async function frameworksAt(port, server) {
  for (let attempt = 0; attempt < 80 && server.exitCode === null; attempt++) {
    try {
      const response = await fetch('http://localhost:' + port + '/ls')
      if (response.ok) {
        const list = await response.json()
        return list.filter(item => platforms.includes(item.type + '/' + item.directory))
      }
    } catch {}
    await delay(125)
  }
  throw new Error('Upstream server did not return its framework list. See ' + join(output, 'server.log'))
}

function stats(samples, upstreamMedian) {
  const sorted = [...samples].sort((a, b) => a - b)
  return {
    count: sorted.length,
    median: upstreamMedian,
    p95: sorted[Math.ceil(sorted.length * 0.95) - 1],
  }
}

function stageAot(directory, name) {
  mkdirSync(join(directory, 'dist'), { recursive: true })
  const metadata = { name: 'js-framework-benchmark-' + name, version: runtime.version, private: true }
  save(join(directory, 'package.json'), {
    ...metadata,
    'js-framework-benchmark': { frameworkVersion: runtime.version, language: 'TypeScript' },
  })
  save(join(directory, 'package-lock.json'), {
    name: metadata.name,
    version: metadata.version,
    lockfileVersion: 3,
    packages: { '': metadata },
  })
  writeFileSync(join(directory, 'index.html'), readFileSync(join(react, 'index.html'), 'utf8')
    .replace('<title>React Hooks</title>', '<title>AOT DOM</title>'))
}

copyFileSync(new URL('./app.tsx', import.meta.url), entry)
save(join(output, 'package.json'), {
  private: true,
  type: 'module',
  dependencies: { [runtime.name]: runtime.version },
})
mkdirSync(join(upstream, 'frameworks/non-keyed'), { recursive: true })
stageAot(aot, 'aot-dom')
const aotBundle = join(aot, 'dist/main.js')
const referenceDir = join(upstream, 'frameworks/keyed', reference)
const referenceBundle = join(referenceDir, 'dist/main.js')
if (before) {
  stageAot(referenceDir, reference)
  copyFileSync(before, referenceBundle)
}
await run(wake, ['bundle', entry, '--outfile', aotBundle, '--platform', 'browser', '--format', 'iife', '--minify'], {
  cwd: output, name: 'build-aot-dom',
})
if (includeReact) {
  await run(process.execPath, ['node_modules/webpack/bin/webpack.js'], { cwd: react, name: 'build-react-hooks' })
}
await run(process.execPath, ['node_modules/typescript/lib/tsc.js'], { cwd: webdriver, name: 'build-runner' })

const { cpuBenchmarkInfosArray: upstreamCases, slowDownFactor } = await import(
  pathToFileURL(join(webdriver, 'dist/benchmarksCommon.js')).href
)
if (upstreamCases.length !== 9) throw new Error('Expected nine upstream CPU benchmarks')
const cases = options.case ? upstreamCases.filter(item => options.case.includes(item.id)) : upstreamCases
if (options.case && cases.length !== options.case.length) throw new Error('Unknown or repeated upstream CPU case')
const { startBrowser } = await import(pathToFileURL(join(webdriver, 'dist/puppeteerAccess.js')).href)
const browser = await startBrowser({ chromeBinaryPath: chrome, headless: true })
let chromeVersion
try {
  chromeVersion = await browser.version()
} finally {
  await browser.close()
}
const port = await localPort()
const env = { ...process.env, PORT: String(port), HOST: 'localhost', LANG: 'en_US.UTF-8' }
const server = launch(process.execPath, ['--import', 'tsx', 'index.ts'], {
  cwd: serverDir, env, log: join(output, 'server.log'),
})
try {
  const selected = await frameworksAt(port, server)
  if (selected.length !== platforms.length || selected.some(item => !item.frameworkVersionString)) {
    throw new Error('The upstream server must recognize all selected keyed entries')
  }
  const builds = selected.map(item => ({
    framework: item.directory, id: item.frameworkVersionString,
    bundleSha256: hash(productionScript(join(upstream, 'frameworks/keyed'), item.directory)),
  }))
  const flags = ['--framework', ...platforms, '--chromeBinary', chrome, '--headless']
  const keyedLog = await run(process.execPath, ['dist/isKeyed.js', ...flags], { cwd: webdriver, env, name: 'keyed' })
  const verdicts = readFileSync(keyedLog, 'utf8')
  for (const item of selected) {
    if (!verdicts.includes(item.frameworkVersionString + " is keyed for 'run benchmark'")) {
      throw new Error('Missing upstream keyed verdict for ' + item.directory)
    }
  }
  const started = new Date()
  let resultsDirectory = join(webdriver, 'results')
  if (batchSize) {
    const order = before && options.react && !options.frameworks
      ? ['keyed/aot-dom', 'keyed/react-hooks', 'keyed/aot-dom-before'] : platforms
    resultsDirectory = await runInterleaved({
      webdriver, output, port, env, chrome, cases, platforms: order, count, batchSize,
    })
  } else {
    await run(process.execPath, [
      'dist/benchmarkRunner.js', ...flags, '--type', 'keyed',
      '--benchmark', ...cases.map(item => item.id),
      ...(smoke ? ['--smoketest'] : ['--count', String(count)]),
    ], { cwd: webdriver, env, name: 'cpu' })
  }
  if (!smoke) {
    const raw = join(output, 'raw')
    mkdirSync(raw)
    const results = []
    for (const benchmark of cases) {
      for (const framework of selected) {
        const file = framework.frameworkVersionString + '_' + benchmark.id + '.json'
        const source = join(resultsDirectory, file)
        if (statSync(source).mtimeMs < started.getTime()) throw new Error('Stale upstream result ' + file)
        const result = json(source)
        const expected = count + benchmark.additionalNumberOfRuns
        const metrics = {}
        if (result.type !== 'cpu' || !result.keyed || result.benchmark !== benchmark.id
          || result.framework !== framework.frameworkVersionString) {
          throw new Error('Unexpected upstream result ' + file)
        }
        for (const metric of ['total', 'script', 'paint']) {
          const { values, median } = result.values[metric]
          if (values.length !== expected || !values.every(Number.isFinite) || !Number.isFinite(median)) {
            throw new Error('Incomplete samples for ' + file + ' (' + metric + ')')
          }
          metrics[metric] = stats(values, median)
        }
        copyFileSync(source, join(raw, file))
        results.push({ framework: framework.directory, case: benchmark.id, metrics, raw: 'raw/' + file })
      }
    }
    save(join(output, 'summary.json'), {
      upstream: revision,
      wake: { revision: gitHead(root), cliSha256: hash(wake) },
      builds,
      machine: { os: platform(), release: release(), cpu: cpus()[0]?.model, cores: cpus().length, ramBytes: totalmem() },
      node: process.version,
      chrome: { version: chromeVersion, executable: chrome, headless: true },
      started: started.toISOString(),
      ...(batchSize && { interleave: { batchSize, raw: 'blocks.json' } }),
      cases: cases.map(item => ({
        id: item.id, label: item.label, warmups: item.warmupCount,
        throttle: slowDownFactor(item.id, true) ?? 1,
      })),
      results,
    })
  }
} finally {
  if (server.exitCode === null) {
    const stopped = once(server, 'exit')
    server.kill()
    await stopped
  }
}
