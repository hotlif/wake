import assert from 'node:assert/strict'
import * as nativeNamespace from 'node:assert/strict'
import { createHash } from 'node:crypto'
import { test } from 'node:test'
import * as dom from '@crab-dev/wake/federation/components'

const src = 'https://cdn.test/orders/Card'
const sri = value => 'sha384-' + createHash('sha384').update(value).digest('base64')
const symbol = Symbol.for('wake.federation.components.v2')
const register = Symbol.for('wake.federation.factories.v2')
const order = { id: 'same' }
const options = { slots: {}, config: { nonce: 'private', colorMode: 'dark' } }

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
    kind, url: name, size: 1, mime: kind === 'css' ? 'text/css' : 'text/javascript',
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
    schemaVersion: 'wake.federation.manifest.v2', runtimeAbi: 'wake.federation.v2',
    publisher: 'acme', name: 'orders', buildId: 'b1', exposes: { './Card': expose },
    shared: { button: share('button'), date: share('date') },
  }
  change(manifest, expose)
  const descriptor = { schema: 'wake.component.v1', publisher: 'acme', apiMajor: 1, component: 'orders/Card',
    container: 'orders', expose: './Card', export: 'default', buildId: 'b1',
    manifest: 'manifest.json', manifestIntegrity: json('manifest.json', manifest) }
  const lock = { publisher: 'acme', apiMajor: 1, container: 'orders', buildId: 'b1', integrity: json(src, descriptor) }
  const counts = { private: 0, date: 0, cleanup: 0, dispose: 0, detail: 0 }
  const hostButton = {}
  const hooks = {}
  const factories = {
    'entry.js': { 0(module, exports, require) {
      const store = require(1)
      const button = require.shared('button', 'cards')
      module.exports = { default: {
        async mount(context) {
          await hooks.mount?.(context)
          return { store, button, context, detail: () => require.import(1, 2) }
        },
        async update(instance, context) { await hooks.update?.(context); instance.context = context },
        unmount(instance) { assert.ok(instance); counts.cleanup++ },
      } }
    }, 1(module, exports, require) {
      counts.private++
      require.shared('wake:federation/instance', 'cards').onDispose(() => counts.dispose++)
      module.exports = new Map()
    } },
    'detail.js': { 2(module, exports, require) {
      counts.detail++
      module.exports = { __esModule: true, store: require(1), date: require.shared('date', 'cards') }
      return hooks.evaluate?.()
    } },
    'date.js': { 0(module) { counts.date++; module.exports = { date: true } } },
    'button.js': { 0(module) { module.exports = { fallback: true } } },
  }
  page.fetch = async (url, init) => {
    assert.equal(init.credentials, 'same-origin')
    assert.equal(init.redirect, 'error')
    traffic.push([init.method ?? 'GET', url])
    await hooks.fetch?.(url, init)
    if (init.method === 'HEAD') return new Response(null, { headers: {
      'content-type': url.endsWith('.css') ? 'text/css' : 'text/javascript', 'content-length': '1',
    } })
    return new Response(files.get(url), { headers: { 'content-type': 'application/json' } })
  }
  class Element {
    constructor(tag) { this.tag = tag }
    ownerDocument = page.document
    children = []
    setAttribute() {}
    remove() { if (this.parent) this.parent.children = this.parent.children.filter(x => x !== this) }
    replaceChildren() { this.children = [] }
    insertBefore(node, before) {
      this.append(node)
      this.children.pop()
      this.children.splice(this.children.indexOf(before), 0, node)
    }
    attachShadow({ mode }) { this.shadowRoot = new Element('root'); this.shadowRoot.mode = mode; return this.shadowRoot }
    append(...nodes) {
      for (const node of nodes) {
        this.children.push(node)
        node.parent = this
        if (node.tag === 'link') queueMicrotask(async () => { await hooks.style?.(node); node.onload?.() })
        if (node.tag !== 'script') continue
        const name = node.src.split('/').pop()
        assert.equal(node.integrity, sri(name))
        assert.equal(node.type, 'module')
        traffic.push(['script', node.src])
        queueMicrotask(async () => {
          await hooks.script?.(name)
          page[register](node.src, name === 'detail.js' ? 1 : 0, 0, factories[name === 'pack.js' ? 'entry.js' : name])
          node.onload?.()
        })
      }
    }
  }
  page.document = { defaultView: page, createElement: tag => new Element(tag) }
  page.document.head = new Element('head')
  const events = []
  const runtime = dom.installFederationComponents({
    global: page, locks: { [src]: lock },
    providers: [{ scope: 'cards', key: 'button', package: pkg, load: () => hostButton }],
    ...policy,
  })
  assert.equal(page[symbol], runtime)
  const create = (onRemount = () => {}) => {
    const abort = new AbortController()
    const bridge = runtime.createBridge(src, { signal: abort.signal, emit(type, detail) {
      events.push([type, detail]); return true
    }, onRemount })
    const host = new Element('host')
    return { abort, bridge, host, mount: (props = order, opts = options) => bridge.mount(host, props, opts) }
  }
  return { create, runtime, counts, page, hooks, events, hostButton, traffic, files, lock }
}

test('same release shares registration, never instances or late dynamic evaluation', async () => {
  const { create, runtime, counts, hostButton, traffic, hooks, events } = fixture()
  await Promise.all([runtime.preload(src), runtime.preload(src)])
  assert.equal(counts.private, 0)
  const a = create(), b = create()
  const [one, two] = await Promise.all([a.mount(), b.mount()])
  assert.notEqual(one.store, two.store)
  assert.equal(one.button, hostButton)
  assert.equal(two.button, hostButton)
  assert.equal(traffic.some(([, url]) => /button|date|detail/.test(url)), false)
  assert.equal(traffic.filter(([method]) => method === 'script').length, 1)
  assert.equal(one.context.shadowRoot.mode, 'open')
  assert.notEqual(one.context.portalRoot, two.context.portalRoot)
  assert.equal(one.context.config.nonce, null)
  assert.deepEqual(one.context.props, order)
  assert.equal(one.context.emit('open', order), true)
  assert.throws(() => one.context.emit('open', { id: false }), { code: 'FED_BRIDGE_PROPS' })
  assert.throws(() => one.context.emit('other', {}), { code: 'FED_BRIDGE_PROPS' })
  const gate = Promise.withResolvers(), started = Promise.withResolvers()
  hooks.script = name => { if (name === 'detail.js') { started.resolve(); return gate.promise } }
  const cancelled = assert.rejects(one.detail(), { name: 'AbortError' })
  const result = two.detail()
  await started.promise
  a.abort.abort()
  await a.bridge.unmount()
  assert.equal(one.context.emit('open', order), false)
  assert.equal(one.context.signal.aborted, true)
  assert.equal(one.context.shadowRoot.children.length, 0)
  gate.resolve()
  await cancelled
  const detail = await result
  assert.equal(detail.store, two.store)
  assert.equal(await two.detail(), detail)
  assert.equal(two.context.shadowRoot.children.filter(n => n.tag === 'link').length, 2 + 1)
  assert.equal(traffic.filter(([m, u]) => m === 'script' && u.endsWith('detail.js')).length, 1)
  await b.bridge.unmount()
  assert.deepEqual(counts, { private: 2, detail: 1, date: 1, cleanup: 2, dispose: 2 })
  assert.deepEqual(events, [['open', order]])
})

test('late mount is reclaimed exactly once and only Realm can request a remount', async () => {
  const { create, counts, hooks, page } = fixture(undefined, { allowNonce: true, development: true })
  const gate = Promise.withResolvers(), started = Promise.withResolvers()
  hooks.mount = context => { started.resolve(context); return gate.promise }
  let requests = 0
  const a = create(() => requests++)
  const mount = assert.rejects(a.mount(), { name: 'AbortError' })
  const context = await started.promise
  assert.equal(context.config.nonce, 'private')
  const event = new CustomEvent('wake:federation:isolated-remount', { detail: {
    schemaVersion: 'wake.federation.dev-update.v1', remote: 'orders', oldBuildId: 'b1', newBuildId: 'b2',
    generation: 2, action: 'isolated-remount', changedExposes: ['./Card'],
  } })
  page.dispatchEvent(event)
  page.dispatchEvent(event)
  assert.equal(requests, 1)
  const cleanup = a.bridge.unmount()
  assert.equal(a.bridge.unmount(), cleanup)
  page.dispatchEvent(event)
  assert.equal(requests, 1)
  assert.equal(context.signal.aborted, true)
  gate.resolve()
  await Promise.all([mount, cleanup])
  assert.equal(counts.cleanup, 1)
  assert.equal(counts.dispose, 1)
})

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
  assert.equal(f.traffic.filter(([m]) => m === 'script').length, 1)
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
  assert.equal(f.traffic.filter(([m]) => m === 'script').length, 1)
})

test('incompatible or failed host providers cannot silently activate the fallback', async () => {
  for (const version of ['1.0.0', '2.0.0']) {
    const f = fixture(undefined, { providers: [{
      scope: 'cards', key: 'button', package: { name: 'button', version, packageContext: 'npm', buildVariant: 'browser' },
      load() { throw Error('host error') },
    }] })
    await assert.rejects(f.create().mount(), { code: 'FED_SHARE_UNSATISFIABLE' })
    assert.equal(f.traffic.some(([m]) => m === 'script'), false)
  }
})

test('native host modules expose the interop marker without copying or mutating the namespace', async () => {
  const f = fixture(undefined, { providers: [{
    scope: 'cards', key: 'button', package: { name: 'button', version: '1.0.0', packageContext: 'npm', buildVariant: 'browser' },
    load: () => nativeNamespace,
  }] })
  const a = f.create(), b = f.create()
  const [x, y] = await Promise.all([a.mount(), b.mount()])
  assert.equal(x.button, y.button)
  assert.equal(x.button.__esModule, true)
  assert.equal(x.button.default, assert)
  assert.equal(x.button.equal, nativeNamespace.equal)
  assert.equal(nativeNamespace.__esModule, undefined)
  assert.deepEqual(Object.keys(x.button), Object.keys(nativeNamespace))
  await Promise.all([a.bridge.unmount(), b.bridge.unmount()])
})

test('generated imports retain ESM semantics for optimized namespaces and preserve manual CJS defaults', async () => {
  let current = { revision: 0 }
  const value = Object.freeze({ get default() { return current }, get revision() { return current.revision } })
  for (const namespace of [false, true]) {
    const f = fixture(undefined, { providers: [{
      key: 'button', scope: 'cards', namespace, load: () => value,
      package: { name: 'button', version: '1.0.0', packageContext: 'npm', buildVariant: 'browser' },
    }] })
    const a = f.create()
    const { button } = await a.mount()
    const read = () => button.__esModule ? button.default : button
    assert.equal(read(), namespace ? current : value)
    current = { revision: current.revision + 1 }
    assert.equal(read(), namespace ? current : value)
    assert.equal(button.revision, current.revision)
    assert.equal(value.__esModule, undefined)
    await a.bridge.unmount()
  }
})

test('a multi-entry group requires host-local proof and validates every member before loading', async () => {
  const group = 'renderer'
  const pkg = { name: 'button', version: '1.0.0', packageContext: 'npm', buildVariant: 'browser' }
  const source = {}
  let loads = 0
  const provider = key => ({ key, group, scope: 'cards', package: pkg, source, load() { loads++; return { key } } })
  const full = [provider('button'), provider('button/jsx')]
  const configure = m => {
    Object.assign(m.shared.button, { member: 'root', group })
    m.shared['button/jsx'] = { ...m.shared.button, member: 'jsx' }
  }
  for (const providers of [
    full.slice(0, 1),
    [full[0], { ...full[1], source: {} }],
    full.map(p => ({ ...p, source: 'remote-says-same-group' })),
    [full[0], { ...full[1], package: { ...pkg, packageContext: 'other-peer' } }],
  ]) {
    const f = fixture(configure, { providers })
    await assert.rejects(f.create().mount(), e => e.code === 'FED_COHERENCE_CONFLICT' &&
      e.details.scope === 'cards' && e.details.group === group && e.details.members.length === 2)
    assert.equal(f.traffic.some(([method]) => method === 'script' || method === 'HEAD'), false)
    assert.equal(loads, 0)
  }
  const f = fixture(configure, { providers: full })
  const a = f.create(), b = f.create()
  const [x,y] = await Promise.all([a.mount(), b.mount()])
  assert.equal(x.button, y.button)
  assert.equal(loads, 2)
  await Promise.all([a.bridge.unmount(), b.bridge.unmount()])
})

test('an unproven manual host consumer cannot capture a second renderer or context', async () => {
  const f = fixture(m => {
    m.shared.button.fallback[0].shared = ['renderer']
    m.shared.renderer = { ...m.shared.date, group: 'ui', member: 'root' }
  })
  await assert.rejects(f.create().mount(), e => e.code === 'FED_COHERENCE_CONFLICT' && e.details.scope === 'cards')
  assert.equal(f.counts.private, 0)
})

test('mount failure runs registered cleanup only and leaves the shared definition usable', async () => {
  const f = fixture()
  f.hooks.mount = () => { throw Error('mount failed') }
  const first = f.create()
  await assert.rejects(first.mount(), { code: 'FED_BRIDGE_LIFECYCLE' })
  assert.equal(f.counts.dispose, 1)
  assert.equal(f.counts.cleanup, 0)
  assert.equal(first.host.shadowRoot.children.length, 0)
  delete f.hooks.mount
  const retry = f.create()
  await retry.mount()
  await retry.bridge.unmount()
  assert.equal(f.counts.dispose, 2)
  assert.equal(f.counts.cleanup, 1)
  assert.equal(f.traffic.filter(([m]) => m === 'script').length, 1)
})

test('cancel a pending sheet and reject an unavailable root before evaluating private code', async () => {
  const f = fixture()
  const invalid = f.create()
  invalid.host.attachShadow = () => { throw Error('no shadow support') }
  await assert.rejects(invalid.mount(), { code: 'FED_BRIDGE_LIFECYCLE' })
  assert.equal(f.traffic.some(([method]) => method === 'script'), false)
  const pending = Promise.withResolvers(), started = Promise.withResolvers()
  f.hooks.style = () => { started.resolve(); return pending.promise }
  const a = f.create()
  const result = assert.rejects(a.mount(), { name: 'AbortError' })
  await started.promise
  a.abort.abort()
  await Promise.all([result, a.bridge.unmount()])
  pending.resolve()
  assert.equal(f.counts.private, 0)
  assert.equal(a.host.shadowRoot.children.length, 0)
})

test('only compatible providers are used, even when a dependency is requested by two scopes', async () => {
  const f = fixture((manifest, expose) => {
    manifest.shared.date.scope = 'elsewhere'
    expose.graph[1].shared = ['date']
  })
  await assert.rejects(f.create().mount(), { code: 'FED_SHARE_UNSATISFIABLE' })
  assert.equal(f.counts.private, 0)
})

test('ordered updates snapshot props and eight config fields, even during mount', async () => {
  const f = fixture(undefined, { allowNonce: true })
  const gate = Promise.withResolvers()
  f.hooks.mount = () => gate.promise
  const a = f.create(), seen = []
  f.hooks.update = async context => { await Promise.resolve(); seen.push(context.props.id) }
  const mount = a.mount()
  const config = { designSystem: 'crab', colorMode: 'dark', brandColor: null, size: 'small',
    density: 'compact', locale: 'en-US', direction: 'ltr', nonce: 'nonce' }
  const first = a.bridge.update({ id: 'x' }, { config })
  const second = a.bridge.update({ id: 'y' }, { config })
  config.nonce = 'mutated'
  gate.resolve()
  const [instance] = await Promise.all([mount, first, second])
  assert.deepEqual(seen, ['x', 'y'])
  assert.deepEqual(instance.context.config, { ...config, nonce: 'nonce' })
  assert.deepEqual(instance.context.props, { id: 'y' })
  await a.bridge.unmount()
})

test('cancellation revokes a private import already inside asynchronous evaluation', async () => {
  const f = fixture()
  const a = f.create(), b = f.create()
  const [first, second] = await Promise.all([a.mount(), b.mount()])
  const entered = Promise.withResolvers(), resume = Promise.withResolvers()
  f.hooks.evaluate = () => { entered.resolve(); return resume.promise }
  const result = assert.rejects(first.detail(), { name: 'AbortError' })
  await entered.promise
  delete f.hooks.evaluate
  await a.bridge.unmount()
  assert.equal((await second.detail()).store, second.store)
  resume.resolve()
  await result
  await b.bridge.unmount()
})

test('the last consumer cancels a shared descriptor read, a fresh attempt can retry', async () => {
  const f = fixture()
  const a = f.create(), b = f.create()
  const entered = Promise.withResolvers(), resume = Promise.withResolvers()
  f.hooks.fetch = async (_, options) => { entered.resolve(options.signal); await resume.promise }
  const one = assert.rejects(a.mount(), { name: 'AbortError' })
  const two = assert.rejects(b.mount(), { name: 'AbortError' })
  const signal = await entered.promise
  await a.bridge.unmount()
  assert.equal(signal.aborted, false)
  await b.bridge.unmount()
  resume.resolve()
  assert.equal(signal.aborted, true)
  await Promise.all([one, two])
  const c = f.create()
  await c.mount()
  assert.equal(f.traffic.filter(([, url]) => url === src).length, 2)
  await c.bridge.unmount()
})

test('abandoning the only script preflight never starts a native script load', async () => {
  const f = fixture()
  const a = f.create()
  const entered = Promise.withResolvers(), resume = Promise.withResolvers()
  f.hooks.fetch = async (url, options) => {
    if (url.endsWith('/entry.js')) { entered.resolve(options.signal); await resume.promise }
  }
  const result = assert.rejects(a.mount(), { name: 'AbortError' })
  const signal = await entered.promise
  await a.bridge.unmount()
  resume.resolve()
  await result
  assert.equal(signal.aborted, true)
  const b = f.create()
  await b.mount()
  assert.equal(f.traffic.filter(([method, url]) => method === 'HEAD' && url.endsWith('/entry.js')).length, 2)
  assert.equal(f.traffic.filter(([method]) => method === 'script').length, 1)
  await b.bridge.unmount()
})

test('unapproved URLs, stale builds, unsupported contracts and invalid inputs fail before scripts', async () => {
  const good = fixture()
  for (const bad of [src + '?x', src + '#', src.replace('Card', '%43ard'), 'https://evil.test/Card', 'http://localhost/Card']) {
    await assert.rejects(good.runtime.preload(bad))
  }
  assert.equal(good.traffic.length, 0)
  for (const mutate of [
    m => { m.runtimeAbi = 'wake.federation.v1' },
    m => { m.buildId = 'b2' },
    (_, e) => { e.scope = 'default' },
    (_, e) => { e.shadow = 'closed' },
    (_, e) => { e.graph[1].script.url = 'https://evil.test/x.js' },
  ]) {
    const f = fixture(mutate)
    await assert.rejects(f.create().mount(), err => !!err.code && !!err.phase)
    assert.equal(f.traffic.some(([m]) => m === 'script'), false)
  }
  const corrupted = fixture()
  corrupted.files.set(src, '{}')
  await assert.rejects(corrupted.runtime.preload(src), { code: 'FED_MANIFEST_INTEGRITY' })
  for (const invalid of [{}, { id: 1 }, { id: 'ok', extra: 1 }, { id: () => {} }]) {
    await assert.rejects(good.create().mount(invalid), { code: 'FED_BRIDGE_PROPS' })
  }
  assert.equal(good.traffic.some(([m]) => m === 'script'), false)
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

test('a partial entry pack cannot publish the first factory', async () => {
  const f = fixture((manifest, expose) => {
    manifest.exposes['./Other'] = structuredClone(expose)
    manifest.packs = [{ members: ['./Card', './Other'], script: { ...expose.graph[0].script, url: 'pack.js', integrity: sri('pack.js') } }]
  })
  await assert.rejects(f.runtime.preload(src), /registration/)
  assert.equal(f.counts.private, 0)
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
