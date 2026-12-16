import {
  FederationError, FEDERATION_ERROR_CODES as code,
  __createAssetPreflightQueue, __preflightFederatedAsset, __readBoundedResponseBytes,
  __sha384Digest, __verifyIntegrity, __waitWithSignal,
} from './federation.js'
import { hostTable, planShares } from './federation-component-shares.js'

const factorySymbol = Symbol.for('wake.federation.factories.v2')
const instanceKey = 'wake:federation/instance'
const timeout = 15000
const maxAssetSize = 64 * 1024 * 1024

export function check(ok, message, error: string = code.MANIFEST_SCHEMA, details = {}) {
  if (!ok) throw new FederationError(error, message, { phase: 'component', retryable: false, details })
}

export function record(x) {
  return x !== null && typeof x === 'object' && !Array.isArray(x)
}

function memo(map, key, start) {
  if (!map.has(key)) {
    const task = Promise.resolve().then(start)
    map.set(key, task)
    void task.catch(() => { if (map.get(key) === task) map.delete(key) })
  }
  return map.get(key)
}

// A descriptor can be requested by several bridges, and several descriptors
// can refer to the same manifest. Only the last waiter owns cancellation.
async function readShared(cache, key, signal, start) {
  signal?.throwIfAborted()
  let entry = cache.get(key)
  if (!entry) {
    const controller = new AbortController()
    const request = AbortSignal.any([controller.signal, AbortSignal.timeout(timeout)])
    const task = __waitWithSignal(Promise.resolve().then(() => {
      request.throwIfAborted()
      return start(request)
    }), request)
    entry = { controller, task, waiters: 0, done: false }
    cache.set(key, entry)
    void task.then(value => { entry.done = true; entry.value = value }, () => {
      if (cache.get(key) === entry) cache.delete(key)
    })
  }
  entry.waiters++
  try {
    return await __waitWithSignal(entry.task, signal)
  } catch (cause) {
    if (!signal?.aborted && cause?.name === 'TimeoutError') {
      throw new FederationError(code.TIMEOUT, 'Component metadata timed out', { phase: 'component', cause })
    }
    throw cause
  } finally {
    if (--entry.waiters === 0 && !entry.done && cache.get(key) === entry) {
      cache.delete(key)
      entry.controller.abort()
    }
  }
}

function address(raw, development, base?) {
  check(typeof raw === 'string' && raw.length > 0 && raw.length <= 4096 &&
    !/[\\%?#\s\u0000-\u001f]/u.test(raw) && !raw.startsWith('//') &&
    (base || /^https?:\/\//u.test(raw) && !/(^|\/)\.{1,2}(\/|$)/u.test(raw)),
    'Invalid component address', code.ORIGIN_DENIED)
  let url
  try { url = new URL(raw, base) } catch {
    throw new FederationError(code.ORIGIN_DENIED, 'Invalid component URL', { phase: 'component-url' })
  }
  check((url.protocol === 'https:' || development && url.protocol === 'http:' &&
    ['127.0.0.1', '[::1]', 'localhost'].includes(url.hostname)) &&
    !url.username && !url.password && !url.pathname.includes('//') && !url.pathname.includes('%') &&
    (!base || url.origin === new URL(base).origin), 'Component URL outside allowed origin', code.ORIGIN_DENIED)
  return url.href
}

async function readJson(page, url, integrity, signal, embedded?) {
  signal.throwIfAborted()
  check(__sha384Digest(integrity), 'Missing approved SHA-384', code.LOCK_INVALID)
  async function decode(bytes) {
    await __verifyIntegrity(bytes, integrity, page, code.MANIFEST_INTEGRITY, {})
    signal.throwIfAborted()
    try { return JSON.parse(new TextDecoder('utf-8', { fatal: true }).decode(bytes)) } catch {
      throw new FederationError(code.MANIFEST_SCHEMA, 'Invalid component JSON', { phase: 'component' })
    }
  }
  if (embedded !== undefined) {
    check(typeof embedded === 'string' && embedded.length <= 1024 * 1024, 'Invalid embedded descriptor', code.LOCK_INVALID)
    const bytes = new TextEncoder().encode(embedded)
    check(bytes.length <= 1024 * 1024, 'Oversized embedded descriptor', code.LOCK_INVALID)
    return decode(bytes)
  }
  let response
  try {
    response = await page.fetch(url, { mode: 'cors', credentials: 'same-origin', redirect: 'error', signal })
    signal.throwIfAborted()
    if (!response.ok) {
      const { status } = response
      throw new FederationError(code.MANIFEST_FETCH, 'Component metadata unavailable', {
        phase: 'component', retryable: status >= 500 || status === 408 || status === 429, details: { status },
      })
    }
    check(response.headers.get('content-type')?.split(';')[0].trim().toLowerCase() === 'application/json',
      'Component metadata must be JSON', code.ASSET_MIME)
    const bytes = await __readBoundedResponseBytes(response, { phase: 'component', maximumBytes: 1024 * 1024, url })
    return await decode(bytes)
  } catch (cause) {
    void response?.body?.cancel().catch(() => {})
    if (cause instanceof FederationError) throw cause
    throw new FederationError(code.MANIFEST_FETCH, 'Component metadata request failed', {
      phase: 'component', retryable: true, cause,
    })
  }
}

function validateFields(fields, depth = 0, events = false) {
  check(depth <= 16 && record(fields), 'Invalid component fields')
  for (const [key, value] of Object.entries(fields)) {
    check(/^[a-zA-Z_$][\w$-]*\??$/u.test(key) && !key.startsWith('__') &&
      !(key.endsWith('?') && (events || Object.hasOwn(fields, key.slice(0, -1)))), 'Invalid component field')
    if (Array.isArray(value)) check(value.length && value.every(x => typeof x === 'string'), 'Invalid literal union')
    else if (record(value)) validateFields(value, depth + 1)
    else check(['string', 'boolean', 'number', 'null', 'structured'].includes(value as string),
      'Unsupported component field type')
  }
}

function validateManifest(manifest, lock, url, development) {
  check(manifest?.schemaVersion === 'wake.federation.manifest.v2' &&
    manifest.runtimeAbi === 'wake.federation.v2', 'Instance factory ABI required. Rebuild the remote.', code.RUNTIME_ABI)
  check(manifest.name === lock.container && manifest.publisher === lock.publisher &&
    manifest.buildId === lock.buildId, 'Component manifest identity mismatch', code.LOCK_MISMATCH)
  check(record(manifest.exposes) && record(manifest.shared), 'Invalid component manifest')
  const assets = new Map()
  const validateAsset = (asset, kind) => {
    check(asset?.kind === kind && __sha384Digest(asset.integrity) && Number.isSafeInteger(asset.size) &&
      asset.size >= 0 && asset.size <= maxAssetSize &&
      (kind === 'css' ? asset.mime === 'text/css' : ['text/javascript', 'application/javascript'].includes(asset.mime)),
      'Invalid component asset')
    asset.url = address(asset.url, development, url)
    check(asset.url.startsWith(new URL('.', url).href), 'Asset outside immutable release', code.ORIGIN_DENIED)
    const identity = JSON.stringify([kind, asset.integrity, asset.size, asset.mime])
    check(!assets.has(asset.url) || assets.get(asset.url) === identity, 'Conflicting component assets')
    assets.set(asset.url, identity)
  }
  const validateGraph = (graph, scope) => {
    check(Array.isArray(graph) && graph.length > 0, 'Missing factory graph')
    for (const chunk of graph) {
      check(record(chunk) && Array.isArray(chunk.imports) && Array.isArray(chunk.shared) &&
        Array.isArray(chunk.css), 'Invalid factory chunk')
      validateAsset(chunk.script, 'javascript')
      for (const style of chunk.css) validateAsset(style, 'css')
      for (const key of chunk.shared) check(typeof key === 'string' && Object.hasOwn(manifest.shared, key) &&
        manifest.shared[key]?.scope === scope, 'Unbound component share', code.SHARE_UNSATISFIABLE)
    }
    const seen = new Set()
    function visit(i, path) {
      check(Number.isSafeInteger(i) && i >= 0 && i < graph.length && !path.has(i), 'Invalid chunk dependency')
      if (seen.has(i)) return
      path.add(i)
      for (const dep of graph[i].imports) visit(dep, path)
      path.delete(i)
      seen.add(i)
    }
    graph.forEach((_, i) => visit(i, new Set()))
  }
  for (const expose of Object.values<any>(manifest.exposes)) {
    check(expose?.mode === 'isolated' && expose.shadow === 'open' && typeof expose.scope === 'string' &&
      expose.scope !== 'default' && expose.scope.length > 0 &&
      ['lifecycle', 'crab-realm'].includes(expose.adapter), 'An isolated lifecycle in an open root is required', code.RUNTIME_ABI)
    const contract = expose.contract
    check(record(contract) && Array.isArray(contract.slots) && contract.slots.every(s => typeof s === 'string'),
      'Invalid component contract')
    validateFields(contract.props)
    validateFields(contract.events, 0, true)
    validateGraph(expose.graph, expose.scope)
  }
  for (const share of Object.values<any>(manifest.shared)) {
    check(record(share) && typeof share.scope === 'string' && typeof share.requiredVersion === 'string' &&
      ['name', 'version', 'packageContext', 'buildVariant'].every(k => typeof share.package?.[k] === 'string' &&
        share.package[k].length > 0), 'Invalid shared package')
    if (share.fallback !== null) {
      validateGraph(share.fallback, share.scope)
      check(share.fallback.length === 1, 'Shared providers must be synchronous single chunks')
    }
    if (share.requires !== undefined) {
      check(share.fallback === null && Array.isArray(share.requires) && share.requires.every(key =>
        typeof key === 'string' && Object.hasOwn(manifest.shared, key) && manifest.shared[key].scope === share.scope),
      'Invalid host-only requirements')
    }
  }
  const packs = new Map()
  check(manifest.packs === undefined || Array.isArray(manifest.packs), 'Invalid entry packs')
  check(manifest.styles === undefined || record(manifest.styles), 'Invalid packed styles')
  for (const pack of manifest.packs ?? []) {
    check(Array.isArray(pack?.members) && pack.members.length >= 2 && pack.members.length <= 10 &&
      !assets.has(address(pack.script?.url, development, url)), 'Invalid entry pack')
    validateAsset(pack.script, 'javascript')
    for (const [position, key] of pack.members.entries()) {
      check(typeof key === 'string' && Object.hasOwn(manifest.exposes, key) && !packs.has(key) &&
        manifest.exposes[key].scope === manifest.exposes[pack.members[0]].scope, 'Invalid pack member')
      packs.set(key, { script: pack.script, position, count: pack.members.length })
    }
  }
  return { manifest, packs }
}

// Scripts only register immutable definitions. A registration has to be expected by
// this exact module URL and finish before the native script load can commit it.
function loader(page, nonce) {
  const pending = new Map(), scripts = new Map(), owners = new Map()
  const preflight = __createAssetPreflightQueue(__preflightFederatedAsset)
  const prepare = (asset, signal, startup) =>
    preflight(asset, { global: page, maxAssetSize, signal, assetPreflight: 'head' }, startup)
  check(!page[factorySymbol], 'Component registry already installed', code.RUNTIME_ABI)
  Object.defineProperty(page, factorySymbol, { value(url, index, entry, modules) {
    const slot = pending.get(url)
    check(slot, 'Unexpected factory registration', code.CONTAINER_REGISTRATION)
    if (slot.results.length >= slot.count || slot.index !== index || !Number.isSafeInteger(entry) || !record(modules) ||
        !Object.values(modules).every(fn => typeof fn === 'function')) {
      slot.invalid = true
      return
    }
    slot.results.push({ entry, modules: Object.freeze(modules) })
  } })
  const script = async (asset, index, owner, signal?, pack?) => {
    signal?.throwIfAborted()
    const { url, integrity } = asset
    const count = pack?.count ?? 1
    const key = JSON.stringify([owner, index, integrity, count])
    check(!owners.has(url) || owners.get(url) === key, 'Conflicting factory owner', code.REMOTE_CONFLICT)
    owners.set(url, key)
    // Preflight has per-consumer cancellation. Once a native script starts,
    // its registration belongs to the page, even if one consumer leaves.
    const deadline = AbortSignal.timeout(timeout)
    await prepare(asset, signal ? AbortSignal.any([signal, deadline]) : deadline, index === 0)
    signal?.throwIfAborted()
    const results = await memo(scripts, url, () => {
      return new Promise((resolve, reject) => {
        const slot = { index, count, results: [], invalid: false }
        pending.set(url, slot)
        const tag = page.document.createElement('script')
        tag.type = 'module'
        tag.src = url
        tag.integrity = integrity
        tag.crossOrigin = 'anonymous'
        if (nonce !== undefined) tag.nonce = nonce
        const finish = (error?) => {
          clearTimeout(timer)
          tag.onload = tag.onerror = null
          tag.remove()
          pending.delete(url)
          if (error) reject(error)
          else if (slot.invalid || slot.results.length !== count) reject(new FederationError(code.CONTAINER_REGISTRATION,
            'Missing or conflicting factory registration', { phase: 'component-script', retryable: false }))
          else resolve(slot.results)
        }
        const timer = setTimeout(() => finish(new FederationError(code.TIMEOUT, 'Component script timed out')), timeout)
        tag.onload = () => finish()
        tag.onerror = cause => finish(new FederationError(code.NETWORK, 'Component script failed', {
          phase: 'component-script', cause,
        }))
        try { page.document.head.append(tag) } catch (error) { finish(error) }
      })
    })
    return results[pack?.position ?? 0]
  }
  return { script, prepare }
}

function namespace(value) {
  if (value?.__esModule) return value
  const ns = Object.create(null)
  if (value != null) for (const key of Object.keys(value)) {
    if (key !== 'default') Object.defineProperty(ns, key, { enumerable: true, get: () => value[key] })
  }
  ns.default = value
  return ns
}

// Generated shared imports use the CommonJS interop marker for both default
// and namespace reads. A native module namespace is non-extensible. Forward
// reads to it instead of copying its live bindings or mutating the host.
function hostBinding(value, namespace) {
  if (typeof value !== 'object' || value.__esModule) return value
  // Only a host-side import() may attest to an optimized namespace that
  // lacks both native Module branding and the CJS marker.
  if (!namespace && (Object.getPrototypeOf(value) !== null ||
    Object.isExtensible(value) || value[Symbol.toStringTag] !== 'Module')) return value
  return new Proxy(value, {
    get(target, key) { return key === '__esModule' ? true : Reflect.get(target, key) },
  })
}

// This closure and every cache in it belong to exactly one evaluation graph.
// The page-level script loader never receives require, scope or a DOM target.
function evaluation(graph, load, instance?) {
  const definitions = new Map(), records = new Map(), imports = new Map(), shares = new Map(), chunks = new Map()
  const signal = instance?.signal
  const ensure = (index) => memo(chunks, index, async () => {
    signal?.throwIfAborted()
    const chunk = graph[index]
    check(chunk, 'Unknown component chunk')
    await Promise.all(chunk.imports.map(ensure))
    signal?.throwIfAborted()
    const { factories, bindings, styles } = await __waitWithSignal(load(index, signal), signal) as any
    signal?.throwIfAborted()
    if (instance) await instance.styles([...bindings.flatMap(x => x.styles), ...(styles ?? chunk.css)])
    signal?.throwIfAborted()
    for (const { key, value } of bindings) shares.set(key, value)
    for (const [id, factory] of Object.entries(factories.modules)) {
      check(!definitions.has(Number(id)), 'Duplicate private module', code.CONTAINER_REGISTRATION)
      definitions.set(Number(id), factory)
    }
    return factories.entry
  })
  function require(id) {
    signal?.throwIfAborted()
    if (records.has(id)) {
      const hit = records.get(id)
      if (Object.hasOwn(hit, 'error')) throw hit.error
      return hit.promise ?? hit.module.exports
    }
    const factory = definitions.get(id)
    check(factory, 'Unregistered private module', code.CONTAINER_GET)
    const module = { exports: {} }
    const rec = { module, promise: undefined }
    records.set(id, rec)
    try {
      const result = factory.call(module.exports, module, module.exports, require)
      if (result?.then) rec.promise = result.then(() => module.exports)
      return rec.promise ?? module.exports
    } catch (error) {
      records.set(id, { error })
      throw error
    }
  }
  Object.assign(require, {
    runtimeImport: async key => {
      signal?.throwIfAborted()
      const binding = await __waitWithSignal(load.dynamic(key), signal) as any
      signal?.throwIfAborted()
      await instance.styles(binding.styles)
      signal.throwIfAborted()
      return binding.namespace ??= namespace(binding.value)
    },
    import: async (index, id) => {
      signal?.throwIfAborted()
      if (index != null) await ensure(index)
      signal?.throwIfAborted()
      return __waitWithSignal(memo(imports, id, async () => {
        const value = await require(id)
        signal?.throwIfAborted()
        return namespace(value)
      }), signal)
    },
    shared(key, scope) {
      if (key === instanceKey && instance && instance.scope === scope) return instance.api
      check(shares.has(key) && scope === load.scope, 'Unprepared component share', code.SHARE_UNSATISFIABLE)
      return shares.get(key)
    },
    metaUrl: () => new URL('.', graph[0].script.url).href,
    objectAssign: Object.assign, objectKeys: Object.keys, objectDefineProperty: Object.defineProperty,
    promiseResolve: value => Promise.resolve(value),
    d: (obj, key, descriptor) => Object.defineProperty(obj, descriptor ? key : 'default', {
      enumerable: true, get: descriptor ? descriptor.get : () => key,
    }),
  })
  return {
    async run() {
      const value = require(await ensure(0))
      return __waitWithSignal(Promise.resolve(value), signal)
    },
    clear() { records.clear(); imports.clear(); definitions.clear(); shares.clear(); chunks.clear() },
  }
}

export function componentResolver(page, options, metadataOnly = false) {
  const { development = false, providers = [], locks = {}, dynamic } = options
  const approved = new Map(Object.entries(locks).map(([src, lock]) => [address(src, development), { ...(lock as object) }]))
  const hosts = hostTable(providers), selected = new Map(), releases = new Map(), targets = new Map(), pending = new Map()
  if (dynamic) check(typeof dynamic.authorize === 'function' && dynamic.prefix?.endsWith('/') &&
    address(dynamic.prefix, development) === dynamic.prefix, 'Invalid dynamic approval prefix', code.CONFIG_INVALID)
  const assets = metadataOnly ? undefined : loader(page, options.nonce)
  const sheets = new Map()
  function bind(manifest, url, expose, pack) {
    const owner = JSON.stringify([manifest.publisher, manifest.name, manifest.buildId, url])
    function prepare(graph, scope) {
      return Object.assign(async (index, signal?) => {
        const chunk = graph[index]
        const bindings = await Promise.all(chunk.shared.map(key => resolveShare(key, [])))
        const group = index === 0 ? pack : undefined
        const factories = await assets.script(group?.script ?? chunk.script, index, owner, signal, group)
        const css = chunk.css[0]
        const text = manifest.styles?.[css?.integrity]
        if (group && options.sharedStyles === true && graph.length === 1 && !bindings.length &&
            chunk.css.length === 1 && typeof text === 'string' && !/[@\\]|url\(|image-set\(/iu.test(text) &&
            page.CSSStyleSheet?.prototype.replaceSync && page.ShadowRoot && 'adoptedStyleSheets' in page.ShadowRoot.prototype) {
          const cached = await memo(sheets, css.integrity, async () => {
            const bytes = new TextEncoder().encode(text)
            await __verifyIntegrity(bytes, css.integrity, page, code.MANIFEST_INTEGRITY, {})
            const sheet = new page.CSSStyleSheet()
            sheet.replaceSync(text)
            return { sheet, text, size: bytes.length }
          })
          check(cached.text === text && cached.size === css.size, 'Packed stylesheet mismatch')
          return { factories, bindings, styles: [{ sheet: cached.sheet }] }
        }
        return { factories, bindings }
      }, { scope, dynamic(key) {
        check(Object.hasOwn(manifest.shared, key) && manifest.shared[key].scope === scope,
          'Unapproved dynamic share', code.SHARE_UNSATISFIABLE)
        return resolveShare(key, [])
      } })
    }
    const resolveShare = metadataOnly ? undefined : planShares(
      manifest.shared, expose.scope, hosts, selected, owner, async (fallback, bindings) => {
        const factories = await assets.script(fallback[0].script, 0, owner)
        const load = Object.assign(async () => ({ factories, bindings }), { scope: expose.scope })
        return evaluation(fallback, load).run()
      }, hostBinding)
    const load = prepare(expose.graph, expose.scope)
    return {
      expose, buildId: manifest.buildId, container: manifest.name, prepareStyle: assets?.prepare,
      async preload() { await load(0) },
      instantiate: instance => evaluation(expose.graph, load, instance),
    }
  }

  async function accept(src, signal) {
    let lock: any = approved.get(src)
    if (!lock && dynamic && src.startsWith(dynamic.prefix) && dynamic.prefix.endsWith('/')) {
      lock = { ...await dynamic.authorize(src, signal) }
      check(lock.url === src && lock.publisher === dynamic.publisher && lock.apiMajor === dynamic.apiMajor &&
        Number.isSafeInteger(lock.expiresAt) && lock.expiresAt > Date.now(), 'Missing dynamic approval', code.LOCK_INVALID)
    }
    check(lock && typeof lock.buildId === 'string' && lock.buildId && typeof lock.publisher === 'string' &&
      lock.publisher && typeof lock.container === 'string' && /^[a-zA-Z][\w-]*$/u.test(lock.container) &&
      Number.isSafeInteger(lock.apiMajor) && lock.apiMajor > 0,
      'A trusted component lock is required', code.LOCK_REQUIRED)
    const desc = await readJson(page, src, lock.integrity, signal, lock.descriptor)
    check(desc?.schema === 'wake.component.v1' && desc.export === 'default' && typeof desc.expose === 'string' &&
      desc.expose.startsWith('./') && desc.component === new URL(src).pathname.slice(1) &&
      ['buildId', 'publisher', 'apiMajor', 'container'].every(k => desc[k] === lock[k]),
      'Component descriptor does not match its approval', code.LOCK_MISMATCH)
    const url = address(desc.manifest, development, src)
    const identity = JSON.stringify([url, desc.manifestIntegrity, lock.publisher, lock.buildId])
    const checkRelease = () => check(!releases.has(lock.container) || releases.get(lock.container) === identity,
      'Container already bound to another release', code.REMOTE_CONFLICT)
    checkRelease()
    check(pending.has(identity) || pending.size < approved.size + 128, 'Component release limit reached', code.CONFIG_INVALID)
    const { manifest, packs } = await readShared(pending, identity, signal, async request =>
      validateManifest(await readJson(page, url, desc.manifestIntegrity, request), lock, url, development))
    signal.throwIfAborted()
    check(manifest.name === lock.container && Object.hasOwn(manifest.exposes, desc.expose),
      'Missing component expose', code.UNKNOWN_EXPOSE)
    // A concurrent descriptor may have won the first binding during the fetch.
    checkRelease()
    check(lock.expiresAt === undefined || lock.expiresAt > Date.now(), 'Component approval expired', code.LOCK_INVALID)
    releases.set(lock.container, identity)
    return { ...bind(manifest, url, manifest.exposes[desc.expose], packs.get(desc.expose)), key: desc.expose, expiresAt: lock.expiresAt }
  }
  return async (raw, signal?) => {
    const src = address(raw, development)
    if (targets.get(src)?.value?.expiresAt <= Date.now()) targets.delete(src)
    check(targets.has(src) || targets.size < approved.size + 128, 'Component target limit reached', code.CONFIG_INVALID)
    const target = await readShared(targets, src, signal, request => accept(src, request))
    check(target.expiresAt === undefined || target.expiresAt > Date.now(), 'Component approval expired', code.LOCK_INVALID)
    return target
  }
}
