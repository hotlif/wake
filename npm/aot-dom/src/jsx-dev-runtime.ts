import type { Cleanup, Key } from '../types/index.js'
import type { Root, HotSnapshot } from './reactivity.js'
import { addCleanup, commit, inside, inspectUpdates, scope } from './scope.js'
import {
  jsx, anchor, applySelection, attach, attribute, createFactory, element, elementChildren,
  eventName, factory, hasOwn, html, insert, rangeParent, propSource, release, removeOwned, render
} from './dom.js'
export { Fragment, mergeProps } from './dom.js'
export { createMemo as derive } from './reactivity.js'
export { hookArgs } from './hook-inputs.js'

const componentKey = Symbol.for('wake.aot.hot')

// A single effect can keep scheduling itself across microtasks, or through
// other effects. Count jobs separately so even a large list can settle.
let runs: WeakMap<object, number> | undefined
function inspect(job, owner) {
  if (!job) { runs = undefined; return }
  const counts = runs ??= new WeakMap()
  const count = (counts.get(job) ?? 0) + 1
  if (count > 100) {
    const phase = typeof job === 'function' ? 'measurement' : job.phase ?? (job.prepare ? 'input' : 'binding')
    throw new Error(`Repeated AOT DOM task ${job.order ?? job.name} in ${phase}, scope ${owner?.order} (${count} runs)`)
  }
  counts.set(job, count)
}

export function jsxDEV(type, props, key?) {
  inspectUpdates(inspect)
  if (typeof type === 'string') return jsxDevHost(type, props, key)
  const boundary = typeof type === 'function' && type[componentKey]
  if (boundary) {
    if (!boundary.wrapper) boundary.wrapper = view => hotComponent(boundary, view)
    const identity = key != null ? key : props && props.key
    if (identity == null) {
      const view = jsx(boundary.wrapper, props, key)
      // keyed() supplies the identity after its render callback returns.
      view.withKey = id => jsxDEV(type, props, id)
      return view
    }
    // Retain the stable type for normal keyed reconciliation. The key is
    // private to the mount and must not appear in the component props.
    const item = jsx(view => hotComponent(boundary, view, identity), props, identity)
    item.type = boundary.wrapper
    return item
  }
  return jsx(type, props, key)
}

// Metadata is installed only by the development JSX entry inside a hot
// render. Never keep detached DOM alive between edits.
let hotHosts: WeakMap<Element, { key: unknown; props: object; row?: { props: object } }>

function jsxDevHost(type, props, key) {
  if (!hotHosts || /^(style|script|iframe|canvas|video|audio|object|option)$/.test(type)) {
    return jsx(type, props, key)
  }
  props = props ?? {}
  key = key ?? props.key
  return createFactory(type, props, key, hotAttach, mountHotElement)
}

function mountHotElement(owner, parent, end, tag, props, row, _, keyed, key) {
  const state = hotOwner(owner)
  if (!state) return element(owner, parent, end, tag, props, row, undefined, keyed)
  // hostChildren uses private, per-render Symbols for fixed children of
  // a keyed row. They only have meaning at a position within that row.
  if (typeof key === 'symbol') key = undefined
  const snapshot = state.restoring
  const node = snapshot && takeHost(snapshot, parent, end, tag, key, props, owner, row, keyed)
    || element(owner, parent, end, tag, props, row, undefined, keyed)
  hotHosts.set(node, { key, props, row })
  return node
}

// Hold ref cleanups only for the synchronous release/paint transaction.
// Reusing the exact ref on the exact host transfers its existing cleanup.
type HotRef = { value: unknown; detach: Cleanup }
let handoff: {
  hosts: Set<ChildNode>
  refs: Map<Element, HotRef>
  targets: Map<unknown, Element>
} | undefined

function takeRef(node: Element) {
  const old = handoff?.refs.get(node)
  if (old) {
    handoff.refs.delete(node)
    if (handoff.targets.get(old.value) === node) handoff.targets.delete(old.value)
  }
  return old
}

function hotAttach(node, name, value, owner, previous?, input?) {
  if (name !== 'ref' || !value || !hotHosts.has(node)) return attach(node, name, value, owner, previous, input)
  const old = takeRef(node)
  let detach: Cleanup
  if (old && old.value === value) detach = old.detach
  else {
    old?.detach()
    // A replacement field can have a different node but the same ref.
    const target = handoff?.targets.get(value)
    if (target) takeRef(target)?.detach()
    if (!owner.active) return
    const cleanup = attach(node, name, value, owner)
    if (!cleanup) return
    detach = cleanup
  }
  return () => {
    if (handoff?.hosts.has(node)) {
      handoff.refs.set(node, { value, detach })
      handoff.targets.set(value, node)
    } else detach()
  }
}

function hotOwner(owner: Root) {
  while (owner && !owner.hotCells) owner = owner.parent
  return owner?.hotCells
}

function descriptor(props, name) {
  return Object.getOwnPropertyDescriptor(props[propSource]?.(name) ?? props, name)
}

function fieldName(props) {
  for (const name of ['id', 'name']) {
    const value = descriptor(props, name)?.value
    if (typeof value === 'string' && value) return name + ':' + value
  }
}

// Never evaluate getters or reactive readers just to decide identity.
function compatibleHost(node, tag, props, before, keyed) {
  if (node.localName !== tag || node.namespaceURI !== html) return false
  for (const name of ['id', 'name', 'type', 'multiple', 'form', 'is']) {
    const field = descriptor(props, name)
    const prior = descriptor(before, name)
    // A compiled id binding can be a fresh reader on every paint. A keyed
    // component or host already establishes identity without invoking it.
    if (name === 'id' && keyed && (field?.get || typeof field?.value === 'function') &&
        (prior?.get || typeof prior?.value === 'function')) continue
    if (field?.get || prior?.get || field?.value !== prior?.value) return false
  }
  for (const name of ['value', 'checked']) {
    if (hasOwn(props, name) !== hasOwn(before, name)) return false
  }
  return true
}

function unique<K>(map: Map<K, Element | null>, key: K, node: Element | null) {
  map.set(key, map.has(key) ? null : node)
}

function takeHost(snapshot: HotSnapshot, parent, end, tag, key, props, owner, row, keyed) {
  const hosts = snapshot.hosts.get(parent)
  const name = key == null && fieldName(props)
  let node = key != null ? hosts?.keyed.get(key)
    : name ? hosts?.named.get(name) : hosts?.ordered[hosts.offset++]
  if (node === undefined) {
    if (parent.namespaceURI !== html || (key == null && !name?.startsWith('id:'))) return
    // Most edits stay within one parent. Build a component-wide index only
    // on the first miss, retaining null entries for ambiguous identities.
    if (key != null) {
      if (!snapshot.movable) {
        snapshot.movable = new Map()
        for (const group of snapshot.hosts.values()) {
          for (const [id, item] of group.keyed) unique(snapshot.movable, id, item)
        }
      }
      node = snapshot.movable.get(key)
    } else {
      if (!snapshot.ids) {
        snapshot.ids = new Map()
        for (const group of snapshot.hosts.values()) {
          for (const [id, item] of group.named) if (id.startsWith('id:')) unique(snapshot.ids, id, item)
        }
      }
      node = snapshot.ids.get(name)
    }
    if (!node || node.ownerDocument !== parent.ownerDocument || node.contains(parent) ||
        node.closest('form') !== parent.closest('form')) return
  }
  if (!node || !snapshot.unused.has(node)) return
  const host = hotHosts.get(node)
  const before = host.row?.props ?? host.props
  if (!compatibleHost(node, tag, props, before, key != null || hotOwner(owner)?.key != null)) return
  snapshot.unused.delete(node)
  // Rebind the new props and drop attributes removed by the edit. Preserve
  // browser-managed properties and attributes owned by external code.
  for (const name of Object.keys(before)) {
    if (name === 'children' || name === 'key' || name === 'ref' || eventName.test(name)) continue
    if (name === 'style') node.removeAttribute('style')
    else if (!hasOwn(props, name)) attribute(node, name, null)
  }
  // In the common case the old rows are already in order. Inserting
  // every element again would disturb focus and invalidate browser layout.
  if (end && end.parentNode !== parent) {
    // List reconciliation stages its children in a detached fragment.
    insert(parent, end, node)
  } else if (node.parentNode !== parent) {
    if (parent.moveBefore && parent.isConnected && node.isConnected) parent.moveBefore(node, end)
    else insert(parent, end, node)
  } else if (node === hosts.next && hosts.last.nextSibling === end) {
    hosts.next = node.nextSibling
  } else if (node.nextSibling !== end) {
    hosts.next = null
    // Moving an active element or any of its ancestors via insertBefore
    // blurs it. Move the preceding output around that branch instead.
    if (node.contains(parent.getRootNode().activeElement)) {
      while (node.nextSibling && node.nextSibling !== end) parent.insertBefore(node.nextSibling, node)
    } else insert(parent, end, node)
  }
  owner.domNodes ??= []
  owner.domNodes.push(node)
  return elementChildren(owner, node, tag, props, row, keyed)
}

// Snapshot only on refresh. Non-component scopes (hosts, list rows and
// fragments) are transparent. Each component owns its own child identities.
function snapshotHot(root: Root, unused = new Set<ChildNode>(), selections = new Map<HTMLSelectElement, string[]>()): HotSnapshot {
  const state = root.hotCells
  const snapshot: HotSnapshot = {
    layout: state.layout,
    boundary: state.boundary, refs: state.refs, hosts: new Map(), unused, selections,
    values: state.cells.map(source => source.value),
    ordered: [], cursor: 0, keyed: new Map(),
  }
  function visit(parent: Root) {
    if (parent.domNodes) for (const node of parent.domNodes) {
      const host = hotHosts.get(node as Element)
      if (!host || !node.parentNode) continue
      let siblings = snapshot.hosts.get(node.parentNode)
      if (!siblings) {
        siblings = { keyed: new Map(), named: new Map(), ordered: [], offset: 0, next: node, last: node }
        snapshot.hosts.set(node.parentNode, siblings)
      }
      siblings.last = node
      const props = host.row?.props ?? host.props
      const name = host.key == null && fieldName(props)
      if (host.key != null) {
        unique(siblings.keyed, host.key, node as Element)
      } else if (name) {
        unique(siblings.named, name, node as Element)
      } else siblings.ordered.push(node as Element)
      if ((node as Element).localName === 'select' && !hasOwn(props, 'value')) {
        const select = node as HTMLSelectElement
        snapshot.selections.set(select, Array.from(select.options).filter(option => option.selected).map(option => option.value))
      }
      unused.add(node)
    }
    for (const child of parent.children) {
      if (!child.active) continue
      if (!child.hotCells) { visit(child); continue }
      const key = child.hotCells.key
      const nested = snapshotHot(child, unused, selections)
      if (key == null) snapshot.ordered.push(nested)
      else {
        if (snapshot.keyed.has(key)) throw new Error('Ambiguous nested AOT DOM key')
        snapshot.keyed.set(key, nested)
      }
    }
  }
  visit(root)
  return snapshot
}

function restoredChild(owner: Root, boundary: object, key: unknown) {
  const parent = hotOwner(owner)?.restoring
  if (!parent) return
  const match = key == null ? parent.ordered[parent.cursor++] : parent.keyed.get(key)
  if (key != null) parent.keyed.delete(key)
  if (match && match.boundary === boundary) return match
}

// A detached list fragment or legacy insertBefore can blur an input. Never
// override another element focused by the new render or a ref callback.
function rememberFocus(document: Document, hosts: Set<ChildNode>) {
  const active = document.activeElement as HTMLElement
  if (!active || !hosts.has(active)) return
  let field = active
  while (field.shadowRoot?.activeElement) field = field.shadowRoot.activeElement as HTMLElement
  const input = /^(input|textarea)$/.test(field.localName) ? field as HTMLInputElement : null
  const start = input?.selectionStart
  const end = input?.selectionEnd
  const direction = input?.selectionDirection
  return () => {
    if (!field.isConnected || document.activeElement !== document.body) return
    field.focus({ preventScroll: true })
    if (start != null && end != null) input.setSelectionRange(start, end, direction)
  }
}

// Only referenced by the development JSX entry. Each mounted instance owns
// its marker and state slots; no ancestor or sibling scope is recreated.
function hotComponent(boundary, props, key?: Key) {
  const mountHot = (owner, parent, end) => {
    const marker = anchor(owner, parent, end)
    let child: Root
    function paint(snapshot?: HotSnapshot) {
      child = scope(owner)
      child.hotCells = { layout: '', boundary, key, values: snapshot ? snapshot.values : [], cells: [], refs: [], restoring: snapshot }
      const state = child.hotCells
      if (!hotHosts) hotHosts = new WeakMap()
      try {
        inside(child, () => render(child, rangeParent(parent, marker), marker, boundary.current(props)))
        if (snapshot && state.layout !== snapshot.layout) throw new Error('AOT DOM state layout changed')
      } finally {
        state.values = []
        state.restoring = undefined
      }
    }
    function refresh() {
      if (!owner.active || !child.active) return
      const snapshot = snapshotHot(child)
      const restoreFocus = rememberFocus(marker.ownerDocument, snapshot.unused)
      const batches: ChildNode[][] = []
      const previous = handoff
      const refs = new Map<Element, HotRef>()
      handoff = { hosts: snapshot.unused, refs, targets: new Map() }
      function finish() {
        handoff = previous
        let failure
        for (const ref of refs.values()) {
          try { ref.detach() } catch (error) { failure ??= { error } }
        }
        for (const node of snapshot.unused) node.remove()
        if (failure) throw failure.error
      }
      try {
        release(child, batches)
        for (const batch of batches) {
          const stale = batch.filter(node => !snapshot.unused.has(node))
          if (stale.length) removeOwned(stale)
        }
        if (owner.active) commit(() => {
          paint(snapshot)
          finish()
          restoreFocus?.()
          for (const [select, values] of snapshot.selections) {
            if (snapshot.unused.has(select)) continue
            const selected = new Set(values)
            if (!values.length || Array.from(select.options).some(option => selected.has(option.value))) {
              applySelection(select, values)
            }
          }
        })
      } finally {
        if (handoff !== previous) finish()
      }
    }
    addCleanup(owner, () => boundary.mounts.delete(refresh))
    boundary.mounts.add(refresh)
    paint(restoredChild(owner, boundary, key))
  }
  mountHot[factory] = true
  return mountHot
}
