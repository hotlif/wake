import { importMap, runtimeFile } from './runtime.mjs'
// Real automatic provider discovery, independent installations, and production TSX.
import assert from 'node:assert/strict'
import { execFileSync, spawn } from 'node:child_process'
import { once } from 'node:events'
import { cp, mkdir, mkdtemp, readFile, rm, writeFile } from 'node:fs/promises'
import { createServer } from 'node:http'
import { tmpdir } from 'node:os'
import { dirname, join } from 'node:path'
import { test } from 'node:test'

const aot = '@crab-dev/aot-dom'
const jsx = aot + '/jsx-runtime'
const button = '@crab-dev/rc-button'
const context = '@crab-dev/rc-config-provider'
const key = 'orders/Card'
const entry = `
import { mount, useCell, flushSync, bind } from '@crab-dev/aot-dom'
import { Theme } from '@crab-dev/rc-config-provider'
import { Button } from './barrel'
import { drafts } from '@crab-dev/rc-drafts'
globalThis.evaluations = (globalThis.evaluations || 0) + 1
function report(ctx) {
  const button = ctx.mountRoot.querySelector('button')
  ctx.emit('render', { value: button.textContent, color: getComputedStyle(button).color })
}
export default {
  mount(ctx) {
    let write
    function App() {
      const [read,set] = useCell(ctx.config.colorMode)
      write = set
      return <Theme.Provider value={bind(() => read())}><Button /></Theme.Provider>
    }
    const stop = mount(ctx.mountRoot, <App />)
    mount(ctx.portalRoot, <button onClick={() => import('./dialog')}>Open</button>)
    report(ctx)
    return { drafts, Button, Theme, stop, write, mount, open: () => import('./more') }
  },
  async update(instance, ctx) {
    const trigger = ctx.portalRoot.querySelector('button')
    if (ctx.config.colorMode === 'pass') {
      trigger.dispatchEvent(new Event('pointerover', { bubbles:true }))
      trigger.dispatchEvent(new Event('pointerout', { bubbles:true }))
      return
    }
    if (ctx.config.colorMode === 'hover') {
      trigger.dispatchEvent(new Event('pointerover', { bubbles:true }))
      return
    }
    if (ctx.config.colorMode === 'click') {
      if (globalThis.dialog || getComputedStyle(trigger).getPropertyValue('--dialog')) throw Error('early effect')
      trigger.click()
      for(let i=0;i<100 && !globalThis.dialog;i++) await new Promise(ok=>setTimeout(ok,10))
      if(!globalThis.dialog || !getComputedStyle(trigger).getPropertyValue('--dialog')) throw Error('missing effect')
      return
    }
    const detail = await instance.open()
    if (typeof detail.date !== 'function') throw Error('lazy share')
    if (ctx.config.colorMode === 'skip') return
    if ((await detail.date()).answer !== 42 || getComputedStyle(ctx.mountRoot.querySelector('button')).getPropertyValue('--lazy').trim() !== 'ready') throw Error('nested lazy CSS')
    instance.write(ctx.config.colorMode); flushSync(); report(ctx)
  },
  unmount(instance) { instance.stop() }
}`

async function exercise(mode, lock, main) {
  const expect = (ok, label) => { if (!ok) throw Error(mode + ' ' + label) }
  const src = location.origin + '/orders/Card'
  if (mode === 'host') await import(main)
  const { installFederationComponents } = globalThis.hostRuntime ?? await import('/runtime/federation-components.mjs')
  const plan = mode.startsWith('unified') ? (await import('/local/host.mjs')).default : undefined
  if (plan) {
    const invalid = installFederationComponents({ development: true, host: { ...plan, base: 'https://guest.invalid/host.mjs' } })
    await invalid.ready.then(() => { throw Error('foreign host accepted') }, () => {})
  }
  const dependencies = mode === 'reload'
    ? (await import('@crab-dev/dependencies/runtime')).createDependencyCenter({ persistent: true }) : undefined
  const runtime = installFederationComponents({ development: true, dependencies, host: plan, intentPrefetch: mode === 'unified', locks: { [src]: lock } })
  expect(await runtime.ready === undefined, 'no retained entry exports')
  if (plan) {
    expect(!globalThis.parentRan && !globalThis.childRan, 'lazy pair executed at startup')
    const [first, second] = await Promise.all([openPair(), openPair()])
    expect(first === second && (await first.result).answer === 42, 'concurrent lazy pair')
    expect(globalThis.childRan === 42 && !globalThis.otherRan, 'lazy ordering and independent boundary')
  }
  if (plan) expect(typeof globalThis.hostButton === 'function' && typeof globalThis.hostMount === 'function', 'static imports')
  if (mode === 'host' || plan) await runtime.preload(src)
  async function mount(colorMode) {
    const host = document.body.appendChild(document.createElement('div'))
    const log = []
    const bridge = runtime.createBridge(src, { signal: new AbortController().signal,
      onRemount() {}, emit(type, value) { log.push(value); return true } })
    await bridge.mount(host, {}, { slots: {}, config: { colorMode } })
    const frame = host.querySelector('iframe')
    expect(frame && !frame.hasAttribute('src') && frame.sandbox.value === 'allow-scripts', 'sandbox required')
    expect(!frame.contentDocument && !globalThis.evaluations, 'opaque realm')
    expect(log[0].value === colorMode && log[0].color === 'rgb(7, 8, 9)', 'AOT and CSS')
    return { bridge, host, log }
  }
  if (mode === 'reload') {
    const card = await mount('light')
    await card.bridge.update({}, { config: { colorMode: 'updated' } })
    await card.bridge.unmount()
    runtime.dispose()
    dependencies.dispose()
    if (!sessionStorage.reloaded) {
      sessionStorage.reloaded = 'yes'
      location.reload()
      await new Promise(() => {})
    }
    return
  }
  if (mode.startsWith('network')) {
    const start = performance.now()
    const a = await mount('light')
    const mounted = performance.now()
    await a.bridge.update({}, { config: { colorMode: 'updated' } })
    expect(a.log[1].value === 'updated', 'lazy update')
    const updated = performance.now()
    await a.bridge.unmount()
    const again = performance.now()
    const b = await mount('dark')
    const warm = performance.now()
    await b.bridge.unmount()
    runtime.dispose()
    return { mount: mounted - start, update: updated - mounted, warm: warm - again }
  }
  let reads = 0
  function watch(event) {
    if (event.origin === 'null') event.ports[0]?.addEventListener('message', ({ data }) => {
      if (data.kind === 'asset') reads++
    })
  }
  addEventListener('message', watch)
  const [a, b] = await Promise.all([mount('light'), mount('dark')])
  removeEventListener('message', watch)
  if (mode !== 'missing') expect(reads === 0, 'preloaded static graph requires no extra asset messages: ' + reads)
  let clickMs
  if (plan) {
    expect((await fetch('/dialog-count')).status === 204, 'dialog fetched on mount')
    await a.bridge.update({}, { config: { colorMode: 'pass' } })
    await new Promise(ok => setTimeout(ok, 200))
    expect((await fetch('/dialog-count')).status === 204, 'fleeting hover started a request')
    await a.bridge.update({}, { config: { colorMode: 'hover' } })
    await new Promise(ok => setTimeout(ok, 600))
    expect((await fetch('/dialog-count')).status === (mode === 'unified' ? 200 : 204), 'intent request policy')
    const start = performance.now()
    await a.bridge.update({}, { config: { colorMode: 'click' } })
    clickMs = performance.now() - start
    await a.bridge.update({}, { config: { colorMode: 'skip' } })
    expect((await fetch('/check-lazy')).ok, 'unused function fetched lazy assets')
  }
  await a.bridge.update({}, { config: { colorMode: 'updated' } })
  expect(a.log[1].value === 'updated' && b.log.length === 1, 'private component state')
  await Promise.all([a.bridge.unmount(), b.bridge.unmount()])
  expect(!document.querySelector('iframe'), 'destroyed')
  runtime.dispose()
  expect(!globalThis[Symbol.for('wake.federation.factories.v1')] && !document.head.querySelector('style'), 'released factories and CSS')
  if (plan) return { clickMs }
}

test('sandbox loads private AOT + JSX groups through native and bundled hosts', { timeout: 420000 }, t => run(t, false))
test('unconditional chain downloads together without executing child early', { timeout: 420000 }, t => run(t, true))

async function run(t, immediate) {
  const rounds = Number(process.env.WAKE_NETWORK_BENCH || 0)
  const root = await mkdtemp(join(tmpdir(), 'wake-auto-'))
  t.after(() => rm(root, { recursive: true, force: true, maxRetries: 5 }))
  const write = async (path, body) => {
    await mkdir(dirname(path), { recursive: true })
    await writeFile(path, body)
  }
  const remote = join(root, 'remote'), host = join(root, 'host')
  const cli = args => execFileSync(process.env.WAKE_CLI, args, { cwd: root, encoding: 'utf8' })
  for (const project of [remote, host]) {
    const dir = join(project, 'node_modules')
    await cp(join(import.meta.dirname, '../../aot-dom/dist'), join(dir, aot, 'dist'), { recursive: true })
    await cp(join(import.meta.dirname, '../../aot-dom/package.json'), join(dir, aot, 'package.json'))
    async function pkg(name, code, extra = {}) {
      await write(join(dir, name, 'package.json'), JSON.stringify({ name, version: '1.2.3', main: './index.js', ...extra }))
      await write(join(dir, name, 'index.js'), code)
    }
    await pkg(context, "import { createContext } from '@crab-dev/aot-dom'; export const Theme = createContext('wrong')")
    await pkg('@crab-dev/rc-token-global', "export default {size:{md:'8px'}}")
    await pkg('@crab-dev/rc-token-semantic', "import palette from '@crab-dev/rc-token-global';export default {gap:palette.size.md}")
    await pkg(button, `import { useContextReader } from '@crab-dev/aot-dom'
import { jsx } from '@crab-dev/aot-dom/jsx-runtime'
import { Theme } from '@crab-dev/rc-config-provider'
import token from '@crab-dev/rc-token-semantic'
import './button.css'
globalThis.gap = token.gap
globalThis.buttons++
export default function Button(){const read = useContextReader(Theme);return jsx('button',{children:read})}`,
      { peerDependencies: { [aot]: '*' } })
    await write(join(dir,button,'button.css'), 'button { color: rgb(7, 8, 9) }')
    await pkg('dayjs', immediate
      ? "const later = import('./later.js'); globalThis.parentStarted=true; module.exports = function dayjs(){return later}"
      : "module.exports = function dayjs() {return import('./later.js')}")
    await write(join(dir,'dayjs/later.js'), "import './later.css';" +
      (immediate ? "if(!globalThis.parentStarted)throw Error('early execution');" : '') + 'export const answer=42')
    await write(join(dir,'dayjs/later.css'), 'button{--lazy:ready}')
    await pkg('@crab-dev/rc-drafts', "export { drafts } from './state.js'")
    await write(join(dir,'@crab-dev/rc-drafts/state.js'), "import {onDispose} from '@crab-dev/federation/instance';export const drafts=new Map();onDispose(()=>drafts.clear())")
  }
  await write(join(remote,'wake.config.toml'), "[federation]\nenabled=true\nname='orders'\n[federation.exposes.Card]\nmode='isolated'\nscope='cards'\nentry='card.tsx'\n")
  await write(join(remote,'card.tsx'), entry)
  await write(join(remote,'dialog.ts'), "import './dialog.css';globalThis.dialog = true")
  await write(join(remote,'dialog.css'), "button{--dialog:ready}")
  await write(join(remote,'barrel.ts'), "import Button from '@crab-dev/rc-button'; export {Button}")
  await write(join(remote,'more.ts'), "import date from 'dayjs';export {date}")
  const publication = { publisher:'acme', components:{ './Card':{path:key,apiMajor:1,adapter:'crab-realm', events:{render:{value:'string',color:'string'}}} } }
  await write(join(remote,'components.json'), JSON.stringify(publication))
  const build = (project, file) => cli(['federation','build',project,'--components',file,'--cache'])
  build(remote, 'components.json')
  const out = join(remote,'dist-federation')
  const json = async path => JSON.parse(await readFile(join(out,path)))
  const lock = (await json('wake-components.lock.json'))[key]
  await write(join(remote, 'conflict.json'), JSON.stringify({
    ...publication, sharing: { include: ['@crab-dev/rc-drafts'] },
  }))
  assert.throws(() => execFileSync(process.env.WAKE_CLI,
    ['federation', 'build', remote, '--components', 'conflict.json', '--cache'],
    { cwd: root, stdio: 'pipe' }), /shared provider @crab-dev\/rc-drafts depends on a private module/)
  assert.deepEqual((await json('wake-components.lock.json'))[key], lock)
  const base = '/releases/' + lock.buildId + '/'
  const manifest = await json(base + 'manifest.json')
  const {shared} = manifest
  assert.deepEqual(Object.keys(shared).sort(), [aot,jsx,button,context,'dayjs'].sort())
  assert.ok(shared[aot].group && shared[aot].group === shared[jsx].group)
  assert.deepEqual(shared[aot].fallback, shared[jsx].fallback)
  assert.ok(manifest.exposes['./Card'].graph[0].shared.includes(jsx), 'compiler injected JSX runtime')
  const remoteGraph = manifest.exposes['./Card'].graph
  assert.ok(remoteGraph.some(chunk => chunk.shared.includes('dayjs')))
  const hints = Object.values(remoteGraph[0].intents ?? {})
  assert.equal(hints.length, 1)
  const dialog = remoteGraph[hints[0]]
  const dialogRequests = [dialog.script, ...dialog.css].map(asset => 'GET ' + join(base, asset.url))
  build(remote, 'components.json')
  assert.deepEqual((await json('wake-components.lock.json'))[key],lock)
  await write(join(host,'host.json'), JSON.stringify({host:{entry:'app.ts',scope:'main'}}))
  const startup = "import Button from '@crab-dev/rc-button';import { mount } from '@crab-dev/aot-dom';globalThis.hostButton=Button;globalThis.hostMount=mount;"
  await write(join(host,'app.ts'), startup + "globalThis.openHostDate=()=>import('dayjs')")
  build(host,'host.json')
  const table = await readFile(join(host,'dist-federation/providers.mjs'),'utf8')
  assert.ok(table.includes(context) && table.includes('dayjs') && !table.includes(root.replaceAll('\\','/')))
  const deps = join(host, 'node_modules/@crab-dev/dependencies')
  await mkdir(join(deps, 'dist'), { recursive: true })
  await cp(join(import.meta.dirname, '../../dependencies/package.json'), join(deps, 'package.json'))
  for (const name of ['dependency-center.mjs', 'range.mjs']) {
    await cp(runtimeFile(name), join(deps, 'dist', name))
  }
  for (const name of ['bridge-values','federation-component-contract','federation-component-loader','federation-frame','federation-components']) {
    await cp(join(import.meta.dirname,'../dist',name + '.mjs'),join(host,name + '.mjs'))
  }
  await write(join(host,'main.ts'), "import './app';import {Theme} from '@crab-dev/rc-config-provider';import {providers} from './dist-federation/providers.mjs';import * as runtime from './federation-components.mjs';globalThis.hostRuntime=runtime;globalThis.hostProviders=providers;globalThis.hostTheme=Theme")
  await write(join(host,'wake.config.toml'), '')
  execFileSync(process.env.WAKE_CLI,['build','main.ts','--outdir','dist-app'],{cwd:host})
  const html = await readFile(join(host,'dist-app/index.html'),'utf8')
  const main = html.match(/<script[^>]*src="([^"]+\.js(?:\?wake=[a-f0-9]{32})?)"/)?.[1]
  assert.ok(main, html)
  // A fully synchronous app can omit __esModule for internal ESM and lower
  // dynamic imports of startup dependencies to promiseResolve(require(id)).
  await write(join(host,'parent.js'), "export const result = import('./child.js');globalThis.parentRan = true")
  await write(join(host,'child.js'), "globalThis.childRan = globalThis.parentRan ? 42 : -1;export const answer = 42")
  await write(join(host,'other.js'), "globalThis.otherRan = true")
  await write(join(host,'app.ts'), startup + "globalThis.openPair=()=>import('./parent.js');globalThis.other=()=>import('./other.js')")
  build(host,'host.json')
  const { graph } = (await import(join(host,'dist-federation/host.mjs'))).default.plan
  assert.equal(graph.length, 4)
  const pair = graph.find(chunk => chunk.parallel != null)
  assert.ok(pair)
  t.diagnostic('lazy sizes ' + graph.slice(1).map(chunk => chunk.script.size))
  assert.equal(pair.script.url, graph[pair.parallel].script.url)
  assert.equal(new Set(graph.map(chunk => chunk.script.url)).size, 3)
  execFileSync(process.env.WAKE_CLI,['build','main.ts','--outdir','dist-eager'],{cwd:host})
  const eager = (await readFile(join(host,'dist-eager/index.html'),'utf8')).match(/<script[^>]*src="([^"]+\.js(?:\?wake=[a-f0-9]{32})?)"/)?.[1]
  assert.ok(eager)
  if (!rounds) assert.equal(shared.dayjs.fallback[0].parallel, immediate ? 1 : undefined)
  const profiles = [[0,0],[50,0],[100,0],[200,0],[300,0],[500,0],[300,1000],[300,5000]]
  const scenarios = rounds ? Array.from({length:rounds}, (_, i) =>
    (i % 2 ? [...profiles].reverse() : profiles).map(([delay,kbps]) =>
      ({mode:'network-' + i + '-' + delay + '-' + kbps, delay, kbps}))).flat()
    : (immediate ? ['missing'] : ['unified-control','unified','host','missing','reload']).map(mode => ({mode, delay:0, kbps:0}))
  for (const {mode, delay, kbps} of scenarios) {
    const requests = []
    const providerStarted = Promise.withResolvers()
    const lazyStyle = Promise.withResolvers()
    const lazy = shared.dayjs.fallback[1]
    const entryPath = join(base, manifest.exposes['./Card'].graph[0].script.url)
    const done = Promise.withResolvers()
    const server = createServer(async (req,res) => {
      const url = req.url.split('?', 1)[0]
      requests.push(req.method + ' ' + url)
      if (mode === 'missing') {
        if (url === join(base, lazy.css[0].url)) lazyStyle.resolve()
        if (immediate && url === join(base, shared.dayjs.fallback[0].script.url)) {
          const timer = setTimeout(() => {
            done.reject(Error('nested download stalled behind parent'))
            lazyStyle.resolve()
          }, 2000)
          await lazyStyle.promise
          clearTimeout(timer)
        }
        if (url === join(base, lazy.script.url)) {
          const timer = setTimeout(() => {
            done.reject(Error('lazy CSS blocked behind JS registration'))
            lazyStyle.resolve()
          }, 2000)
          await lazyStyle.promise
          clearTimeout(timer)
        }
        // With no preload, hold the entry until its static dependencies start.
        if (url.startsWith('/dependencies/')) providerStarted.resolve()
        if (url === entryPath) {
          const deadline = setTimeout(() => {
            done.reject(Error('static dependencies blocked behind the entry'))
            providerStarted.resolve()
          }, 3000)
          await providerStarted.promise
          clearTimeout(deadline)
        }
      }
      if (url === '/dialog-count') {
        res.writeHead(dialogRequests.every(path => requests.includes(path)) ? 200 : requests.some(path => dialogRequests.includes(path)) ? 206 : 204)
        return res.end()
      }
      if (url === '/check-lazy') {
        const fetched = [lazy.script, ...lazy.css].some(asset => requests.includes('GET ' + join(base, asset.url)))
        res.writeHead(fetched ? 409 : 204)
        return res.end()
      }
      if (url === '/ok') {
        let report = ''
        for await (const part of req) report += part
        if (mode.startsWith('unified')) t.diagnostic(mode + ' 300ms dialog response ' + report)
        if (rounds) t.diagnostic('NETWORK ' + JSON.stringify({ immediate, delay, kbps, ...JSON.parse(report) }))
        res.end()
        return done.resolve()
      }
      if (url === '/err') {
        let error = ''
        for await (const part of req) error += part
        res.end()
        return done.reject(Error(mode + ': ' + error))
      }
      const send = (type, data) => {
        if (mode === 'reload' && (url.startsWith('/dependencies/') || url.startsWith('/releases/'))) {
          res.setHeader('Cache-Control', 'public, max-age=0')
        }
        res.writeHead(200, { 'content-type':type, 'content-length':Buffer.byteLength(data) })
        res.end(data)
      }
      if (url === '/') return send('text/html','<!doctype html><body>' + importMap + '<script type="module">(' + exercise.toString() +
        ')(' + JSON.stringify(mode) + ',' + JSON.stringify(lock) + ',' + JSON.stringify(mode === 'host' ? eager : main) +
        ').then(report=>fetch("/ok",{method:"POST",body:JSON.stringify(report)}),e=>fetch("/err",{method:"POST",body:String(e)+" "+e.stack+" "+e.cause?.stack}))</script>')
      if (!/^\/[a-zA-Z0-9/_.-]+$/.test(url) || url.includes('..')) { res.writeHead(400);return res.end() }
      try {
        const file = url.startsWith('/runtime/') ? runtimeFile(url.slice(9))
          : url.startsWith('/local/') ? join(host,'dist-federation',url.slice(7))
          : join(url.startsWith('/releases/') || url.startsWith('/dependencies/') || url === '/' + key ? out : join(host,mode === 'host' ? 'dist-eager' : 'dist-app'),url)
        const body = await readFile(file)
        if (dialogRequests.includes('GET ' + url)) await new Promise(ok => setTimeout(ok, 300))
        if (rounds && !url.startsWith('/runtime/')) {
          // Per-response latency and serialization cost, not a shared link.
          await new Promise(ok => setTimeout(ok, delay + (kbps ? 8 * body.length / kbps : 0)))
        }
        send(url.endsWith('.js') || url.endsWith('.mjs') ? 'text/javascript' : url.endsWith('.css') ? 'text/css' : 'application/json',body)
      } catch { res.writeHead(404);res.end() }
    })
    server.listen(0,'127.0.0.1')
    await once(server,'listening')
    const browser = spawn(process.env.WAKE_SYSTEM_BROWSER_PATH, ['--headless','--no-first-run','--disable-background-networking',
      '--user-data-dir=' + join(root,'profile-' + mode),'http://127.0.0.1:' + server.address().port], { windowsHide:true, stdio:'ignore' })
    browser.on('error',done.reject)
    const timer = setTimeout(() => done.reject(Error(mode + ' timeout ' + JSON.stringify(requests))),18000)
    try {
      await done.promise
      for (const path of dialogRequests) assert.equal(requests.filter(r => r === path).length, mode.startsWith('unified') ? 1 : 0)
      if (mode.startsWith('unified')) assert.equal(requests.filter(r => r === 'GET /local/' + pair.script.url).length, 1)
      if (mode === 'reload') assert.equal(requests.filter(r => r === 'GET /').length, 2)
      assert.ok(!requests.includes('GET ' + base + 'manifest.json'), 'small index should avoid manifest request')
      assert.equal(requests.filter(r => r === 'GET ' + entryPath).length, 1)
      for (const name of [aot,button,context,'dayjs']) {
        for (const asset of shared[name].fallback.flatMap(chunk => [chunk.script, ...chunk.css])) {
          const path = join(base, asset.url)
          const matches = requests.filter(r => r === 'GET ' + path || r === 'GET /local' + path)
          assert.deepEqual(matches, ['GET ' + (mode.startsWith('unified') && name !== 'dayjs' ? '/local' : '') + path], mode + ' ' + name)
        }
      }
    } finally {
      clearTimeout(timer)
      server.close()
      server.closeAllConnections()
      if (browser.exitCode === null && browser.kill()) await once(browser,'exit')
    }
  }
}

test('single-pass JSX hints preserve source and skip indirect imports across cached edits', async t => {
  const root = await mkdtemp(join(tmpdir(), 'wake-click-'))
  t.after(() => rm(root, { recursive: true, force: true }))
  const pkg = join(root, 'node_modules', aot)
  await mkdir(pkg, { recursive: true })
  await cp(join(import.meta.dirname, '../../aot-dom/dist'), join(pkg, 'dist'), { recursive: true })
  await cp(join(import.meta.dirname, '../../aot-dom/package.json'), join(pkg, 'package.json'))
  await writeFile(join(root, 'host.json'), JSON.stringify({ host: { entry: 'index.jsx', scope: 'app' } }))
  await writeFile(join(root, 'wake.config.toml'), '')
  await writeFile(join(root, 'dialog.js'), 'export default 42')
  const handlers = [
    ['<a onClick={() => import("./dialog.js")}>Open</a>', true],
    ['<button onClick={() => flag && import("./dialog.js")}/>', false],
    ['<button {...props} onClick={() => import("./dialog.js")}/>', false],
    ['<Widget onClick={() => import("./dialog.js")}/>', false],
    ['<button onClick={() => import("./dialog.js")}/>', true],
  ]
  for (const [i, [element, eligible]] of handlers.entries()) {
    const source = '/* 中文 🚀 */\r\nglobalThis.view = (props, Widget, flag) => ' + element
    await writeFile(join(root, 'index.jsx'), source)
    execFileSync(process.env.WAKE_CLI, ['federation', 'build', root, '--components', 'host.json',
      '--cache', '--sourcemap'], { cwd: root })
    const out = join(root, 'dist-federation')
    const { plan } = (await import(join(out, 'host.mjs') + '?' + i)).default
    const [entry] = plan.graph
    assert.equal(plan.graph.length, 2)
    assert.deepEqual(Object.values(entry.intents ?? {}), eligible ? [1] : [], element)
    const script = join(out, entry.script.url)
    assert.equal((await readFile(script, 'utf8')).includes('data-wake-intent'), eligible)
    const map = JSON.parse(await readFile(script + '.map', 'utf8'))
    assert.ok(map.sourcesContent.includes(source))
  }
})
