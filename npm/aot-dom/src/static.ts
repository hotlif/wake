// Keep this small fallback local to avoid a module wrapper in closed trees.
// Match microtask.ts without exposing an extra runtime export.
// Chrome 69 has Promise jobs but no queueMicrotask. Surface errors as uncaught
// exceptions instead of turning scheduler failures into unhandled rejections.
function enqueueMicrotask(task: () => void) {
  if (typeof queueMicrotask === 'function') return queueMicrotask(task)
  Promise.resolve().then(task).catch(error => {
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
  function stop() {
    while (owned.length) owned.pop().remove()
  }
  try { value(parent, owned) }
  catch (error) { stop(); throw error }
  return stop
}

type Scalar = string | number | boolean | null
type Read = (() => Scalar) & { schedule?: (read: Read) => void }
type View = { mount: typeof mount; type: string | (() => View); props: Record<string, unknown> }

// Only the compiler can select this family. Every read is component-local,
// and every binding is present for the lifetime of its enclosing mount.
export function textState(value: Scalar, scalar?: boolean) {
  const read: Read = () => {
    if (scalar) collect?.(read)
    return value
  }
  if (scalar) setup?.(read)
  // Match the debugger's state.value binding without installing a subscriber.
  if ((globalThis as { __WAKE_DEBUG_STATE__?: boolean }).__WAKE_DEBUG_STATE__) {
    Object.defineProperty(read, 'value', { get: () => value })
  }
  return [read, (next: Scalar | ((previous: Scalar) => Scalar)) => {
    const updated = typeof next === 'function' ? next(value) : next
    if (Object.is(value, updated)) return
    value = updated
    read.schedule?.(read)
  }] as const
}

export function jsxText(type: View['type'], props: View['props']): View {
  return { type, props, mount }
}

function content(value: Scalar) {
  return value == null || typeof value === 'boolean' ? '' : String(value)
}

// Block 0 describes the root. Each other block starts with a component
// initializer and is shared by all occurrences of that component.
// Each instruction starts with a local target index, then a tag, a block
// number (0 = live text), # text, = literal attribute, : binding or @ event.
type Template = { blocks: Block[]; mount: typeof mountBlocks }
type Block = readonly (string | number | boolean | null | (() => readonly Read[]))[]
export function domTemplate(...blocks: Block[]) {
  return { blocks, mount: mountBlocks }
}

function mountBlocks(parent: Parent, view: Template, bindText, attribute, release) {
  const owned: ChildNode[] = []
  const cleanup: (Element | string | EventListener)[] = []
  const doc = parent.ownerDocument
  const nodes: Parent[] = []
  function run(parent: Parent, block: Block) {
    const base = nodes.length
    nodes.push(parent)
    const init = block[0] as () => readonly Read[]
    const inputs = init && init()
    let slot = 0
    for (let pc = 1; pc < block.length;) {
      const target = nodes[base + (block[pc++] as number)] as Element
      const op = block[pc++] as string | number
      if (typeof op === 'number') {
        if (op) run(target, view.blocks[op])
        else append(target, bindText(doc, inputs[slot++]), owned)
      } else if (op === '#') {
        const value = block[pc++]
        if (value != null && typeof value !== 'boolean') append(target, doc.createTextNode(String(value)), owned)
      } else if (op === '=') target.setAttribute(block[pc++] as string, block[pc++] as string)
      else if (op === ':') attribute(target, block[pc++], inputs[slot++])
      else if (op === '@') {
        const event = block[pc++] as string, listener = inputs[slot++]
        target.addEventListener(event, listener)
        cleanup.push(listener, event, target)
      } else {
        const node = target.namespaceURI === svg && target.localName !== 'foreignObject'
          ? doc.createElementNS(svg, op) : doc.createElement(op)
        nodes.push(node)
        append(target, node, owned)
      }
    }
    nodes.length = base
  }
  function stop() {
    release()
    while (cleanup.length) {
      (cleanup.pop() as Element).removeEventListener(cleanup.pop() as string, cleanup.pop() as EventListener)
    }
    while (owned.length) owned.pop().remove()
  }
  try { run(parent, view.blocks[0]) }
  catch (error) { stop(); throw error }
  return stop
}

// Both closed families own the same static tree and event lifetime. The
// compiler chooses the binding strategy, so an ordinary text counter never
// imports computed dependencies or dynamic attribute semantics.
function mount(parent: Parent, view: View, bindText, attribute, release) {
  const owned: ChildNode[] = []
  const cleanup: (Element | string | EventListener)[] = []
  function render(parent: Parent, child) {
    if (child == null || typeof child === 'boolean') return
    if (Array.isArray(child)) return child.forEach(item => render(parent, item))
    const doc = parent.ownerDocument
    if (typeof child !== 'object') {
      return append(parent, typeof child === 'function' ? bindText(doc, child) : doc.createTextNode(String(child)), owned)
    }
    const { type, props } = child
    if (typeof type === 'function') return render(parent, type())
    const node = (parent as Element).namespaceURI === svg && (parent as Element).localName !== 'foreignObject'
      ? doc.createElementNS(svg, type) : doc.createElement(type)
    append(parent, node, owned)
    render(node, props.children)
    // The compiler has normalized attribute names and collapsed event aliases.
    for (const key of Object.keys(props)) {
      if (key.startsWith('on')) {
        const event = key.slice(2), value = props[key]
        node.addEventListener(event, value)
        cleanup.push(value, event, node)
      } else if (key !== 'children') attribute(node, key, props)
    }
  }
  function stop() {
    release()
    while (cleanup.length) {
      (cleanup.pop() as Element).removeEventListener(cleanup.pop() as string, cleanup.pop() as EventListener)
    }
    while (owned.length) owned.pop().remove()
  }
  try { render(parent, view) }
  catch (error) { stop(); throw error }
  return stop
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
  return mount(parent, view, (doc, read: Direct) => {
    const node = doc.createTextNode(content(read()))
    if (!read.nodes) {
      targets.push(read)
      read.schedule = schedule
      read.nodes = []
    }
    read.nodes.push(node)
    return node
  }, (node, name, props) => node.setAttribute(name, props[name]), () => {
    pending.clear()
    for (const read of targets) read.schedule = read.nodes = undefined
  })
}

type Job = () => void
type Source = Read & { jobs?: Set<number> }
type Write = (value: Scalar) => void
type Plan = readonly number[]
type Input = Read | Record<string, Scalar>
type Inputs = Set<Set<number>>
type Track = (offset: number, deps: Inputs, source: Input, name: string | null) => Scalar

let setup: ((source: Source) => void) | undefined
let collect: ((source: Source) => void) | undefined
export function scalarState(value: Scalar) {
  return textState(value, true)
}

function renderScalar(parent: Parent, view: View, bind: (read: Read, write: Write) => void, dispose: Job) {
  return mount(parent, view, (doc, read) => {
    const node = doc.createTextNode('')
    bind(read, value => {
      const next = content(value)
      if (node.data !== next) node.data = next
    })
    return node
  }, (node, name, props) => {
    bind(() => props[name], value => {
      if (name === 'disabled' && name in node) return node.disabled = !!value
      if (typeof value === 'boolean' && node.namespaceURI !== svg && !/^(aria-|data-)/.test(name)) {
        value = value ? '' : null
      }
      if (value == null) node.removeAttribute(name)
      else node.setAttribute(name, String(value))
    })
  }, dispose)
}

// A single flat table per mount. Each job is the offset of its target,
// reader/props, native name, instruction and last value. Only switching
// slots have a sixth field, the reverse subscriptions. See Writer in jsx/text.rs.
export function mountDirect(parent: Parent, view: View | Template, plan: Plan, dynamic?: Track) {
  const sources: Source[] = []
  const slots: unknown[] = []
  const pending = new Set<number>()
  let pc = 0
  const update = (i: number) => {
    const node = slots[i++] as Element | Text
    const source = slots[i++] as Input
    const name = slots[i++] as string, word = slots[i++] as number
    const op = word & 3
    // i now addresses the last value, four fields after the job offset.
    let value = word < 4 ? dynamic(i - 4, slots[i + 1] as Inputs, source, name)
      : typeof source === 'function' ? source() : source[name]
    if (Object.is(slots[i], value)) return
    slots[i] = value
    if (!op) {
      const next = content(value)
      if ((node as Text).data !== next) (node as Text).data = next
    } else if (op === 2 && name in node) (node as HTMLButtonElement).disabled = !!value
    else {
      if (op !== 3 && typeof value === 'boolean' && (node as Element).namespaceURI !== svg) value = value ? '' : null
      if (value == null) (node as Element).removeAttribute(name)
      else (node as Element).setAttribute(name, String(value))
    }
  }
  const flush = () => {
    try { pending.forEach(update) }
    finally { pending.clear() }
  }
  const schedule = ({ jobs }: Source) => {
    if (jobs.size && !pending.size) enqueueMicrotask(flush)
    jobs.forEach(pending.add, pending)
  }
  const previous = setup
  setup = source => {
    sources.push(source)
    source.jobs = new Set()
    source.schedule = schedule
  }
  const bind = (node, name, source) => {
    const word = plan[pc++], i = slots.length
    // High bits are 0 for switching, 1 for a constant, or arity + 1.
    let count = word >> 2
    // A node cannot equal a scalar, including null on the first write.
    slots.push(node, source, name, word, node)
    if (!count) slots.push(new Set())
    else while (--count) sources[plan[pc++]].jobs.add(i)
    update(i)
    if (word >> 2 === 1) slots.length = i
    return node
  }
  try {
    return (view.mount as typeof mount)(parent, view as View, (doc, read) => bind(doc.createTextNode(''), null, read), bind, () => {
      pending.clear()
      for (const source of sources) source.jobs = source.schedule = undefined
      slots.length = sources.length = 0
    })
  } finally {
    setup = previous
  }
}

export function mountMixed(parent: Parent, view: View | Template, plan: Plan) {
  let index: number, inputs: Inputs
  const subscribe = (signal: Source) => inputs.add(signal.jobs.add(index))
  return mountDirect(parent, view, plan, (i, deps, source, name) => {
    for (const jobs of deps) jobs.delete(i)
    deps.clear()
    const previous = collect
    index = i
    inputs = deps
    collect = subscribe
    try { return typeof source === 'function' ? source() : source[name] }
    finally { collect = previous }
  })
}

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
    if (jobs.size && !pending.size) enqueueMicrotask(flush)
    for (const run of jobs) pending.add(run)
  }
  function bind(read: () => Scalar, write: (value: Scalar) => void) {
    const inputs = new Set<Set<Job>>()
    function subscribe(source: Read) {
      let jobs = subscribers.get(source)
      if (!jobs) {
        subscribers.set(source, jobs = new Set())
        source.schedule = schedule
      }
      jobs.add(run)
      inputs.add(jobs)
    }
    function track() {
      const previous = collect
      collect = subscribe
      try { return read() } finally { collect = previous }
    }
    function run() {
      for (const jobs of inputs) jobs.delete(run)
      inputs.clear()
      const next = track()
      if (!Object.is(value, next)) write(value = next)
    }
    let value = track()
    write(value)
  }
  return renderScalar(parent, view, bind, () => {
    pending.clear()
    for (const read of subscribers.keys()) read.schedule = undefined
    subscribers.clear()
  })
}
