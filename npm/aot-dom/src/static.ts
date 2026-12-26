// Keep this small fallback local to avoid a module wrapper in closed trees.
// Match microtask.ts without exposing an extra runtime export.
// Chrome 69 has Promise jobs but no queueMicrotask. Surface errors as uncaught
// exceptions instead of turning scheduler failures into unhandled rejections.
function enqueueMicrotask(task: () => void) {
  if (typeof queueMicrotask === 'function') return queueMicrotask(task)
  Promise.resolve().then(() => { task() }).catch(error => {
    setTimeout(() => { throw error }, 0)
  })
}

// Closed trees. Keep both the static and direct text paths independent of
// general component scopes, subscriptions, keyed reconciliation and effects.
type Parent = Element | DocumentFragment
type Mount = (parent: Parent, owned: ChildNode[]) => void
type Child = Mount | string | number | readonly Child[]

const svg = 'http://www.w3.org/2000/svg'

function append(parent: Parent, node: ChildNode, owned: ChildNode[]) {
  owned.push(node)
  parent.insertBefore(node, null)
}

function children(parent: Parent, value: Child, owned: ChildNode[]) {
  if (Array.isArray(value)) {
    for (const child of value) children(parent, child, owned)
  } else if (typeof value === 'function') {
    value(parent, owned)
  } else if (value != null) {
    append(parent, parent.ownerDocument.createTextNode(String(value)), owned)
  }
}

type Props = { children?: Child }

export function jsxStatic(tag: string, props: Props | null): Mount {
  return (parent, owned) => {
    const doc = parent.ownerDocument
    const node = tag === 'svg' || ((parent as Element).namespaceURI === svg && (parent as Element).localName !== 'foreignObject')
      ? doc.createElementNS(svg, tag) : doc.createElement(tag)
    append(parent, node, owned)
    children(node, props?.children, owned)
  }
}

// The compiler only selects this writer for known string attributes.
// Keep it outside the attribute-free tree's reachable code.
export function jsxStaticAttrs(tag: string, props: Props & Record<string, Child>): Mount {
  const mount = jsxStatic(tag, props)
  return (parent, owned) => {
    // Ownership is recorded in preorder, even for a detached parent.
    const first = owned.length
    mount(parent, owned)
    const node = owned[first] as Element
    for (const key of Object.keys(props)) {
      if (key === 'children') continue
      const name = key === 'className' ? 'class' : key === 'htmlFor' ? 'for' : key
      node.setAttribute(name, props[key] as string)
    }
  }
}

export function mountStatic(parent: Parent, value: Mount): () => void {
  const owned: ChildNode[] = []
  function dispose() {
    while (owned.length) owned.pop().remove()
  }
  try { value(parent, owned) }
  catch (error) { dispose(); throw error }
  return dispose
}

type Scalar = string | number | boolean | null
type Read = (() => Scalar) & { schedule?: (read: Read) => void }
type View = { type: string | (() => View); props: Record<string, unknown> }

// Only the compiler can select this family. Every read is component-local,
// and every binding is present for the lifetime of its enclosing mount.
export function textState(value: Scalar) {
  const read: Read = () => value
  // Match the debugger's state.value binding without installing a subscriber.
  if (typeof globalThis !== 'undefined') {
    if ((globalThis as { __WAKE_DEBUG_STATE__?: boolean }).__WAKE_DEBUG_STATE__) {
      Object.defineProperty(read, 'value', { get: read })
    }
  }
  return [read, (next: Scalar | ((previous: Scalar) => Scalar)) => {
    const updated = typeof next === 'function' ? next(value) : next
    if (Object.is(value, updated)) return
    value = updated
    read.schedule?.(read)
  }] as const
}

export function jsxText(type: View['type'], props: View['props']): View {
  return { type, props }
}

function content(value: Scalar) {
  return value == null || typeof value === 'boolean' ? '' : String(value)
}

// Both closed families own the same static tree and event lifetime. The
// compiler chooses the binding strategy, so an ordinary text counter never
// imports computed dependencies or dynamic attribute semantics.
function mountView(parent: Parent, view: View, bindText, attribute, release) {
  const owned: ChildNode[] = []
  const cleanup: (() => void)[] = []
  function render(parent: Parent, child) {
    if (child == null || typeof child === 'boolean') return
    if (Array.isArray(child)) {
      for (const item of child) render(parent, item)
      return
    }
    const doc = parent.ownerDocument
    if (typeof child !== 'object') {
      append(parent, typeof child === 'function' ? bindText(doc, child) : doc.createTextNode(String(child)), owned)
      return
    }
    const { type, props } = child
    if (typeof type === 'function') {
      render(parent, type())
      return
    }
    const node = (parent as Element).namespaceURI === svg && (parent as Element).localName !== 'foreignObject'
      ? doc.createElementNS(svg, type) : doc.createElement(type)
    append(parent, node, owned)
    render(node, props.children)
    // The direct text ABI only admits bubbling listeners whose names
    // normalize by case. Keep the last spelling, as for a full host.
    const listeners = new Map<string, EventListener>()
    for (const key of Object.keys(props)) {
      if (key.startsWith('on')) listeners.set(key.slice(2).toLowerCase(), props[key])
      else if (key !== 'children') attribute(node, key === 'className' ? 'class' : key === 'htmlFor' ? 'for' : key, props, key)
    }
    for (const [event, value] of listeners) {
      node.addEventListener(event, value)
      cleanup.push(() => node.removeEventListener(event, value))
    }
  }
  function dispose() {
    release()
    while (cleanup.length) cleanup.pop()()
    while (owned.length) owned.pop().remove()
  }
  try { render(parent, view) }
  catch (error) { dispose(); throw error }
  return dispose
}

export function mountText(parent: Parent, view: View) {
  type Direct = Read & { nodes?: Text[] }
  const targets: Direct[] = []
  const pending = new Set<Direct>()
  const flush = () => {
    for (const read of pending) {
      const next = content(read())
      for (const node of read.nodes) if (node.data !== next) node.data = next
    }
    pending.clear()
  }
  const schedule = (read: Read) => {
    if (!pending.size) enqueueMicrotask(flush)
    pending.add(read)
  }
  return mountView(parent, view, (doc, read: Direct) => {
    const node = doc.createTextNode(content(read()))
    if (!read.nodes) {
      targets.push(read)
      read.schedule = schedule
      read.nodes = []
    }
    read.nodes.push(node)
    return node
  }, (node, name, props, key) => node.setAttribute(name, props[key]), () => {
    pending.clear()
    for (const read of targets) read.schedule = read.nodes = undefined
  })
}

let collect: ((source: Read) => void) | undefined
export function scalarState(value: Scalar) {
  const [read, set] = textState(value)
  const tracked = () => { collect?.(read); return read() }
  if ('value' in read) Object.defineProperty(tracked, 'value', { get: read })
  return [tracked, set] as const
}

type Job = () => void

// Only literal-initialized scalar states and pure local expressions reach
// this entry. Branches can change their inputs, but bindings never move.
export function mountScalar(parent: Parent, view: View) {
  const subscribers = new Map<Read, Set<Job>>()
  const pending = new Set<Job>()
  function flush() {
    try { for (const run of pending) run() }
    finally { pending.clear() }
  }
  function schedule(read: Read) {
    const jobs = subscribers.get(read)
    if (!jobs.size) return
    if (!pending.size) enqueueMicrotask(flush)
    for (const run of jobs) pending.add(run)
  }
  function bind(read: () => Scalar, write: (value: Scalar) => void) {
    const inputs = new Set<Set<Job>>()
    let value: Scalar
    function subscribe(source: Read) {
      let jobs = subscribers.get(source)
      if (!jobs) {
        subscribers.set(source, jobs = new Set())
        source.schedule = schedule
      }
      jobs.add(run)
      inputs.add(jobs)
    }
    function run() {
      for (const jobs of inputs) jobs.delete(run)
      inputs.clear()
      const previous = collect
      collect = subscribe
      let next: Scalar
      try { next = read() } finally { collect = previous }
      if (!Object.is(value, next)) write(value = next)
    }
    run()
  }
  return mountView(parent, view, (doc, read) => {
    const node = doc.createTextNode('')
    bind(read, value => {
      const next = content(value)
      if (node.data !== next) node.data = next
    })
    return node
  }, (node, name, props, key) => {
    bind(() => props[key], value => {
      if (name === 'disabled' && name in node) { node.disabled = !!value; return }
      if (typeof value === 'boolean' && node.namespaceURI !== svg && !/^(aria-|data-)/.test(name)) {
        value = value ? '' : null
      }
      if (value == null) node.removeAttribute(name)
      else node.setAttribute(name, String(value))
    })
  }, () => {
    pending.clear()
    for (const read of subscribers.keys()) read.schedule = undefined
    subscribers.clear()
  })
}
