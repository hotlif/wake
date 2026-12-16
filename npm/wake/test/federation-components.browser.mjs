// Run with WAKE_CLI and WAKE_SYSTEM_BROWSER_PATH set to freshly built Wake and Chrome.
import assert from 'node:assert/strict'
import { execFileSync, spawn } from 'node:child_process'
import { once } from 'node:events'
import { mkdir, mkdtemp, readFile, rm, writeFile } from 'node:fs/promises'
import { createServer } from 'node:http'
import { tmpdir } from 'node:os'
import { dirname, join } from 'node:path'
import { test } from 'node:test'

const key = 'orders/v1/Card'
const card = `
import { drafts, count, save } from './barrel'
import tokenDefault, { button, revision, bump } from 'button'
import * as allTokens from 'button'
import { onDispose, signal } from 'wake:federation/instance'
import './card.css'
onDispose(() => { globalThis.disposed++ })
export default {
  mount(context) {
    const input = document.createElement('input')
    input.className = 'card'
    context.mountRoot.append(context.slots.title, input)
    const action = document.createElement('button')
    context.portalRoot.append(action)
    action.addEventListener('click', () => context.emit('open', { id: context.props.id }), { signal })
    input.oninput = () => save(context.props.id, input.value)
    return { context, drafts, button, input, signal, count: () => count,
      tokenDefault, allTokens, revision: () => revision, bump, tokens: () => import('button'),
      open: () => import('./detail'), openDate: () => import('date') }
  },
  update(instance, context) { instance.context = context },
  unmount(instance) { instance.input.remove(); globalThis.unmounted++ }
}
`
async function exercise(mode, lock, pkg, token) {
  const expect = (ok, label) => { if (!ok) throw Error(label) }
  const src = location.origin + '/orders/v1/Card'
  const { installFederationComponents } = await import('/runtime/federation-components.mjs')
  const hasButton = mode !== 'missing'
  const cjs = { button: {}, default: { nested: true }, revision: 0, bump() { cjs.revision++ } }
  const host = mode === 'esm' ? token : cjs
  const buttonStyle = new CSSStyleSheet()
  buttonStyle.replaceSync('.card{border-top-width:7px;border-top-style:solid}')
  globalThis.disposed = globalThis.unmounted = globalThis.stores = globalThis.details = 0
  globalThis.dates = globalThis.buttons = 0
  installFederationComponents({ locks: { [src]: lock }, development: true, providers: hasButton
    ? [{ key: 'button', scope: 'cards', package: pkg, styles: [buttonStyle], load: () => host }] : [] })
  const runtime = globalThis[Symbol.for('wake.federation.components.v2')]
  await runtime.preload(src)
  expect(stores === 0 && dates === 0, 'preload evaluated business code or lazy share')
  const config = { colorMode: 'light', nonce: null }
  const props = { id: 'same' }
  function create() {
    const host = document.createElement('div')
    document.body.append(host)
    const abort = new AbortController()
    const title = document.createElement('span')
    const events = []
    const bridge = runtime.createBridge(src, {
      signal: abort.signal, emit(type, detail) { events.push({ type, detail }); return true }, onRemount() {},
    })
    return { host, abort, bridge, events, title, mount: () => bridge.mount(host, props, { config, slots: { title } }) }
  }
  const a = create(), b = create()
  const entered = Promise.withResolvers(), resume = Promise.withResolvers()
  globalThis.initializeStore = () => { entered.resolve(); return resume.promise }
  const first = a.mount()
  await entered.promise
  globalThis.initializeStore = async () => {}
  const y = await b.mount()
  expect(!a.host.shadowRoot.querySelector('input'), 'B can mount while A awaits its own store')
  resume.resolve()
  const x = await first
  expect(a.host.shadowRoot.mode === 'open' && a.host.shadowRoot !== b.host.shadowRoot, 'open roots')
  expect(a.title.parentNode === x.context.mountRoot && b.title.parentNode === y.context.mountRoot, 'per-root slots')
  const action = x.context.portalRoot.querySelector('button')
  action.click()
  expect(action.getRootNode() === a.host.shadowRoot && a.events[0]?.type === 'open' &&
    a.events[0].detail.id === props.id && !b.events.length, 'instance portal event')
  expect(x.button === y.button && (hasButton ? x.button === host.button && buttons === 0 : buttons === 1), 'provider choice')
  const expected = mode === 'esm' ? token.default : mode === 'cjs' ? cjs : x.button
  expect(x.tokenDefault === expected && y.tokenDefault === expected, mode + ' default import identity')
  expect(x.allTokens.default === expected && x.allTokens.button === x.button, mode + ' namespace')
  const dynamic = await x.tokens()
  expect(dynamic.default === expected && dynamic.button === x.button, mode + ' dynamic import')
  expect(await y.tokens() === dynamic, mode + ' dynamic import identity')
  x.bump()
  expect(x.revision() === 1 && y.revision() === 1, mode + ' named live binding')
  if (mode === 'esm') {
    token.bump()
    expect(x.allTokens.revision === 2 && y.revision() === 2 && dynamic.revision === 2, 'native namespace live binding')
  }
  expect(x.drafts !== y.drafts && stores === 2, 'two private stores')
  expect(x.signal === x.context.signal && x.signal !== y.signal, 'scope signal')
  for (const [instance, text] of [[x, 'A'], [y, 'B']]) {
    instance.input.value = text
    instance.input.dispatchEvent(new Event('input'))
    expect(getComputedStyle(instance.input).color === 'rgb(12, 34, 56)', 'critical styles')
    expect(getComputedStyle(instance.input).borderTopWidth === '7px', 'provider styles in each root')
  }
  y.input.focus()
  await b.bridge.update(props, { config: { colorMode: 'dark', nonce: null } })
  expect(y.context.config.colorMode === 'dark' && b.host.shadowRoot.activeElement === y.input, 'focus and config')
  expect(x.count() === 1 && y.count() === 1 && x.drafts.get('same') === 'A' && y.drafts.get('same') === 'B', 'live bindings')
  expect(dates === 0 && details === 0, 'cold dynamic graph')
  const pending = x.open().then(() => 'success', error => error.name)
  const alive = y.open()
  const concurrent = y.open()
  await fetch('/started')
  a.abort.abort()
  await a.bridge.unmount()
  action.click()
  expect(a.events.length === 1 && !b.events.length, 'no events after disposal')
  expect(x.signal.aborted && !y.signal.aborted && !a.host.shadowRoot.childNodes.length, 'cancel A')
  await fetch('/resume')
  const detail = await alive
  expect(detail === await concurrent, 'concurrent imports resolve to one instance namespace')
  expect(await pending === 'AbortError' && dates === 1 && details === 1, 'cancel private evaluation')
  expect(detail.drafts === y.drafts && detail.read('same') === 'B' && detail.date.button === y.button, 'private lazy store and nested share')
  expect((await y.openDate()).date === detail.date, 'direct dynamic share uses the selected provider')
  expect(await y.open() === detail && getComputedStyle(y.input).backgroundColor === 'rgb(4, 5, 6)', 'lazy namespace and CSS')
  const broken = create()
  globalThis.initializeStore = async () => { throw Error('store unavailable') }
  const error = await broken.mount().then(() => null, e => e)
  expect(error?.cause?.message === 'store unavailable' && !broken.host.shadowRoot.childNodes.length,
    'failed private initialization cleans only this instance')
  await broken.bridge.unmount()
  globalThis.initializeStore = async () => {}
  const c = create()
  b.host.shadowRoot.append(c.host)
  const z = await c.mount()
  expect(c.host.getRootNode() === b.host.shadowRoot && c.host.shadowRoot !== b.host.shadowRoot, 'nested roots')
  expect(z.count() === 0 && z.drafts.size === 0 && stores === 3, 'fresh remount')
  z.input.value = 'C'
  z.input.dispatchEvent(new Event('input'))
  const other = await z.open()
  expect(other !== detail && other.read('same') === 'C' && detail.read('same') === 'B' &&
    dates === 1 && details === 2 && other.date === detail.date, 'reused factory, private lazy closure')
  await c.bridge.unmount()
  expect(!c.host.shadowRoot.adoptedStyleSheets.length && getComputedStyle(y.input).borderTopWidth === '7px',
    'nested cleanup preserves the parent stylesheet')
  await b.bridge.unmount()
  expect(disposed === 3 && unmounted === 3 && !b.host.shadowRoot.childNodes.length &&
    !c.host.shadowRoot.childNodes.length && !document.head.querySelector('link'), 'teardown')
}

test('compiled URL components in Chromium share factories and isolate state across cancellation', { timeout: 90000 }, async t => {
  const root = await mkdtemp(join(tmpdir(), 'wake-v2-'))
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
      events: { open: { id: 'string' } }, slots: ['title'] },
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
  await write('store.ts', 'await globalThis.initializeStore(); globalThis.stores++; export const drafts = new Map(); export let count = 0; export function save(k, v) { drafts.set(k,v); count++ }')
  await write('card.css', '.card{color:rgb(12,34,56)}')
  await write('detail.ts', 'import {drafts} from "./store"; import {date} from "date"; import "./detail.css"; globalThis.details++; export {drafts, date}; export function read(k) { return drafts.get(k) }')
  await write('detail.css', '.card{background-color:rgb(4,5,6)}')
  execFileSync(process.env.WAKE_CLI, ['federation', 'build', root, '--components', 'components.json', '--cache'])
  const out = join(root, 'dist-federation')
  const lock = JSON.parse(await readFile(join(out, 'wake-components.lock.json')))[key]
  execFileSync(process.env.WAKE_CLI, ['federation', 'build', root, '--components', 'components.json', '--cache'])
  assert.deepEqual(JSON.parse(await readFile(join(out, 'wake-components.lock.json')))[key], lock)
  const release = '/releases/' + lock.buildId + '/'
  const manifest = JSON.parse(await readFile(join(out, release, 'manifest.json')))
  const graph = manifest.exposes['./Card'].graph
  assert.deepEqual(graph.map(c => c.shared), [['button'], ['date']])
  const button = release + manifest.shared.button.fallback[0].script.url
  const date = release + manifest.shared.date.fallback[0].script.url
  const lazy = release + graph[1].script.url
  for (const url of [graph[0].script.url, graph[1].script.url, manifest.shared.date.fallback[0].script.url]) {
    assert.doesNotMatch(await readFile(join(out, release, url), 'utf8'), /REMOTE_BUTTON/)
  }
  for (const mode of ['esm', 'cjs', 'missing']) {
    const provided = mode !== 'missing'
    const requests = []
    const done = Promise.withResolvers(), started = Promise.withResolvers(), resume = Promise.withResolvers()
    const server = createServer(async (req, res) => {
      const url = req.url
      requests.push(req.method + ' ' + url)
      if (url === '/') res.setHeader('Set-Cookie', 'preview=active; Path=/; HttpOnly; SameSite=Lax')
      if (url.startsWith(release) && req.headers.cookie !== 'preview=active') {
        res.writeHead(401)
        res.end()
        return done.reject(Error('Missing preview cookie on ' + req.method + ' ' + url))
      }
      const send = (type, data) => {
        res.writeHead(200, { 'content-type': type, 'content-length': Buffer.byteLength(data) })
        res.end(data)
      }
      if (url === '/host.mjs') return send('text/javascript', 'export default {}; export const button = {}; ' + exports)
      if (url === '/') return send('text/html', '<!doctype html><body><script type="module">import * as token from "/host.mjs"; (' +
        exercise.toString() + ')(' + JSON.stringify(mode) + ',' + JSON.stringify(lock) + ',' +
        JSON.stringify(manifest.shared.button.package) + ',token).then(()=>fetch("/ok"),e=>fetch("/err",{method:"POST",body:String(e)+" "+e.stack}))</script>')
      if (url === '/started') { await started.promise; return res.end() }
      if (url === '/resume') { resume.resolve(); return res.end() }
      if (url === '/ok') { res.end(); return done.resolve() }
      if (url === '/err') {
        let error = ''
        for await (const part of req) error += part
        res.end()
        return done.reject(Error(error))
      }
      if (url === lazy && req.method === 'GET') { started.resolve(); await resume.promise }
      if (!/^\/[a-zA-Z0-9/_.-]+$/.test(url) || url.includes('..')) { res.writeHead(400); return res.end() }
      try {
        const file = url.startsWith('/runtime/') ? join(import.meta.dirname, '../dist', url.slice(9)) : join(out, url)
        const body = await readFile(file)
        send(url.endsWith('.mjs') ? 'text/javascript' : url.endsWith('.css') ? 'text/css' : 'application/json', body)
      } catch { res.writeHead(404); res.end() }
    })
    server.listen(0, '127.0.0.1')
    await once(server, 'listening')
    const browser = spawn(process.env.WAKE_SYSTEM_BROWSER_PATH, ['--headless', '--no-first-run', '--disable-background-networking',
      '--user-data-dir=' + join(root, 'profile-' + mode), 'http://127.0.0.1:' + server.address().port],
    { windowsHide: true, stdio: 'ignore' })
    browser.on('error', done.reject)
    const timer = setTimeout(() => done.reject(Error('Chromium timeout ' + JSON.stringify(requests))), 30000)
    try {
      await done.promise
      for (const method of ['HEAD', 'GET']) {
        assert.equal(requests.filter(r => r === method + ' ' + button).length, provided ? 0 : 1)
      }
      const buttonCss = release + manifest.shared.button.fallback[0].css[0].url
      assert.equal(requests.filter(r => r === 'HEAD ' + buttonCss).length, provided ? 0 : 1)
      assert.equal(requests.includes('GET ' + buttonCss), !provided)
      for (const url of [date, lazy, release + graph[0].script.url]) {
        assert.equal(requests.filter(r => r === 'GET ' + url).length, 1, url)
        assert.equal(requests.filter(r => r === 'HEAD ' + url).length, 1, url)
      }
    } finally {
      clearTimeout(timer)
      started.resolve()
      resume.resolve()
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
    components['./C' + i] = { path: 'cards/C' + i, apiMajor: 1, adapter: 'lifecycle',
      frequency: i, ...(i < 10 ? { loadGroup: 'orders' } : {}) }
    await writeFile(join(root, 'c' + i + '.ts'), `import './card.css'
      globalThis.runs++
      const state = {}
      export default { mount(){ return { state, id: ${i} } }, update(){}, unmount(){} }`)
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
  async function run(records) {
    const { installFederationComponents } = await import('/runtime/federation-components.mjs')
    const locks = Object.fromEntries(Object.entries(records).map(([k,v]) => [location.origin + '/' + k,v]))
    const runtime = installFederationComponents({ locks, development: true, sharedStyles: true })
    const urls = Object.keys(locks)
    globalThis.runs = 0
    await runtime.preloadMany([...urls, ...urls])
    if (globalThis.runs) throw Error('preload evaluated factory')
    const states = new Set()
    const sheets = new Set()
    for (const url of [...urls, urls[0]]) {
      const host = document.body.appendChild(document.createElement('div'))
      const bridge = runtime.createBridge(url, { signal: new AbortController().signal, emit(){}, onRemount(){} })
      const result = await bridge.mount(host, {}, { slots: {}, config: {} })
      if (!url.endsWith('/C' + result.id) || states.has(result.state)) throw Error('crossed factory slots')
      states.add(result.state)
      if (getComputedStyle(host).color !== 'rgb(1, 2, 3)') throw Error('missing style')
      sheets.add(host.shadowRoot.adoptedStyleSheets[0])
      await bridge.unmount()
    }
    if (states.size !== 51 || sheets.size !== 1 || sheets.has(undefined)) throw Error('bad reuse')
  }
  const requests = []
  const done = Promise.withResolvers()
  const server = createServer(async (req, res) => {
    const url = req.url
    const send = (type, data) => {
      res.writeHead(200, { 'content-type': type, 'content-length': Buffer.byteLength(data) })
      res.end(data)
    }
    if (url === '/') return send('text/html', '<!doctype html><body><script type="module">(' +
      run.toString() + ')(' + JSON.stringify(locks) + ').then(()=>fetch("/ok"),e=>fetch("/err",{method:"POST",body:String(e)+" "+e.stack}))</script>')
    if (url === '/ok') { res.end(); return done.resolve() }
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
      const body = await readFile(runtime ? join(import.meta.dirname, '../dist', url.slice(9)) : join(out, url))
      send(url.endsWith('.mjs') ? 'text/javascript' : url.endsWith('.css') ? 'text/css' : 'application/json', body)
    } catch { res.writeHead(404); res.end() }
  })
  server.listen(0, '127.0.0.1')
  await once(server, 'listening')
  const browser = spawn(process.env.WAKE_SYSTEM_BROWSER_PATH, ['--headless', '--no-first-run', '--disable-background-networking',
    '--user-data-dir=' + join(root, 'profile'), 'http://127.0.0.1:' + server.address().port], { windowsHide: true, stdio: 'ignore' })
  browser.on('error', done.reject)
  const timer = setTimeout(() => done.reject(Error('Chromium timeout ' + JSON.stringify(requests))), 30000)
  try {
    await done.promise
    assert.deepEqual(requests.sort(), ['GET ' + base + 'manifest.json', ...manifest.packs.flatMap(p =>
      ['GET ' + base + p.script.url, 'HEAD ' + base + p.script.url])].sort())
  } finally {
    clearTimeout(timer)
    server.close()
    server.closeAllConnections()
    if (browser.exitCode === null && browser.kill()) await once(browser, 'exit')
  }
})
