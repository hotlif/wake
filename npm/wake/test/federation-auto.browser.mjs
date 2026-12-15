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
import { drafts } from 'stateful'
globalThis.evaluations++
export default {
  mount(ctx) {
    let write
    function App() {
      const [read,set] = useCell(ctx.config.colorMode)
      write = set
      return <Theme.Provider value={bind(() => read())}><Button /></Theme.Provider>
    }
    const stop = mount(ctx.mountRoot, <App />)
    return { drafts, Button, Theme, stop, write, mount, open: () => import('./more') }
  },
  update(instance, ctx) { instance.write(ctx.config.colorMode); flushSync() },
  unmount(instance) { instance.stop() }
}`

async function exercise(mode, lock, main) {
  const expect = (ok, label) => { if (!ok) throw Error(mode + ' ' + label) }
  const src = location.origin + '/orders/Card'
  globalThis.evaluations = globalThis.dates = globalThis.buttons = 0
  if (mode !== 'missing') await import(main)
  const { installFederationComponents } = globalThis.hostRuntime ?? await import('/runtime/federation-components.mjs')
  let providers = globalThis.hostProviders ?? []
  if (mode === 'partial') providers = providers.filter(p => p.key !== '@crab-dev/aot-dom/jsx-runtime')
  if (mode === 'split') providers = providers.map(p => p.key.endsWith('jsx-runtime') ? { ...p, source: {} } : p)
  if (mode === 'version') providers = providers.map(p => p.key.endsWith('jsx-runtime')
    ? { ...p, package: { ...p.package, version: '99.0.0' } } : p)
  if (mode === 'mixed') providers = providers.filter(p => p.key !== '@crab-dev/rc-button')
  if (mode === 'host') providers = providers.filter(p => p.key !== 'dayjs')
  if (mode === 'shell') providers = providers.filter(p => p.key.startsWith('@crab-dev/aot-dom'))
  const runtime = installFederationComponents({ locks: { [src]: lock }, development: true, providers })
  const mount = () => {
    const host = document.createElement('div')
    document.body.append(host)
    const bridge = runtime.createBridge(src, { signal: new AbortController().signal, emit: () => true, onRemount() {} })
    return { bridge, host, ready: bridge.mount(host, {}, { config: { colorMode: 'light' }, slots: {} }) }
  }
  const a = mount(), b = mount()
  if (['partial','split','version'].includes(mode)) {
    const failures = await Promise.allSettled([a.ready, b.ready])
    expect(failures.every(f => f.reason?.code === 'FED_COHERENCE_CONFLICT'), JSON.stringify(failures))
    expect(evaluations === 0 && dates === 0, 'no remote evaluation')
    return
  }
  const [x,y] = await Promise.all([a.ready,b.ready])
  expect(x.mount === y.mount && x.Button === y.Button && x.Theme === y.Theme, 'single shared graph')
  if (mode !== 'missing') {
    expect(x.mount === globalThis.hostMount && (mode === 'shell' || x.Theme === globalThis.hostTheme), 'actual host identity')
    if (mode === 'host' || mode === 'complete') expect(x.Button === globalThis.hostButton, 'host Button identity')
  }
  expect(x.drafts !== y.drafts && evaluations === 2 && dates === 0, 'private state and lazy package')
  const left = a.host.shadowRoot.querySelector('button'), right = b.host.shadowRoot.querySelector('button')
  expect(left.textContent === 'light' && right.textContent === 'light', 'hook and Context')
  expect(getComputedStyle(left).color === 'rgb(7, 8, 9)', 'provider CSS')
  await a.bridge.update({}, { config: { colorMode: 'dark' } })
  expect(left.textContent === 'dark' && right.textContent === 'light', 'isolated config')
  const [m,n] = await Promise.all([x.open(),y.open()])
  expect(m !== n && m.date === n.date && typeof m.date === 'function' && dates === 1, 'lazy singleton')
  if (mode === 'complete') expect(m.date === (await globalThis.openHostDate()).default, 'host CJS default')
  await a.bridge.unmount()
  expect(!a.host.shadowRoot.childNodes.length && right.textContent === 'light', 'independent teardown')
  await b.bridge.unmount()
}

test('auto shares preserve one AOT + JSX graph across host, missing, partial and incompatible providers', { timeout: 150000 }, async t => {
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
    await pkg('@crab-dev/css', 'export const defineTokens = value => value')
    await pkg('@crab-dev/rc-token-global', "import {defineTokens} from '@crab-dev/css';export default defineTokens({size:{md:'8px'}})")
    await pkg('@crab-dev/rc-token-semantic', "import {defineTokens} from '@crab-dev/css';import palette from '@crab-dev/rc-token-global';export default defineTokens({gap:palette.size.md})")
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
    await pkg('dayjs','globalThis.dates++; module.exports = function dayjs() {}')
    await pkg('stateful','export const drafts = new Map()')
  }
  await write(join(remote,'wake.config.toml'), "[federation]\nenabled=true\nname='orders'\n[federation.exposes.Card]\nmode='isolated'\nscope='cards'\nentry='card.tsx'\n")
  await write(join(remote,'card.tsx'), entry)
  await write(join(remote,'barrel.ts'), "import Button from '@crab-dev/rc-button'; export {Button}")
  await write(join(remote,'more.ts'), "import date from 'dayjs';export {date}")
  await write(join(remote,'components.json'), JSON.stringify({ publisher:'acme', components:{ './Card':{path:key,apiMajor:1,adapter:'crab-realm'} } }))
  const build = (project, file) => cli(['federation','build',project,'--components',file,'--cache'])
  build(remote, 'components.json')
  const out = join(remote,'dist-federation')
  const json = async path => JSON.parse(await readFile(join(out,path)))
  const lock = (await json('wake-components.lock.json'))[key]
  const base = '/releases/' + lock.buildId + '/'
  const manifest = await json(base + 'manifest.json')
  const {shared} = manifest
  assert.deepEqual(Object.keys(shared).sort(), [aot,jsx,button,context,'dayjs'].sort())
  assert.ok(shared[aot].group && shared[aot].group === shared[jsx].group)
  assert.deepEqual(shared[aot].fallback, shared[jsx].fallback)
  assert.ok(manifest.exposes['./Card'].graph[0].shared.includes(jsx), 'compiler injected JSX runtime')
  assert.deepEqual(manifest.exposes['./Card'].graph[1].shared, ['dayjs'])
  build(remote, 'components.json')
  assert.deepEqual((await json('wake-components.lock.json'))[key],lock)
  await write(join(host,'host.json'), JSON.stringify({host:{entry:'app.ts',scope:'cards'}}))
  const startup = "import Button from '@crab-dev/rc-button';import { mount } from '@crab-dev/aot-dom';globalThis.hostButton=Button;globalThis.hostMount=mount;"
  await write(join(host,'app.ts'), startup + "globalThis.openHostDate=()=>import('dayjs')")
  build(host,'host.json')
  const table = await readFile(join(host,'dist-federation/providers.mjs'),'utf8')
  assert.ok(table.includes(context) && table.includes('dayjs') && !table.includes(root.replaceAll('\\','/')))
  for (const name of ['federation','federation-dom','federation-component-loader','federation-component-shares','federation-components']) {
    await cp(join(import.meta.dirname,'../dist',name + '.mjs'),join(host,name + '.mjs'))
  }
  await write(join(host,'main.ts'), "import './app';import {Theme} from '@crab-dev/rc-config-provider';import {providers} from './dist-federation/providers.mjs';import * as runtime from './federation-components.mjs';globalThis.hostRuntime=runtime;globalThis.hostProviders=providers;globalThis.hostTheme=Theme")
  await write(join(host,'wake.config.toml'), '')
  execFileSync(process.env.WAKE_CLI,['build','main.ts','--outdir','dist-app'],{cwd:host})
  const html = await readFile(join(host,'dist-app/index.html'),'utf8')
  const main = html.match(/<script[^>]*src="([^"]+\.js)"/)?.[1]
  assert.ok(main, html)
  // A fully synchronous app can omit __esModule for internal ESM and lower
  // dynamic imports of startup dependencies to promiseResolve(require(id)).
  await write(join(host,'app.ts'), startup)
  build(host,'host.json')
  execFileSync(process.env.WAKE_CLI,['build','main.ts','--outdir','dist-eager'],{cwd:host})
  const eager = (await readFile(join(host,'dist-eager/index.html'),'utf8')).match(/<script[^>]*src="([^"]+\.js)"/)?.[1]
  assert.ok(eager)
  for (const mode of ['host','complete','missing','mixed','shell','partial','split','version']) {
    const requests = []
    const done = Promise.withResolvers()
    const server = createServer(async (req,res) => {
      const url = req.url
      requests.push(req.method + ' ' + url)
      if (url === '/ok') { res.end();return done.resolve() }
      if (url === '/err') {
        let error = ''
        for await (const part of req) error += part
        res.end()
        return done.reject(Error(mode + ': ' + error))
      }
      const send = (type, data) => {
        res.writeHead(200, { 'content-type':type, 'content-length':Buffer.byteLength(data) })
        res.end(data)
      }
      if (url === '/') return send('text/html','<!doctype html><body><script type="module">(' + exercise.toString() +
        ')(' + JSON.stringify(mode) + ',' + JSON.stringify(lock) + ',' + JSON.stringify(new URL(mode === 'host' ? eager : main,'http://localhost').pathname) +
        ').then(()=>fetch("/ok"),e=>fetch("/err",{method:"POST",body:String(e)+" "+e.stack+" "+e.cause?.stack}))</script>')
      if (!/^\/[a-zA-Z0-9/_.-]+$/.test(url) || url.includes('..')) { res.writeHead(400);return res.end() }
      try {
        const file = url.startsWith('/runtime/') ? join(import.meta.dirname,'../dist',url.slice(9))
          : join(url.startsWith('/releases/') || url === '/' + key ? out : join(host,mode === 'host' ? 'dist-eager' : 'dist-app'),url)
        send(url.endsWith('.js') || url.endsWith('.mjs') ? 'text/javascript' : url.endsWith('.css') ? 'text/css' : 'application/json',await readFile(file))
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
      for (const name of [aot,button,context,'dayjs']) {
        const chunk = shared[name].fallback[0]
        const needed = mode === 'missing' || mode === 'mixed' && name === button ||
          mode === 'shell' && name !== aot ||
          mode === 'host' && name === 'dayjs'
        for (const method of ['HEAD','GET']) {
          assert.equal(requests.filter(r => r === method + ' ' + base + chunk.script.url).length, needed ? 1 : 0, mode + ' ' + name)
          for (const css of chunk.css) assert.equal(requests.includes(method + ' ' + base + css.url), needed)
        }
      }
    } finally {
      clearTimeout(timer)
      server.close()
      server.closeAllConnections()
      if (browser.exitCode === null && browser.kill()) await once(browser,'exit')
    }
  }
})
