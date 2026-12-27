import { resourceIdentity } from '@crab-dev/dependencies/runtime'

export const code = Object.freeze({
  CONFIG_INVALID: 'FED_CONFIG_INVALID',
  LOCK_REQUIRED: 'FED_LOCK_REQUIRED',
  LOCK_INVALID: 'FED_LOCK_INVALID',
  LOCK_MISMATCH: 'FED_LOCK_MISMATCH',
  MANIFEST_FETCH: 'FED_MANIFEST_FETCH',
  MANIFEST_SCHEMA: 'FED_MANIFEST_SCHEMA',
  RUNTIME_ABI: 'FED_RUNTIME_ABI',
  ORIGIN_DENIED: 'FED_ORIGIN_DENIED',
  MANIFEST_INTEGRITY: 'FED_MANIFEST_INTEGRITY',
  ASSET_INTEGRITY: 'FED_ASSET_INTEGRITY',
  ASSET_MIME: 'FED_ASSET_MIME',
  ASSET_SIZE: 'FED_ASSET_SIZE',
  UNKNOWN_EXPOSE: 'FED_UNKNOWN_EXPOSE',
  SHARE_UNSATISFIABLE: 'FED_SHARE_UNSATISFIABLE',
  COHERENCE_CONFLICT: 'FED_COHERENCE_CONFLICT',
  TIMEOUT: 'FED_TIMEOUT',
  NETWORK: 'FED_NETWORK',
  REMOTE_CONFLICT: 'FED_REMOTE_CONFLICT',
  UNSUPPORTED_ENVIRONMENT: 'FED_UNSUPPORTED_ENVIRONMENT',
  BRIDGE_LIFECYCLE: 'FED_BRIDGE_LIFECYCLE',
  BRIDGE_PROPS: 'FED_BRIDGE_PROPS',
})

export const hasOwn = (record, key) => Object.prototype.hasOwnProperty.call(record, key)

type FederationErrorOptions = { cause?: unknown, phase?: string, retryable?: boolean, details?: Record<string, unknown> }

export class FederationError extends Error {
  declare code: string
  declare phase: string
  declare retryable: boolean
  declare details: Readonly<Record<string, unknown>>

  constructor(code: string, message: string, options: FederationErrorOptions = {}) {
    super(`[${code}] ${message}`, options.cause === undefined ? undefined : { cause: options.cause })
    this.name = 'FederationError'
    this.code = code
    this.phase = options.phase ?? 'runtime'
    this.retryable = options.retryable ?? ['FED_TIMEOUT', 'FED_NETWORK', 'FED_MANIFEST_FETCH'].includes(code)
    this.details = Object.freeze({ ...(options.details ?? {}) })
  }

  toJSON() {
    return {
      name: this.name,
      code: this.code,
      message: this.message,
      phase: this.phase,
      retryable: this.retryable,
      details: this.details,
    }
  }
}

export function check(ok, message, error: string = code.MANIFEST_SCHEMA, details = {}) {
  if (!ok) throw new FederationError(error, message, { phase: 'component', retryable: false, details })
}

export function record(x) {
  return x !== null && typeof x === 'object' && !Array.isArray(x)
}

export function address(raw, development, base?) {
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

function validateFields(fields, depth = 0, events = false) {
  check(depth <= 16 && record(fields), 'Invalid component fields')
  for (const [key, value] of Object.entries(fields)) {
    check(/^[a-zA-Z_$][\w$-]*\??$/u.test(key) && !key.startsWith('__') &&
      !(key.endsWith('?') && (events || hasOwn(fields, key.slice(0, -1)))), 'Invalid component field')
    if (Array.isArray(value)) check(value.length && value.every(x => typeof x === 'string'), 'Invalid literal union')
    else if (record(value)) validateFields(value, depth + 1)
    else check(['string', 'boolean', 'number', 'null', 'structured'].includes(value as string),
      'Unsupported component field type')
  }
}

export function validateManifest(manifest, lock, url, development) {
  check(record(manifest) && manifest.schemaVersion === 'wake.federation.manifest.v1' &&
    manifest.execution === 'sandbox', 'Invalid sandbox manifest')
  check(manifest.runtimeAbi === 'wake.federation.v1', 'Unsupported runtime ABI', code.RUNTIME_ABI)
  check(!hasOwn(manifest, 'remoteEntry'), 'Factory manifest cannot declare a container entry')
  check(manifest.name === lock.container && manifest.publisher === lock.publisher &&
    manifest.buildId === lock.buildId, 'Component manifest identity mismatch', code.LOCK_MISMATCH)
  check(record(manifest.exposes) && record(manifest.shared), 'Invalid component manifest')
  const assets = new Map()
  const release = new URL('.', url)
  const validateAsset = (asset, kind, provider = false) => {
    check(asset?.kind === kind, 'Invalid component asset')
    let identity
    try { identity = resourceIdentity(asset) } catch { check(false, 'Invalid component asset') }
    const raw = asset.url
    asset.url = address(raw, development, url)
    if (!asset.url.startsWith(release.href)) {
      // Only provider bytes may leave the release, at one digest-bound location.
      const digest = Array.from(atob(asset.integrity.slice(7)), c => c.charCodeAt(0).toString(16).padStart(2, '0')).join('')
      const ext = kind === 'css' ? 'css' : 'mjs'
      check(provider && /^[a-f0-9]{32}$/u.test(lock.buildId) &&
        release.pathname.endsWith('/releases/' + lock.buildId + '/') &&
        asset.contentHash === digest && raw === '../../dependencies/' + digest + '.' + ext,
        'Asset outside immutable release', code.ORIGIN_DENIED)
    }
    check(!assets.has(asset.url) || assets.get(asset.url) === identity, 'Conflicting component assets')
    assets.set(asset.url, identity)
  }
  const validateGraph = (graph, scope, provider = false) => {
    check(Array.isArray(graph) && graph.length > 0, 'Missing factory graph')
    for (const chunk of graph) {
      check(record(chunk) && Array.isArray(chunk.imports) && Array.isArray(chunk.shared) &&
        Array.isArray(chunk.css), 'Invalid factory chunk')
      validateAsset(chunk.script, 'javascript', provider)
      for (const style of chunk.css) validateAsset(style, 'css', provider)
      for (const key of chunk.shared) check(typeof key === 'string' && hasOwn(manifest.shared, key) &&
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
      validateGraph(share.fallback, share.scope, true)
    }
    if (share.requires !== undefined) {
      check(share.fallback === null && Array.isArray(share.requires) && share.requires.every(key =>
        typeof key === 'string' && hasOwn(manifest.shared, key) && manifest.shared[key].scope === share.scope),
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
      check(typeof key === 'string' && hasOwn(manifest.exposes, key) && !packs.has(key) &&
        manifest.exposes[key].scope === manifest.exposes[pack.members[0]].scope, 'Invalid pack member')
      packs.set(key, { script: pack.script, position, count: pack.members.length })
    }
  }
  return { manifest, packs }
}
