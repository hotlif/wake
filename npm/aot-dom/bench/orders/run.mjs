import { browserOutput } from '../browser-output.mjs'
import assert from 'node:assert/strict'
import { execFileSync } from 'node:child_process'
import { createHash } from 'node:crypto'
import { once } from 'node:events'
import { copyFileSync, mkdirSync, mkdtempSync, readFileSync, writeFileSync } from 'node:fs'
import { createServer } from 'node:http'
import { createRequire } from 'node:module'
import { join, resolve } from 'node:path'
import { gzipSync } from 'node:zlib'

const args = process.argv.slice(2)
const batch = Number(args.find(arg => arg.startsWith('--batch='))?.slice(8) ?? 0)
const clearBatch = Number(args.find(arg => arg.startsWith('--clear-batch='))?.slice(14) ?? 0)
const [chrome, worker, reference, current] = args.filter(arg => !arg.startsWith('--'))
const stress = process.argv.includes('--stress')
const both = args.includes('--both')
if (both && !(reference && batch)) throw Error('Use --both with a reference and --batch=N')
if (!Number.isSafeInteger(batch) || batch < 0 || (batch && !stress)) throw Error('Use --stress --batch=N')
if (!Number.isSafeInteger(clearBatch) || clearBatch < 0 || (clearBatch && !batch)) throw Error('Use --batch=N --clear-batch=M')
if (!worker) throw Error('Expected <Chrome> <Puppeteer project directory> [reference dist] [current dist] [--stress]')
const variants = reference ? ['reference', 'current'] : ['current']
if (process.env.REVERSE === '1') variants.reverse()
const puppeteer = createRequire(resolve(worker, 'package.json'))('puppeteer-core')
const binary = resolve(process.env.WAKE_CLI || 'target/debug/wake' + (process.platform === 'win32' ? '.exe' : ''))
const scratch = resolve('.tmp/aot-dom')
mkdirSync(scratch, { recursive: true })
const dir = mkdtempSync(join(scratch, 'orders-'))
const hash = bytes => createHash('sha256').update(bytes).digest('hex')
const read = path => JSON.parse(readFileSync(path, 'utf8'))
const version = read(join(import.meta.dirname, '../../package.json')).version
const assets = new Map()
const builds = {}
function build() {
  const cwd = join(dir, 'current')
  mkdirSync(cwd)
  for (const file of ['app.tsx', 'index.html']) {
    copyFileSync(join(import.meta.dirname, file), join(cwd, file))
  }
  writeFileSync(join(cwd, 'package.json'), JSON.stringify({ private: true, type: 'module', dependencies: { '@crab-dev/aot-dom': version } }))
  writeFileSync(join(cwd, 'wake.config.toml'), '[html]\nentry = "app.tsx"\ntemplate = "index.html"\n')
  execFileSync(binary, ['build'], { cwd, env: { ...process.env, TEMP: cwd, TMP: cwd, TMPDIR: cwd } })
  return join(cwd, 'dist')
}
for (const name of variants) {
  const dist = name === 'reference' ? resolve(reference) : current ? resolve(current) : build()
  const { chunks, entry, request } = browserOutput(dist)
  assert.equal(chunks.length, 1)
  const js = readFileSync(join(dist, entry))
  const html = readFileSync(join(dist, 'index.html'))
  builds[name] = { raw: js.length, gzip: gzipSync(js, { level: 9 }).length, sha256: hash(js), html: hash(html) }
  assets.set('/' + name + '/', [html, 'text/html'])
  if (assets.has(request)) assert.ok(js.equals(assets.get(request)[0]))
  assets.set(request, [js, 'text/javascript'])
}
const server = createServer((req, res) => {
  const asset = assets.get(req.url) ?? assets.get(req.url.split('?')[0])
  if (!asset) return res.writeHead(404).end()
  res.writeHead(200, { 'Content-Type': asset[1] + '; charset=utf-8' }).end(asset[0])
}).listen(0, '127.0.0.1')
await once(server, 'listening')

// Run in the production page. Wait for the next animation frame after
// each commit. Actual renderer costs come from independent trace runs.
async function cycle({ size, trace, longTasks }) {
  const frame = () => new Promise(resolve => requestAnimationFrame(resolve))
  const list = document.querySelector('#orders')
  const row = id => list.querySelector('[data-id="' + id + '"]')
  const times = {}
  const tasks = []
  const observer = longTasks && new PerformanceObserver(entries => {
    for (const { startTime, duration } of entries.getEntries()) tasks.push({ startTime, duration })
  })
  if (observer) observer.observe({ type: 'longtask' })
  function check(ok, message) {
    if (!ok) throw Error(message)
  }
  async function action(name, button, count) {
    await frame()
    if (trace) performance.mark(name + '-start')
    const start = performance.now()
    button.click()
    await Promise.resolve()
    const script = performance.now() - start
    const busy = () => list.getAttribute('aria-busy') === 'true'
    const scheduled = busy()
    let frames = 0, first, last = start, maxGap = 0
    async function tick() {
      await frame()
      const now = performance.now()
      maxGap = Math.max(maxGap, now - last)
      last = now
    }
    await tick()
    while (scheduled && busy()) {
      first ??= performance.now() - start
      if (++frames > 1800) throw Error('Unfinished ' + name)
      await tick()
    }
    if (scheduled) await tick()
    times[name] = { script, frame: performance.now() - start, frames, first, maxGap }
    if (observer) times[name].start = start
    if (trace) performance.mark(name + '-end')
    check(+document.querySelector('#count').textContent === count, 'count ' + name)
    check(list.scrollHeight === Math.max(list.clientHeight, count * 40), 'extent ' + name)
  }
  await action('create', document.querySelector(size === 1000 ? '#load' : '#large'), size)
  const mounted = list.querySelectorAll('.order').length
  check(mounted === size, 'mounted ' + mounted)
  const first = row(1)
  check(first.querySelector('span').textContent === 'Harbor Books', 'customer')
  await action('select', first.querySelector('button'), size)
  check(row(1) === first && first.classList.contains('selected'), 'selected node')
  await action('filter', document.querySelector('#filter'), Math.ceil(size / 3))
  check(row(1) === first && !row(2) && list.querySelectorAll('.order')[1] === row(4), 'filter')
  await action('restore', document.querySelector('#all'), size)
  await action('reverse', document.querySelector('#reverse'), size)
  check(list.querySelector('.order') === row(size) && row(1) === first, 'reverse')
  await action('clear', document.querySelector('#clear'), 0)
  check(!list.querySelector('.order'), 'clear')
  if (observer) {
    await frame()
    for (const { startTime, duration } of observer.takeRecords()) tasks.push({ startTime, duration })
    observer.disconnect()
    return { mounted, times, tasks }
  }
  return { mounted, times }
}

function costs(events, times) {
  const result = {}
  for (const name of Object.keys(times)) {
    const start = events.find(e => e.name === name + '-start')
    const end = events.find(e => e.name === name + '-end')
    assert.ok(start && end && end.ts > start.ts)
    const work = events.filter(e => e.pid === start.pid && e.tid === start.tid &&
      e.ph === 'X' && e.ts >= start.ts && e.ts < end.ts)
    const sum = pattern => work.filter(e => pattern.test(e.name)).reduce((n, e) => n + e.dur / 1000, 0)
    result[name] = { layout: sum(/^Layout$/), styles: sum(/^UpdateLayoutTree$/),
      prePaint: sum(/^PrePaint$/), paint: sum(/^Paint$/), gc: sum(/^(MinorGC|MajorGC)$/) }
  }
  return result
}

// Keep interaction checks outside timed samples. A timer queued after the first
// partial clear must get a turn before the remaining batches have finished.
async function interrupt(page) {
  await page.click('#large')
  await page.waitForFunction(() => document.querySelector('#count').textContent === '10000' &&
    document.querySelector('#orders').getAttribute('aria-busy') === 'false')
  const edit = '[data-id="2"] input'
  await page.click(edit)
  await page.keyboard.type('draft')
  await page.$eval(edit, input => input.setSelectionRange(1, 4, 'backward'))
  return page.evaluate(async () => {
    const list = document.querySelector('#orders')
    const busy = () => list.getAttribute('aria-busy') === 'true'
    const input = document.activeElement
    const frame = () => new Promise(resolve => requestAnimationFrame(resolve))
    const rows = () => [...list.querySelectorAll('.order')]
    const original = rows()
    if (original.length !== 10000 || list.querySelectorAll('[role="listitem"]').length !== 10000) {
      throw Error('missing mounted orders')
    }
    // Both a change within a section and one across sections must retire
    // the old selection. Do not rely on a new mount to reset its attributes.
    for (const index of [0, 1, 64, 9999]) {
      original[index].querySelector('button').click()
      await Promise.resolve()
      if (list.querySelectorAll('.selected').length !== 1 || !original[index].classList.contains('selected') ||
          list.querySelectorAll('[aria-pressed="true"]').length !== 1 ||
          original[index].querySelector('button').getAttribute('aria-pressed') !== 'true') throw Error('selection ' + index)
    }
    let batches = 0, interrupted, failure
    const observer = new MutationObserver(() => {
      const nodes = rows()
      if (nodes.length !== 10000 || new Set(nodes).size !== 10000 ||
          nodes.some(node => original[Number(node.dataset.id) - 1] !== node)) failure = 'row identity'
      if (input !== document.activeElement || input !== list.querySelector('[data-id="2"] input') ||
          input.value !== 'draft' || input.selectionStart !== 1 || input.selectionEnd !== 4 ||
          input.selectionDirection !== 'backward') failure = 'editing state'
      batches++
    })
    observer.observe(list, { childList: true, subtree: true })
    document.querySelector('#reverse').click()
    await Promise.resolve()
    while (busy()) await frame()
    observer.disconnect()
    if (failure || batches < 2 || rows().some((node, i) => node !== original[9999 - i])) {
      throw Error(failure || 'incomplete progressive reverse')
    }
    // Jump across section boundaries and reveal previously offscreen rows.
    // The browser must hit the real button, including at the uneven tail.
    const hits = [], reveal = []
    for (const index of [0, 15, 16, 63, 64, 5012, 9999]) {
      const start = performance.now()
      list.scrollTop = index * 40
      await frame()
      await frame()
      const rect = list.getBoundingClientRect()
      const node = document.elementFromPoint(rect.left + 25, rect.top + index * 40 - list.scrollTop + 20)
      if (node !== original[9999 - index].querySelector('button')) throw Error('hit ' + index)
      hits.push(node.textContent)
      reveal.push(performance.now() - start)
    }
    list.scrollTop = 0
    await frame()
    if (input !== document.activeElement || input.value !== 'draft') throw Error('editing after scroll')
    document.querySelector('#clear').click()
    setTimeout(() => {
      interrupted = rows().length
      document.querySelector('#load').click()
    }, 0)
    while (busy() || interrupted === undefined) await frame()
    await frame()
    const final = rows()
    if (!interrupted || interrupted >= 10000 || final.length !== 1000 ||
        final.some((node, i) => Number(node.dataset.id) !== i + 1)) throw Error('stale clear')
    return { batches, interrupted, final: final.length, hits, reveal }
  })
}

// A previously visible section can go offscreen while filtered. Restoring its
// children must also restore the scroll extent before it is revealed again.
async function checkSections(page) {
  const url = new URL(page.url())
  url.search = '?batch=128'
  await page.goto(url.href)
  async function action(name, count) {
    await page.evaluate(id => document.getElementById(id).click(), name)
    await page.waitForFunction(n => document.querySelector('#orders').getAttribute('aria-busy') === 'false' &&
      +document.querySelector('#count').textContent === n, {}, count)
    const extent = await page.$eval('#orders', list => [list.scrollHeight, list.querySelectorAll('.order').length])
    assert.deepEqual(extent, [Math.max(480, count * 40), count], 'extent after ' + name)
  }
  await action('load', 1000)
  const edit = '[data-id="64"] input'
  await page.focus(edit)
  await page.keyboard.type('retained')
  await page.keyboard.press('Tab')
  assert.equal(await page.evaluate(() => document.activeElement.textContent), '#65')
  await page.keyboard.press('Enter')
  await page.keyboard.press('Tab')
  await page.keyboard.type('removed')
  await page.focus(edit)
  const kept = await page.$(edit)
  await action('filter', 334)
  await action('reverse', 334)
  await action('reverse', 334)
  await action('all', 1000)
  assert.ok(await kept.evaluate(el => el === document.activeElement && el.value === 'retained'))
  assert.equal(await page.$eval('[data-id="65"] input', el => el.value), 'removed')
  assert.equal(await page.$eval('[data-id="65"] button', el => el.getAttribute('aria-pressed')), 'true')
  await kept.dispose()
  await action('clear', 0)
}

async function interact(page, sampleHeap) {
  await page.click('#load')
  const edit = '[data-id="2"] input'
  await page.click(edit)
  await page.keyboard.type('draft')
  await page.$eval(edit, input => input.setSelectionRange(1, 4, 'backward'))
  await page.mouse.wheel({ deltaY: 1200 })
  await page.waitForFunction(() => document.querySelector('#orders').scrollTop > 0)
  const work = await page.evaluate(async () => {
    const list = document.querySelector('#orders')
    const input = document.activeElement
    const frame = () => new Promise(resolve => requestAnimationFrame(resolve))
    const intervals = []
    let last = await frame()
    for (let i = 1; i <= 60; i++) {
      list.scrollTop = i * 600
      const now = await frame()
      intervals.push(now - last)
      last = now
    }
    const rect = list.getBoundingClientRect()
    const hit = document.elementFromPoint(rect.left + 20, rect.top + 15)
    if (hit.closest('.order')?.dataset.id !== '901') throw Error('scroll hit test')
    let attributes = 0
    const observer = new MutationObserver(records => { attributes += records.length })
    observer.observe(list, { attributes: true, subtree: true })
    document.querySelector('#reverse').click()
    await frame()
    observer.disconnect()
    if (list.querySelectorAll('[role="listitem"]').length !== 1000) throw Error('list items')
    if (input !== document.activeElement || input !== list.querySelector('[data-id="2"] input') ||
        input.value !== 'draft' || input.selectionStart !== 1 || input.selectionEnd !== 4 ||
        input.selectionDirection !== 'backward') throw Error('editing state after reorder')
    return { frames: intervals, reverseAttributeWrites: attributes }
  })
  await page.focus('#orders')
  await page.keyboard.press('End')
  await page.waitForFunction(() => {
    const list = document.querySelector('#orders')
    return list.scrollTop === list.scrollHeight - list.clientHeight
  })
  await page.click('#filter')
  await page.click('#all')
  assert.equal(await page.$eval(edit, input => input.value), 'draft')
  const button = '[data-id="2"] button'
  await page.focus(button)
  await page.keyboard.press('Enter')
  assert.deepEqual(await page.$eval(button, node => [
    node.textContent, node.getAttribute('aria-pressed'), node.closest('.order').classList.contains('selected'),
  ]), ['#2', 'true', true])
  const mounted = await sampleHeap()
  await page.click('#clear')
  return { ...work, mounted }
}

let browser
const report = { dir, builds, stress, batch, clearBatch, both, samples: [], traces: [], memory: {}, interaction: {} }
try {
  browser = await puppeteer.launch({ executablePath: resolve(chrome), headless: true,
    args: ['--disable-background-networking', '--disable-gpu', '--no-first-run'],
    defaultViewport: { width: 1280, height: 800, deviceScaleFactor: 1 } })
  report.browser = await browser.version()
  const pages = {}, errors = []
  for (const name of variants) {
    const page = pages[name] = await browser.newPage()
    page.on('pageerror', error => errors.push(String(error)))
    const query = batch && (both || name === 'current') ? '?batch=' + batch + '&clearBatch=' + clearBatch : ''
    await page.goto('http://127.0.0.1:' + server.address().port + '/' + name + '/' + query)
    assert.deepEqual(errors, [])
    await page.waitForSelector('#load', { timeout: 5000 })
  }
  for (const size of stress ? [10000] : [1000, 10000]) {
    const rounds = args.includes('--smoke') ? 1 : stress ? 6 : size === 1000 ? 8 : 3
    for (let round = args.includes('--smoke') ? 0 : -2; round < rounds; round++) {
      for (const name of round % 2 ? [...variants].reverse() : variants) {
        const page = pages[name]
        await page.bringToFront()
        const sample = await page.evaluate(cycle, { size, longTasks: stress })
        assert.deepEqual(errors, [])
        if (round >= 0) report.samples.push({ name, round, size, ...sample })
      }
    }
  }
  for (const name of variants) {
    const page = pages[name]
    await page.bringToFront()
    for (let round = 0; round < (stress ? 1 : 3); round++) {
      await page.tracing.start({ screenshots: false, categories: ['devtools.timeline', 'blink.user_timing', 'v8'] })
      const trial = await page.evaluate(cycle, { size: stress ? 10000 : 1000, trace: true })
      const trace = Buffer.from(await page.tracing.stop())
      const data = costs(JSON.parse(trace).traceEvents, trial.times)
      assert.ok(data.create.layout > 0 && data.create.paint > 0, 'missing render trace')
      writeFileSync(join(dir, name + '-' + round + '.json.gz'), gzipSync(trace))
      report.traces.push({ name, round, ...data, times: trial.times })
    }
    if (stress) {
      if (batch && Math.max(batch, clearBatch) < 10000 && (both || name === 'current')) {
        report.interaction[name] = await interrupt(page)
      }
      assert.deepEqual(errors, [])
      continue
    }
    const cdp = await page.createCDPSession()
    async function sampleHeap() {
      await cdp.send('HeapProfiler.collectGarbage')
      const { usedSize } = await cdp.send('Runtime.getHeapUsage')
      return { usedSize, ...await cdp.send('Memory.getDOMCounters') }
    }
    const memory = report.memory[name] = [await sampleHeap()]
    for (let i = 1; i <= 20; i++) {
      await page.evaluate(cycle, { size: 1000 })
      if (i % 5 === 0) memory.push(await sampleHeap())
    }
    assert.deepEqual(errors, [])
    report.interaction[name] = await interact(page, sampleHeap)
    if (name === 'current' && !current) {
      assert.equal(report.interaction[name].reverseAttributeWrites, 0)
      assert.equal(report.interaction[name].mounted.jsEventListeners, memory.at(-1).jsEventListeners)
      await checkSections(page)
    }
    assert.deepEqual(errors, [])
  }
  writeFileSync(join(dir, 'report.json'), JSON.stringify(report, null, 2))
  console.log(JSON.stringify(report, null, 2))
} finally {
  await browser?.close()
  server.close()
}
