import {
  FederationError, FEDERATION_ERROR_CODES as code, FEDERATION_DEV_UPDATE_SCHEMA,
  FEDERATION_ISOLATED_REMOUNT_EVENT, __waitWithSignal,
} from './federation.js'
import { __cloneStructured as clone, __normalizeSlots as normalizeSlots } from './federation-dom.js'
import { check, componentResolver, record } from './federation-component-loader.js'

const runtimeSymbol = Symbol.for('wake.federation.components.v2')

function data(value, schema, path) {
  if (Array.isArray(schema)) {
    check(schema.includes(value), 'Invalid component choice', code.BRIDGE_PROPS, { path })
    return
  }
  if (typeof schema === 'string') {
    check(schema === 'structured' || (schema === 'null' ? value === null : typeof value === schema),
      'Invalid component field', code.BRIDGE_PROPS, { path, expected: schema })
    return
  }
  check(record(value), 'Expected a component record', code.BRIDGE_PROPS, { path })
  for (const key of Object.keys(value)) {
    check(!key.endsWith('?') && (Object.hasOwn(schema, key) || Object.hasOwn(schema, key + '?')),
      'Undeclared component field', code.BRIDGE_PROPS, { path: path + '.' + key })
  }
  for (const [key, rule] of Object.entries(schema)) {
    const name = key.replace(/\?$/u, '')
    if (key !== name && !Object.hasOwn(value, name)) continue
    check(Object.hasOwn(value, name), 'Missing component field', code.BRIDGE_PROPS, { path: path + '.' + name })
    data(value[name], rule, path + '.' + name)
  }
}

function bridge(page, policy, resolve, src, callbacks) {
  const controller = new AbortController()
  const { signal } = controller
  const cleanups = []
  const styles = new Map()
  const sheets = new Set()
  let target, graph, lifecycle, instance, context, root, host, mounted = false
  let operation, cleanup, unsubscribe
  const onDispose = fn => {
    signal.throwIfAborted()
    check(typeof fn === 'function', 'Expected cleanup callback', code.BRIDGE_LIFECYCLE)
    cleanups.push(fn)
  }
  function emit(type, detail) {
    if (signal.aborted) return false
    const events = target.expose.contract.events
    check(typeof type === 'string' && Object.hasOwn(events, type), 'Undeclared event', code.BRIDGE_PROPS)
    const snapshot = clone(detail, 'event.detail')
    data(snapshot, events[type], 'event.detail')
    return callbacks.emit(type, snapshot)
  }
  function snapshot(props, options) {
    const config = clone(options.config, 'config')
    check(record(config) && (config.nonce == null || typeof config.nonce === 'string'),
      'Invalid component configuration', code.BRIDGE_PROPS)
    return { props: clone(props), config }
  }
  function input(next) {
    data(next.props, target.expose.contract.props, 'props')
    const config = next.config
    if (Object.hasOwn(config, 'nonce') && !(policy.allowNonce && target.expose.adapter === 'crab-realm')) {
      return { props: next.props, config: Object.freeze({ ...config, nonce: null }) }
    }
    return next
  }
  async function style(asset) {
    await target.prepareStyle(asset, signal, !mounted)
    signal.throwIfAborted()
    const link = page.document.createElement('link')
    link.rel = 'stylesheet'
    link.crossOrigin = 'anonymous'
    link.integrity = asset.integrity
    link.href = asset.url
    if (policy.nonce !== undefined) link.nonce = policy.nonce
    await new Promise<void>((resolve, reject) => {
      const abort = () => finish(signal.reason)
      const finish = (error?) => {
        clearTimeout(timer)
        link.onload = link.onerror = null
        signal.removeEventListener('abort', abort)
        if (error) { link.remove(); reject(error) } else resolve()
      }
      const timer = setTimeout(() => finish(new FederationError(code.TIMEOUT, 'Component CSS timed out')), 15000)
      link.onload = () => finish()
      link.onerror = cause => finish(new FederationError(code.STYLE_LOAD, 'Component CSS failed', {
        phase: 'component-style', cause,
      }))
      signal.addEventListener('abort', abort, { once: true })
      try { root.insertBefore(link, context.mountRoot) } catch (error) { finish(error) }
    })
  }
  async function installStyles(assets) {
    for (const asset of assets) {
      signal.throwIfAborted()
      if (asset.sheet) {
        if (!sheets.has(asset.sheet) && !root.adoptedStyleSheets.includes(asset.sheet)) {
          root.adoptedStyleSheets = [...root.adoptedStyleSheets, asset.sheet]
          sheets.add(asset.sheet)
        }
        continue
      }
      if (!styles.has(asset.url)) {
        const task = style(asset)
        styles.set(asset.url, task)
        void task.catch(() => styles.delete(asset.url))
      }
      await styles.get(asset.url)
    }
  }
  async function start(element, next, slots) {
    target = await resolve(src, signal)
    signal.throwIfAborted()
    const values = input(next)
    for (const name of Object.keys(slots)) check(target.expose.contract.slots.includes(name),
      'Undeclared slot', code.BRIDGE_PROPS, { name })
    check(element?.ownerDocument === page.document && !element.shadowRoot && typeof element.attachShadow === 'function',
      'A fresh host in the current document is required', code.BRIDGE_LIFECYCLE)
    host = element
    root = host.attachShadow({ mode: 'open' })
    check(root?.mode === 'open' && host.shadowRoot === root, 'Cannot create open shadow root', code.BRIDGE_LIFECYCLE)
    const mountRoot = page.document.createElement('div')
    const portalRoot = page.document.createElement('div')
    mountRoot.setAttribute('data-wake-mount', '')
    portalRoot.setAttribute('data-wake-portal', '')
    root.append(mountRoot, portalRoot)
    context = Object.freeze({ host, shadowRoot: root, mountRoot, portalRoot, slots, ...values, emit, signal, onDispose })
    if (policy.development) {
      let generation = -1
      const remount = ({ detail }) => {
        if (!signal.aborted && detail?.schemaVersion === FEDERATION_DEV_UPDATE_SCHEMA &&
          detail.action === 'isolated-remount' && detail.oldBuildId === target.buildId &&
          detail.remote === target.container && Array.isArray(detail.changedExposes) &&
          detail.changedExposes.includes(target.key) && Number.isSafeInteger(detail.generation) &&
          detail.generation > generation) {
          generation = detail.generation
          callbacks.onRemount()
        }
      }
      page.addEventListener(FEDERATION_ISOLATED_REMOUNT_EVENT, remount)
      unsubscribe = () => page.removeEventListener(FEDERATION_ISOLATED_REMOUNT_EVENT, remount)
    }
    graph = target.instantiate({ scope: target.expose.scope, signal, api: Object.freeze({ signal, onDispose }), styles: installStyles })
    const namespace = await graph.run()
    signal.throwIfAborted()
    lifecycle = namespace?.default
    check(['mount', 'update', 'unmount'].every(k => typeof lifecycle?.[k] === 'function'),
      'Expected a default component lifecycle', code.BRIDGE_LIFECYCLE)
    instance = await lifecycle.mount(context)
    mounted = true
    signal.throwIfAborted()
    return instance
  }
  async function release() {
    // A late successful mount transfers ownership even after cancellation.
    try { await operation } catch {}
    let failure
    const attempt = async fn => { try { await fn() } catch (error) { failure ??= error } }
    if (mounted) await attempt(() => lifecycle.unmount(instance, context))
    for (const fn of cleanups.reverse()) await attempt(fn)
    cleanups.length = 0
    if (sheets.size) {
      await attempt(() => { root.adoptedStyleSheets = root.adoptedStyleSheets.filter(sheet => !sheets.has(sheet)) })
      sheets.clear()
    }
    await attempt(() => root?.replaceChildren())
    styles.clear()
    graph?.clear()
    graph = instance = context = target = host = root = lifecycle = unsubscribe = operation = undefined
    if (failure) throw new FederationError(code.BRIDGE_LIFECYCLE, 'Component teardown failed', {
      phase: 'component-unmount', cause: failure, retryable: false,
    })
  }
  function unmount() {
    if (!cleanup) {
      cleanup = Promise.resolve().then(release)
      callbacks.signal.removeEventListener('abort', abort)
      unsubscribe?.()
      controller.abort()
    }
    return cleanup
  }
  function abort() { void unmount().catch(() => {}) }
  if (callbacks.signal.aborted) abort()
  else callbacks.signal.addEventListener('abort', abort, { once: true })
  function schedule(phase, run) {
    operation = Promise.resolve(operation).then(() => {
      signal.throwIfAborted()
      return run()
    })
    return __waitWithSignal(operation, signal).catch(async error => {
      if (signal.aborted) throw error
      await unmount().catch(() => {})
      if (error instanceof FederationError) throw error
      throw new FederationError(code.BRIDGE_LIFECYCLE, 'Component lifecycle failed', {
        phase, cause: error, retryable: false,
      })
    })
  }
  return Object.freeze({
    async mount(element, props, options) {
      signal.throwIfAborted()
      check(!operation, 'A component bridge mounts once', code.BRIDGE_LIFECYCLE)
      try {
        const next = snapshot(props, options)
        const slots = normalizeSlots(options.slots, page.document)
        return schedule('component-mount', () => start(element, next, slots))
      } catch (error) { abort(); throw error }
    },
    async update(props, options) {
      signal.throwIfAborted()
      check(operation, 'Component is not mounting', code.BRIDGE_LIFECYCLE)
      const next = snapshot(props, options)
      return schedule('component-update', async () => {
        context = Object.freeze({ ...context, ...input(next) })
        const result = await lifecycle.update(instance, context)
        signal.throwIfAborted()
        return result
      })
    },
    unmount,
  })
}

/** Trusted host bootstrap. Importing this entry never creates a page runtime. */
export function installFederationComponents(options) {
  const page = options.global ?? globalThis
  check(!page[runtimeSymbol], 'Component runtime already installed', code.RUNTIME_ABI)
  const policy = { ...options, dynamic: options.dynamic && { ...options.dynamic } }
  const resolve = componentResolver(page, policy)
  async function preload(src) { await (await resolve(src)).preload() }
  const runtime = Object.freeze({
    preload,
    async preloadMany(sources: readonly string[]) {
      const queue = new Set(sources).values()
      async function worker() {
        for (const src of queue) await preload(src)
      }
      await Promise.all(Array.from({ length: Math.min(8, sources.length) }, worker))
    },
    createBridge(src, callbacks) {
      check(callbacks?.signal && typeof callbacks.emit === 'function' && typeof callbacks.onRemount === 'function',
        'Expected Realm callbacks and cancellation signal', code.BRIDGE_LIFECYCLE)
      return bridge(page, policy, resolve, src, callbacks)
    },
  })
  Object.defineProperty(page, runtimeSymbol, { value: runtime })
  return runtime
}

function declaration(schema): string {
  if (Array.isArray(schema)) return schema.map(value => JSON.stringify(value)).join(' | ')
  if (typeof schema === 'string') {
    return schema === 'structured' ? "import('@crab-dev/wake/federation/dom').StructuredValue" : schema
  }
  const fields = Object.entries(schema).map(([key, value]) => {
    const name = JSON.stringify(key.replace(/\?$/u, ''))
    return name + (key.endsWith('?') ? '?: ' : ': ') + declaration(value)
  })
  return '{ ' + fields.join(', ') + ' }'
}

/** The host may write the result into its TypeScript project. Never install a
 * browser registry or run providers while resolving declarations. */
export async function generateRealmRegistry(locks, options: { development?: boolean, global?: typeof globalThis } = {}) {
  const resolve = componentResolver(options.global ?? globalThis, { locks, development: options.development }, true)
  const lines = ["import '@crab-dev/rc-realm'", "declare module '@crab-dev/rc-realm' {", '  interface RealmRegistry {']
  for (const src of Object.keys(locks).sort()) {
    const { props, events, slots } = (await resolve(src)).expose.contract
    const members = ['props: ' + declaration(props), 'events: ' + declaration(events)]
    if (slots.length) members.push('slots: { ' + slots.map(key => JSON.stringify(key) + '?: Node').join(', ') + ' }')
    lines.push('    ' + JSON.stringify(src) + ': { ' + members.join(', ') + ' }')
  }
  return [...lines, '  }', '}', ''].join('\n')
}
