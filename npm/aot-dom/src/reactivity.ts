import type { Cleanup } from '../types/index.js'
import type { Measurements } from './scope.js'

export interface HotSnapshot {
  layout: string
  movable?: Map<unknown, Element | null>
  ids?: Map<string, Element | null>
  refs: { current: unknown }[]
  hosts: Map<Node, {
    keyed: Map<unknown, Element | null>
    named: Map<string, Element | null>
    ordered: Element[]
    offset: number
    next: ChildNode | null
    last: ChildNode
  }>
  selections: Map<HTMLSelectElement, string[]>
  unused: Set<ChildNode>
  boundary: object
  values: unknown[]
  ordered: HotSnapshot[]
  cursor: number
  keyed: Map<unknown, HotSnapshot>
}

export interface Root {
  hotCells?: {
    layout: string
    boundary: object
    key: unknown
    values: unknown[]
    cells: Signal<unknown>[]
    refs: { current: unknown }[]
    restoring?: HotSnapshot
  }
  parent?: Root
  queued: number
  order: number
  active: boolean
  children: Set<Root>
  observers?: Observer
  fallback: Set<Job>
  fallbackChildren: Set<Root>
  cleanups?: Cleanup | Cleanup[]
  catchError?: (error: unknown) => void
  domNodes?: ChildNode[]
  before?: Cleanup[]
  measurements?: Measurements
  skipInheritedRefresh?: boolean
  controls?: Set<Job>
}
export interface Job {
  order: number
  prepare?: boolean
  afterChildren?: boolean
  fixedSource?: boolean
  run(force?: boolean): void
}
interface Inputs {
  source?: Source
  sourceVersion?: number
  dependencies?: Map<Source, number>
  poll?: boolean
}
export interface Source extends Inputs {
  version: number
  subscriber?: Observer
  subscribers?: [Observer, Observer] | Set<Observer>
  refresh?: () => void
}
export interface Observer extends Job, Inputs {
  active: boolean
  root: Root
  always: boolean
  job?: Job
  previousObserver?: Observer
  nextObserver?: Observer
  notify(immediate?: boolean): void
  dispose(): void
}
type Signal<T> = Source & { value: T }
type Writer<T> = (next: T, immediate?: boolean) => boolean | void

export const cell = Symbol('cell')
const directReads = new WeakMap()
let observer
// A publication invalidates validation stamps even when no subscriber is attached.
let epoch = 0
// A version probe and the resulting binding read share a validation.
// Outside that read, imperative inputs can change without a signal write.
let validation = 0
let nextValidation = 0
// Zero marks a fresh memo. Deduplicate notifications within one queue only.
// While a commit runs, immediate writes target it and deferred writes target
// the next queue. Either can be discarded without reading the stale memo.
let propagation = 1

export function advancePropagation() { propagation++ }

export function isTracking() { return !!observer?.active }

export function untrack<T>(read: () => T): T {
  const previous = observer
  observer = undefined
  try { return read() } finally { observer = previous }
}

function hasInputs(node: Inputs) { return !!(node.source || node.dependencies?.size) }

function trackInputs(node: Inputs) {
  if (node.source) track(node.source)
  else if (node.dependencies) for (const source of node.dependencies.keys()) track(source)
}

// Reusing a table flips the sign of all newly recorded versions. Entries
// with the old sign are stale, so we need no clearing pass or per-edge flag.
// -1 - v includes zero and preserves versions wider than 32 bits.
function inputVersion(node, version: number) { return node.negative ? -1 - version : version }

export function track(source) {
  if (!observer?.active) return
  if (source.poll) observer.poll = true
  if (observer.passive && source.refresh) {
    const seen = observer.seen ??= new Set()
    if (seen.has(source)) return
    seen.add(source)
    trackInputs(source)
    return
  }
  if (observer.dependencies) {
    observer.dependencies.set(source, inputVersion(observer, source.version))
  } else if (!observer.source || observer.source === source) {
    observer.source = source
    observer.sourceVersion = source.version
  } else {
    const dependencies = observer.priorInputs ?? new Map()
    if (observer.priorInputs) observer.negative = !observer.negative
    dependencies.set(observer.source, inputVersion(observer, observer.sourceVersion))
    dependencies.set(source, inputVersion(observer, source.version))
    observer.source = undefined
    observer.dependencies = dependencies
  }
  if (!observer.passive && !observer.detached && source.subscriber !== observer) subscribe(source, observer)
}

function subscribe(source, subscriber) {
  if (source.detached) {
    source.detached = false
    if (source.source) subscribe(source.source, source)
    else if (source.dependencies) for (const dependency of source.dependencies.keys()) subscribe(dependency, source)
  }
  // A row field shared by a binding and an effect only needs two references.
  const many = source.subscribers
  if (Array.isArray(many)) {
    if (many[0] !== subscriber && many[1] !== subscriber) {
      source.subscribers = new Set([many[0], many[1], subscriber])
    }
  } else if (many) many.add(subscriber)
  else if (!source.subscriber) source.subscriber = subscriber
  else if (source.subscriber !== subscriber) {
    source.subscribers = [source.subscriber, subscriber]
    source.subscriber = undefined
  }
}

export function hasSubscribers(source: Source) { return !!(source.subscriber || source.subscribers) }

function unlink(source, subscriber) {
  const many = source.subscribers
  if (Array.isArray(many)) {
    if (many[0] !== subscriber && many[1] !== subscriber) return
    source.subscriber = many[0] === subscriber ? many[1] : many[0]
    source.subscribers = undefined
  } else if (many) {
    if (many.delete(subscriber) && many.size === 2) source.subscribers = [...many]
  } else if (source.subscriber === subscriber) {
    source.subscriber = undefined
  }
  if (source.refresh && !source.detached && !hasSubscribers(source)) {
    // Retain input versions for imperative reads, but release all upstream subscriptions.
    source.detached = true
    if (source.source) unlink(source.source, source)
    else if (source.dependencies) for (const dependency of source.dependencies.keys()) unlink(dependency, source)
  }
}

function clear(node) {
  if (node.source) {
    const source = node.source
    node.source = undefined
    unlink(source, node)
  }
  if (node.dependencies?.size) {
    for (const source of node.dependencies.keys()) unlink(source, node)
    node.dependencies.clear()
  }
}

function evaluate(node, read) {
  const previous = observer
  if (node.poll) node.poll = false
  const dependencies = node.dependencies
  const source = node.source
  const replacing = !!dependencies?.size
  const detached = node.detached
  if (replacing) {
    // Only derivations guard against recursive evaluation. Effects may
    // re-enter, so their in-progress dependency sets stay independent.
    if (node.refresh) node.priorInputs = dependencies
    node.dependencies = undefined
  }
  if (source) node.source = undefined
  observer = node
  try {
    return read()
  } finally {
    observer = previous
    if (source && !detached && node.source !== source && !node.dependencies?.has(source)) unlink(source, node)
    if (replacing) reconcileInputs(node, dependencies, detached)
  }
}

function reconcileInputs(node, priorInputs, detached) {
  const next = node.dependencies
  if (node.refresh) node.priorInputs = undefined
  if (priorInputs === next) {
    for (const prior of priorInputs.keys()) {
      if ((priorInputs.get(prior) < 0) === node.negative) continue
      priorInputs.delete(prior)
      if (!detached) unlink(prior, node)
    }
  } else if (!detached) {
    for (const prior of priorInputs.keys()) {
      if (node.source !== prior && !next?.has(prior)) unlink(prior, node)
    }
  }
}

function changed(node) {
  if (node.source) {
    const { source, sourceVersion } = node
    source.refresh?.()
    // A derivation can switch branches without changing its output.
    if (node.poll || source.poll) node.poll = !!source.poll
    return sourceVersion !== source.version
  }
  if (!node.dependencies?.size) return false
  let poll = false
  for (const [source, version] of node.dependencies) {
    source.refresh?.()
    if (version !== inputVersion(node, source.version)) return true
    if (source.poll) poll = true
  }
  if (node.poll || poll) node.poll = poll
  return false
}

// JSX spread operands are evaluated once when their view is created. Record
// their initial reads without subscribing until the view is actually mounted.
export function prepareRead<T>(read: () => T) {
  const previous = observer
  const snapshot = { active: true, passive: true, source: undefined, dependencies: undefined }
  observer = snapshot
  let value
  try { value = read() } finally { observer = previous }
  return {
    value,
    connect() {
      if (changed(snapshot)) return read()
      trackInputs(snapshot)
      return value
    },
  }
}

export function publish(source, immediate) {
  epoch++
  const single = source.subscriber
  if (single && !single.refresh) { single.notify(immediate); return }
  if (!hasSubscribers(source)) return
  const stamp = immediate ? -propagation : propagation
  const pending = [source]
  while (pending.length) {
    const current = pending.pop()
    for (const subscriber of current.subscribers ?? [current.subscriber]) {
      if (subscriber.refresh) {
        if (subscriber.stale === stamp) continue
        subscriber.stale = stamp
        if (hasSubscribers(subscriber)) pending.push(subscriber)
      } else subscriber.notify(immediate)
    }
  }
}

export function writeSignal<T>(source: Signal<T>, next: T, immediate = false) {
  if (Object.is(source.value, next)) return
  source.value = next
  source.version++
  publish(source, immediate)
  return true
}

export function signalReader<T>(value: T) {
  const source = { value, version: 0, subscriber: undefined, subscribers: undefined }
  const read = () => { track(source); return source.value }
  read[cell] = source
  // A debugger can inspect a paused render without subscribing its active observer.
  if (typeof globalThis !== 'undefined') {
    if ((globalThis as { __WAKE_DEBUG_STATE__?: boolean }).__WAKE_DEBUG_STATE__) {
      Object.defineProperty(read, 'value', { get: () => source.value })
    }
  }
  return read
}

export function createSignal<T>(
  value?: T, update?: (owner: Root, source: Signal<T>, next: T) => void, owner?: Root,
): [() => T, Writer<T>] {
  const read = signalReader(value)
  const source = read[cell]
  directReads.set(read, source)
  const write = update
    ? next => update(owner, source, next)
    : (next, immediate?: boolean) => writeSignal(source, next, immediate)
  return [read, write]
}

export function createMemo<T>(read: () => T, pollDependencies = false): () => T {
  let value, initialized = false, running = false, verified = -1
  let checked = 0
  let failure: { error: unknown } | undefined
  const node: Source & {
    active: boolean; detached: boolean; stale: number
    priorInputs?: Map<Source, number>; negative: boolean
  } = {
    active: true, detached: true, version: 0, source: undefined, sourceVersion: 0,
    dependencies: undefined, priorInputs: undefined, negative: false, stale: 0, refresh,
  }
  function refresh() {
    if (running) throw new Error('Circular AOT DOM derivation')
    // A bind dependency callback may mix signals with ordinary values.
    // Validate through nested derivations, retaining output equality checks.
    if (initialized && !node.poll && !node.stale && (!node.detached || verified === epoch)) return
    if (initialized && validation && checked === validation && verified === epoch) return
    const start = epoch
    running = true
    try {
      if (!initialized || pollDependencies || changed(node)) {
        // A version probe can precede the subscriber's read. Deliver errors
        // at the read site so a local catch can observe and recover from them.
        try {
          const next = evaluate(node, read)
          if (!initialized || failure || !Object.is(value, next)) node.version++
          value = next
          failure = undefined
        } catch (error) {
          failure = { error }
          node.version++
        }
        if (pollDependencies) node.poll = true
        initialized = true
      }
      verified = start
      checked = validation
      node.stale = 0
    } finally { running = false }
  }
  return () => {
    refresh()
    if (node.poll || hasInputs(node)) track(node)
    if (failure) {
      const { error } = failure
      failure = undefined
      initialized = false
      throw error
    }
    return value
  }
}

const effect = {
  notify(immediate) { if (this.active) this.schedule(this, immediate) },
  run(force = false) {
    if (!this.active) return
    const { read, apply, direct } = this
    let value
    if (this.poll) {
      const previous = validation
      validation = ++nextValidation
      try {
        if (!force && !changed(this)) return
        value = evaluate(this, read)
      } finally { validation = previous }
    } else if (!force && !changed(this)) return
    else if (direct) {
      if (!this.source) {
        this.source = direct
        subscribe(direct, this)
      }
      this.sourceVersion = direct.version
      value = direct.value
    } else {
      value = evaluate(this, read)
    }
    if (!this.active) return
    const previous = observer
    observer = undefined
    try { apply(value) } finally { observer = previous }
  },
  dispose() {
    if (!this.active) return
    this.active = false
    clear(this)
    const { previousObserver, nextObserver } = this
    if (previousObserver) previousObserver.nextObserver = nextObserver
    else this.root.observers = nextObserver
    if (nextObserver) nextObserver.previousObserver = previousObserver
    this.previousObserver = this.nextObserver = undefined
  },
}

function attachEffect(node: Observer) {
  if (node.nextObserver) node.nextObserver.previousObserver = node
  node.root.observers = node
  return node
}

// A direct binding has one permanent source. It shares disposal and
// notification with effects without collecting dependencies on every read.
export function createDirectEffect(root, source, target, run, schedule, order) {
  const node = {
    notify: effect.notify, dispose: effect.dispose, root, source, target, run, schedule, order,
    active: true, always: false, fixedSource: true,
    previousObserver: undefined, nextObserver: root.observers,
    nextText: undefined, last: undefined,
  }
  subscribe(source, node)
  attachEffect(node)
  return node
}

export function createEffect<T>(
  root: Root, read: () => T, apply: (value: T) => void,
  notify: (observer: Observer, immediate: boolean) => void, order = 0, always = false,
): Observer {
  // A single-source observer only needs the inline input. Acquire the
  // dependency table and phase job fields on first use.
  const node = {
    __proto__: effect, root, read, apply, schedule: notify, active: true, direct: directReads.get(read),
    source: undefined, sourceVersion: 0,
    order, always, previousObserver: undefined, nextObserver: root.observers,
  } as unknown as Observer
  return attachEffect(node)
}
