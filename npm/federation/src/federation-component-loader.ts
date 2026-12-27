import {
  createDependencyCenter, isDependencyCenter, createRequestCache, ResourceError, satisfiesRange, sha384Digest,
  readBounded, verifyIntegrity, throwIfAborted,
} from '@crab-dev/dependencies/runtime'
import { address, check, code, FederationError, hasOwn, validateManifest } from './federation-component-contract.js'

function translate(error) {
  if (error?.name === 'TimeoutError') throw new FederationError(code.TIMEOUT, 'Component request timed out', {
    phase: 'component', cause: error,
  })
  if (error instanceof ResourceError) throw new FederationError(code[error.code] ?? code.CONFIG_INVALID,
    error.message, { phase: 'component', cause: error })
  throw error
}

async function readJson(page, url, integrity, signal, embedded?) {
  throwIfAborted(signal)
  check(sha384Digest(integrity), 'Missing approved SHA-384', code.LOCK_INVALID)
  async function decode(bytes) {
    try { await verifyIntegrity(bytes, integrity) } catch (cause) {
      throw new FederationError(code.MANIFEST_INTEGRITY, 'SHA-384 integrity verification failed', { phase: 'component', cause })
    }
    throwIfAborted(signal)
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
    response = await page.fetch(url, { mode: 'cors', credentials: 'omit', referrerPolicy: 'no-referrer', redirect: 'error', signal })
    throwIfAborted(signal)
    if (!response.ok) {
      const { status } = response
      throw new FederationError(code.MANIFEST_FETCH, 'Component metadata unavailable', {
        phase: 'component', retryable: status >= 500 || status === 408 || status === 429, details: { status },
      })
    }
    check(response.headers.get('content-type')?.split(';')[0].trim().toLowerCase() === 'application/json',
      'Component metadata must be JSON', code.ASSET_MIME)
    const bytes = await readBounded(response, 1024 * 1024)
    return await decode(bytes)
  } catch (cause) {
    void response?.body?.cancel().catch(() => {})
    if (cause instanceof FederationError || cause instanceof ResourceError) translate(cause)
    throw new FederationError(code.MANIFEST_FETCH, 'Component metadata request failed', {
      phase: 'component', retryable: true, cause,
    })
  }
}

// The host caches only authenticated bytes. Never register factories, import
// remote code or install a remote stylesheet in the parent realm.
export function componentAssets(page, shared?) {
  check(shared === undefined || isDependencyCenter(shared), 'Expected a verified dependency center', code.CONFIG_INVALID)
  const center = shared ?? createDependencyCenter({ fetch: (url, init) => page.fetch(url, init) })
  function load(asset, signal) {
    // Avoid a mutable copy and another Blob construction per realm for large scripts.
    return (asset.kind === 'javascript' && asset.size >= 64 * 1024
      ? center.loadBlob(asset, signal)
      : center.load(asset, signal)).catch(translate)
  }
  return Object.assign(load, {
    preload: (asset, signal) => center.preload(asset, signal).catch(translate),
    dispose() { if (!shared) center.dispose() },
  })
}

// An untrusted frame may request only numeric handles bound to its own plan.
export function framePlan(manifest, expose, pack, read) {
  const files = []
  const ids = new Map()
  function handle(asset, identity = asset.url) {
    if (!ids.has(identity)) {
      ids.set(identity, files.length)
      files.push(asset)
    }
    return ids.get(identity)
  }
  function describe(chunk, packed?, provider?) {
    return {
      imports: chunk.imports, shared: chunk.shared, css: chunk.css.map(asset => handle(asset)),
      script: handle(packed?.script ?? chunk.script, provider), position: packed?.position ?? 0, count: packed?.count ?? 1,
    }
  }
  // Resolve hints within their own graph. Only the host sees these edges.
  const parallel = new Map()
  function describeGraph(chunks, packed?, provider?) {
    const local = chunks.map((item, i) => describe(item, i === 0 ? packed : undefined,
      provider && provider + ':' + i + ':' + item.script.url))
    for (const [index, item] of chunks.entries()) {
      const next = item.parallel
      if (next === undefined) continue
      check(Number.isSafeInteger(next) && next > 0 && next < local.length && next !== index,
        'Invalid parallel chunk index', code.CONFIG_INVALID)
      if (local[index].script === local[next].script) {
        check(index > 0 && !provider && !local[index].pair && !local[next].pair &&
          chunks[next].parallel === undefined, 'Invalid lazy factory pair', code.CONFIG_INVALID)
        const pair = [index, next]
        local[index].pair = local[next].pair = pair
        local[next].position = 1
      } else {
        parallel.set(local[index].script, local[next])
      }
    }
    return local
  }
  const graph = describeGraph(expose.graph, pack)
  const intents = new Map<string, number>()
  for (const [key, index] of Object.entries(expose.graph[0].intents ?? {})) {
    check(/^[0-9a-f]{16}$/.test(key) && typeof index === 'number' && Number.isSafeInteger(index) &&
      index > 0 && index < graph.length, 'Invalid intent target', code.CONFIG_INVALID)
    intents.set(key, Number(index))
  }
  const shares = Object.create(null)
  const groups = new Map()
  for (const [key, share] of Object.entries<any>(manifest.shared)) {
    if (share.scope !== expose.scope) continue
    check(share.fallback && satisfiesRange(share.package.version, share.requiredVersion),
      'Sandbox requires a compatible bundled dependency: ' + key, code.SHARE_UNSATISFIABLE)
    // Equal bytes need not mean equal module instances. Only a declared
    // coherence group may share a single evaluation within this frame.
    const provider = JSON.stringify([share.group ?? null, share.group ? null : key, share.fallback[0].script.url])
    const providerGraph = describeGraph(share.fallback, undefined, provider)
    if (share.group) {
      const group = groups.get(share.group) ?? { providerGraph, members: new Set() }
      check(typeof share.member === 'string' && !group.members.has(share.member) &&
        JSON.stringify(providerGraph) === JSON.stringify(group.providerGraph), 'Inconsistent sandbox dependency group', code.COHERENCE_CONFLICT)
      group.members.add(share.member)
      groups.set(share.group, group)
    }
    shares[key] = { graph: providerGraph, member: share.group ? share.member : null }
  }
  const startup = new Set<number>()
  const visited = new Set<number>()
  const path = new Set<number>()
  function include(local, index, eager) {
    const chunk = local[index]
    check(!path.has(chunk.script), 'Circular component dependency', code.SHARE_UNSATISFIABLE)
    if (visited.has(chunk.script)) return
    path.add(chunk.script)
    for (const index of chunk.imports) include(local, index, eager)
    for (const key of chunk.shared) include(shares[key].graph, 0, eager)
    path.delete(chunk.script)
    visited.add(chunk.script)
    if (!eager) return
    startup.add(chunk.script)
    for (const id of chunk.css) startup.add(id)
  }
  include(graph, 0, true)
  // Validate dormant provider edges without making them preload targets.
  for (const { graph } of Object.values<any>(shares)) include(graph, 0, false)
  // The entry was already fetched during navigation. Bound additional work
  // to one preload window and keep lazy handles out of the handoff.
  const initial = [graph[0].script]
  let remaining = 2 * 1024 * 1024 - files[initial[0]].size
  for (const id of startup) {
    if (initial.length === 6) break
    if (id === initial[0] || files[id].size > remaining) continue
    remaining -= files[id].size
    initial.push(id)
  }
  async function fetchAssets(ids, signal?, concurrency = 6) {
    const pending = ids.values()
    async function worker() {
      for (const id of pending) await read.preload(files[id], signal)
    }
    await Promise.all(Array.from({ length: Math.min(concurrency, ids.size) }, worker))
  }
  return {
    expose, buildId: manifest.buildId, container: manifest.name, plan: { graph, shares, scope: expose.scope },
    initial,
    hasIntents: intents.size > 0,
    async hint(key, signal, width) {
      const index = intents.get(key)
      if (index === undefined) return
      // Only the immediate script and its CSS. Never chase another lazy edge.
      const chunk = graph[index]
      const ids = new Set<number>()
      let remaining = width <= 2 ? 256 * 1024 : 1024 * 1024
      for (const id of [chunk.script, ...chunk.css]) {
        if (ids.size === 6 || files[id].size > remaining) break
        ids.add(id)
        remaining -= files[id].size
      }
      await fetchAssets(ids, signal, width)
    },
    preload: (signal, concurrency?) => fetchAssets(startup, signal, concurrency),
    preflight: signal => fetchAssets(new Set(files.keys()), signal),
    reader(signal) {
      function load(id) {
        check(Number.isSafeInteger(id) && id >= 0 && id < files.length, 'Unknown asset handle', code.CONFIG_INVALID)
        return read(files[id], signal)
      }
      if (!parallel.size) return load
      // A private read may transfer its ArrayBuffer only once. Keep the
      // in-flight promise until the original import consumes that handle.
      const pending = new Map()
      const seen = new Set()
      let reserved = 0
      signal.addEventListener('abort', () => pending.clear(), { once: true })
      return id => {
        seen.add(id)
        const task = pending.get(id) ?? load(id)
        if (pending.delete(id)) reserved -= files[id].size
        let child = parallel.get(id)
        while (child && !seen.has(child.script) && pending.size < 6) {
          if (reserved + files[child.script].size > 2 * 1024 * 1024) break
          for (const handle of [child.script, ...child.css]) {
            if (pending.size >= 6 || seen.has(handle) || reserved + files[handle].size > 2 * 1024 * 1024) continue
            seen.add(handle)
            reserved += files[handle].size
            const request = load(handle)
            pending.set(handle, request)
            // Preserve the rejection for the actual import, even if the
            // parent fails or is disposed before reaching it.
            void request.catch(() => {})
          }
          child = parallel.get(child.script)
        }
        return task
      }
    },
  }
}

export function componentResolver(page, options, metadataOnly = false, sharedAssets?) {
  const { development = false, locks = {}, dynamic } = options
  const approved = new Map(Object.entries(locks).map(([src, lock]) => [address(src, development), { ...(lock as object) }]))
  // Pins outlive evicted metadata. Re-fetching a page must never authorize a new release.
  const releases = new Map()
  const targets = createRequestCache<any>({ maxEntries: approved.size + 128,
    expired: target => target.expiresAt <= Date.now() })
  const manifests = createRequestCache<ReturnType<typeof validateManifest>>({ maxEntries: 128 })
  if (dynamic) check(typeof dynamic.authorize === 'function' && dynamic.prefix?.endsWith('/') &&
    address(dynamic.prefix, development) === dynamic.prefix, 'Invalid dynamic approval prefix', code.CONFIG_INVALID)
  const read = metadataOnly ? undefined : sharedAssets ?? componentAssets(page)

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
    const path = new URL(url).pathname
    const paged = /^[a-f0-9]{32}$/u.test(lock.buildId) &&
      new URL('.', url).pathname.endsWith('/releases/' + lock.buildId + '/') &&
      /\/manifest(?:-[0-9]+)?\.json$/u.test(path)
    const release = paged ? JSON.stringify([new URL('.', url).href, lock.publisher, lock.buildId]) : identity
    function checkRelease() {
      const pinned = releases.get(lock.container)
      check(!pinned || (pinned.release === release &&
        (!pinned.pages.has(url) || pinned.pages.get(url) === desc.manifestIntegrity)),
        'Container already bound to another release', code.REMOTE_CONFLICT)
    }
    checkRelease()
    check(lock.manifest === undefined || (typeof lock.manifest === 'string' &&
      lock.manifest.length <= 16 * 1024 && new TextEncoder().encode(JSON.stringify(lock.manifest)).length <= 16 * 1024),
      'Oversized inline manifest', code.LOCK_INVALID)
    const { manifest, packs } = await manifests.read(identity, async request =>
      validateManifest(await readJson(page, url, desc.manifestIntegrity, request, lock.manifest), lock, url, development), signal)
    throwIfAborted(signal)
    check(manifest.name === lock.container && hasOwn(manifest.exposes, desc.expose),
      'Missing component expose', code.UNKNOWN_EXPOSE)
    // A concurrent descriptor may have won the first binding during the fetch.
    checkRelease()
    check(lock.expiresAt === undefined || lock.expiresAt > Date.now(), 'Component approval expired', code.LOCK_INVALID)
    const expose = manifest.exposes[desc.expose]
    const target = metadataOnly ? { expose } : framePlan(manifest, expose, packs.get(desc.expose), read)
    if (!releases.has(lock.container)) releases.set(lock.container, { release, pages: new Map() })
    releases.get(lock.container).pages.set(url, desc.manifestIntegrity)
    return { ...target, key: desc.expose, expiresAt: lock.expiresAt }
  }
  async function resolve(raw, signal?) {
    const src = address(raw, development)
    const target = await targets.read(src, request => accept(src, request), signal).catch(translate)
    check(target.expiresAt === undefined || target.expiresAt > Date.now(), 'Component approval expired', code.LOCK_INVALID)
    return target
  }
  return Object.assign(resolve, {
    dispose() {
      targets.dispose()
      manifests.dispose()
      releases.clear()
      approved.clear()
      if (!sharedAssets) read?.dispose()
    },
  })
}
