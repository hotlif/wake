import { browserOutput } from '../browser-output.mjs'
import assert from 'node:assert/strict'
import { createHash } from 'node:crypto'
import { once } from 'node:events'
import { readFileSync } from 'node:fs'
import { createServer } from 'node:http'
import { createRequire } from 'node:module'
import { join, resolve } from 'node:path'
import { selectWithMouse, measurePresentation, verifyGpu } from './input.mjs'

const [worker, chrome, before, after] = process.argv.slice(2)
if (!before) throw Error('Expected <Playwright project> <Chrome> <reference dist> [current dist]')
const pw = createRequire(resolve(worker, 'package.json'))('playwright')
const builds = {}, assets = new Map()
const variants = after ? ['reference', 'current'] : ['reference']
for (const name of variants) {
  const dist = name === 'reference' ? before : after
  const { chunks, entry, request } = browserOutput(dist)
  assert.equal(chunks.length, 1)
  const js = readFileSync(join(dist, entry))
  const html = readFileSync(join(dist, 'index.html'))
  const hash = bytes => createHash('sha256').update(bytes).digest('hex')
  builds[name] = { js: hash(js), html: hash(html) }
  assets.set('/' + name, [html, 'text/html'])
  if (assets.has(request)) assert.ok(js.equals(assets.get(request)[0]))
  assets.set(request, [js, 'text/javascript'])
}
const server = createServer((req, res) => {
  const file = assets.get(req.url) ?? assets.get(req.url.split('?')[0])
  if (!file) return res.writeHead(404).end()
  res.writeHead(200, { 'Content-Type': file[1] + '; charset=utf-8' }).end(file[0])
}).listen(0, '127.0.0.1')
await once(server, 'listening')

// A fresh page instance for every measurement. Browser startup, navigation,
// validation, forced layout and the instrumented work counts stay outside it.
async function firstMount(instrument) {
  const list = document.querySelector('#orders')
  const frame = () => new Promise(resolve => requestAnimationFrame(resolve))
  const counts = {}
  if (instrument) {
    for (const [prototype, name] of [[Document.prototype, 'createElement'], [Document.prototype, 'createTextNode'],
      [Node.prototype, 'cloneNode'], [Element.prototype, 'setAttribute']]) {
      const original = prototype[name]
      counts[name] = 0
      prototype[name] = function (...args) {
        counts[name]++
        return original.apply(this, args)
      }
    }
  }
  const tasks = PerformanceObserver.supportedEntryTypes.includes('longtask') ? [] : null
  const observer = tasks && new PerformanceObserver(entries => {
    for (const task of entries.getEntries()) tasks.push(task.duration)
  })
  await frame()
  observer?.observe({ type: 'longtask' })
  const start = performance.now()
  let last = start, maxGap = 0, frames = 0
  document.querySelector('#large').click()
  await Promise.resolve()
  const scheduled = () => list.getAttribute('aria-busy') === 'true'
  const progressive = scheduled()
  const script = performance.now() - start
  async function tick() {
    await frame()
    const now = performance.now()
    maxGap = Math.max(maxGap, now - last)
    last = now
    if (++frames > 900) throw Error('unfinished request')
  }
  do { await tick() } while (scheduled())
  if (progressive) await tick()
  const elapsed = last - start
  await frame()
  if (observer) {
    for (const task of observer.takeRecords()) tasks.push(task.duration)
    observer.disconnect()
  }
  const rows = list.querySelectorAll('.order')
  if (rows.length !== 10000 || list.scrollHeight !== 400000 ||
      list.querySelectorAll('input').length !== 10000 || list.querySelectorAll('button').length !== 10000 ||
      rows[9999].dataset.id !== '10000') throw Error('incomplete mount')
  return { progressive, script, elapsed, maxGap, frames, tasks, counts }
}

// Measure restoration separately from first mount. Count the roots *inside*
// each fragment clone too, including the ones discarded before insertion.
async function restore(instrument) {
  const list = document.querySelector('#orders')
  const frame = () => new Promise(resolve => requestAnimationFrame(resolve))
  const busy = () => list.getAttribute('aria-busy') === 'true'
  document.getElementById('filter').click()
  await Promise.resolve()
  for (let i = 0; busy() && i < 900; i++) await frame()
  const kept = [...list.querySelectorAll('.order')]
  if (busy() || kept.length !== 3334 || list.scrollHeight !== 133360) throw Error('filter')
  const counts = { roots: 0, calls: 0, fragments: 0, anchors: 0, batches: [] }
  // Read through the native getter. The placement pass has no work for
  // a restore that changes the section sizes but keeps every section ID.
  const bodies = instrument && [...list.querySelectorAll('.section > [role="presentation"]')]
  counts.parentReads = 0
  if (bodies) {
    const get = Object.getOwnPropertyDescriptor(Node.prototype, 'parentNode').get
    for (const body of bodies) Object.defineProperty(body, 'parentNode', {
      configurable: true, get() { counts.parentReads++; return get.call(this) },
    })
  }
  const count = document.getElementById('count')
  let size = kept.length
  const writes = instrument && new MutationObserver(() => {
    const current = Number(count.textContent)
    if (current !== size) counts.batches.push(current - size)
    size = current
  })
  if (writes) writes.observe(count, { childList: true, characterData: true, subtree: true })
  const clone = Node.prototype.cloneNode
  const fragment = Document.prototype.createDocumentFragment
  const text = Document.prototype.createTextNode
  if (instrument) {
    Document.prototype.createDocumentFragment = function () {
      counts.fragments++
      return fragment.call(this)
    }
    Document.prototype.createTextNode = function (data) {
      if (data === '') counts.anchors++
      return text.call(this, data)
    }
  }
  if (instrument) Node.prototype.cloneNode = function (deep) {
    const copy = clone.call(this, deep)
    counts.calls++
    counts.roots += copy.nodeType === 11 ? copy.childElementCount : 1
    return copy
  }
  const tasks = PerformanceObserver.supportedEntryTypes.includes('longtask') ? [] : null
  const observer = tasks && new PerformanceObserver(entries => {
    for (const task of entries.getEntries()) tasks.push(task.duration)
  })
  await frame()
  observer?.observe({ type: 'longtask' })
  const start = performance.now()
  let last = start, maxGap = 0, frames = 0
  document.getElementById('all').click()
  await Promise.resolve()
  const scheduled = busy()
  do {
    await frame()
    const now = performance.now()
    maxGap = Math.max(maxGap, now - last)
    last = now
    if (++frames > 900) throw Error('unfinished restore')
  } while (busy())
  if (scheduled) {
    await frame()
    const now = performance.now()
    maxGap = Math.max(maxGap, now - last)
    last = now
    frames++
  }
  if (instrument) {
    writes.disconnect()
    for (const body of bodies) delete body.parentNode
    Node.prototype.cloneNode = clone
    Document.prototype.createDocumentFragment = fragment
    Document.prototype.createTextNode = text
    if (size !== 10000 || counts.batches.some(n => n < 1 || n > 1024)) throw Error('restore batch size')
  }
  await frame()
  if (observer) {
    for (const task of observer.takeRecords()) tasks.push(task.duration)
    observer.disconnect()
  }
  const rows = list.querySelectorAll('.order')
  if (rows.length !== 10000 || list.scrollHeight !== 400000 ||
      kept.some((node, i) => rows[3 * i] !== node) ||
      [...rows].some((node, i) => node.dataset.id !== String(i + 1))) throw Error('restore identity')
  return { elapsed: last - start, maxGap, frames, counts, tasks, progressive: scheduled }
}

// Hand off in the microtask checkpoint of the last restore commit.
// No layout reads, validation or frame waits in between operations.
async function sequence(direct) {
  const list = document.getElementById('orders')
  const frame = () => new Promise(resolve => requestAnimationFrame(resolve))
  const click = id => document.getElementById(id).click()
  const busy = () => list.getAttribute('aria-busy') === 'true'
  if (!direct) {
    click('filter')
    await Promise.resolve()
    for (let i = 0; busy() && i < 900; i++) await frame()
  }
  const kept = [...list.querySelectorAll('.order')]
  if (busy() || kept.length !== (direct ? 10000 : 3334)) throw Error('sequence setup')
  const tasks = PerformanceObserver.supportedEntryTypes.includes('longtask') ? [] : null
  const observer = tasks && new PerformanceObserver(entries => {
    for (const task of entries.getEntries()) tasks.push(task.duration)
  })
  let split, end
  const handoff = new MutationObserver(() => {
    if (busy()) return
    if (split === undefined) {
      split = performance.now()
      click('reverse')
    } else {
      end = performance.now()
      handoff.disconnect()
    }
  })
  await frame()
  handoff.observe(list, { attributes: true, attributeFilter: ['aria-busy'] })
  observer?.observe({ type: 'longtask' })
  const start = performance.now()
  let frames = 0, maxGap = 0, reverseGap = 0, last = start
  let restoreGap = 0, handoffGap, afterGap = 0
  if (direct) split = start
  click(direct ? 'reverse' : 'all')
  async function tick() {
    await frame()
    const now = performance.now()
    maxGap = Math.max(maxGap, now - last)
    // Include the entire gap across the handoff. Resetting the frame
    // clock on the second click would hide stalls shared by both actions.
    if (split === undefined) restoreGap = Math.max(restoreGap, now - last)
    else {
      reverseGap = Math.max(reverseGap, now - last)
      if (handoffGap === undefined) handoffGap = now - last
      else afterGap = Math.max(afterGap, now - last)
    }
    last = now
    if (++frames > 900) throw Error('unfinished sequence')
  }
  do { await tick() } while (end === undefined)
  await tick()
  await frame()
  if (observer) {
    for (const task of observer.takeRecords()) tasks.push(task.duration)
    observer.disconnect()
  }
  const rows = list.querySelectorAll('.order')
  if (busy() || rows.length !== 10000 || list.scrollHeight !== 400000 ||
      kept.some((node, i) => rows[9999 - (direct ? i : i * 3)] !== node) ||
      [...rows].some((node, i) => node.dataset.id !== String(10000 - i))) throw Error('sequence identity')
  return { elapsed: last - start, restoreCommit: split - start, reverseCommit: end - split,
    reverse: last - split, restoreGap, handoffGap, afterGap, reverseGap, maxGap, frames, tasks }
}

// Count only frame probes registered during the first exchange task.
// This separate, unmeasured check also exercises expiry after a real frame.
async function verifyHandoff() {
  const list = document.getElementById('orders')
  const click = id => document.getElementById(id).click()
  const busy = () => list.getAttribute('aria-busy') === 'true'
  const raf = window.requestAnimationFrame
  const frame = () => new Promise(resolve => raf(resolve))
  async function settle() {
    await Promise.resolve()
    for (let i = 0; busy() && i < 900; i++) await frame()
    if (busy()) throw Error('unfinished route')
    await frame()
  }
  async function probe() {
    let calls = 0
    window.requestAnimationFrame = fn => { calls++; return raf(fn) }
    try {
      click('reverse')
      await new Promise(resolve => setTimeout(resolve, 0))
      if (!busy()) throw Error('not a progressive exchange')
      return calls
    } finally { window.requestAnimationFrame = raf }
  }
  const direct = await probe()
  await settle()
  click('filter')
  await settle()
  const chained = await new Promise((resolve, reject) => {
    const timer = setTimeout(() => { observer.disconnect(); reject(Error('missing handoff')) }, 30000)
    const observer = new MutationObserver(() => {
      if (!busy()) {
        clearTimeout(timer)
        observer.disconnect()
        resolve(probe())
      }
    })
    observer.observe(list, { attributes: true, attributeFilter: ['aria-busy'] })
    click('all')
  })
  await settle()
  click('filter')
  await settle()
  click('all')
  await settle()
  const painted = await probe()
  await settle()
  return { direct, chained, painted }
}

async function interaction() {
  const list = document.querySelector('#orders')
  const rows = () => [...list.querySelectorAll('.order')]
  const original = rows()
  const slots = [...list.querySelectorAll('.section')]
  const parents = original.map(node => node.parentNode)
  const frame = () => new Promise(resolve => requestAnimationFrame(resolve))
  const click = name => document.getElementById(name).click()
  const busy = () => list.getAttribute('aria-busy') === 'true'
  async function settle(count) {
    await Promise.resolve()
    for (let i = 0; busy() && i < 900; i++) await frame()
    await frame()
    if (busy() || rows().length !== count || list.scrollHeight !== Math.max(count * 40, 480)) throw Error('extent ' + count)
  }
  const input = document.activeElement
  const selectionWrites = []
  const changes = []
  const selection = new MutationObserver(records => changes.push(...records))
  selection.observe(list, { subtree: true, childList: true, attributes: true, characterData: true })
  for (const index of [0, 0, 64]) {
    const button = original[index].querySelector('button')
    button.click()
    await frame()
    if (button.getAttribute('aria-pressed') !== 'true' || !original[index].classList.contains('selected')) {
      throw Error('selection ' + index)
    }
    if (changes.some(edit => edit.attributeName !== 'class' && edit.attributeName !== 'aria-pressed')) {
      throw Error('unexpected selection mutation')
    }
    selectionWrites.push(changes.length)
    changes.length = 0
  }
  selection.disconnect()
  input.setSelectionRange(1, 4, 'backward')
  click('reverse')
  await settle(10000)
  if (rows().some((node, i) => node !== original[9999 - i])) throw Error('identity')
  const after = list.querySelectorAll('.section')
  const stable = slots.filter((node, i) => node === after[i]).length
  if (original.some((node, i) => node.parentNode !== parents[i])) throw Error('row parent changed')
  if (document.activeElement !== input || input.value !== 'draft' || input.selectionStart !== 1 ||
      input.selectionEnd !== 4 || input.selectionDirection !== 'backward') throw Error('focus or selection')
  click('filter')
  await settle(3334)
  click('all')
  await settle(10000)
  if (rows()[1].querySelector('input').value !== 'draft') throw Error('lost draft')

  // Cancel a partial exchange with a restore. Both the logical sections
  // and the visible boxes must describe the last published permutation.
  const restored = rows()
  const editor = restored[65].querySelector('input')
  editor.focus()
  click('reverse')
  await new Promise(resolve => setTimeout(resolve, 0))
  if (!busy() || rows()[0] !== restored[9999]) throw Error('no reverse interrupt point')
  click('all')
  await settle(10000)
  if (document.activeElement !== editor || rows().some((node, i) => node !== restored[i])) {
    throw Error('stale exchange or lost focus')
  }
  // Count explicit removals only in the unmeasured interaction round.
  // A section owns its body, including orders moved by earlier exchanges.
  const remove = Element.prototype.remove
  let rowRemovals = 0
  Element.prototype.remove = function () {
    if (this.classList.contains('order')) rowRemovals++
    return remove.call(this)
  }
  let partial
  try {
    click('clear')
    await new Promise(resolve => setTimeout(resolve, 0))
    partial = rows().length
  } finally {
    Element.prototype.remove = remove
  }
  if (!partial || partial >= 10000) throw Error('no interrupt point')
  click('load')
  await settle(1000)
  if (rows().some((node, i) => node.dataset.id !== String(i + 1))) throw Error('stale job')
  click('clear')
  await settle(0)
  click('large')
  await new Promise(resolve => setTimeout(resolve, 0))
  const prefix = rows().length
  if (!prefix || prefix >= 10000) throw Error('no growth interrupt point')
  click('clear')
  await settle(0)
  await frame()
  if (rows().length) throw Error('stale append')
  return { selectionWrites, rowRemovals, partial, prefix, final: rows().length, moveBefore: typeof list.moveBefore === 'function',
    sections: slots.length, stable, direct: parents.every(parent => parent.classList.contains('section')) }
}

const scenario = process.env.SCENARIO || 'standard'
const pipeline = scenario === 'frames' ? 'frames' : scenario === 'pipeline'
const gpu = scenario === 'gpu' || !!pipeline
assert.ok(gpu || ['standard', 'direct', 'chain', 'input'].includes(scenario))
const input = gpu || scenario === 'input'
const report = { builds, scenario, engines: {} }
try {
  if (input) assert.ok((process.env.ENGINES || 'chromium').split(',').includes('chromium'))
  for (const engine of (process.env.ENGINES || 'chromium,firefox,webkit').split(',')) {
    if (input && engine !== 'chromium') continue
    const browser = await pw[engine].launch(engine === 'chromium' ? { executablePath: resolve(chrome), args: [gpu ? '--enable-gpu' : '--disable-gpu'] } : {})
    const result = report.engines[engine] = { version: browser.version(), samples: [], checks: {} }
    try {
      if (gpu) {
        const session = await browser.newBrowserCDPSession()
        const { gpu: info } = await session.send('SystemInfo.getInfo')
        await session.detach()
        result.gpu = { renderer: info.auxAttributes.glRenderer, compositing: info.featureStatus.gpu_compositing,
          rasterization: info.featureStatus.rasterization }
        verifyGpu(result.gpu)
      }
      const context = await browser.newContext({ viewport: { width: 1280, height: 800 } })
      const errors = []
      context.on('weberror', error => errors.push(String(error.error())))
      const rounds = Number(process.env.ROUNDS || 6)
      assert.ok(Number.isSafeInteger(rounds) && rounds > 0)
      if (input) assert.equal(rounds % 2, 0, 'Pair idle and restoring clicks')
      // Warm up the trace and graphics pipeline once per build before sampling.
      for (let i = gpu ? -1 : 0; i <= rounds; i++) {
        const instrument = i === rounds
        if (instrument && scenario !== 'standard') break
        for (const batch of instrument || scenario !== 'standard' ? [true] : i % 2 ? [true, false] : [false, true]) {
          const pair = input ? Math.floor(i / 2) : i
          const order = (pair + (process.env.REVERSE === '1' ? 1 : 0)) % 2 ? [...variants].reverse() : variants
          for (const name of order) {
            const page = await context.newPage()
            await page.goto('http://127.0.0.1:' + server.address().port + '/' + name +
              (batch ? '?batch=1024&clearBatch=3072' : ''))
            assert.deepEqual(errors, [])
            const sample = await page.evaluate(firstMount, instrument)
            assert.equal(sample.progressive, batch)
            if (input) {
              const data = gpu ? await measurePresentation(page, i % 2 === 1, Math.max(0, pair), pipeline)
                : await selectWithMouse(page, i % 2 === 1)
              if (i >= 0) result.samples.push({ name, round: i, ...data })
              assert.deepEqual(errors, [])
              await page.close()
              continue
            }
            if (scenario !== 'standard') {
              const timing = await page.evaluate(sequence, scenario === 'direct')
              result.samples.push({ name, round: i, ...timing })
              assert.deepEqual(errors, [])
              await page.close()
              continue
            }
            sample.restore = await page.evaluate(restore, instrument)
            assert.equal(sample.restore.progressive, batch)
            if (instrument) {
              if (name === 'current' && process.env.CHECK_TEMPLATES === '1') {
                assert.ok(sample.counts.createElement < 1000 && sample.counts.cloneNode > 0)
                assert.equal(sample.restore.counts.roots, 10000 - 3334)
                // Each complete section restores 42 or 43 orders. A single
                // clone supplies 32 of them, the partial last section uses singles.
                assert.equal(sample.restore.counts.calls, 6666 - 156 * 31)
              }
              await page.locator('[data-id="2"] input').focus()
              await page.keyboard.type('draft')
              result.checks[name] = { counts: sample.counts, restore: sample.restore.counts, ...await page.evaluate(interaction) }
              if (name === 'current' && process.env.CHECK_SECTIONS === '1') {
                const { sections, stable, moveBefore, direct } = result.checks[name]
                assert.equal(sections, Math.ceil(10000 / 64))
                if (moveBefore) assert.equal(stable, sections)
                else {
                  assert.ok(direct, 'Fallback must keep orders directly inside keyed sections')
                  await page.evaluate(firstMount, false)
                  const routes = await page.evaluate(verifyHandoff)
                  assert.deepEqual(routes, { direct: 0, chained: 1, painted: 0 })
                  result.checks[name].routes = routes
                }
                if (process.env.CHECK_DISPOSAL === '1') {
                  assert.deepEqual(result.checks[name].selectionWrites, [2, 0, 4])
                  assert.equal(result.checks[name].rowRemovals, 0)
                  assert.equal(sample.restore.counts.parentReads, 0)
                }
                assert.equal(sample.restore.counts.fragments, 0)
                assert.equal(sample.restore.counts.anchors, 0)
              }
            } else result.samples.push({ name, round: i, ...sample })
            assert.deepEqual(errors, [])
            await page.close()
          }
        }
      }
      console.error(engine, result.version, result.samples.length, 'samples')
    } finally { await browser.close() }
  }
} finally {
  server.close()
  console.log(JSON.stringify(report, null, 2))
}
