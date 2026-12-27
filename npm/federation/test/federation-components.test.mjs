import assert from 'node:assert/strict'
import { createHash } from 'node:crypto'
import { test } from 'node:test'
import * as dom from '@crab-dev/federation'

const src = 'https://cdn.test/orders/Card'
const sri = value => 'sha384-' + createHash('sha384').update(value).digest('base64')
const symbol = Symbol.for('wake.federation.components.v1')
const register = Symbol.for('wake.federation.factories.v1')
function fixture(change = () => {}, policy = {}) {
  const page = new EventTarget()
  const traffic = []
  const files = new Map()
  const json = (path, value) => {
    const body = JSON.stringify(value)
    files.set(new URL(path, src).href, body)
    return sri(body)
  }
  const asset = (name, kind = 'javascript') => ({
    kind, url: name, size: name.length, mime: kind === 'css' ? 'text/css' : 'text/javascript',
    contentHash: '0'.repeat(96), integrity: sri(name),
  })
  const graph = (name, shared = []) => ({
    script: asset(name + '.js'), imports: [], css: [asset(name + '.css', 'css')], shared,
  })
  const pkg = { name: 'button', version: '1.0.0', packageContext: 'npm', buildVariant: 'browser' }
  const expose = { mode: 'isolated', shadow: 'open', scope: 'cards', adapter: 'crab-realm',
    contract: { props: { id: 'string' }, events: { open: { id: 'string' } }, slots: ['title'] },
    graph: [graph('entry', ['button']), graph('detail', ['date'])] }
  const share = name => ({ package: { ...pkg, name }, requiredVersion: '^1', scope: 'cards', fallback: [graph(name)] })
  const manifest = {
    schemaVersion: 'wake.federation.manifest.v1', runtimeAbi: 'wake.federation.v1', execution: 'sandbox',
    publisher: 'acme', name: 'orders', buildId: 'b1', exposes: { './Card': expose },
    shared: { button: share('button'), date: share('date') },
  }
  change(manifest, expose)
  const descriptor = { schema: 'wake.component.v1', publisher: 'acme', apiMajor: 1, component: 'orders/Card',
    container: 'orders', expose: './Card', export: 'default', buildId: 'b1',
    manifest: 'manifest.json', manifestIntegrity: json('manifest.json', manifest) }
  const lock = { publisher: 'acme', apiMajor: 1, container: 'orders', buildId: 'b1', integrity: json(src, descriptor) }

  page.fetch = async (url, init) => {
    assert.equal(init.credentials, 'omit')
    assert.equal(init.redirect, 'error')
    assert.equal(init.referrerPolicy, 'no-referrer')
    traffic.push([init.method ?? 'GET', url])
    const name = url.split('/').pop()
    const type = name.endsWith('.js') ? 'text/javascript' : name.endsWith('.css') ? 'text/css' : 'application/json'
    return new Response(files.get(url) ?? name, { headers: { 'content-type': type } })
  }
  const runtime = dom.installFederationComponents({ global: page, locks: { [src]: lock }, ...policy })
  assert.equal(page[symbol], runtime)
  assert.equal(page[register], undefined)
  return { runtime, page, traffic, files, lock }
}

test('host type index verifies the same approval without loading scripts or installing a runtime', async () => {
  const { page, lock, traffic } = fixture((_, e) => { e.contract.props['view?'] = ['summary', 'detail'] })
  const declarations = await dom.generateRealmRegistry({ [src]: lock }, { global: { fetch: page.fetch } })
  assert.match(declarations, /declare module '@crab-dev\/rc-realm'/)
  assert.match(declarations, /interface RealmRegistry/)
  assert.ok(declarations.includes(JSON.stringify(src)))
  assert.match(declarations, /"view"\?: "summary" \| "detail"/)
  assert.match(declarations, /events: \{ "open": \{ "id": string/)
  assert.match(declarations, /slots: \{ "title"\?: Node/)
  assert.equal(traffic.length, 2)
})

test('dynamic authorization is bounded by prefix, API major, publisher, address and expiry', async () => {
  let lock
  let calls = 0
  const f = fixture(undefined, { locks: {}, dynamic: {
    prefix: 'https://cdn.test/orders/', publisher: 'acme', apiMajor: 1,
    async authorize(url) { calls++; return { url, expiresAt: Date.now() + 60000, ...lock } },
  } })
  await assert.rejects(f.runtime.preload('https://cdn.test/orders2/Card'))
  assert.equal(calls, 0)
  for (const change of [{ publisher: 'evil' }, { apiMajor: 2 }, { url: src + '2' }, { expiresAt: 1 }]) {
    lock = { ...f.lock, ...change }
    await assert.rejects(f.runtime.preload(src), { code: 'FED_LOCK_INVALID' })
  }
  assert.equal(f.traffic.length, 0)
  lock = f.lock
  await Promise.all([f.runtime.preload(src), f.runtime.preload(src)])
  assert.equal(calls, 5)
})

test('expired dynamic approvals are renewed once and cannot switch a pinned container', async t => {
  let now = Date.now(), calls = 0
  t.mock.method(Date, 'now', () => now)
  const f = fixture(undefined, { locks: {}, dynamic: {
    prefix: 'https://cdn.test/orders/', publisher: 'acme', apiMajor: 1,
    async authorize(url) { calls++; return { ...f.lock, url, expiresAt: now + 100 } },
  } })
  await f.runtime.preload(src)
  now += 101
  await Promise.all([f.runtime.preload(src), f.runtime.preload(src)])
  assert.equal(calls, 2)
  assert.equal(f.traffic.filter(([, url]) => url.endsWith('/entry.js')).length, 1)
  now += 101
  const desc = { ...JSON.parse(f.files.get(src)), buildId: 'b2', manifest: 'other.json' }
  const old = new URL('manifest.json', src).href
  const next = JSON.stringify({ ...JSON.parse(f.files.get(old)), buildId: 'b2' })
  f.files.set(new URL('other.json', src).href, next)
  f.files.set(src, JSON.stringify({ ...desc, manifestIntegrity: sri(next) }))
  f.lock.buildId = 'b2'
  f.lock.integrity = sri(f.files.get(src))
  await assert.rejects(f.runtime.preload(src), { code: 'FED_REMOTE_CONFLICT' })
  assert.equal(f.traffic.some(([, url]) => url.endsWith('other.json')), false)
})

test('a transient metadata error allows explicit retry without caching failure', async () => {
  const f = fixture()
  const fetch = f.page.fetch
  f.page.fetch = async () => new Response(null, { status: 503 })
  await assert.rejects(f.runtime.preload(src), { code: 'FED_MANIFEST_FETCH', retryable: true })
  f.page.fetch = fetch
  await f.runtime.preload(src)
  assert.equal(f.traffic.filter(([, url]) => url.endsWith('/entry.js')).length, 1)
})

test('unapproved URLs, stale builds, unsupported contracts and invalid inputs fail before scripts', async () => {
  const good = fixture()
  for (const bad of [src + '?x', src + '#', src.replace('Card', '%43ard'), 'https://evil.test/Card', 'http://localhost/Card']) {
    await assert.rejects(good.runtime.preload(bad))
  }
  assert.equal(good.traffic.length, 0)
  for (const mutate of [
    m => { m.runtimeAbi = 'invalid' },
    m => { m.execution = 'container' },
    m => { m.execution = 'factory' },
    m => { delete m.execution },
    m => { m.remoteEntry = {} },
    m => { m.buildId = 'b2' },
    (_, e) => { e.scope = 'default' },
    (_, e) => { e.shadow = 'closed' },
    (_, e) => { e.graph[1].script.url = 'https://evil.test/x.js' },
  ]) {
    const f = fixture(mutate)
    await assert.rejects(f.runtime.preload(src), err => !!err.code && !!err.phase)
    assert.equal(f.traffic.some(([m]) => m === 'script'), false)
  }
  const corrupted = fixture()
  corrupted.files.set(src, '{}')
  await assert.rejects(corrupted.runtime.preload(src), { code: 'FED_MANIFEST_INTEGRITY' })
})

test('embedded descriptors are verified before any remote request', async () => {
  const f = fixture()
  const descriptor = f.files.get(src)
  await assert.rejects(dom.generateRealmRegistry({ [src]: { ...f.lock, descriptor: descriptor + ' ' } },
    { global: { fetch: f.page.fetch } }), /SHA-384/)
  assert.equal(f.traffic.length, 0)
  await dom.generateRealmRegistry({ [src]: { ...f.lock, descriptor } }, { global: { fetch: f.page.fetch } })
  assert.deepEqual(f.traffic, [['GET', 'https://cdn.test/orders/manifest.json']])
})

test('duplicate pack members fail before registration', async () => {
  const f = fixture((manifest, expose) => {
    manifest.packs = [{ members: ['./Card', './Card'], script: { ...expose.graph[0].script, url: 'pack.js' } }]
  })
  await assert.rejects(f.runtime.preload(src), /pack/)
  assert.equal(f.traffic.length, 2)
})

test('a pack cannot combine different scopes', async () => {
  const f = fixture((manifest, expose) => {
    manifest.exposes['./Other'] = structuredClone(expose)
    const other = manifest.exposes['./Other']
    other.scope = 'other'
    for (const chunk of other.graph) chunk.shared = []
    manifest.packs = [{ members: ['./Card', './Other'], script: { ...expose.graph[0].script, url: 'pack.js' } }]
  })
  await assert.rejects(f.runtime.preload(src), /pack member/)
  assert.equal(f.traffic.length, 2)
})

test('instance subpath resolves and fails explicitly outside a factory', async () => {
  const path = '@crab-dev/federation/instance'
  assert.match(import.meta.resolve(path), /\/dist\/federation-instance\.mjs$/)
  await assert.rejects(import(path), /requires a Wake Federation component factory/)
})

test('never accept host objects, arbitrary surface grants or host-only dependencies', async () => {
  for (const policy of [{ providers: [{}] }, { portalTarget: {} }, { allowNonce: true }, { ui: { [src]: ['html'] } }]) {
    assert.throws(() => fixture(undefined, policy), { code: 'FED_CONFIG_INVALID' })
  }
  for (const change of [
    m => { m.shared.button.fallback = null },
    m => { m.shared.button.package.version = '3.0.0' },
    m => { m.shared.button.fallback[0].shared.push('button') },
  ]) {
    const f = fixture(change)
    await assert.rejects(f.runtime.preload(src))
    assert.equal(f.traffic.length, 2)
  }
})

test('tampered JS or CSS never enters the cache and a clean retry works', async () => {
  for (const name of ['entry.js', 'entry.css', 'button.js', 'button.css']) {
    const f = fixture()
    const url = new URL(name, src).href
    f.files.set(url, 'X'.repeat(name.length))
    await assert.rejects(f.runtime.preload(src), { code: 'FED_ASSET_INTEGRITY' })
    f.files.delete(url)
    await f.runtime.preload(src)
    assert.equal(f.traffic.filter(([, u]) => u === url).length, 2)
  }
})

test('preload deduplicates active bytes, preflight verifies lazy bytes too', async () => {
  const f = fixture()
  await f.runtime.preloadMany([src, src])
  assert.equal(f.traffic.length, 6)
  assert.ok(!f.traffic.some(([, url]) => url.endsWith('/detail.js')))
  f.files.set(new URL('detail.js', src).href, 'corrupted')
  await assert.rejects(f.runtime.preflight([src]), { code: 'FED_ASSET_INTEGRITY' })
  assert.equal(f.page[register], undefined)
  assert.equal(f.runtime.replaceDevelopment, undefined)
})

test('a failed development replacement leaves the active release usable', async () => {
  const f = fixture(undefined, { development: true })
  await f.runtime.preload(src)
  await assert.rejects(f.runtime.replaceDevelopment({ [src]: { ...f.lock, publisher: 'other' } }))
  await assert.rejects(f.runtime.replaceDevelopment({ [src]: { ...f.lock, integrity: sri('different') } }))
  await f.runtime.preload(src)
  assert.equal(f.traffic.filter(([,u]) => u.endsWith('/entry.js')).length, 1)
})

test('disposing stops pending loads, drops the page registration and allows a fresh install', async () => {
  const { runtime, page, lock } = fixture()
  const started = Promise.withResolvers()
  const original = page.fetch
  page.fetch = (_, { signal }) => {
    started.resolve(signal)
    return new Promise(() => {})
  }
  const pending = runtime.preload(src)
  const request = await started.promise
  runtime.dispose()
  runtime.dispose()
  await assert.rejects(pending)
  assert.equal(request.aborted, true)
  assert.equal(page[symbol], undefined)
  await assert.rejects(runtime.preload(src))
  page.fetch = original
  const fresh = dom.installFederationComponents({ global: page, locks: { [src]: lock } })
  runtime.dispose()
  assert.equal(page[symbol], fresh)
  await fresh.preload(src)
  fresh.dispose()
})

test('shutdown revokes development operations and all stale entry points', async () => {
  const { runtime, lock, page } = fixture(undefined, { development: true })
  const restore = await runtime.replaceDevelopment({ [src]: lock })
  runtime.dispose()
  const fresh = dom.installFederationComponents({ global: page, locks: { [src]: lock } })
  restore()
  assert.equal(page[symbol], fresh)
  await assert.rejects(runtime.preflight([]))
  await assert.rejects(runtime.preloadMany([]))
  await assert.rejects(runtime.replaceDevelopment({ [src]: lock }))
  assert.throws(() => runtime.createBridge(src, {}), { name: 'AbortError' })
  fresh.dispose()
})

test('shared transfers survive one cancellation and retry a failed mirror at the other approved origin', async () => {
  const { componentAssets } = await import('../dist/federation-component-loader.mjs')
  const asset = { kind: 'javascript', mime: 'text/javascript', size: 2, integrity: sri('ok') }
  const a = { ...asset, url: 'https://a.test/x' }
  const b = { ...asset, url: 'https://b.test/x' }
  for (const cancel of [true, false]) {
    const requests = []
    const gate = Promise.withResolvers()
    const read = componentAssets({
      async fetch(url, { signal }) {
        requests.push(url)
        if (url === a.url) {
          await gate.promise
          assert.equal(signal.aborted, false)
          if (!cancel) return new Response(null, { status: 503 })
        }
        return new Response('ok', { headers: { 'content-type': asset.mime } })
      },
    })
    const first = new AbortController()
    const rejected = assert.rejects(read(a, first.signal))
    const second = read(b, new AbortController().signal)
    if (cancel) first.abort()
    gate.resolve()
    await rejected
    assert.equal(new TextDecoder().decode(await second), 'ok')
    await read(b, new AbortController().signal)
    assert.deepEqual(requests, cancel ? [a.url] : [a.url, b.url])
  }
})

test('manifest eviction allows 300 successive dynamic releases without losing container pins', async t => {
  let now = Date.now(), change = false
  t.mock.method(Date, 'now', () => now)
  const f = fixture(undefined, { locks: {}, dynamic: {
    prefix: 'https://cdn.test/orders/', publisher: 'acme', apiMajor: 1,
    async authorize(url) {
      const container = 'app' + url.split('/').pop()
      const buildId = change ? 'other' : 'b1'
      const manifest = JSON.stringify({ ...JSON.parse(f.files.get(new URL('manifest.json', src).href)), name: container, buildId })
      f.files.set(url + '.json', manifest)
      const descriptor = JSON.stringify({ ...JSON.parse(f.files.get(src)), container, buildId,
        component: new URL(url).pathname.slice(1), manifest: url + '.json', manifestIntegrity: sri(manifest) })
      return { ...f.lock, url, container, buildId, expiresAt: now + 10, descriptor, integrity: sri(descriptor) }
    },
  } })
  const prefix = 'https://cdn.test/orders/'
  for (let i = 0; i < 300; i++, now += 11) await f.runtime.preload(prefix + i)
  change = true
  await assert.rejects(f.runtime.preload(prefix + 0), { code: 'FED_REMOTE_CONFLICT' })
  f.runtime.dispose()
})

test('host and sandbox reuse verified bytes without transferring cache ownership', async () => {
  const { createDependencyCenter } = await import('@crab-dev/dependencies/runtime')
  const dependencies = createDependencyCenter({ fetch: (...args) => f.page.fetch(...args) })
  const f = fixture(undefined, { dependencies })
  const asset = { url: 'https://host.test/entry.js', kind: 'javascript', mime: 'text/javascript',
    size: 8, integrity: sri('entry.js') }
  await dependencies.preload(asset)
  await f.runtime.preload(src)
  assert.deepEqual(f.traffic.filter(([,url]) => url.endsWith('/entry.js')), [['GET', asset.url]])
  f.runtime.dispose()
  await dependencies.load(asset)
  assert.equal(f.traffic.filter(([,url]) => url.endsWith('/entry.js')).length, 1)
  dependencies.dispose()
})

test('cache injection cannot bypass the verified transfer implementation', () => {
  assert.throws(() => fixture(undefined, { dependencies: {
    load: async () => new Uint8Array(), preload: async () => {}, dispose() {},
  } }), { code: 'FED_CONFIG_INVALID' })
})

test('preload rejects lazy provider cycles and mismatched group chunks before transfer', async () => {
  for (const mutate of [
    ({ date }) => { date.fallback[0].shared = ['date'] },
    ({ button, date }) => {
      const other = date.fallback[0]
      Object.assign(button, { group: 'kit', member: 'a' })
      Object.assign(date, { group: 'kit', member: 'b', fallback: [button.fallback[0], other] })
      button.fallback.push({ ...other, script: button.fallback[0].script })
    },
  ]) {
    const { runtime, traffic } = fixture(m => mutate(m.shared))
    await assert.rejects(runtime.preload(src))
    assert.equal(traffic.length, 2)
    runtime.dispose()
  }
})

test('inline startup index verifies before requests and skips remote metadata', async () => {
  const { runtime, page, lock, files, traffic } = fixture()
  runtime.dispose()
  const manifest = files.get(new URL('manifest.json', src).href)
  const install = text => dom.installFederationComponents({ global: page, locks: {
    [src]: { ...lock, descriptor: files.get(src), manifest: text },
  } })
  const tampered = install(manifest + ' ')
  await assert.rejects(tampered.preload(src))
  assert.equal(traffic.length, 0)
  tampered.dispose()
  const valid = install(manifest)
  await valid.preload(src)
  assert.deepEqual(traffic.map(([,url]) => url.split('/').pop()).sort(), ['button.css','button.js','entry.css','entry.js'])
  valid.dispose()
})

test('intent preloads only static assets, respects data saving and unregisters', async () => {
  const { runtime, page, traffic } = fixture()
  const link = new EventTarget()
  page.navigator = { connection: { saveData: true } }
  const stop = runtime.prefetchOnIntent(link, [src])
  link.dispatchEvent(new Event('focusin'))
  await new Promise(resolve => setTimeout(resolve, 100))
  assert.equal(traffic.length, 0)
  link.dispatchEvent(new Event('focusout'))
  page.navigator.connection.saveData = false
  link.dispatchEvent(new Event('pointerenter'))
  link.dispatchEvent(new Event('pointerleave'))
  await new Promise(resolve => setTimeout(resolve, 100))
  assert.equal(traffic.length, 0)
  link.dispatchEvent(new Event('focusin'))
  for (let n = 0; n < 100 && traffic.length < 6; n++) await new Promise(resolve => setTimeout(resolve, 10))
  assert.equal(traffic.length, 6)
  assert.ok(!traffic.some(([,url]) => /detail|date/.test(url)))
  stop()
  runtime.dispose()
  link.dispatchEvent(new Event('pointerenter'))
})

test('aborting speculative reads keeps a foreground consumer alive', async () => {
  const { runtime, page, traffic } = fixture()
  const started = Promise.withResolvers(), release = Promise.withResolvers()
  const original = page.fetch
  page.fetch = async (url, init) => {
    if (url.endsWith('entry.js')) {
      started.resolve(init.signal)
      await release.promise
    }
    return original(url, init)
  }
  const controller = new AbortController()
  const hint = runtime.prefetch([src, src], controller.signal)
  const request = await started.promise
  const foreground = runtime.preload(src)
  await new Promise(resolve => setTimeout(resolve, 0))
  controller.abort()
  await assert.rejects(hint, { name: 'AbortError' })
  assert.equal(request.aborted, false)
  release.resolve()
  await foreground
  assert.equal(traffic.filter(([,url]) => url.endsWith('entry.js')).length, 1)
  runtime.dispose()
})

test('parallel import hints reject foreign or invalid chunk indexes before transfer', async () => {
  for (const parallel of [-1, 0, '1', 0.5, 2]) {
    const { runtime, traffic } = fixture((_, expose) => { expose.graph[0].parallel = parallel })
    await assert.rejects(runtime.preload(src))
    assert.equal(traffic.length, 2)
    runtime.dispose()
  }
})

test('reject untrusted click hints outside the component graph', async () => {
  for (const intents of [{ '0123456789abcdef': 999 }, { '0123456789abcdef': 0 }, { url: 1 }]) {
    const { runtime, traffic } = fixture((_, expose) => { expose.graph[0].intents = intents })
    await assert.rejects(runtime.preload(src), /intent/i)
    assert.equal(traffic.length, 2)
    runtime.dispose()
  }
})

test('a constrained link cancels short hovers before requesting metadata', async () => {
  const { runtime, page, traffic } = fixture()
  page.navigator = { connection: { effectiveType: '3g', downlink: 1 } }
  const link = new EventTarget()
  const stop = runtime.prefetchOnIntent(link, [src])
  link.dispatchEvent(new Event('pointerenter'))
  await new Promise(resolve => setTimeout(resolve, 100))
  link.dispatchEvent(new Event('pointerleave'))
  assert.equal(traffic.length, 0)
  stop()
  runtime.dispose()
})
