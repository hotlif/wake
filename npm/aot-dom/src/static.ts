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
  if ((globalThis as { __WAKE_DEBUG_STATE__?: boolean }).__WAKE_DEBUG_STATE__) {
    Object.defineProperty(read, 'value', { get: read })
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

export function mountText(parent: Parent, view: View) {
  const owned: ChildNode[] = []
  const cleanup: (() => void)[] = []
  const targets = new Map<Read, Text[]>()
  const pending = new Set<Read>()
  function flush() {
    for (const read of pending) {
      const next = content(read())
      for (const node of targets.get(read)) if (node.data !== next) node.data = next
    }
    pending.clear()
  }
  function schedule(read: Read) {
    if (!pending.size) queueMicrotask(flush)
    pending.add(read)
  }
  function render(parent: Parent, child) {
    if (child == null) return
    if (Array.isArray(child)) {
      for (const item of child) render(parent, item)
      return
    }
    const doc = parent.ownerDocument
    if (typeof child === 'function') {
      const node = doc.createTextNode(content(child()))
      const nodes = targets.get(child)
      if (nodes) nodes.push(node)
      else {
        targets.set(child, [node])
        child.schedule = schedule
      }
      append(parent, node, owned)
      return
    }
    if (typeof child !== 'object') {
      append(parent, doc.createTextNode(String(child)), owned)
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
    for (const key of Object.keys(props)) {
      if (key === 'children') continue
      const value = props[key]
      if (typeof value === 'function') {
        const event = key.slice(2).toLowerCase()
        node.addEventListener(event, value)
        cleanup.push(() => node.removeEventListener(event, value))
      } else {
        node.setAttribute(key === 'className' ? 'class' : key === 'htmlFor' ? 'for' : key, value)
      }
    }
  }
  function dispose() {
    pending.clear()
    for (const read of targets.keys()) read.schedule = undefined
    targets.clear()
    while (cleanup.length) cleanup.pop()()
    while (owned.length) owned.pop().remove()
  }
  try { render(parent, view) }
  catch (error) { dispose(); throw error }
  return dispose
}
