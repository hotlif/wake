import { throwIfAborted, waitWithSignal } from '@crab-dev/dependencies/runtime'
import { clone, normalizeSlots, lifecycleDeadline } from './bridge-values.js'
import { FederationError, code, hasOwn, address, check, record } from './federation-component-contract.js'
import { bootFrame, executeFactories } from './federation-frame.js'
import { componentAssets, componentResolver, framePlan } from './federation-component-loader.js'

const runtimeSymbol = Symbol.for('wake.federation.components.v1')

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
    check(!key.endsWith('?') && (hasOwn(schema, key) || hasOwn(schema, key + '?')),
      'Undeclared component field', code.BRIDGE_PROPS, { path: path + '.' + key })
  }
  for (const [key, rule] of Object.entries(schema)) {
    const name = key.replace(/\?$/u, '')
    if (key !== name && !hasOwn(value, name)) continue
    check(hasOwn(value, name), 'Missing component field', code.BRIDGE_PROPS, { path: path + '.' + name })
    data(value[name], rule, path + '.' + name)
  }
}

// postMessage already cloned this value. Bound the work of validation and
// copying before expanding any repeated references in the received graph.
function checkEvent(value) {
  let remaining = 65536, nodes = 4096
  function visit(item, depth) {
    check(--nodes >= 0 && depth <= 24, 'Event exceeds the structural limit')
    if (typeof item === 'string') remaining -= item.length
    if (item && typeof item === 'object') {
      check(Array.isArray(item) ? item.length <= nodes : Object.getPrototypeOf(item) === Object.prototype,
        'Expected plain event data')
      for (const key in item) {
        if (!hasOwn(item, key)) continue
        remaining -= key.length
        visit(item[key], depth + 1)
      }
    }
    check(remaining >= 0, 'Event exceeds the text limit')
  }
  visit(value, 0)
}

// Keep the per-frame challenge outside the executable script so concurrent
// mounts can share one digest without sharing a ticket or a MessagePort.
const templates = new WeakMap<object, Promise<(ticket: string) => string>>()
async function documentSource(page, ticket) {
  let template = templates.get(page)
  if (!template) {
    template = frameTemplate(page)
    templates.set(page, template)
    void template.catch(() => templates.delete(page))
  }
  return (await template)(ticket)
}

async function frameTemplate(page) {
  const source = '(' + bootFrame.toString() + ')(document.currentScript.dataset.ticket,(' + executeFactories.toString() + '))'
  const digest = await page.crypto.subtle.digest('SHA-256', new TextEncoder().encode(source))
  const hash = btoa(String.fromCharCode(...new Uint8Array(digest)))
  const csp = "default-src 'none'; base-uri 'none'; form-action 'none'; frame-src 'none'; worker-src 'none'; " +
    "connect-src 'none'; object-src 'none'; style-src 'unsafe-inline'; script-src 'sha256-" + hash + "' blob:"
  return (ticket: string) => '<!doctype html><meta http-equiv="Content-Security-Policy" content="' + csp +
    '"><meta name="referrer" content="no-referrer"><body><script data-ticket="' + ticket + '">' + source + '</script>'
}

const uiKinds = ['dialog', 'drawer', 'notification', 'tooltip', 'popover', 'loading']

// The guest chooses plain text only. No markup, attributes, coordinates,
// executable callbacks or document references cross this boundary.
function surface(doc, container, kind, text, finish) {
  const modal = kind === 'dialog' || kind === 'drawer'
  const node = doc.createElement(modal ? 'dialog' : 'aside')
  node.dataset.wakeSurface = kind
  const label = doc.createElement('strong')
  label.textContent = container
  const body = doc.createElement('p')
  body.textContent = text
  body.dir = 'auto'
  node.append(label, body)
  if (!modal) {
    node.setAttribute('role', kind === 'tooltip' ? 'tooltip' : 'status')
    node.style.cssText = 'position:fixed;bottom:1rem;right:1rem;z-index:1000;background:white;color:black;padding:1rem'
  } else if (kind === 'drawer') {
    node.style.cssText = 'margin:0 0 0 auto;height:100%;max-height:100%'
  }
  function action(name, accepted) {
    const button = doc.createElement('button')
    button.textContent = name
    button.onclick = () => finish(accepted)
    node.append(button)
  }
  if (modal) action('OK', true)
  action('Close', false)
  node.oncancel = () => finish(false)
  doc.body.append(node)
  try {
    if (modal) node.showModal()
  } catch (error) { node.remove(); throw error }
  return node
}

// Bound simultaneous document creation, never the number of live frames.
// Hand the slot to the next waiter before invoking any guest lifecycle code.
function frameQueue(cores: number) {
  let available = Math.min(8, Math.max(4, cores || 4))
  const waiting = new Set<() => void>()
  return async function launch(signal, open) {
    throwIfAborted(signal)
    if (available) available--
    else await new Promise<void>((resolve, reject) => {
      function resume() {
        signal.removeEventListener('abort', cancel)
        resolve()
      }
      function cancel() {
        waiting.delete(resume)
        reject(signal.reason)
      }
      waiting.add(resume)
      signal.addEventListener('abort', cancel, { once: true })
    })
    try {
      throwIfAborted(signal)
      return await open()
    } finally {
      const next = waiting.values().next().value
      if (next) {
        waiting.delete(next)
        next()
      } else available++
    }
  }
}

function bridge(page, policy, resolve, src, callbacks, dev, active, launch) {
  const deadline = lifecycleDeadline(policy.lifecycleTimeoutMs)
  const controller = new AbortController()
  const { signal } = controller
  const doc = page.document
  const allowed = policy.ui.get(address(src, policy.development))
  let frame, target, readAsset, port, pending, handshake, overlay, observer, unsubscribe, tail
  const reads = new Map<number, Promise<Uint8Array | Blob>>()
  let sequence = 0, incoming = 0, outstanding = 0, loads = 0
  let windowStart = performance.now(), events = 0
  const requested = new Set()
  let hintTimer, hintController
  function cancelHint() {
    clearTimeout(hintTimer)
    hintController?.abort()
    hintController = undefined
  }
  function disconnect() {
    if (signal.aborted) return
    active.delete(disconnect)
    cancelHint()
    controller.abort()
    callbacks.signal.removeEventListener('abort', disconnect)
    if (handshake) page.removeEventListener('message', handshake)
    unsubscribe?.()
    observer?.disconnect()
    if (port) {
      port.onmessage = port.onmessageerror = null
      port.close()
    }
    if (frame) frame.onload = null
    overlay?.remove()
    frame?.remove()
    pending = callbacks = port = frame = overlay = target = readAsset = observer = unsubscribe = handshake = tail = undefined
    reads.clear()
    requested.clear()
    resolve = dev = policy = active = undefined
  }
  function invalid() {
    pending?.reject(new FederationError(code.BRIDGE_LIFECYCLE, 'Rejected sandbox operation', {
      phase: 'component-frame', retryable: false,
    }))
    disconnect()
  }
  async function receive(event) {
    if (signal.aborted) return
    const msg = event.data
    try {
      check(record(msg) && !event.ports.length, 'Invalid sandbox message')
      if (msg.kind === 'event' || msg.kind === 'ui' || msg.kind === 'intent') {
        const now = performance.now()
        if (now - windowStart >= 1000) { windowStart = now; events = 0 }
        check(++events <= 256, 'Too many unsolicited messages')
      }
      if (msg.kind === 'intent') {
        check(policy.intentPrefetch === true && target.hasIntents && (msg.value === null ||
          (typeof msg.value === 'string' && /^[0-9a-f]{16}$/.test(msg.value))), 'Invalid intent')
        cancelHint()
        const budget = speculation(page)
        if (msg.value && budget) {
          hintTimer = setTimeout(() => {
            const current = speculation(page)
            if (signal.aborted || !current) return
            hintController = new AbortController()
            void target.hint(msg.value, hintController.signal, current.width).catch(() => {})
          }, budget.delay)
        }
      } else if (msg.kind === 'done' || msg.kind === 'failed') {
        check(pending && msg.id === pending.id && msg.kind === 'done', 'Sandbox operation failed')
        pending.resolve()
        pending = undefined
      } else if (msg.kind === 'event') {
        const events = target.expose.contract.events
        check(typeof msg.type === 'string' && hasOwn(events, msg.type), 'Undeclared event')
        checkEvent(msg.detail)
        const detail = clone(msg.detail, 'event.detail')
        data(detail, events[msg.type], 'event.detail')
        callbacks.emit(msg.type, detail)
      } else {
        check(msg.id === ++incoming, 'Out of order request')
        const id = msg.id
        if (msg.kind === 'asset') {
          check(!requested.has(msg.value) && ++outstanding <= 128, 'Duplicate or excessive resource request')
          requested.add(msg.value)
          const task = reads.get(msg.value) ?? readAsset(msg.value)
          reads.delete(msg.value)
          const value = await task
          outstanding--
          if (!signal.aborted) port.postMessage({ kind: 'reply', id, value },
            value instanceof Uint8Array ? [value.buffer] : [])
        } else {
          const value = msg.value
          check(msg.kind === 'ui' && record(value) && typeof value.text === 'string' &&
            value.text.length <= 2048 && uiKinds.includes(value.type), 'Invalid UI request')
          if (overlay || !allowed?.has(value.type)) {
            port.postMessage({ kind: 'reply', id, failed: true })
            return
          }
          const node = surface(doc, target.container, value.type, value.text, accepted => {
            if (signal.aborted || node !== overlay) return
            node.remove()
            overlay = undefined
            port.postMessage({ kind: 'reply', id, value: accepted })
          })
          overlay = node
        }
      }
    } catch { invalid() }
  }
  function exchange(message, transfer: Transferable[] = []) {
    return new Promise<void>((resolve, reject) => {
      pending = { id: ++sequence, resolve, reject }
      port.postMessage({ ...message, id: sequence }, transfer)
    })
  }
  async function start(host, input, slots) {
    check(host?.ownerDocument === doc && host.isConnected && !host.firstChild,
      'Expected an empty connected host', code.BRIDGE_LIFECYCLE)
    check(page.crypto?.subtle && page.MessageChannel && page.MutationObserver, 'Secure browser required',
      code.UNSUPPORTED_ENVIRONMENT)
    const ticket = Array.from(page.crypto.getRandomValues(new Uint32Array(6))).join('-')
    const resolution = policy.onPhase
      ? observe(policy, src, 'component-resolve', () => resolve(src, signal))
      : resolve(src, signal)
    const [resolved, source] = await Promise.all([resolution, documentSource(page, ticket)])
    throwIfAborted(signal)
    target = resolved
    readAsset = target.reader(signal)
    data(input.props, target.expose.contract.props, 'props')
    for (const name of Object.keys(slots)) check(target.expose.contract.slots.includes(name), 'Unknown slot')
    const batch = await launch(signal, () => openFrame(host, source, ticket))
    throwIfAborted(signal)
    const transfer: Transferable[] = []
    for (const [id, value] of batch) {
      requested.add(id)
      reads.delete(id)
      if (value instanceof Uint8Array) transfer.push(value.buffer)
    }
    if (dev) unsubscribe = dev.subscribe(target.container, () => callbacks?.onRemount())
    await exchange({ kind: 'mount', plan: target.plan, intentPrefetch: policy.intentPrefetch === true && target.hasIntents, input, slots, batch }, transfer)
  }
  async function openFrame(host, source, ticket) {
    frame = doc.createElement('iframe')
    check('srcdoc' in frame && 'sandbox' in frame && host.isConnected && !host.firstChild,
      'Sandbox unavailable', code.UNSUPPORTED_ENVIRONMENT)
    frame.setAttribute('sandbox', 'allow-scripts')
    frame.setAttribute('referrerpolicy', 'no-referrer')
    frame.setAttribute('allow', "camera 'none'; microphone 'none'; geolocation 'none'; payment 'none'; fullscreen 'none'; clipboard-read 'none'; clipboard-write 'none'")
    if ('credentialless' in frame) frame.credentialless = true
    frame.title = target.container
    frame.style.cssText = 'display:block;border:0;width:100%;height:100%'
    frame.srcdoc = source
    frame.onload = () => { if (++loads > 1) invalid() }
    const ready = new Promise<void>(accept => {
      handshake = event => {
        if (signal.aborted || event.source !== frame.contentWindow || event.origin !== 'null' ||
          event.data !== ticket || event.ports.length !== 1) return
        page.removeEventListener('message', handshake)
        port = event.ports[0]
        port.onmessage = receive
        port.onmessageerror = invalid
        accept()
      }
      page.addEventListener('message', handshake)
    })
    observer = new MutationObserver(() => {
      if (!signal.aborted && (!frame.isConnected || frame.parentNode !== host)) disconnect()
    })
    observer.observe(doc, { childList: true, subtree: true })
    observer.observe(host, { childList: true })
    host.append(frame)
    // Only hand off completed reads. Slow assets keep their original promise
    // and can be requested independently through the authenticated port.
    const batch = new Map<number, Uint8Array | Blob>()
    let collecting = true
    for (const id of target.initial) {
      const task = readAsset(id)
      reads.set(id, task)
      // A failed read is reported when the frame asks for its handle.
      void task.then(value => { if (collecting) batch.set(id, value) }, () => {})
    }
    await waitWithSignal(ready, signal)
    collecting = false
    throwIfAborted(signal)
    return batch
  }
  function schedule(phase, work) {
    const run = () => deadline(phase, () => waitWithSignal(work(), signal))
    tail = Promise.resolve(tail).then(() => {
      throwIfAborted(signal)
      return policy.onPhase ? observe(policy, src, phase, run, target?.buildId) : run()
    }).catch(error => { disconnect(); throw error })
    return tail
  }
  function snapshot(props, config) {
    const safe = clone(config ?? {}, 'config')
    check(record(safe), 'Invalid configuration', code.BRIDGE_PROPS)
    return { props: clone(props), config: { ...safe, nonce: null } }
  }
  active.add(disconnect)
  if (callbacks.signal.aborted) disconnect()
  else callbacks.signal.addEventListener('abort', disconnect, { once: true })
  return Object.freeze({
    async mount(host, props, options) {
      throwIfAborted(signal)
      check(!tail, 'A bridge mounts once', code.BRIDGE_LIFECYCLE)
      const input = snapshot(props, options?.config)
      const slots = Object.create(null)
      for (const [name, node] of Object.entries<any>(normalizeSlots(options?.slots, doc))) slots[name] = node.textContent ?? ''
      return schedule('component-mount', () => start(host, input, slots))
    },
    async update(props, options) {
      throwIfAborted(signal)
      check(tail, 'Mount before updating', code.BRIDGE_LIFECYCLE)
      const input = snapshot(props, options?.config)
      return schedule('component-update', () => {
        data(input.props, target.expose.contract.props, 'props')
        return exchange({ kind: 'update', input })
      })
    },
    async unmount() {
      if (!signal.aborted && policy.onPhase) return observe(policy, src, 'component-unmount', disconnect, target?.buildId)
      disconnect()
    },
  })
}

async function forEachSource(sources: readonly string[], visit) {
  const queue = sources.entries()
  async function worker() {
    for (const [index, src] of queue) await visit(src, index)
  }
  await Promise.all(Array.from({ length: Math.min(8, sources.length) }, worker))
}

async function observe(policy, src, phase, invoke, buildId?) {
  const start = performance.now()
  let error
  try {
    return await invoke()
  } catch (cause) {
    error = cause?.code ?? cause?.name ?? 'Error'
    throw cause
  } finally {
    try {
      const result = policy.onPhase({ src, phase, buildId, error, durationMs: performance.now() - start })
      if (result?.then) void Promise.resolve(result).catch(() => {})
    } catch { /* Instrumentation cannot change lifecycle outcomes. */ }
  }
}

// Static development locks are replaced as one container. Only the trusted
// host supplies approvals. A DOM event alone never authorizes a new release.
function developmentResolver(page, policy, signal, assets) {
  const rollbackHandle = rollbackRegistry(signal)
  const initial = componentResolver(page, policy, false, assets)
  type Identity = { container: string, publisher: string, apiMajor: number }
  const locks = new Map(Object.entries(policy.locks ?? {}).map(([url, lock]) =>
    [address(url, true), { ...(lock as Identity) }]))
  const current = new Map()
  const listeners = new Map()
  function subscribe(container, notify) {
    if (!listeners.has(container)) listeners.set(container, new Set())
    const group = listeners.get(container)
    group.add(notify)
    return () => {
      group.delete(notify)
      if (!group.size) listeners.delete(container)
    }
  }
  function remount(container) {
    for (const notify of [...(listeners.get(container) ?? [])]) {
      try { notify() } catch (error) { page.console?.error?.(error) }
    }
  }
  function resolve(raw, signal?) {
    const url = address(raw, true)
    const active = current.get(locks.get(url)?.container) ?? initial
    return active(url, signal)
  }
  async function replaceDevelopment(next) {
    const urls = Object.keys(next)
    const container = locks.get(urls[0])?.container
    check(container && !policy.dynamic && urls.length === [...locks.values()].filter(x => x.container === container).length &&
      urls.every(url => {
        const old = locks.get(url)
        return old?.container === container && next[url]?.container === container &&
          next[url].publisher === old.publisher && next[url].apiMajor === old.apiMajor
      }), 'Expected all static locks for one trusted container', code.LOCK_INVALID)
    const previous = current.get(container)
    const candidate = componentResolver(page, { ...policy, locks: next }, false, assets)
    await forEachSource(urls, async url => { await (await candidate(url, signal)).preflight(signal) })
    throwIfAborted(signal)
    check(previous === current.get(container), 'Concurrent development replacement', code.REMOTE_CONFLICT)
    current.set(container, candidate)
    remount(container)
    return rollbackHandle(() => {
      if (current.get(container) !== candidate) return
      if (previous) current.set(container, previous)
      else current.delete(container)
      remount(container)
    })
  }
  function dispose() {
    initial.dispose()
    for (const resolver of current.values()) resolver.dispose()
    current.clear()
    listeners.clear()
    locks.clear()
  }
  return { resolve: Object.assign(resolve, { dispose }), replaceDevelopment, subscribe }
}

// Dropping a handle releases its old build. Disposal also revokes handles
// still held by the host without keeping one abort listener per replacement.
function rollbackRegistry(signal) {
  let entries = new WeakMap<() => void, () => void>()
  signal.addEventListener('abort', () => { entries = undefined }, { once: true })
  return function register(rollback) {
    function restore() {
      const run = entries?.get(restore)
      entries?.delete(restore)
      run?.()
    }
    entries.set(restore, rollback)
    return restore
  }
}

// Only an explicitly imported, local build can provide the host graph. Never
// select executable host code from a remote descriptor or guest message.
async function startHost(host, read, signal, development) {
  const base = address(host.base, development)
  check(new URL(base).origin === location.origin, 'Host entry must be local', code.ORIGIN_DENIED)
  const plan = JSON.parse(JSON.stringify(host.plan))
  const directory = new URL('.', base).href
  const chunks = [...plan.graph, ...Object.values<any>(plan.shared).flatMap(share => share.fallback)]
  for (const chunk of chunks) {
    for (const asset of [chunk.script, ...chunk.css]) {
      asset.url = address(asset.url, development, base)
      check(asset.url.startsWith(directory), 'Host asset outside build', code.ORIGIN_DENIED)
    }
  }
  const target = framePlan(plan, plan, undefined, read)
  const resources = {
    signal,
    onDispose(fn) { signal.addEventListener('abort', () => fn(), { once: true }) },
  }
  await executeFactories(target.plan, target.reader(signal), document.head, null, resources)
}

function speculation(page) {
  const link = page.navigator?.connection
  if (page.document?.hidden || link?.saveData || ['slow-2g', '2g'].includes(link?.effectiveType)) return
  if (link?.effectiveType === '3g' || link?.downlink < 2) return { width: 2, delay: 150 }
  return { width: 4, delay: link?.rtt >= 200 ? 45 : 80 }
}

// Speculation is explicit and never instantiates a frame. Keep each route
// sequential across components so a background load leaves capacity for clicks.
function routePrefetch(page, lifetime, resolve) {
  async function prefetch(sources: readonly string[], signal?: AbortSignal) {
    throwIfAborted(lifetime)
    throwIfAborted(signal)
    const controller = new AbortController()
    const cancel = () => controller.abort()
    lifetime.addEventListener('abort', cancel, { once: true })
    signal?.addEventListener('abort', cancel, { once: true })
    try {
      for (const src of new Set(sources)) {
        const budget = speculation(page)
        if (!budget) return
        throwIfAborted(controller.signal)
        const target = await resolve(src, controller.signal)
        await target.preload(controller.signal, budget.width)
      }
    } finally {
      cancel()
      lifetime.removeEventListener('abort', cancel)
      signal?.removeEventListener('abort', cancel)
    }
  }
  function prefetchOnIntent(element: HTMLElement, sources: readonly string[]) {
    throwIfAborted(lifetime)
    const route = [...sources]
    let timer, current, hover = false, focus = false
    function stop() {
      clearTimeout(timer)
      current?.abort()
      current = undefined
    }
    function update(event) {
      if (event.type === 'focusout' && event.relatedTarget && element.contains(event.relatedTarget)) return
      if (event.type.startsWith('focus')) focus = event.type === 'focusin'
      else hover = event.type === 'pointerenter'
      if (!hover && !focus) return stop()
      if (current) return
      const budget = speculation(page)
      if (!budget) return
      current = new AbortController()
      const signal = current.signal
      timer = setTimeout(() => {
        // Foreground loads report their own failures and can retry a failed hint.
        void prefetch(route, signal).catch(() => {})
      }, budget.delay)
    }
    const events = ['pointerenter', 'pointerleave', 'focusin', 'focusout']
    function dispose() {
      stop()
      for (const type of events) element.removeEventListener(type, update)
      lifetime.removeEventListener('abort', dispose)
    }
    for (const type of events) element.addEventListener(type, update)
    lifetime.addEventListener('abort', dispose, { once: true })
    return dispose
  }
  return { prefetch, prefetchOnIntent }
}

/** Trusted host bootstrap. Importing this entry never creates a page runtime. */
export function installFederationComponents(options) {
  const page = options.global ?? globalThis
  check(!page[runtimeSymbol], 'Component runtime already installed', code.RUNTIME_ABI)
  check(!options.providers?.length && !options.portalTarget && !options.allowNonce,
    'Sandbox requires private dependencies and declarative UI grants', code.CONFIG_INVALID)
  const ui = new Map()
  for (const [url, grants] of Object.entries(options.ui ?? {})) {
    check(Array.isArray(grants) && grants.every(name => uiKinds.includes(name)), 'Invalid UI grant', code.CONFIG_INVALID)
    ui.set(address(url, options.development), new Set(grants as string[]))
  }
  let policy = { ...options, ui, dynamic: options.dynamic && { ...options.dynamic } }
  const lifetime = new AbortController()
  const { signal } = lifetime
  const active = new Set<() => void>()
  const launch = frameQueue(page.navigator?.hardwareConcurrency)
  let assets = componentAssets(page, policy.dependencies)
  let dev = policy.development ? developmentResolver(page, policy, signal, assets) : undefined
  let resolve = dev?.resolve ?? componentResolver(page, policy, false, assets)
  async function preload(src) {
    throwIfAborted(signal)
    const load = async () => { await (await resolve(src, signal)).preload(signal) }
    return policy.onPhase ? observe(policy, src, 'component-preload', load) : load()
  }
  const runtime = Object.freeze({
    ready: policy.host ? startHost(policy.host, assets, signal, policy.development) : Promise.resolve(),
    dispose() {
      if (signal.aborted) return
      lifetime.abort()
      resolve.dispose()
      assets.dispose()
      assets = undefined
      for (const disconnect of active) disconnect()
      if (page[runtimeSymbol] === runtime) delete page[runtimeSymbol]
      ui.clear()
      resolve = dev = policy = undefined
    },
    preload,
    ...routePrefetch(page, signal, (src, request) => resolve(src, request)),
    ...(dev ? { async replaceDevelopment(next) {
      throwIfAborted(signal)
      return dev.replaceDevelopment(next)
    } } : {}),
    async preflight(sources: readonly string[]) {
      throwIfAborted(signal)
      await forEachSource([...new Set(sources)], async src => {
        throwIfAborted(signal)
        await (await resolve(src, signal)).preflight(signal)
      })
    },
    async preloadMany(sources: readonly string[]) {
      throwIfAborted(signal)
      await forEachSource([...new Set(sources)], preload)
    },
    createBridge(src, callbacks) {
      throwIfAborted(signal)
      check(callbacks?.signal && typeof callbacks.emit === 'function' && typeof callbacks.onRemount === 'function',
        'Expected Realm callbacks and cancellation signal', code.BRIDGE_LIFECYCLE)
      return bridge(page, policy, resolve, src, callbacks, dev, active, launch)
    },
  })
  Object.defineProperty(page, runtimeSymbol, { value: runtime, configurable: true })
  if (policy.host) void runtime.ready.catch(() => runtime.dispose())
  return runtime
}

function declaration(schema): string {
  if (Array.isArray(schema)) return schema.map(value => JSON.stringify(value)).join(' | ')
  if (typeof schema === 'string') {
    return schema === 'structured' ? "import('@crab-dev/federation').StructuredValue" : schema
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
  const rows = []
  try {
    await forEachSource(Object.keys(locks).sort(), async (src, index) => {
      const { props, events, slots } = (await resolve(src)).expose.contract
      const members = ['props: ' + declaration(props), 'events: ' + declaration(events)]
      if (slots.length) members.push('slots: { ' + slots.map(key => JSON.stringify(key) + '?: Node').join(', ') + ' }')
      rows[index] = '    ' + JSON.stringify(src) + ': { ' + members.join(', ') + ' }'
    })
  } finally { resolve.dispose() }
  return [...lines, ...rows, '  }', '}', ''].join('\n')
}
