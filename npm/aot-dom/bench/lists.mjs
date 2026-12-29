import { browserOutput } from './browser-output.mjs'
// Run production.mjs first. Pass one or more of its JSON reports in comparison order.
import { spawn } from 'node:child_process'
import { createHash } from 'node:crypto'
import { once } from 'node:events'
import { mkdtempSync, readFileSync, rmSync } from 'node:fs'
import { createServer } from 'node:http'
import { tmpdir } from 'node:os'
import { join } from 'node:path'

const [browser, ...reports] = process.argv.slice(2)
const cycles = reports[0] === '--cycles'
const large = reports[0] === '--large'
const bindings = reports[0] === '--bindings'
if (cycles || large || bindings) reports.shift()
if (!reports.length) throw Error('Expected Chrome path and production JSON report(s)')
const names = bindings ? ['fixedInputs', 'switchingInputs', 'mixedInputs'] : cycles || large ? ['packed'] : ['packed', 'repeated']
const fixtures = reports.map(path => {
  const { scratch } = JSON.parse(readFileSync(path, 'utf8'))
  return names.map(name => {
    const dist = join(scratch, 'html', name, 'dist')
    const { entry, chunks } = browserOutput(dist)
    if (chunks.length !== 1) throw Error('Expected single chunk for ' + name)
    return readFileSync(join(dist, entry), 'utf8')
  })
})

async function measure(fixtures, cycles, large, bindings) {
  function assert(ok, message) {
    if (!ok) throw Error(message)
  }
  function prepare(frame, id) {
    const w = frame.contentWindow
    const root = w.document.body.appendChild(w.document.createElement('div'))
    root.id = id
    let seed = 934, failure
    w.Math.random = () => ((seed = (Math.imul(seed, 1664525) + 1013904223) >>> 0) / 4294967296)
    w.onerror = message => { failure = message }
    w.onunhandledrejection = event => { failure = event.reason }
    return { w, root, check() { if (failure) throw Error(failure) } }
  }
  function heap(w) {
    w.gc()
    return w.performance.memory.usedJSHeapSize
  }
  function instrument(w, sample) {
    for (const [type, method] of [
      [w.Node, 'contains'], [w.Node, 'cloneNode'], [w.Element, 'replaceChildren'],
      [w.Document, 'createElement'], [w.Document, 'createTextNode'], [w.Node, 'insertBefore'],
      [w.Element, 'moveBefore'], [w.Element, 'before'], [w.CharacterData, 'before'], [w.CharacterData, 'remove'],
      [w.Element, 'setAttribute'], [w.Element, 'removeAttribute'], [w.Element, 'remove'],
    ]) {
      const fn = type.prototype[method]
      if (!fn) continue
      type.prototype[method] = function (...args) {
        sample.counts[method] = (sample.counts[method] ?? 0) + 1
        return fn.apply(this, args)
      }
    }
    for (const [type, name] of [[w.CharacterData, 'data'], [w.Node, 'textContent']]) {
      const descriptor = Object.getOwnPropertyDescriptor(type.prototype, name)
      Object.defineProperty(type.prototype, name, {
        ...descriptor,
        set(value) {
          sample.counts[name] = (sample.counts[name] ?? 0) + 1
          descriptor.set.call(this, value)
        },
      })
    }
    if (cycles) return
    for (const key of ['Map', 'Set', 'Proxy', 'Array']) {
      const Type = w[key]
      w[key] = new Proxy(Type, {
        construct(target, args, receiver) {
          sample.counts[key]++
          return Reflect.construct(target, args, receiver)
        },
      })
    }
    for (const method of ['set', 'get']) {
      const fn = w.Map.prototype[method]
      w.Map.prototype[method] = function (...args) {
        sample.counts['map_' + method]++
        return fn.apply(this, args)
      }
    }
  }
  const samples = []
  if (bindings) {
    for (const [variant, entries] of fixtures.entries()) {
      for (const [index, entry] of entries.entries()) {
        const frame = document.body.appendChild(document.createElement('iframe'))
        try {
          const { w, root, check } = prepare(frame, 'root')
          const counts = () => ({ Map: 0, Set: 0, Proxy: 0, Array: 0, map_set: 0, map_get: 0, unlink: 0, functionJobs: 0, slotJobs: 0 })
          const sample = { counts: counts() }
          instrument(w, sample)
          // Count distinct scheduled/subscribed jobs across a single mount.
          const jobs = new Set()
          const add = w.Set.prototype.add
          w.Set.prototype.add = function (job) {
            if (!jobs.has(job)) {
              if (typeof job === 'function') sample.counts.functionJobs++
              if (typeof job === 'number') sample.counts.slotJobs++
              jobs.add(job)
            }
            return add.call(this, job)
          }
          const remove = w.Set.prototype.delete
          w.Set.prototype.delete = function (job) {
            if (typeof job === 'function' || typeof job === 'number') sample.counts.unlink++
            return remove.call(this, job)
          }
          w.Function(entry)()
          await Promise.resolve()
          check()
          const mount = sample.counts
          sample.counts = counts()
          const buttons = root.querySelectorAll('button')
          const node = buttons[0], text = node.firstChild
          if (index === 0) {
            for (let i = 1; i <= 100; i++) {
              node.click()
              await Promise.resolve()
              check()
              assert(node.title === String(3 + 3 * i) && node.dataset.delta === String(3 + 2 * i)
                && text.data === String(4 + 4 * i), 'fixed text and attributes')
            }
          } else {
            // Write the inactive input before and after switching both ways.
            const fixedText = buttons[1].firstChild
            const steps = [[2, 1, 4], [1, 2, 5], [0, 3, 5], [1, 3, 6], [2, 4, 7], [0, 3, 7], [2, 3, 8]]
            for (const [button, value, sum] of steps) {
              buttons[button].click()
              await Promise.resolve()
              check()
              assert(text.data === String(value), 'switching text')
              if (index === 2) {
                assert(node.title === String(sum) && buttons[1].title === String(value), 'mixed attributes')
                assert(buttons[1].firstChild === fixedText && fixedText.data === String(sum), 'fixed sibling')
              }
            }
          }
          assert(root.querySelector('button') === node && node.firstChild === text, 'binding identity')
          samples.push({ variant, index, mount, update: sample.counts })
        } finally { frame.remove() }
      }
    }
    document.body.textContent = JSON.stringify({ browser: navigator.userAgent, samples })
    return
  }
  // Independent series for untouched and edited groups. Keep the application,
  // template cache and event listeners alive between cycles.
  async function repeat(w, root, edited, variant, mode) {
    const body = root.querySelector('tbody')
    const create = root.querySelector('#run')
    const clear = root.querySelector('#clear')
    const sample = {}
    const base = mode === 'heap' ? heap(w) : 0
    const rounds = mode === 'work' ? 1 : mode === 'heap' ? 3 : 12
    if (mode === 'work') instrument(w, sample)
    async function click(button) {
      if (mode === 'work') sample.counts = {}
      const start = performance.now()
      button.click()
      await Promise.resolve()
      if (mode === 'layout') {
        const committed = performance.now()
        void root.offsetHeight
        return performance.now() - committed
      }
      if (mode === 'heap') return heap(w) - base
      return mode === 'work' ? sample.counts : performance.now() - start
    }
    for (let round = -4; round < rounds; round++) {
      const mounted = await click(create)
      assert(body.children.length === 1000 && +body.firstElementChild.firstElementChild.textContent ===
        (round + 4) * 1000 + 1, 'cycle create')
      if (edited) {
        const selected = body.children[1]
        await click(selected.querySelector('a'))
        await click(body.children[500].querySelectorAll('a')[1])
        assert(body.children.length === 999 && selected === body.children[1]
          && selected.classList.contains('danger'), 'cycle edit')
      }
      const cleared = await click(clear)
      assert(!body.children.length, 'cycle clear')
      if (round === -4 || round >= 0) samples.push({ mode, edited, variant, round, create: mounted, clear: cleared })
    }
  }
  if (cycles) {
    for (const mode of ['time', 'work', 'layout', 'heap']) for (const edited of [false, true]) {
      for (let variant = 0; variant < fixtures.length; variant++) {
        const frame = document.createElement('iframe')
        document.body.append(frame)
        try {
          const { w, root, check } = prepare(frame, 'main')
          w.gc()
          w.Function(fixtures[variant][0])()
          await Promise.resolve()
          await repeat(w, root, edited, variant, mode)
          check()
        } finally { frame.remove() }
      }
    }
    document.body.textContent = JSON.stringify({ browser: navigator.userAgent, samples })
    return
  }
  const sizes = large ? [10000] : [1000, 10000, 0]
  const trials = large ? 36 : 12
  for (const mode of ['time', 'work', 'heap']) {
    const rounds = mode === 'time' ? trials : mode === 'heap' ? 3 : 1
    for (let round = mode === 'time' ? -3 : 0; round < rounds; round++) {
      for (const size of sizes) {
        for (let i = 0; i < fixtures.length; i++) {
          const variant = round % 2 ? fixtures.length - i - 1 : i
          const frame = document.createElement('iframe')
          document.body.append(frame)
          try {
            const { w, root, check } = prepare(frame, size ? 'main' : 'root')
            const app = w.Function(fixtures[variant][size ? 0 : 1])
            const sample = { mode, round, size, variant }
            if (mode === 'work') instrument(w, sample)
            // Reclaim the previous iframe before the next timed trial.
            if (mode === 'time') w.gc()
            const base = mode === 'heap' ? heap(w) : 0
            async function run(label, fn) {
              if (mode === 'work') sample.counts = { Map: 0, Set: 0, Proxy: 0, Array: 0, map_set: 0, map_get: 0 }
              const start = performance.now()
              await fn()
              await Promise.resolve()
              check()
              sample[label] = mode === 'time' ? performance.now() - start
                : mode === 'work' ? sample.counts : heap(w) - base
            }
            await run('mount', app)
            if (size) {
              const body = root.querySelector('tbody')
              const row = index => body.children[index]
              const click = (label, target) => run(label, () => target.click())
              await click('create', root.querySelector(size === 1000 ? '#run' : '#runlots'))
              assert(body.children.length === size, 'create')
              let left = row(1), right = row(998), middle = row(size / 2), following = row(size / 2 + 1)
              const label = following.textContent
              await click('update', root.querySelector('#update'))
              assert(middle.textContent.endsWith(' !!!') && following.textContent === label, 'partial update')
              await click('swap', root.querySelector('#swaprows'))
              assert(row(998) === left && row(1) === right, 'swap')
              await click('select', left.querySelector('a'))
              assert(left.classList.contains('danger'), 'select')
              await click('remove', middle.querySelectorAll('a')[1])
              assert(!middle.isConnected && row(size / 2) === following && body.children.length === size - 1, 'remove')
              assert(row(size === 1000 ? 997 : 998) === left && left.classList.contains('danger'), 'selection')
              left = right = middle = following = null
              await click('clear', root.querySelector('#clear'))
              assert(!body.children.length, 'clear')
            } else {
              const buttons = root.querySelectorAll('button')
              assert(buttons.length === 1000, 'components')
              await run('update', async () => {
                for (let j = 0; j < 400; j++) {
                  buttons[0].click()
                  await Promise.resolve()
                }
              })
              assert(buttons[0].textContent === '400' && buttons[1].textContent === '0'
                && buttons[0] === root.querySelector('button'), 'component isolation')
            }
            delete sample.counts
            if (round >= 0) samples.push(sample)
          } finally {
            frame.remove()
          }
        }
      }
    }
  }
  document.body.textContent = JSON.stringify({ browser: navigator.userAgent, samples })
}

const page = '<body><script>(' + measure.toString() + ')(' + JSON.stringify(fixtures).replaceAll('<', '\\u003c')
  + ',' + cycles + ',' + large + ',' + bindings + ').catch(e=>document.body.textContent=e.stack)</script></body>'
const profile = mkdtempSync(join(tmpdir(), 'wake-lists-'))
const server = createServer((req, res) => {
  res.setHeader('Content-Type', 'text/html')
  res.end(page)
}).listen(0, '127.0.0.1')
try {
  await once(server, 'listening')
  const child = spawn(browser, [
    '--headless=new', '--disable-gpu', '--no-first-run', '--disable-background-networking',
    '--enable-precise-memory-info', '--js-flags=--expose-gc', '--user-data-dir=' + profile,
    '--dump-dom', 'http://127.0.0.1:' + server.address().port,
  ], { windowsHide: true, timeout: 180000 })
  let out = '', err = ''
  child.stdout.setEncoding('utf8').on('data', b => { out += b })
  child.stderr.setEncoding('utf8').on('data', b => { err += b })
  const [code] = await once(child, 'close')
  const content = out.match(/<body>([\s\S]+)<\/body>/)?.[1]
  if (code || !content?.startsWith('{')) throw Error((content || err).slice(-800))
  const hashes = fixtures.map(group => group.map(source => createHash('sha256').update(source).digest('hex')))
  console.log(JSON.stringify({ reports, names, hashes, ...JSON.parse(content) }, null, 2))
} finally {
  server.close()
  rmSync(profile, { recursive: true, force: true, maxRetries: 5 })
}
