// Serialized as one closed function. No imports, host closures, eval or remote
// interpolation in srcdoc. Only this bootstrap is authorized by the CSP hash.
export function bootFrame(ticket: string, execute) {
  document.currentScript.removeAttribute('data-ticket')
  const channel = new MessageChannel()
  const port = channel.port1
  const send = port.postMessage.bind(port)
  const callbacks = new Map()
  let serial = 0
  function ask(kind, value) {
    return new Promise<any>((resolve, reject) => {
      const id = ++serial
      callbacks.set(id, { resolve, reject })
      send({ kind, id, value })
    })
  }
  const host = document.body.appendChild(document.createElement('div'))
  const shadowRoot = host.attachShadow({ mode: 'open' })
  const mountRoot = document.createElement('div')
  const portalRoot = document.createElement('div')
  shadowRoot.append(mountRoot, portalRoot)
  const controller = new AbortController()
  const disposers = []
  const resources = {
    signal: controller.signal,
    onDispose(fn) { disposers.push(fn) },
  }
  let lifecycle, instance, context, plan
  // Unloading the document is authoritative. User callbacks are best effort.
  addEventListener('pagehide', () => {
    port.close()
    controller.abort()
    try { lifecycle?.unmount(instance, context) } catch {}
    while (disposers.length) {
      try { disposers.pop()() } catch {}
    }
  }, { once: true })

  port.onmessage = async ({ data }) => {
    if (data.kind === 'reply') {
      const pending = callbacks.get(data.id)
      callbacks.delete(data.id)
      if (data.failed) pending?.reject(Error('Request denied'))
      else pending?.resolve(data.value)
      return
    }
    try {
      if (data.kind === 'mount') {
        plan = data.plan
        if (data.intentPrefetch) {
          let hover, focus, last
          function update(event) {
            const entering = event.type === 'pointerover' || event.type === 'focusin'
            const element = entering ? event.target : event.relatedTarget
            const key = element?.closest?.('[data-wake-intent]')?.getAttribute('data-wake-intent')
            if (event.type.startsWith('focus')) focus = key
            else hover = key
            const value = hover || focus || null
            if (value === last || (!last && !value)) return
            last = value
            send({ kind: 'intent', value })
          }
          for (const name of ['pointerover', 'pointerout', 'focusin', 'focusout']) {
            shadowRoot.addEventListener(name, update, true)
          }
        }
        const slots = Object.create(null)
        for (const [name, text] of Object.entries<string>(data.slots)) slots[name] = document.createTextNode(text)
        context = Object.freeze({
          host, shadowRoot, mountRoot, portalRoot, slots, ...resources, ...data.input,
          emit(type, detail) { send({ kind: 'event', type, detail }); return true },
          ui: (type, text) => ask('ui', { type, text }),
        })
        const batch = data.batch
        function read(id) {
          if (!batch.has(id)) return ask('asset', id)
          const value = batch.get(id)
          batch.delete(id)
          return value
        }
        lifecycle = (await execute(plan, read, shadowRoot, mountRoot, resources)).default
        if (!['mount', 'update', 'unmount'].every(key => typeof lifecycle?.[key] === 'function')) throw Error('Invalid lifecycle')
        instance = await lifecycle.mount(context)
      } else {
        context = Object.freeze({ ...context, ...data.input })
        await lifecycle.update(instance, context)
      }
      send({ kind: 'done', id: data.id })
    } catch {
      send({ kind: 'failed', id: data.id })
    }
  }
  parent.postMessage(ticket, '*', [channel.port2])
}

// Serialized into srcdoc as well as called directly for trusted local builds.
// All module maps and function objects belong to the invoking realm.
export async function executeFactories(plan, read, shadowRoot, mountRoot, resources) {
  function memo(map, key, run) {
    if (!map.has(key)) map.set(key, Promise.resolve().then(run))
    return map.get(key)
  }
  const registrations = new Map()
  const styles = new Map()
  const providers = new Map()
  const entries = new Map()
  const key = Symbol.for('wake.federation.factories.v1')
  const { signal } = resources
  if (signal.aborted || key in globalThis) throw Error('Factory runtime unavailable')
  const nodes = new Set<HTMLElement>()
  const pending = new Set<() => void>()
  function dispose() {
    for (const cancel of pending) cancel()
    for (const node of nodes) node.remove()
    nodes.clear()
    registrations.clear()
    providers.clear()
    styles.clear()
    entries.clear()
    if (globalThis[key] === registration) delete globalThis[key]
  }
  function registration(url, index, entry, modules) {
    const list = registrations.get(url)
    if (!list) throw Error('Unexpected factory')
    list.push({ index, entry, modules })
  }
  Object.defineProperty(globalThis, key, { configurable: true, value: registration })
  signal.addEventListener('abort', dispose, { once: true })
  async function register(chunk, index) {
    const bytes = await read(chunk.script)
    if (signal.aborted) throw Error('Disposed factory')
    const url = URL.createObjectURL(bytes instanceof Blob ? bytes : new Blob([bytes], { type: 'text/javascript' }))
    const list = []
    registrations.set(url, list)
    const script = document.createElement('script')
    let cancel
    try {
      await new Promise<void>((resolve, reject) => {
        script.type = 'module'
        script.src = url
        script.onload = () => resolve()
        cancel = () => reject(Error('Cannot load factory module'))
        pending.add(cancel)
        script.onerror = cancel
        document.head.append(script)
      })
      if (chunk.pair) {
        if (list.length !== 2 || list.some((item, i) => item.index !== chunk.pair[i])) throw Error('Invalid factory pair')
        return list
      }
      if (list.length !== chunk.count || list.some(item => item.index !== index)) throw Error('Invalid factory registration')
      return list[chunk.position]
    } finally {
      pending.delete(cancel)
      script.remove()
      URL.revokeObjectURL(url)
      registrations.delete(url)
    }
  }
  function style(id) {
    return memo(styles, id, async () => {
      if (signal.aborted) throw Error('Disposed factory')
      const bytes = await read(id)
      if (signal.aborted) throw Error('Disposed factory')
      const node = document.createElement('style')
      node.textContent = new TextDecoder().decode(bytes)
      return node
    })
  }
  async function shared(key) {
    if (!Object.prototype.hasOwnProperty.call(plan.shares, key)) throw Error('Unknown dependency')
    const { graph, member } = plan.shares[key]
    const value = await memo(providers, graph[0].script, () => evaluate(graph, 'provider'))
    return member === null ? value : value[member]
  }
  function namespace(value) {
    if (value?.__esModule) return value
    const result = Object.create(null)
    for (const key of Object.keys(value ?? {})) {
      if (key !== 'default') Object.defineProperty(result, key, { enumerable: true, get: () => value[key] })
    }
    result.default = value
    return result
  }
  async function evaluate(graph, localScope = plan.scope) {
    const chunks = new Map(), definitions = new Map(), modules = new Map(), bindings = new Map()
    // A pair shares transport and registration, never module execution.
    let pairs
    function factoryFor(chunk, index) {
      if (!chunk.pair) return register(chunk, index)
      pairs ??= new Map()
      return memo(pairs, chunk.script, () => register(chunk, index)).then(list => list[chunk.position])
    }
    function ensure(index) {
      if (signal.aborted) throw Error('Disposed factory')
      return memo(chunks, index, async () => {
        const chunk = graph[index]
        const [factory, sheets] = await Promise.all([
          factoryFor(chunk, index), Promise.all(chunk.css.map(style)), Promise.all(chunk.imports.map(ensure)),
          Promise.all(chunk.shared.map(async key => bindings.set(key, await shared(key)))),
        ])
        // Download with scripts, but apply after dependencies in declaration order.
        if (signal.aborted) throw Error('Disposed factory')
        for (const node of sheets) {
          if (nodes.has(node)) continue
          nodes.add(node)
          shadowRoot.insertBefore(node, mountRoot)
        }
        for (const [id, fn] of Object.entries(factory.modules)) {
          if (definitions.has(+id)) throw Error('Duplicate module')
          definitions.set(+id, fn)
        }
        return factory.entry
      })
    }
    function requireModule(id) {
      if (modules.has(id)) {
        const record = modules.get(id)
        if ('error' in record) throw record.error
        return record.pending ?? record.module.exports
      }
      const module = { exports: {} }
      const record: any = { module }
      modules.set(id, record)
      try {
        const value = definitions.get(id).call(module.exports, module, module.exports, requireModule)
        if (value?.then) record.pending = value.then(() => module.exports)
        return record.pending ?? module.exports
      } catch (error) { record.error = error; throw error }
    }
    const imports = new Map()
    Object.assign(requireModule, {
      runtimeImport: key => memo(entries, key, async () => namespace(await shared(key))),
      import: async (index, id) => {
        if (index != null) await ensure(index)
        return memo(imports, id, async () => namespace(await requireModule(id)))
      },
      shared(key, scope) {
        if (scope !== localScope) throw Error('Invalid dependency scope')
        if (key === '@crab-dev/federation/instance') return resources
        if (!bindings.has(key)) throw Error('Unprepared dependency')
        return bindings.get(key)
      },
      metaUrl: () => location.href,
      objectAssign: Object.assign, objectKeys: Object.keys, objectDefineProperty: Object.defineProperty,
      promiseResolve: value => Promise.resolve(value),
      d: (obj, key, descriptor) => Object.defineProperty(obj, descriptor ? key : 'default', {
        enumerable: true, get: descriptor ? descriptor.get : () => key,
      }),
    })
    const entry = await ensure(0)
    if (signal.aborted) throw Error('Disposed factory')
    return requireModule(entry)
  }
  try { return await evaluate(plan.graph) }
  catch (error) { dispose(); throw error }
}
