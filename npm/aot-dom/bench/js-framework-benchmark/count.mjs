import { execFileSync } from 'node:child_process'
import { createHash } from 'node:crypto'
import { mkdtempSync, readFileSync, writeFileSync } from 'node:fs'
import { createRequire } from 'node:module'
import { dirname, join, resolve } from 'node:path'
import { pathToFileURL } from 'node:url'
import { checkSnapshotWork, installDOMCounter } from './counter.mjs'
import { productionScript } from './bundle.mjs'

const [checkout, wakePath, summaryPath, beforeMap] = process.argv.slice(2)
if (!checkout || !wakePath || !summaryPath) {
  throw new Error('Usage: node count.mjs <upstream-checkout> <wake-executable> <measurement-summary.json> [baseline-mapped-js]')
}
const upstream = resolve(checkout)
const measurementDir = dirname(resolve(summaryPath))
const measured = JSON.parse(readFileSync(summaryPath, 'utf8'))
const worker = join(upstream, 'webdriver-ts/dist')
const frameworksDir = join(upstream, 'frameworks/keyed')
const output = mkdtempSync(join(measurementDir, 'counts-'))
const fileImport = path => import(pathToFileURL(path).href)
const hash = bytes => createHash('sha256').update(bytes).digest('hex')

function requireFrom(directory) {
  return createRequire(join(directory, 'package.json'))
}

if (execFileSync('git', ['rev-parse', 'HEAD'], { cwd: upstream, encoding: 'utf8' }).trim() !== measured.upstream) {
  throw new Error('Upstream checkout differs from the measured runner')
}
for (const build of measured.builds) {
  const deployed = readFileSync(productionScript(frameworksDir, build.framework))
  if (hash(deployed) !== build.bundleSha256) throw new Error('Measured bundle changed for ' + build.framework)
}

// Generate an offline map for the original app without replacing either deployed bundle.
const mapped = join(output, 'aot-dom.js')
execFileSync(resolve(wakePath), [
  'bundle', join(measurementDir, 'app.tsx'), '--outfile', mapped,
  '--platform', 'browser', '--format', 'iife', '--minify', '--sourcemap',
], { cwd: measurementDir, stdio: 'inherit' })
const trace = requireFrom(join(frameworksDir, 'react-hooks'))('@jridgewell/trace-mapping')
const trackedFunctions = {
  'scope.mjs': ['scope', 'release', 'refresh', 'observe'],
  'reactivity.mjs': ['createSignal', 'createEffect', 'evaluate', 'track', 'unlink', 'publish'],
  'dom.mjs': ['anchor', 'reconcile', 'moveBefore', 'dynamic'],
}
// Fixed-shape production builds tree-shake the generic JSX helpers.
const generic = ['attributes', 'propsFor', 'rowSources', 'createFactory']
const fixed = ['jsxRows', 'fixedRow', 'jsxTemplate']
const snapshots = ['bindSnapshot', 'refreshSnapshot', 'releaseRow', 'releaseSnapshots']
const functionName = (file, name) => file.replace('.mjs', '') + '.' + name
const counterName = '__wakeJsfbRuntimeCounts'

function instrument(path, framework) {
  const mappedCode = readFileSync(path, 'utf8')
  const trailer = mappedCode.lastIndexOf('//# sourceMappingURL=')
  if (trailer < 0) throw new Error('Missing source map reference for ' + framework)
  const code = mappedCode.slice(0, trailer)
  if (hash(code) !== measured.builds.find(build => build.framework === framework)?.bundleSha256) {
    throw new Error('Diagnostic source map does not match the measured bundle for ' + framework)
  }
  const map = new trace.TraceMap(JSON.parse(readFileSync(path + '.map', 'utf8')))
  const namesByLocation = new Map()
  for (const [file, names] of Object.entries(trackedFunctions)) {
    const index = map.sources.findIndex(path => path?.endsWith('/npm/aot-dom/dist/' + file))
    if (index < 0) throw new Error('Source map has no runtime source for ' + file)
    const lines = map.sourcesContent[index].split('\n')
    const optional = [...generic, ...fixed, ...snapshots, 'writeCellText', 'moveRecords', 'swapRecords']
    for (const name of file === 'dom.mjs' ? [...names, ...optional] : names) {
      const line = lines.findIndex(text => new RegExp('^(export )?function ' + name + '\\(').test(text))
      if (line < 0 && !names.includes(name)) continue
      if (line < 0) throw new Error('Missing runtime function ' + functionName(file, name))
      namesByLocation.set(file + ':' + (line + 1), functionName(file, name))
    }
  }
  const lines = [0, ...Array.from(code.matchAll(/\n/g), match => match.index + 1)]
  const namesByOffset = new Map()
  let line = 0
  for (const declaration of code.matchAll(/\bfunction\s+\w+\(/g)) {
    while (lines[line + 1] <= declaration.index) line++
    const location = trace.originalPositionFor(map, { line: line + 1, column: declaration.index - lines[line] })
    const file = location.source?.split('/').at(-1)
    const name = namesByLocation.get(file + ':' + location.line)
    if (name) namesByOffset.set(declaration.index, name)
  }
  const targets = [...namesByOffset.values()]
  const required = Object.entries(trackedFunctions).flatMap(([file, names]) => names.map(name => functionName(file, name)))
  const complete = names => names.every(name => targets.includes('dom.' + name))
  if (new Set(targets).size !== targets.length || !required.every(name => targets.includes(name))
    || !(complete(generic) || complete(fixed))
    || (targets.includes('dom.bindSnapshot') && !complete(snapshots))
    || (targets.includes('dom.moveRecords') && !targets.includes('dom.swapRecords'))) {
    throw new Error('Could not identify a unique generated declaration for every runtime counter in ' + framework)
  }
  if (code.includes(counterName)) throw new Error('Diagnostic global collides with the measured app')
  let instrumented = code
  for (const [offset, name] of [...namesByOffset].reverse()) {
    const header = /^function\s+\w+\([^{}]*\)\s*\{/.exec(code.slice(offset, offset + 180))
    if (!header) throw new Error('Cannot locate the body of ' + name)
    const body = offset + header[0].length
    const counter = 'globalThis.' + counterName
    const probe = 'if(' + counter + ')' + counter + '[' + JSON.stringify(name) + ']++;'
    instrumented = instrumented.slice(0, body) + probe + instrumented.slice(body)
  }
  return { code: instrumented, targets }
}
const instruments = new Map([['aot-dom', instrument(mapped, 'aot-dom')]])
if (beforeMap) instruments.set('aot-dom-before', instrument(resolve(beforeMap), 'aot-dom-before'))

const serverDir = join(upstream, 'server')
// The upstream server resolves its static roots relative to its own working directory.
process.chdir(serverDir)
const { tsImport } = await fileImport(requireFrom(serverDir).resolve('tsx/esm/api'))
const { buildServer } = await tsImport(pathToFileURL(join(serverDir, 'app.ts')).href, import.meta.url)
const { initializeFrameworks } = await fileImport(join(worker, 'common.js'))
const { startBrowser } = await fileImport(join(worker, 'puppeteerAccess.js'))
const { benchmarks } = await fileImport(join(worker, 'benchmarksPuppeteer.js'))
const server = buildServer()
let browser
try {
  const url = new URL(await server.listen({ host: '127.0.0.1', port: 0 }))
  const options = {
    chromeBinaryPath: measured.chrome.executable,
    headless: measured.chrome.headless,
    host: url.hostname,
    port: Number(url.port),
  }
  const frameworks = await initializeFrameworks(options, directory => measured.builds
    .some(build => directory === 'keyed/' + build.framework))
  if (frameworks.length !== measured.builds.length) throw new Error('Missing measured keyed framework')
  browser = await startBrowser(options)
  const version = await browser.version()
  if (version !== measured.chrome.version) throw new Error('Chrome version differs from the measurement')
  const results = []
  for (const test of measured.cases) {
    const benchmark = benchmarks.find(entry => entry.benchmarkInfo.id === test.id)
    if (!benchmark) throw new Error('Missing upstream CPU case ' + test.id)
    for (const framework of frameworks) {
      const page = await browser.newPage()
      try {
        const instrumented = instruments.get(framework.name)
        if (instrumented) {
          const bundleUrl = new URL(framework.uri + '/dist/main.js', url).href
          await page.setRequestInterception(true)
          page.on('request', request => request.url() === bundleUrl
            ? request.respond({ contentType: 'application/javascript', body: instrumented.code })
            : request.continue())
        }
        await page.goto(new URL(framework.uri + '/index.html', url).href, { waitUntil: 'networkidle0' })
        await benchmark.init(page, framework)
        if (test.throttle > 1) await page.emulateCPUThrottling(test.throttle)
        const mount = await page.$('body')
        await page.evaluate(installDOMCounter, mount)
        if (instrumented) {
          await page.evaluate((key, names) => {
            globalThis[key] = Object.fromEntries(names.map(name => [name, 0]))
          }, counterName, instrumented.targets)
        }
        await benchmark.run(page, framework)
        const dom = await page.evaluate(() => new Promise(resolve => requestAnimationFrame(() => {
          resolve(document.body[Symbol.for('wake.js-framework-benchmark.counter')]())
        })))
        const runtime = instrumented && await page.evaluate(key => {
          const counts = globalThis[key]
          delete globalThis[key]
          return counts
        }, counterName)
        results.push({ case: test.id, framework: framework.name, dom, ...(runtime && { runtime }) })
        console.log(test.id, framework.name, dom.rows, dom.connected)
      } finally {
        await page.close()
      }
    }
  }
  const report = { upstream: measured.upstream, chrome: version, builds: measured.builds, results }
  const path = join(output, 'counts.json')
  writeFileSync(path, JSON.stringify(report, null, 2) + '\n')
  console.log('Count report:', path)
  // Retain the raw counts even if a regression trips a work budget.
  for (const result of results) {
    if (result.framework !== 'aot-dom') continue
    const { dom, runtime } = result
    if ('dom.bindSnapshot' in runtime) checkSnapshotWork(result)
    else if (result.case === '01_run1k' && (!runtime['dom.reconcile']
      || runtime['scope.scope'] < dom.connected.rowsInserted
      || dom.connected.rowsInserted !== dom.mutations.addedRows || !dom.connected.rowsInserted)
      || result.case === '09_clear1k_x8' && (!runtime['reactivity.unlink']
        || runtime['scope.release'] < dom.connected.rowsRemoved
        || dom.connected.rowsRemoved !== dom.mutations.removedRows || !dom.connected.rowsRemoved)) {
      throw new Error('Runtime counts disagreed with the DOM sanity checks ' + JSON.stringify(result))
    }
  }
} finally {
  try {
    await browser?.close()
  } finally {
    await server.close()
  }
}
