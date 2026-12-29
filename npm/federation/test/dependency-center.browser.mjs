import { createHash } from 'node:crypto'
import { spawn } from "node:child_process"
import { once } from "node:events"
import { createServer } from "node:http"
import { importMap, runtimeFile } from "./runtime.mjs"
import assert from 'node:assert/strict'
import { execFileSync } from 'node:child_process'
import { mkdir, mkdtemp, readdir, readFile, rm, writeFile } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { test } from 'node:test'
import { installFederationComponents } from '@crab-dev/federation'

test('one container binds different versions and reuses immutable bytes across releases', async t => {
  const root = await mkdtemp(join(tmpdir(), 'wake-center-'))
  t.after(() => rm(root, { recursive: true, force: true }))
  const out = join(root, 'dist-federation')
  const origin = 'https://cdn.test/'
  const json = async path => JSON.parse(await readFile(join(out, path)))
  let config = "[federation]\nenabled=true\nname='store'\n"
  const components = {}
  for (const [name, version] of [['A', 1], ['B', 2], ['C', 1]]) {
    config += `[federation.exposes.${name}]\nentry='${name}/entry.js'\nmode='isolated'\nscope='cards'\n`
    const pkg = join(root, name, 'node_modules/dayjs')
    await mkdir(pkg, { recursive: true })
    await writeFile(join(pkg, 'package.json'), JSON.stringify({ name: 'dayjs', version: version + '.0.0', main: 'index.js' }))
    await writeFile(join(pkg, 'index.js'), 'export default ' + version)
    await writeFile(join(root, name, 'entry.js'), "import value from 'dayjs';export default {mount(){return value},update(){},unmount(){}}")
    components['./' + name] = { path: name, apiMajor: 1, adapter: 'lifecycle' }
  }
  await writeFile(join(root, 'wake.config.toml'), config)
  async function build() {
    await writeFile(join(root, 'publish.json'), JSON.stringify({ publisher: 'shop', components }))
    execFileSync(process.env.WAKE_CLI, ['federation','build',root,'--components','publish.json'])
    return json('wake-components.lock.json')
  }
  const locks = await build()
  const urls = []
  for (const name of ['A','B','C']) {
    const descriptor = JSON.parse(locks[name].descriptor)
    const manifest = await json(descriptor.manifest)
    const provider = manifest.shared.dayjs
    assert.equal(provider.package.version, name === 'B' ? '2.0.0' : '1.0.0')
    const url = new URL(provider.fallback[0].script.url, origin + descriptor.manifest).pathname
    assert.match(url, /^\/dependencies\/[a-f0-9]{96}\.mjs$/)
    urls.push(url)
  }
  assert.equal(urls[0], urls[2])
  assert.notEqual(urls[0], urls[1])
  const traffic = []
  const page = { async fetch(url) {
    const path = new URL(url).pathname
    traffic.push(path)
    return new Response(await readFile(join(out, path)), {
      headers: { 'content-type': path.endsWith('.json') ? 'application/json' : 'text/javascript' },
    })
  } }
  const runtime = installFederationComponents({ global: page, locks:
    Object.fromEntries(Object.entries(locks).map(([k,v]) => [origin + k, v])) })
  await runtime.preload(origin + 'A')
  assert.equal(traffic.filter(path => path.endsWith('.json')).length, 1)
  assert.ok(!traffic.includes(urls[1]))
  await runtime.preloadMany([origin + 'B', origin + 'C'])
  assert.deepEqual(traffic.filter(path => path.startsWith('/dependencies/')).sort(), urls.slice(0,2).sort())
  runtime.dispose()
  delete components['./B']
  const next = await build()
  assert.notEqual(next.A.buildId, locks.A.buildId)
  const descriptor = JSON.parse(next.A.descriptor)
  const script = (await json(descriptor.manifest)).shared.dayjs.fallback[0].script
  assert.equal(new URL(script.url, origin + descriptor.manifest).pathname, urls[0])
})

test('independent origins use one verified download per dependency, with no application provider', async t => {
  const root = await mkdtemp(join(tmpdir(), 'wake-origins-'))
  t.after(() => rm(root, { recursive: true, force: true }))
  const locks = {}
  const traffic = []
  for (const name of ['orders', 'users', 'finance']) {
    const project = join(root, name)
    const pkg = join(project, 'node_modules/dayjs')
    await mkdir(pkg, { recursive: true })
    await writeFile(join(pkg, 'package.json'), JSON.stringify({ name: 'dayjs', version: '1.0.0', main: 'index.js' }))
    await writeFile(join(pkg, 'index.js'), 'export default ' + (name === 'finance' ? 2 : 1))
    await writeFile(join(project, 'entry.js'), "import value from 'dayjs';export default {mount(){return value},update(){},unmount(){}}")
    await writeFile(join(project, 'wake.config.toml'),
      `[federation]\nenabled=true\nname='${name}'\n[federation.exposes.Card]\nentry='entry.js'\nmode='isolated'\nscope='cards'\n`)
    await writeFile(join(project, 'publish.json'), JSON.stringify({ publisher: 'shop', components:
      { './Card': { path: 'Card', apiMajor: 1, adapter: 'lifecycle' } } }))
    execFileSync(process.env.WAKE_CLI, ['federation', 'build', project, '--components', 'publish.json'])
    locks['https://' + name + '.test/Card'] = JSON.parse(await readFile(join(project, 'dist-federation/wake-components.lock.json'))).Card
  }
  const page = { async fetch(url) {
    const { hostname, pathname } = new URL(url)
    if (pathname.startsWith('/dependencies/')) traffic.push(pathname)
    return new Response(await readFile(join(root, hostname.split('.')[0], 'dist-federation', pathname)), {
      headers: { 'content-type': pathname.endsWith('.json') ? 'application/json' : 'text/javascript' },
    })
  } }
  const runtime = installFederationComponents({ global: page, locks })
  await runtime.preloadMany(Object.keys(locks))
  assert.equal(new Set(traffic).size, 2)
  assert.equal(traffic.length, 2)
  runtime.dispose()
  const next = installFederationComponents({ global: page, locks })
  await next.preload(Object.keys(locks)[0])
  assert.equal(traffic.length, 3)
  next.dispose()
})

// Default correctness coverage plus an opt-in, interleaved cold-profile benchmark.
const bench = Number(process.env.WAKE_FACTORY_BENCH || 0)
const count = bench ? 10 : 2
for (let sample = 0; sample < (bench || 1); sample++) {
  const modes = sample % 2 ? ['shared', 'ordinary'] : ['ordinary', 'shared']
  for (const mode of modes) test(`Chromium loads exact dependencies lazily: ${mode} ${sample}`,
    { timeout: 90000 }, t => exerciseBuild(t, mode, sample))
}

async function exerciseBuild(t, mode, sample) {
  const ordinary = mode === 'ordinary'
  const requests = []
  const payload = 'WAKE_UNIQUE_PAYLOAD_' + (bench ? Array.from({length: 8192}, (_, i) =>
    createHash('sha256').update(String(i)).digest('hex')).join('') : 'fixture')
  const root = await mkdtemp(join(tmpdir(), 'wake-exact-'))
  const servers = []
  const done = Promise.withResolvers()
  const transfers = []
  const locks = {}
  let browser
  t.after(async () => {
    for (const server of servers) { server.close(); server.closeAllConnections() }
    if (browser?.exitCode === null && browser.kill()) await once(browser, 'exit')
    await rm(root, { recursive: true, force: true, maxRetries: 5 })
  })
  async function exercise(locks, ordinary) {
    const { createDependencyCenter } = await import('@crab-dev/dependencies/runtime')
    const dependencies = createDependencyCenter()
    const { installFederationComponents } = await import('/runtime/federation-components.mjs')
    const hostPlan = ordinary ? undefined : (await import('/host.mjs')).default
    const runtime = installFederationComponents({ locks, development: true, dependencies, host: hostPlan })
    await runtime.ready
    const urls = Object.keys(locks)
    await runtime.preloadMany(urls)
    if (globalThis.executions || !(await fetch('/cold')).ok) throw Error('eager work')
    const [a, b] = await Promise.all([globalThis.local(), globalThis.local()])
    if (a.next() !== 1 || b.next() !== 2 || globalThis.executions !== 1) throw Error('local module identity')
    async function mount(url) {
      let value
      const host = document.body.appendChild(document.createElement('div'))
      const bridge = runtime.createBridge(url, { signal: new AbortController().signal, onRemount() {},
        emit(_, result) { value = result.value; return true } })
      await bridge.mount(host, {}, { slots: {}, config: {} })
      if (value !== 1) throw Error('shared guest module state ' + value)
      await bridge.unmount()
      host.remove()
    }
    // Observe the host side only. Keep instrumentation out of production code.
    const samples = []
    function measure(event) {
      if (event.origin !== 'null' || event.ports.length !== 1) return
      const sample = { ready: performance.now(), requests: 0 }
      samples.push(sample)
      event.ports[0].addEventListener('message', ({ data }) => {
        if (data.kind === 'asset') {
          sample.requests++
          sample.lastRead = performance.now()
        }
        if (data.kind === 'done') sample.done = performance.now()
      })
    }
    addEventListener('message', measure)
    const hostMs = performance.now()
    await Promise.all(urls.map(mount))
    const mountedMs = performance.now()
    removeEventListener('message', measure)
    if (samples.length !== urls.length || samples.some(s => !s.done)) throw Error('missing frame measurement')
    const batchMs = mountedMs - hostMs
    const handshakeMs = Math.max(...samples.map(s => s.ready)) - hostMs
    const assetMessages = samples.reduce((n, s) => n + s.requests, 0)
    const afterReadMs = samples.reduce((n, s) => n + s.done - (s.lastRead ?? s.ready), 0) / samples.length
    await mount(urls[0])
    const warmMs = performance.now() - mountedMs
    runtime.dispose()
    // The host owns the cache. Use the other approved mirror after frame
    // teardown to verify that transferring a reply did not detach cache bytes.
    const descriptor = JSON.parse(locks[urls[1]].descriptor)
    const manifest = new URL(descriptor.manifest, urls[1])
    const release = await (await fetch(manifest)).json()
    const script = release.shared.dayjs.fallback[0].script
    const bytes = await dependencies.load({ ...script, url: new URL(script.url, manifest).href })
    if (!bytes.length || bytes.length !== script.size) throw Error('lost host bytes')
    dependencies.dispose()
    if (globalThis.executions !== 1 || document.querySelector('iframe')) throw Error('leaked guest')
    if (globalThis[Symbol.for('wake.federation.factories.v1')]) throw Error('registration still active')
    return {hostMs, mountedMs, warmMs, batchMs, handshakeMs, assetMessages, afterReadMs}
  }
  for (const name of [...Array.from({ length: count }, (_, i) => 'guest' + i), 'host']) {
    const host = name === 'host'
    const project = join(root, name)
    const pkg = join(project, 'node_modules/dayjs')
    await mkdir(pkg, { recursive: true })
    await writeFile(join(pkg, 'package.json'), JSON.stringify({ name: 'dayjs', version: '1.0.0', main: 'index.js' }))
    await writeFile(join(pkg, 'index.js'), 'globalThis.payload=' + JSON.stringify(payload) + ';globalThis.executions=(globalThis.executions||0)+1;let n=0;export function next(){return ++n}')
    const load = "import {get} from '@crab-dev/dependencies';const load=()=>get('dayjs');"
    await writeFile(join(project, 'entry.js'), load + (host ? 'globalThis.local=load' :
      "export default {async mount(ctx){const mod=await load();ctx.emit('ready',{value:mod.next()})},update(){},unmount(){}}"))
    await writeFile(join(project, 'wake.config.toml'), host ? '' :
      `[federation]\nenabled=true\nname='${name}'\n[federation.exposes.Card]\nentry='entry.js'\nmode='isolated'\nscope='cards'\n`)
    await writeFile(join(project, 'publish.json'), JSON.stringify({ publisher: 'shop', components: {
      './Card': { path: 'Card', apiMajor: 1, adapter: 'lifecycle', events: { ready: { value: 'number' } } },
    } }))
    if (host) await writeFile(join(project, 'publish.json'), JSON.stringify({ host: { entry:'entry.js', scope:'host' } }))
    execFileSync(process.env.WAKE_CLI, host && ordinary ? ['build','entry.js','--outdir','dist-federation'] :
      ['federation','build',project,'--components','publish.json'], { cwd: project, stdio: 'pipe' })
    const out = join(project, 'dist-federation')
    if (host && !ordinary) assert.match(await readFile(join(out, 'host.mjs'), 'utf8'), /dayjs/)
    const server = createServer(async (req, res) => {
      const url = req.url.split('?', 1)[0]
      res.setHeader('access-control-allow-origin', '*')
      if (url === '/cold') { res.writeHead(transfers.length ? 400 : 200); return res.end() }
      if (url === '/ok') {
        let report = ''
        for await (const part of req) report += part
        res.end()
        return done.resolve(JSON.parse(report))
      }
      if (url === '/error') {
        let error = ''
        for await (const part of req) error += part
        res.end()
        return done.reject(Error(error))
      }
      if (url.includes('..') || !/^\/[a-zA-Z0-9/_.-]*$/.test(url)) { res.writeHead(400); return res.end() }
      if (url.startsWith('/dependencies/')) transfers.push(url)
      function send(data) {
        requests.push({ url, bytes: Buffer.byteLength(data), payload: data.includes('WAKE_UNIQUE_PAYLOAD_') })
        res.end(data)
      }
      try {
        if (url === '/') {
          const html = ordinary ? await readFile(join(out,'index.html'),'utf8') : '<!doctype html><head></head><body>'
          res.setHeader('content-type', 'text/html')
          return send(html.replace('<head>', '<head>' + importMap) +
            '<script>window.onload=()=>(' + exercise.toString() + ')(' + JSON.stringify(locks) + ',' + ordinary +
            ').then(report=>fetch("/ok",{method:"POST",body:JSON.stringify(report)}),e=>fetch("/error",{method:"POST",body:String(e)+" "+e.stack}))</script>')
        }
        res.setHeader('content-type', url.endsWith('.json') ? 'application/json' : 'text/javascript')
        send(await readFile(url.startsWith('/runtime/') ? runtimeFile(url.slice(9)) : join(out, url)))
      } catch { res.writeHead(404); res.end() }
    })
    servers.push(server)
    server.listen(0, '127.0.0.1')
    await once(server, 'listening')
    const origin = 'http://127.0.0.1:' + server.address().port
    if (host) {
      browser = spawn(process.env.WAKE_SYSTEM_BROWSER_PATH, ['--headless', '--no-first-run',
        '--user-data-dir=' + join(root, 'profile'), origin], { stdio: 'ignore' })
      browser.on('error', done.reject)
    } else locks[origin + '/Card'] = JSON.parse(await readFile(join(out, 'wake-components.lock.json'))).Card
  }
  const timer = setTimeout(() => done.reject(Error('timeout ' + JSON.stringify(transfers))), 25000)
  let times
  try { times = await done.promise } finally { clearTimeout(timer) }
  assert.equal(times.assetMessages, count, 'only the lazy dependency needs a port round trip')
  assert.equal(transfers.length, 1)
  const copies = requests.filter(r => r.payload).length
  assert.equal(copies, ordinary ? 2 : 1, 'count host chunks as well as sandbox requests')
  t.diagnostic('FACTORY ' + JSON.stringify({ mode, sample, count, copies, requests: requests.length,
    bytes: requests.reduce((n,r) => n + r.bytes, 0), ...times }))
}

test('a release over 1 MiB loads one directly signed page per cold lookup', async t => {
  const root = await mkdtemp(join(tmpdir(), 'wake-pages-'))
  t.after(() => rm(root, { recursive: true, force: true }))
  const components = {}
  let config = "[federation]\nenabled=true\nname='large'\n"
  for (let i = 0; i < 48; i++) {
    const name = 'C' + i
    config += `[federation.exposes.${name}]\nentry='${name}.js'\nmode='isolated'\nscope='cards'\n`
    await writeFile(join(root, name + '.js'), 'export default {mount(){},update(){},unmount(){}}')
    components['./' + name] = { path: name, apiMajor: 1, adapter: 'lifecycle',
      props: { choice: ['x'.repeat(24 * 1024)] } }
  }
  await writeFile(join(root, 'wake.config.toml'), config)
  await writeFile(join(root, 'publish.json'), JSON.stringify({ publisher: 'shop', components }))
  execFileSync(process.env.WAKE_CLI, ['federation','build',root,'--components','publish.json'])
  const out = join(root, 'dist-federation')
  const records = JSON.parse(await readFile(join(out, 'wake-components.lock.json')))
  const origin = 'https://large.test/'
  const pages = []
  const page = { async fetch(url) {
    const bytes = await readFile(join(out, new URL(url).pathname))
    assert.ok(bytes.length <= 64 * 1024)
    if (url.endsWith('.json')) pages.push(url)
    return new Response(bytes, { headers: { 'content-type': url.endsWith('.json') ? 'application/json' : 'text/javascript' } })
  } }
  const runtime = installFederationComponents({ global: page, locks: {
    [origin + 'C0']: records.C0, [origin + 'C47']: records.C47,
  } })
  await runtime.preload(origin + 'C47')
  assert.deepEqual(pages, [origin + JSON.parse(records.C47.descriptor).manifest])
  await runtime.preload(origin + 'C0')
  assert.equal(new Set(pages).size, 2)
  runtime.dispose()
  // A single oversized approval must keep the remote page, too.
  await writeFile(join(root, 'wake.config.toml'), config.split('[federation.exposes.C1]')[0])
  await writeFile(join(root, 'publish.json'), JSON.stringify({ publisher:'shop', components:{ './C0':components['./C0'] } }))
  execFileSync(process.env.WAKE_CLI, ['federation','build',root,'--components','publish.json'])
  const single = JSON.parse(await readFile(join(out, 'wake-components.lock.json'))).C0
  assert.equal(single.manifest, undefined)
  const fallback = installFederationComponents({ global: page, locks: { [origin + 'C0']: single } })
  await fallback.preload(origin + 'C0')
  assert.equal(pages.length, 3)
  fallback.dispose()
})

test('independent host builds preserve lazy provider graphs and reuse a trusted compiler cache', async t => {
  const root = await mkdtemp(join(tmpdir(), 'wake-host-graph-'))
  t.after(() => rm(root, { recursive: true, force: true }))
  const cache = join(root, 'cache')
  const build = async (scope, version, extra = '', content = version) => {
    const project = join(root, scope)
    const pkg = join(project, 'node_modules/dayjs')
    await mkdir(pkg, { recursive: true })
    await writeFile(join(project, 'wake.config.toml'), '')
    await writeFile(join(project, 'host.json'), JSON.stringify({host:{entry:'index.js',scope}}))
    await writeFile(join(project, 'index.js'), extra + "import {load} from 'dayjs'; globalThis.lazy=load")
    await writeFile(join(pkg, 'package.json'), JSON.stringify({ name:'dayjs', version, main:'index.js' }))
    await writeFile(join(pkg, 'index.js'), "export const load=()=>import('./later.js')")
    await writeFile(join(pkg, 'later.js'), "import './later.css';export const name='" + content + "'")
    await writeFile(join(pkg, 'later.css'), '.later{display:flex}')
    execFileSync(process.env.WAKE_CLI, ['federation','build',project,'--components','host.json','--cache'],
      { cwd:project, env:{ ...process.env, WAKE_DEPENDENCY_CACHE:cache } })
    const { plan } = (await import(join(project,'dist-federation/host.mjs'))).default
    const graph = plan.shared.dayjs.fallback
    assert.equal(graph.length, 2)
    assert.equal(graph[1].css.length, 1)
    assert.equal(graph[0].css.length, 0)
    return graph
  }
  const first = await build('orders','1.0.0')
  const second = await build('users','1.0.0','globalThis.a=2;')
  assert.deepEqual(first, second)
  const changed = await build('modified','1.0.0','','different')
  assert.notEqual(first[1].script.integrity, changed[1].script.integrity)
  const other = await build('reports','2.0.0')
  assert.notEqual(first[1].script.integrity, other[1].script.integrity)
  assert.equal((await readdir(cache)).filter(file => file.endsWith('.bin')).length, 2)
})

test('split independent package leaves but keep shared state coherent', async t => {
  const root = await mkdtemp(join(tmpdir(), 'wake-leaves-'))
  t.after(() => rm(root, { recursive: true, force: true }))
  const pkg = join(root, 'node_modules/dayjs')
  await mkdir(pkg, { recursive: true })
  await writeFile(join(root, 'wake.config.toml'), '')
  await writeFile(join(root, 'host.json'), JSON.stringify({host:{entry:'index.js',scope:'app'}}))
  await writeFile(join(root, 'index.js'), "import {value} from 'dayjs'; globalThis.value=value; globalThis.open=()=>import('dayjs/other.js')")
  await writeFile(join(pkg, 'package.json'), JSON.stringify({ name:'dayjs', version:'1.0.0', main:'index.js' }))
  await writeFile(join(pkg, 'state.js'), 'export const value={}')
  for (const coherent of [false, true]) {
    for (const name of ['index.js', 'other.js']) {
      await writeFile(join(pkg, name), coherent ? "export {value} from './state.js'" : "export const value='" + name + "'")
    }
    execFileSync(process.env.WAKE_CLI, ['federation','build',root,'--components','host.json'], { cwd:root })
    const { plan } = (await import(join(root,'dist-federation/host.mjs') + '?' + coherent)).default
    const a = plan.shared.dayjs, b = plan.shared['dayjs/other.js']
    assert.equal(a.fallback[0].script.integrity === b.fallback[0].script.integrity, coherent)
    assert.deepEqual(plan.graph[0].shared, ['dayjs'])
  }
})

test('only direct, unconditional import expressions produce host read hints', async t => {
  const root = await mkdtemp(join(tmpdir(), 'wake-immediate-'))
  t.after(() => rm(root, { recursive: true, force: true }))
  await writeFile(join(root, 'wake.config.toml'), '')
  await writeFile(join(root, 'host.json'), JSON.stringify({host:{entry:'index.js',scope:'app'}}))
  await writeFile(join(root, 'child.js'), 'globalThis.childRan=true;export const value=42')
  const child = "import('./child.js')"
  const cases = [
    [child, true],
    ['export const result=' + child, true],
    ['export default ' + child, true],
    ['globalThis.flag && ' + child, false],
    ['if(globalThis.flag) ' + child, false],
    ['globalThis.invoke=()=>'+child, false],
    ['globalThis.guard();' + child, false],
    ['export const result=await ' + child, true],
  ]
  for (const [i, [source, expected]] of cases.entries()) {
    await writeFile(join(root, 'index.js'), source)
    execFileSync(process.env.WAKE_CLI, ['federation','build',root,'--components','host.json','--cache'], {cwd:root})
    const {plan} = (await import(join(root,'dist-federation/host.mjs') + '?' + i)).default
    assert.equal(plan.graph[0].parallel, expected ? 1 : undefined, source)
  }
})

test('factory packing respects independent roots, styles and the byte ceiling', async t => {
  const root = await mkdtemp(join(tmpdir(), 'wake-pair-'))
  t.after(() => rm(root, { recursive: true, force: true }))
  await writeFile(join(root, 'wake.config.toml'), '')
  await writeFile(join(root, 'host.json'), JSON.stringify({ host: { entry: 'index.js', scope: 'app' } }))
  await writeFile(join(root, 'parent.js'), "export const child=import('./child.js')")
  await writeFile(join(root, 'theme.css'), 'body{color:red}')
  const cases = [
    ['small', '', 'globalThis.ran=true', true],
    ['large', '', 'globalThis.value="' + 'x'.repeat(8192) + '"', false],
    ['styles', '', "import './theme.css'; globalThis.ran=true", false],
    ['independent', "globalThis.second=()=>import('./child.js')", 'globalThis.ran=true', false],
  ]
  for (const [name, extra, body, packed] of cases) {
    await writeFile(join(root, 'index.js'), "globalThis.openParent=()=>import('./parent.js');" + extra)
    await writeFile(join(root, 'child.js'), body)
    execFileSync(process.env.WAKE_CLI, ['federation','build',root,'--components','host.json','--cache','--sourcemap'], {cwd:root})
    const {plan} = (await import(join(root,'dist-federation/host.mjs') + '?' + name)).default
    assert.equal(plan.graph.length, 3)
    const [, a, b] = plan.graph
    assert.equal(a.script.url === b.script.url, packed, name)
    if (packed) {
      const path = join(root, 'dist-federation', a.script.url)
      const script = await readFile(path, 'utf8')
      const map = JSON.parse(await readFile(path + '.map', 'utf8'))
      assert.equal(map.sections.length, 2)
      for (const section of map.sections) {
        assert.match(script.split('\n')[section.offset.line], /^globalThis\[Symbol\.for/)
      }
    }
  }
})
