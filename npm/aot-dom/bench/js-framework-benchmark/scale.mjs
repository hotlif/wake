import assert from 'node:assert/strict'
import { execFileSync } from 'node:child_process'
import { createHash } from 'node:crypto'
import { mkdtempSync, readFileSync, writeFileSync } from 'node:fs'
import { createRequire } from 'node:module'
import { dirname, join, resolve } from 'node:path'
import { setTimeout as wait } from 'node:timers/promises'
import { pathToFileURL } from 'node:url'
import { comparisonEntries, productionScript } from './bundle.mjs'
import { checkRows, scaleActions, scaleSchedule, scaleTables } from './scale-cases.mjs'

const [checkout, summary] = process.argv.slice(2)
if (!summary) throw new Error('Usage: node scale.mjs <upstream-checkout> <run-directory>/summary.json')
const upstream = resolve(checkout)
const measured = JSON.parse(readFileSync(summary, 'utf8'))
const output = mkdtempSync(join(dirname(resolve(summary)), 'scale-'))
console.log('Scale artifacts:', output)
const names = Object.keys(comparisonEntries)
const hash = path => createHash('sha256').update(readFileSync(path)).digest('hex')
assert.equal(execFileSync('git', ['rev-parse', 'HEAD'], { cwd: upstream, encoding: 'utf8' }).trim(), measured.upstream)
assert.deepEqual(measured.builds.map(build => build.framework).sort(), [...names].sort())
for (const build of measured.builds) {
  assert.equal(hash(productionScript(join(upstream, 'frameworks/keyed'), build.framework)), build.bundleSha256)
}

const actions = scaleActions.map(([name, id]) => ({ name, throttle: measured.cases.find(item => item.id === id).throttle }))
const load = name => import(pathToFileURL(join(upstream, 'webdriver-ts/dist', name + '.js')).href)
const { config, initializeFrameworks } = await load('common')
const { startBrowser, clickElement, checkElementContainsText, checkElementNotExists } = await load('puppeteerAccess')
const { computeResultsCPU, computeResultsJS, computeResultsPaint } = await load('timeline')

// Wait for the same visible changes as the upstream single-operation tests.
async function perform(page, name, size, offset) {
  const create = size === 1000 ? 'run' : 'runlots'
  const button = { create, replace: create, update: 'update', swap: 'swaprows', clear: 'clear' }[name]
  await clickElement(page, 'pierce/#' + button)
  const row = i => 'pierce/tbody>tr:nth-of-type(' + i + ')'
  if (name === 'clear') return checkElementNotExists(page, row(1))
  if (name === 'update') return checkElementContainsText(page, row(size - 9) + '>td:nth-of-type(2)>a', ' !!!')
  if (name === 'swap') {
    await checkElementContainsText(page, row(999) + '>td:first-child', String(offset + 2))
    return checkElementContainsText(page, row(2) + '>td:first-child', String(offset + 999))
  }
  await checkElementContainsText(page, row(size) + '>td:first-child', String(offset + size))
}

async function warmup(page, size) {
  const rows = await page.evaluateHandle(() => document.querySelector('tbody').rows)
  let previous
  for (const { name } of actions) {
    const offset = name === 'create' ? 0 : size
    await perform(page, name, size, offset)
    const next = await page.evaluateHandle(checkRows, rows, name, size, offset, previous)
    await previous?.dispose()
    previous = next
  }
  await previous.dispose()
  await rows.dispose()
}

async function measure(page, framework, trial, action) {
  const { size, round } = trial
  const { name, throttle } = action
  const trace = [round, framework.name, size, name].join('-') + '.json'
  const path = join(output, trace)
  if (throttle > 1) await page.emulateCPUThrottling(throttle)
  await page.tracing.start({
    path, screenshots: false,
    categories: ['disabled-by-default-v8.cpu_profiler', 'blink.user_timing',
      'devtools.timeline', 'disabled-by-default-devtools.timeline'],
  })
  await wait(50)
  await page.evaluate("window.gc({type:'major',execution:'sync',flavor:'last-resort'})")
  await perform(page, name, size, name === 'create' ? 2 * size : 3 * size)
  await wait(100)
  await page.tracing.stop()
  if (throttle > 1) await page.emulateCPUThrottling(1)
  const timing = await computeResultsCPU(path, framework.startLogicEventName)
  const total = timing.duration
  const script = await computeResultsJS(timing, config, path)
  const paint = await computeResultsPaint(timing, config, path)
  assert.ok([total, script, paint].every(ms => Number.isFinite(ms) && ms > 0), trace)
  assert.equal(await page.evaluate(() => document.querySelector('tbody').rows.length), name === 'clear' ? 0 : size)
  return { name, total, script, paint, trace, sha256: hash(path) }
}

// Serve the very same files as the isolated run. The server resolves CSS
// and framework paths relative to its working directory.
const serverDir = join(upstream, 'server')
process.chdir(serverDir)
const require = createRequire(join(serverDir, 'package.json'))
const { tsImport } = await import(pathToFileURL(require.resolve('tsx/esm/api')).href)
const { buildServer } = await tsImport(pathToFileURL(join(serverDir, 'app.ts')).href, import.meta.url)
const server = buildServer()
const { chrome, upstream: revision, builds, machine } = measured
const report = { chrome, upstream: revision, builds, machine, actions, started: new Date(), trials: [] }
let browser
try {
  const url = new URL(await server.listen({ host: '127.0.0.1', port: 0 }))
  const options = { chromeBinaryPath: chrome.executable, headless: chrome.headless, host: url.hostname, port: Number(url.port) }
  const entries = await initializeFrameworks(options, directory => names.some(name => directory === 'keyed/' + name))
  browser = await startBrowser(options)
  assert.equal(await browser.version(), chrome.version)
  for (const trial of scaleSchedule()) {
    const framework = entries.find(entry => entry.name === trial.framework)
    assert.equal(framework.fullNameWithKeyedAndVersion, builds.find(item => item.framework === trial.framework).id)
    console.log('Round', trial.round, trial.framework, trial.size)
    const page = await browser.newPage()
    try {
      await page.goto(new URL(framework.uri + '/index.html', url).href, { waitUntil: 'load' })
      await page.waitForSelector('#runlots')
      await page.evaluate(() => document.fonts.ready.then(() => true))
      await warmup(page, trial.size)
      const samples = []
      for (const action of actions) samples.push(await measure(page, framework, trial, action))
      report.trials.push({ ...trial, samples })
      writeFileSync(join(output, 'scaling.json'), JSON.stringify(report, null, 2) + '\n')
    } finally {
      await page.close()
    }
  }
  const tables = scaleTables(report.trials)
  writeFileSync(join(output, 'tables.md'), tables + '\n')
  console.log(tables)
} finally {
  try { await browser?.close() } finally { await server.close() }
}
