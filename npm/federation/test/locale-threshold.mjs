// WAKE_CLI and WAKE_SYSTEM_BROWSER_PATH must point to executables.
// node npm/federation/test/locale-threshold.mjs /path/to/ant-design-pro
import assert from 'node:assert/strict'
import { execFileSync, spawn } from 'node:child_process'
import { createHash } from 'node:crypto'
import { once } from 'node:events'
import { cp, mkdtemp, readFile, rm, writeFile } from 'node:fs/promises'
import { createServer } from 'node:http'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { gzipSync } from 'node:zlib'
import { importMap, runtimeFile } from './runtime.mjs'

const project = process.argv[2]
const root = await mkdtemp(join(tmpdir(), 'wake-locale-'))
const out = join(root, 'dist-federation')
const limits = [0, 4, 8, 16, 32]
const delay = 250
// All responses share one serialization budget after their latency timer.
const kbps = Number(process.env.WAKE_BENCH_KBPS ?? 0)
assert.ok(Number.isFinite(kbps) && kbps >= 0)
const rounds = 5
const single = process.env.WAKE_BENCH_SINGLE === '1'

// Real locale modules with a benchmark-only async adapter per feature.
// Keep an independent locale as a sentinel against eager downloads.
async function build() {
  assert.equal(JSON.parse(await readFile(join(project, 'package.json'))).version, '2.3.1')
  await cp(join(project, 'src/locales'), join(root, 'locales'), { recursive: true })
  await writeFile(join(root, 'wake.config.toml'), '')
  await writeFile(join(root, 'host.json'), JSON.stringify({ host: { entry: 'index.js', scope: 'app' } }))
  const groups = [
    ['en-US/editor'], ['en-US/login'], ['en-US/settings'],
    ['en-US/analysis', 'en-US/form', 'en-US/menu'],
    ['en-US/settingDrawer', 'en-US/result', 'en-US/globalHeader', 'en-US/monitor', 'en-US/component', 'en-US/pwa', 'en-US/exception'],
    ['zh-CN'], ['pt-BR/analysis', 'pt-BR/form', 'pt-BR/settings', 'pt-BR/login', 'pt-BR/menu'],
    ['pt-BR/settingDrawer', 'pt-BR/result', 'pt-BR/monitor', 'pt-BR/editor', 'pt-BR/exception', 'pt-BR/component', 'pt-BR/globalHeader', 'pt-BR/pwa'],
  ]
  const loaders = []
  for (const [i, names] of groups.entries()) {
    const exports = names.map((name, n) => "export {default as dict" + n + "} from './locales/" + name + ".js'")
    await writeFile(join(root, 'feature' + i + '.js'), exports.join(';'))
    await writeFile(join(root, 'adapter' + i + '.js'), "export const ready=import('./feature" + i + ".js')")
    loaders.push("()=>import('./adapter" + i + ".js')")
  }
  await writeFile(join(root, 'index.js'), "globalThis.unused=()=>import('./locales/zh-TW.js');globalThis.openAll=single=>Promise.all([" +
    loaders.join(',') + "].filter((_,i)=>!single||i===5).map(async load=>(await load()).ready))")
  execFileSync(process.env.WAKE_CLI, ['federation', 'build', root, '--components', 'host.json'], { cwd: root })
  const { plan } = (await import(join(out, 'host.mjs'))).default
  const pairs = plan.graph.flatMap((c, i) => c.parallel == null ? [] : [[i, c.parallel]])
  assert.equal(pairs.length, groups.length)
  const files = new Map()
  for (const { script } of plan.graph) files.set(script.url, await readFile(join(out, script.url), 'utf8'))
  // Reuse the exact compiler bytes. Split at the second registration only
  // for this controlled fixture, then replay the two-factory size predicate.
  for (const [i, j] of pairs) {
    const path = plan.graph[i].script.url
    if (path !== plan.graph[j].script.url) continue
    const code = files.get(path)
    const split = code.indexOf('\nglobalThis[Symbol.for("wake.federation.factories.v1")]')
    assert.ok(split > 0)
    files.set('component-0/' + i + '.mjs', code.slice(0, split))
    files.set('component-0/' + j + '.mjs', code.slice(split + 1))
  }
  const lazy = new Set(pairs.flat())
  const unused = plan.graph.findIndex((_, i) => i > 0 && !lazy.has(i))
  assert.ok(unused > 0)
  const variants = new Map()
  for (const limit of limits) {
    const copy = structuredClone(plan)
    const resources = new Map(files)
    function asset(name, code) {
      resources.set(name, code)
      const hash = createHash('sha384').update(code).digest()
      return { contentHash: hash.toString('hex'), integrity: 'sha384-' + hash.toString('base64'),
        kind: 'javascript', mime: 'text/javascript', size: Buffer.byteLength(code), url: name }
    }
    for (const [i, j] of pairs) {
      const a = 'component-0/' + i + '.mjs', b = 'component-0/' + j + '.mjs'
      const parent = files.get(a), child = files.get(b)
      if (Math.max(Buffer.byteLength(parent), Buffer.byteLength(child)) <= limit * 1024) {
        copy.graph[i].script = copy.graph[j].script = asset('component-0/pair-' + i + '.mjs', parent + '\n' + child)
      } else {
        copy.graph[i].script = asset(a, parent)
        copy.graph[j].script = asset(b, child)
      }
    }
    const descriptor = 'export default {base:import.meta.url,plan:JSON.parse(' + JSON.stringify(JSON.stringify(copy)) + ')};\n'
    if (limit === 8) assert.equal(descriptor, await readFile(join(out, 'host.mjs'), 'utf8'))
    resources.set('host.mjs', descriptor)
    resources.delete(plan.graph[unused].script.url)
    variants.set(limit, resources)
  }
  console.log('leaf bytes', pairs.map(([, j]) => Buffer.byteLength(files.get('component-0/' + j + '.mjs'))))
  return variants
}

async function run() {
  const variants = await build()
  if (!process.env.WAKE_SYSTEM_BROWSER_PATH) throw Error('WAKE_SYSTEM_BROWSER_PATH required')
  await measure(variants)
}
try { await run() } finally { await rm(root, { recursive: true, force: true, maxRetries: 5 }) }

async function exercise(order, single) {
  const { installFederationComponents } = await import('/runtime/federation-components.mjs')
  performance.setResourceTimingBufferSize(2048)
  const rows = []
  let expected
  for (const [iteration, limit] of order.entries()) {
    const path = '/' + iteration + '/' + limit + '/'
    const start = performance.now()
    const host = (await import(path + 'host.mjs')).default
    const runtime = installFederationComponents({ development: true, host })
    await runtime.ready
    const ready = performance.now()
    const count = () => performance.getEntriesByType('resource').filter(r => r.name.startsWith(location.origin + path)).length
    if (count() !== 2) throw Error('early lazy request')
    const click = performance.now()
    const cold = await globalThis.openAll(single)
    const loaded = performance.now()
    const requests = count()
    const again = performance.now()
    const warm = await globalThis.openAll(single)
    const end = performance.now()
    if (count() !== requests) throw Error('warm request')
    const value = JSON.stringify(cold)
    expected ??= value
    if (value !== expected || value.length < (single ? 5000 : 30000) || warm.some((m, i) => m !== cold[i])) throw Error('different exports')
    rows.push({ limit, startup: ready - start, lazy: loaded - click, warm: end - again })
    runtime.dispose()
    delete globalThis.openAll
    delete globalThis.unused
  }
  return rows
}

async function measure(variants) {
  const order = Array.from({ length: rounds }, (_, i) => limits.slice(i).concat(limits.slice(0, i))).flat()
  const traffic = order.map(() => [])
  const done = Promise.withResolvers()
  let available = 0
  const server = createServer(async (req, res) => {
    const url = req.url
    if (url === '/result') {
      let body = ''
      for await (const chunk of req) body += chunk
      res.end()
      const result = JSON.parse(body)
      return result.error ? done.reject(Error(result.error)) : done.resolve(result)
    }
    if (url === '/') {
      res.setHeader('Content-Type', 'text/html')
      return res.end('<!doctype html><body>' + importMap + '<script type="module">(' + exercise.toString() +
        ')(' + JSON.stringify(order) + ',' + single + ').catch(e=>({error:String(e)+e.stack})).then(value=>fetch("/result",{method:"POST",body:JSON.stringify(value)}))</script>')
    }
    res.setHeader('Cache-Control', 'no-store')
    res.setHeader('Content-Type', 'text/javascript')
    const match = /^\/(\d+)\/(\d+)\/(.+)$/.exec(url)
    if (!match) {
      if (/^\/runtime\/[a-z-]+\.mjs$/.test(url)) return res.end(await readFile(runtimeFile(url.slice(9))))
      res.writeHead(404)
      return res.end()
    }
    const [, iteration, limit, name] = match
    const code = variants.get(Number(limit)).get(name)
    if (!code) return done.reject(Error(url))
    const bytes = gzipSync(code, { level: 6 })
    traffic[iteration].push([name, bytes.length])
    res.setHeader('Content-Encoding', 'gzip')
    res.setHeader('Content-Length', bytes.length)
    const now = performance.now()
    available = Math.max(now + delay, available) + (kbps ? bytes.length * 8 / kbps : 0)
    setTimeout(() => res.end(bytes), available - now)
  })
  server.listen(0, '127.0.0.1')
  await once(server, 'listening')
  const browser = spawn(process.env.WAKE_SYSTEM_BROWSER_PATH, ['--headless', '--no-first-run',
    '--disable-background-networking', '--user-data-dir=' + join(root, 'profile'),
    'http://127.0.0.1:' + server.address().port], { stdio: 'ignore' })
  browser.on('error', done.reject)
  const timeout = setTimeout(() => done.reject(Error('browser timeout')), 90000)
  try {
    const rows = await done.promise
    for (const [i, row] of rows.entries()) {
      const files = traffic[i]
      assert.deepEqual(files.slice(0, 2).map(([name]) => name), ['host.mjs', 'component-0/0.mjs'])
      assert.equal(new Set(files.map(([name]) => name)).size, files.length)
      const sum = list => list.reduce((n, [, size]) => n + size, 0)
      row.startupBytes = sum(files.slice(0, 2))
      row.lazyBytes = sum(files.slice(2))
      row.lazyRequests = files.length - 2
      console.log(JSON.stringify(row))
    }
  } finally {
    clearTimeout(timeout)
    server.close()
    server.closeAllConnections()
    if (browser.exitCode === null && browser.kill()) await once(browser, 'exit')
  }
}
