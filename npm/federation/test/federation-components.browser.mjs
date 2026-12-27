import { importMap, runtimeFile } from './runtime.mjs'
// Run with WAKE_CLI and WAKE_SYSTEM_BROWSER_PATH set to freshly built Wake and Chrome.
import assert from 'node:assert/strict'
import { execFileSync, spawn } from 'node:child_process'
import { once } from 'node:events'
import { cp, mkdir, mkdtemp, readFile, rm, writeFile } from 'node:fs/promises'
import { createServer } from 'node:http'
import { tmpdir } from 'node:os'
import { dirname, join } from 'node:path'
import { test } from 'node:test'

const key = 'orders/v1/Card'
const card = `
import { drafts, count, save } from './barrel'
import { button } from 'button'
import { signal, onDispose } from '@crab-dev/federation/instance'
import './card.css'
globalThis.guestRunning = true
onDispose(() => drafts.clear())
export default {
  async mount(context) {
    const input = document.createElement('input')
    input.className = 'card'
    context.mountRoot.append(input)
    if (globalThis.origin !== 'null' || signal.aborted || drafts.size || !button.marker ||
        context.config.nonce !== null || context.slots.title.nodeType !== 3) throw Error('unexpected context')
    let denied = 0
    try { parent.document.body } catch { denied++ }
    try { localStorage.getItem('secret') } catch { denied++ }
    if (denied !== 2) throw Error('sandbox missing')
    save('input', input)
    const send = id => context.emit('open', { id })
    send(input.title || 'original')
    if (context.props.id === 'blocked') {
      try { await fetch(context.config.probe) } catch { send('blocked') }
      try { await context.ui('drawer','denied') } catch { send('denied') }
    }
    if (context.props.id === 'dialog') {
      context.ui('dialog','<img src=x onerror=alert(1)>').then(ok => send(ok ? 'yes' : 'no'))
    }
    if (context.props.id === 'burst') for (let i = 0; i < 300; i++) send('burst')
    if (context.props.id === 'deep') {
      let value = {}
      for (let i = 0; i < 30; i++) value = { nested: value }
      context.emit('object', { value })
    }
    if (context.props.id === 'large') send('x'.repeat(70000))
    if (context.props.id === 'wrong') context.emit('open', { id: 42 })
    if (context.props.id === 'hang') return new Promise(() => {})
    if (context.props.id === 'invalid') context.emit('undeclared', {})
    if (context.props.id === 'leak') {
      setInterval(() => send('tick'), 10)
      addEventListener('message', () => send('stray'))
    }
    return input
  },
  async update(input, context) {
    const detail = await import('./detail')
    if (detail.drafts !== drafts || detail.date.button !== button) throw Error('shared graph')
    context.emit('open', { id: context.props.id })
  },
  unmount() { return new Promise(() => {}) }
}
`
async function exercise(lock, nextLock) {
  const { installFederationComponents } = await import('/runtime/federation-components.mjs')
  function expect(ok, reason) { if (!ok) throw Error(reason) }
  const src = location.origin + '/orders/v1/Card'
  const runtime = installFederationComponents({ locks: { [src]: lock }, lifecycleTimeoutMs: 3000, development: true, ui: { [src]: ['dialog'] } })
  const sleep = ms => new Promise(resolve => setTimeout(resolve, ms))
  const config = { nonce: 'secret', probe: location.origin + '/must-not-connect' }
  const start = performance.now()
  async function mount(id) {
    const host = document.body.appendChild(document.createElement('div'))
    const events = []
    const bridge = runtime.createBridge(src, { signal: new AbortController().signal, onRemount() {},
      emit(type, value) { events.push(value.id); return true } })
    const result = await bridge.mount(host, { id }, { config, slots: { title: document.createElement('span') } })
    const frame = host.firstChild
    expect(result === undefined && frame?.tagName === 'IFRAME' && frame.contentDocument === null &&
      !frame.hasAttribute('src') && frame.sandbox.value === 'allow-scripts', 'isolation')
    return { host, frame, bridge, events }
  }
  const a = await mount('dialog')
  const cold = performance.now() - start
  const b = await mount('blocked')
  const script = frame => frame.srcdoc.split('<script').pop().split('>').slice(1).join('>')
  expect(a.frame.srcdoc !== b.frame.srcdoc && script(a.frame) === script(b.frame), 'unique tickets and stable bootstrap')
  expect(!globalThis.guestRunning && b.events.join() === 'original,blocked,denied', 'denials')
  const dialog = document.querySelector('dialog')
  expect(dialog.open && !dialog.querySelector('img') && dialog.textContent.includes('<img'), 'text-only host dialog')
  dialog.querySelector('button').click()
  await a.bridge.update({ id: 'updated' }, { config })
  expect(a.events.join() === 'original,yes,updated', 'dialog reply and dynamic import')
  await Promise.all([a.bridge.unmount(), b.bridge.unmount()])
  for (const id of ['invalid', 'wrong', 'large', 'burst', 'deep']) {
    try { await mount(id); throw Error('accepted forged event') }
    catch (e) { expect(e.code === 'FED_BRIDGE_LIFECYCLE' || e.name === 'AbortError', 'invalid event must fail') }
    expect(!document.querySelector('iframe'), 'revoke on protocol error')
  }
  const abort = new AbortController()
  const hanging = runtime.createBridge(src, { signal: abort.signal, onRemount() {},
    emit() { abort.abort(); return true } })
  const element = document.body.appendChild(document.createElement('div'))
  try {
    await hanging.mount(element, { id: 'hang' }, { config, slots: { title: document.createTextNode('') } })
    throw Error('stuck mount survived cancellation')
  } catch (e) { expect(e.name === 'AbortError' && !element.firstChild, 'cancel hung mount') }
  const detached = await mount('dialog')
  detached.host.remove()
  await sleep(20)
  expect(!document.querySelector('dialog'), 'release host UI on detach')
  const spoofed = await mount('blocked')
  window.postMessage({ kind: 'ui', id: 1, value: { type: 'dialog', text: 'fake' } }, '*')
  await sleep(20)
  expect(!document.querySelector('dialog'), 'ambient messages have no authority')
  await spoofed.bridge.unmount()
  const overlay = await mount('dialog')
  await overlay.bridge.unmount()
  expect(!document.querySelector('dialog, iframe'), 'overlay cleanup')
  const leaked = await mount('leak')
  await sleep(45)
  expect(leaked.events.includes('tick'), 'timer active')
  await leaked.bridge.unmount()
  const before = leaked.events.length
  await sleep(50)
  expect(leaked.events.length === before && !leaked.frame.contentWindow, 'destroyed realm')
  const restore = await runtime.replaceDevelopment({ [src]: nextLock })
  const next = await mount('v2')
  expect(next.events[0] === 'new build', 'replacement')
  await next.bridge.unmount()
  restore()
  const refs = [], times = []
  async function cycle() {
    const begin = performance.now()
    const item = await mount('leak')
    expect(item.events[0] === 'original', 'rollback')
    times.push(performance.now() - begin)
    refs.push(new WeakRef(item.host), new WeakRef(item.frame), new WeakRef(item.bridge))
    await item.bridge.unmount()
    expect(!item.frame.contentWindow, 'discarded browsing context')
    item.host.remove()
  }
  for (let i=0; i<100; i++) await cycle()
  for (let i=0; i<5; i++) { await sleep(30); globalThis.gc() }
  const retained = refs.filter(ref => ref.deref()).length
  expect(!retained && !document.querySelector('iframe'), 'retained ' + retained)
  const left = await mount('dialog')
  const right = await mount('leak')
  expect(document.querySelector('dialog')?.open, 'active host dialog')
  runtime.dispose()
  runtime.dispose()
  expect(!left.frame.contentWindow && !right.frame.contentWindow &&
    !document.querySelector('iframe,[data-wake-surface]'), 'dispose all host and guest UI')
  let stale = false
  try { await left.bridge.update({ id: 'stale' }) } catch { stale = true }
  expect(stale, 'stale bridge rejected')
  const fresh = installFederationComponents({ locks: { [src]: lock }, development: true })
  fresh.dispose()
  return { cold, warmMedian: times.sort((a,b)=>a-b)[50], retained, tracked: refs.length }
}

test('compiled URL components in Chromium share factories and isolate state across cancellation', { timeout: 90000 }, async t => {
  const root = await mkdtemp(join(tmpdir(), 'wake-components-'))
  t.after(async () => { await rm(root, { recursive: true, force: true, maxRetries: 5 }) })
  const write = async (path, source) => {
    await mkdir(dirname(join(root, path)), { recursive: true })
    await writeFile(join(root, path), source)
  }
  await write('wake.config.toml', `
[federation]
enabled=true
name="orders"
[federation.exposes.Card]
mode="isolated"
scope="cards"
entry="card.ts"
[federation.shared.button]
scope="cards"
required_version="^1"
[federation.shared.date]
scope="cards"
required_version="^1"
`)
  await write('components.json', JSON.stringify({ publisher: 'acme', components: {
    './Card': { path: key, apiMajor: 1, adapter: 'lifecycle', props: { id: 'string' },
      events: { open: { id: 'string' }, object: { value: 'structured' } }, slots: ['title'] },
  } }))
  for (const name of ['button', 'date']) await write('node_modules/' + name + '/package.json', JSON.stringify({
    name, version: '1.0.0', main: './index.js',
  }))
  const exports = 'export let revision = 0; export function bump() { revision++ }'
  await write('node_modules/button/index.js', 'import "./button.css"; globalThis.buttons++; export const button = { marker: "REMOTE_BUTTON" }; export default button; ' + exports)
  await write('node_modules/button/button.css', '.card{border-top-width:7px;border-top-style:solid}')
  await write('node_modules/date/index.js', 'import {button} from "button"; globalThis.dates++; export const date = { button }')
  await write('card.ts', card)
  await write('barrel.ts', 'export { drafts, count, save } from "./store"')
  await write('store.ts', 'export const drafts = new Map(); export let count = 0; export function save(k, v) { drafts.set(k,v); count++ }')
  await write('card.css', '.card{color:rgb(12,34,56)}')
  await write('detail.ts', 'import {drafts} from "./store"; import {date} from "date"; import "./detail.css"; globalThis.details++; export {drafts, date}; export function read(k) { return drafts.get(k) }')
  await write('detail.css', '.card{background-color:rgb(4,5,6)}')
  execFileSync(process.env.WAKE_CLI, ['federation', 'build', root, '--components', 'components.json', '--cache'])
  const out = join(root, 'dist-federation')
  const lock = JSON.parse(await readFile(join(out, 'wake-components.lock.json')))[key]
  execFileSync(process.env.WAKE_CLI, ['federation', 'build', root, '--components', 'components.json', '--cache'])
  assert.deepEqual(JSON.parse(await readFile(join(out, 'wake-components.lock.json')))[key], lock)
  const release = '/releases/' + lock.buildId + '/'
  const baseline = join(root, 'baseline')
  await cp(join(out, release), baseline, { recursive: true })
  await write('card.ts', card.replace("input.className =", "input.title = 'new build'; input.className ="))
  execFileSync(process.env.WAKE_CLI, ['federation', 'build', root, '--components', 'components.json', '--cache'])
  const nextLock = JSON.parse(await readFile(join(out, 'wake-components.lock.json')))[key]
  assert.notEqual(nextLock.buildId, lock.buildId)
  await cp(baseline, join(out, release), { recursive: true })
  const manifest = JSON.parse(await readFile(join(out, release, 'manifest.json')))
  const graph = manifest.exposes['./Card'].graph
  assert.deepEqual(graph.map(c => c.shared), [['button'], ['date']])
  const button = join(release, manifest.shared.button.fallback[0].script.url)
  const date = join(release, manifest.shared.date.fallback[0].script.url)
  const lazy = release + graph[1].script.url
  for (const url of [graph[0].script.url, graph[1].script.url, manifest.shared.date.fallback[0].script.url]) {
    assert.doesNotMatch(await readFile(join(out, release, url), 'utf8'), /REMOTE_BUTTON/)
  }
  for (const mode of ['sandbox']) {
    const requests = []
    const done = Promise.withResolvers()
    const server = createServer(async (req, res) => {
      const url = req.url
      requests.push(req.method + ' ' + url)
      const send = (type, data) => {
        res.writeHead(200, { 'content-type': type, 'content-length': Buffer.byteLength(data) })
        res.end(data)
      }
      if (url === '/') return send('text/html', '<!doctype html><body>' + importMap + '<script type="module">(' +
        exercise.toString() + ')(' + JSON.stringify(lock) + ',' + JSON.stringify(nextLock) +
        ').then(stats=>fetch("/ok",{method:"POST",body:JSON.stringify(stats)}),e=>fetch("/err",{method:"POST",body:String(e)+" "+e.stack}))</script>')
      if (url === '/ok') {
        let body = ''
        for await (const part of req) body += part
        if (body) t.diagnostic('GC ' + body)
        res.end()
        return done.resolve()
      }
      if (url === '/err') {
        let error = ''
        for await (const part of req) error += part
        res.end()
        return done.reject(Error(error))
      }

      if (!/^\/[a-zA-Z0-9/_.-]+$/.test(url) || url.includes('..')) { res.writeHead(400); return res.end() }
      try {
        const file = url.startsWith('/runtime/') ? runtimeFile(url.slice(9)) : join(out, url)
        const body = await readFile(file)
        send(url.endsWith('.mjs') ? 'text/javascript' : url.endsWith('.css') ? 'text/css' : 'application/json', body)
      } catch { res.writeHead(404); res.end() }
    })
    server.listen(0, '127.0.0.1')
    await once(server, 'listening')
    const browser = spawn(process.env.WAKE_SYSTEM_BROWSER_PATH, ['--headless', '--no-first-run', '--disable-background-networking',
      '--js-flags=--expose-gc', '--enable-precise-memory-info',
      '--user-data-dir=' + join(root, 'profile-' + mode), 'http://127.0.0.1:' + server.address().port],
    { windowsHide: true, stdio: 'ignore' })
    browser.on('error', done.reject)
    const timer = setTimeout(() => done.reject(Error('Chromium timeout ' + JSON.stringify(requests))), 30000)
    try {
      await done.promise
      assert.ok(!requests.some(url => url.endsWith('/must-not-connect')), 'guest network request escaped')
      for (const url of [button, date, lazy, release + graph[0].script.url]) {
        assert.equal(requests.filter(r => r === 'GET ' + url).length, 1, url)
      }
    } finally {
      clearTimeout(timer)
      server.close()
      server.closeAllConnections()
      if (browser.exitCode === null && browser.kill()) await once(browser, 'exit')
    }
  }
})

test('50 URL components share five cold entry requests and keep mount state private', { timeout: 90000 }, async t => {
  const root = await mkdtemp(join(tmpdir(), 'wake-packs-'))
  t.after(() => rm(root, { recursive: true, force: true, maxRetries: 5 }))
  const components = {}
  let config = '[federation]\nenabled=true\nname="orders"\n'
  for (let i = 0; i < 50; i++) {
    config += `[federation.exposes.C${i}]\nmode="isolated"\nscope="cards"\nentry="c${i}.ts"\n`
    components['./C' + i] = { path: 'cards/C' + i, apiMajor: 1, adapter: 'lifecycle', events: { ready: { id: 'number' } },
      frequency: i, ...(i < 10 ? { loadGroup: 'orders' } : {}) }
    await writeFile(join(root, 'c' + i + '.ts'), `import './card.css'
      globalThis.runs = (globalThis.runs || 0) + 1
      const state = {}
      export default { mount(ctx){
        if(globalThis.runs !== 1 || getComputedStyle(ctx.host).color !== 'rgb(1, 2, 3)') throw Error('state or css')
        ctx.emit('ready',{ id: ${i} })
      }, update(){}, unmount(){} }`)
  }
  await writeFile(join(root, 'card.css'), ':host{color:rgb(1,2,3)}')
  await writeFile(join(root, 'wake.config.toml'), config)
  await writeFile(join(root, 'components.json'), JSON.stringify({ publisher: 'acme', components }))
  execFileSync(process.env.WAKE_CLI, ['federation', 'build', root, '--components', 'components.json', '--sourcemap'])
  const out = join(root, 'dist-federation')
  const locks = JSON.parse(await readFile(join(out, 'wake-components.lock.json')))
  const base = '/releases/' + locks['cards/C0'].buildId + '/'
  const manifest = JSON.parse(await readFile(join(out, base, 'manifest.json')))
  assert.equal(manifest.packs.length, 5)
  assert.ok(manifest.packs.some(p => p.members.join() === Array.from({length:10}, (_, i) => './C' + (49-i)).join()))
  for (const pack of manifest.packs) {
    const map = JSON.parse(await readFile(join(out, base, pack.script.url + '.map')))
    assert.equal(map.sections.length, 10)
    assert.ok(map.sections[1].offset.line > 0)
    assert.ok(map.sections[0].map.sources[0].startsWith('wake://orders@'))
  }
  const bench = process.env.WAKE_MOUNT_BENCH === '1'
  async function run(records, bench) {
    const { installFederationComponents } = await import('/runtime/federation-components.mjs')
    const locks = Object.fromEntries(Object.entries(records).map(([k,v]) => [location.origin + '/' + k,v]))
    const runtime = installFederationComponents({ locks, development: true })
    const urls = Object.keys(locks)
    globalThis.runs = 0
    await runtime.preloadMany([...urls, ...urls])
    if (globalThis.runs) throw Error('preload evaluated factory')
    async function mount(url, signal = new AbortController().signal) {
      const host = document.body.appendChild(document.createElement('div'))
      let id
      const bridge = runtime.createBridge(url, { signal, emit(_, data){ id = data.id }, onRemount(){} })
      await bridge.mount(host, {}, { slots: {}, config: {} })
      if (!url.endsWith('/C' + id) || globalThis.runs) throw Error('crossed factory slots')
      await bridge.unmount()
      host.remove()
    }
    if (!bench) {
      let peak = 0, pending = 0
      const cancel = new AbortController()
      const observer = new MutationObserver(records => {
        for (const change of records) for (const node of change.addedNodes) {
          if (node.tagName !== 'IFRAME') continue
          peak = Math.max(peak, ++pending)
          cancel.abort()
        }
      })
      observer.observe(document.body, { childList: true, subtree: true })
      function ready(event) { if (event.origin === 'null' && event.ports.length) pending-- }
      addEventListener('message', ready)
      const all = urls.map(url => mount(url))
      const cancelled = mount(urls[0], cancel.signal).then(() => { throw Error('queued mount ran') },
        error => { if (error.name !== 'AbortError') throw error })
      await Promise.all([...all, cancelled])
      observer.disconnect()
      removeEventListener('message', ready)
      if (pending || peak > 8 || peak < 2) throw Error('unexpected handshake concurrency ' + peak + ' pending ' + pending)
      await mount(urls[0])
      runtime.dispose()
      return []
    }
    const results = []
    // Rotate launch order to avoid giving one concurrency level a cold page every time.
    for (const limit of [50, 8, 4, 8, 4, 50, 4, 50, 8]) {
      const work = urls.values()
      const start = performance.now()
      let firstMs
      async function worker() {
        for (const url of work) {
          await mount(url)
          firstMs ??= performance.now() - start
        }
      }
      await Promise.all(Array.from({ length: limit }, worker))
      if (document.querySelector('iframe')) throw Error('retained frame')
      results.push({ limit, firstMs, batchMs: performance.now() - start })
    }
    runtime.dispose()
    return results
  }
  const requests = []
  const done = Promise.withResolvers()
  const server = createServer(async (req, res) => {
    const url = req.url
    const send = (type, data) => {
      res.writeHead(200, { 'content-type': type, 'content-length': Buffer.byteLength(data) })
      res.end(data)
    }
    if (url === '/') return send('text/html', '<!doctype html><body>' + importMap + '<script type="module">(' +
      run.toString() + ')(' + JSON.stringify(locks) + ',' + bench + ').then(results=>fetch("/ok",{method:"POST",body:JSON.stringify(results)}),e=>fetch("/err",{method:"POST",body:String(e)+" "+e.stack}))</script>')
    if (url === '/ok') {
      let report = ''
      for await (const part of req) report += part
      res.end()
      return done.resolve(JSON.parse(report))
    }
    if (url === '/err') {
      let error = ''
      for await (const part of req) error += part
      res.end()
      return done.reject(Error(error))
    }
    if (!/^\/[a-zA-Z0-9/_.-]+$/.test(url) || url.includes('..')) { res.writeHead(400); return res.end() }
    const runtime = url.startsWith('/runtime/')
    if (!runtime && url !== '/favicon.ico') requests.push(req.method + ' ' + url)
    try {
      const body = await readFile(runtime ? runtimeFile(url.slice(9)) : join(out, url))
      send(url.endsWith('.mjs') ? 'text/javascript' : url.endsWith('.css') ? 'text/css' : 'application/json', body)
    } catch { res.writeHead(404); res.end() }
  })
  server.listen(0, '127.0.0.1')
  await once(server, 'listening')
  const browser = spawn(process.env.WAKE_SYSTEM_BROWSER_PATH, ['--headless', '--no-first-run', '--disable-background-networking',
    '--user-data-dir=' + join(root, 'profile'), 'http://127.0.0.1:' + server.address().port], { windowsHide: true, stdio: 'ignore' })
  browser.on('error', done.reject)
  const timer = setTimeout(() => done.reject(Error('Chromium timeout ' + JSON.stringify(requests))), bench ? 80000 : 30000)
  try {
    const results = await done.promise
    if (bench) t.diagnostic('MOUNTS ' + JSON.stringify(results))
    const styles = Object.values(manifest.exposes).flatMap(e => e.graph[0].css)
    assert.equal(new Set(styles.map(style => style.integrity)).size, 1)
    const cssRequests = requests.filter(url => url.endsWith('.css'))
    assert.equal(cssRequests.length, 1, 'one transfer for 50 authenticated copies of the same stylesheet')
    assert.ok(styles.some(style => cssRequests[0] === 'GET ' + base + style.url))
    assert.deepEqual(requests.sort(), ['GET ' + base + 'manifest.json',
      ...manifest.packs.map(p => 'GET ' + base + p.script.url), ...cssRequests].sort())
  } finally {
    clearTimeout(timer)
    server.close()
    server.closeAllConnections()
    if (browser.exitCode === null && browser.kill()) await once(browser, 'exit')
  }
})
