import type { Root, Job, Observer } from './reactivity.js'
import type { Cleanup, Ref, Setter } from '../types/index.js'
type Commit = Partial<Record<'handles' | 'layout' | 'effects', [Root, Cleanup][]>> & { failed?: Map<Root, unknown> }
import { cell, createDirectEffect, createEffect, createMemo, createRoot, createSignal, emptySet, untrack, writeSignal } from './reactivity.js'

export { cell }

let current
let committed: Commit | undefined
let scheduled = false
let batchDepth = 0
let nextOrder = 0
let pending = work()
let pendingText: Observer[] | undefined
let writing

export function scope(parent?: Root) {
  const child = createRoot(parent, nextOrder++)
  if (parent?.children === emptySet) parent.children = new Set([child])
  else parent?.children.add(child)
  return child
}

export function inside<T>(owner: Root, callback: () => T): T {
  const prev = current
  current = owner
  try { return callback() } finally { current = prev }
}

function owner() {
  if (!current?.active) throw new Error('AOT DOM hook called outside a mounted component')
  return current
}

export function release(instance, collect) {
  if (!instance.active) return
  instance.active = false
  if (pendingText?.[0].root === instance) pendingText = undefined
  discard(pending, instance)
  if (writing) discard(writing, instance)
  while (instance.observers) instance.observers.dispose()
  // An empty scope cannot be registered in its parent's fallback set.
  if (hasFallback(instance)) {
    if (instance.fallback.size) instance.fallback.clear()
    updateFallback(instance)
  }
  instance.parent?.children.delete(instance)
  collect?.(instance)
  // Always run all cleanups, including when a user callback throws.
  let failure
  for (const child of instance.children) {
    try { release(child, collect) } catch (e) { failure ??= e }
  }
  for (let i = instance.cleanups.length - 1; i >= 0; i--) {
    try { instance.cleanups[i]() } catch (e) { failure ??= e }
  }
  instance.cleanups.length = 0
  instance.before = undefined
  instance.parent = undefined
  if (failure) throw failure
}

function guarded(instance, fn) {
  if (!instance.active) return
  try { inside(instance, fn) } catch (error) {
    for (let item = instance; item; item = item.parent) {
      if (item.catchError) return item.catchError(error)
    }
    throw error
  }
}

function rootOf(instance: Root) {
  while (instance.parent) instance = instance.parent
  return instance
}

// Keep failures local to their root until the other roots have committed.
function failCommit(instance: Root, error: unknown) {
  const failures = committed.failed ??= new Map()
  const root = rootOf(instance)
  if (!failures.has(root)) failures.set(root, error)
}

export function commit<T>(fn: () => T): T {
  if (committed) return fn()
  const pending: Commit = committed = {}
  try {
    const value = fn()
    // A callback may mount another subtree. Drain its new queues as well.
    for (;;) {
      const phase = pending.handles ? 'handles' : pending.layout ? 'layout' : 'effects'
      const batch = pending[phase]
      if (!batch) break
      pending[phase] = undefined
      for (const [instance, effect] of batch) {
        if (pending.failed?.has(rootOf(instance))) continue
        try { guarded(instance, effect) } catch (error) { failCommit(instance, error) }
      }
    }
    if (pending.failed) throw pending.failed.values().next().value
    return value
  } finally {
    committed = undefined
  }
}

function measure(instance) {
  if (!instance.before) return
  guarded(instance, () => {
    for (const read of instance.before) read()
    for (const child of instance.children) measure(child)
  })
}

function work() { return { entries: new Map(), roots: new Set<Root>(), dirty: new Set<Root>() } }

function entry(work, instance) {
  // Preserve first-scheduled root order when a text batch becomes mixed.
  if (pendingText && work === pending) {
    const batch = pendingText
    pendingText = undefined
    const jobs = entry(work, batch[0].root).jobs
    for (const job of batch) jobs.add(job)
  }
  let item = work.entries.get(instance)
  if (!item) {
    if (instance.parent) entry(work, instance.parent).children.add(instance)
    else work.roots.add(instance)
    item = { jobs: new Set(), children: new Set() }
    work.entries.set(instance, item)
  }
  return item
}

function discard(work, instance) {
  if (!work.entries.delete(instance)) return
  work.dirty.delete(instance)
  if (instance.parent) work.entries.get(instance.parent)?.children.delete(instance)
  else work.roots.delete(instance)
}

function hasFallback(instance) {
  return instance.fallback.size || instance.fallbackChildren.size
}

function updateFallback(instance) {
  for (let item = instance; item.parent; item = item.parent) {
    const children = item.parent.fallbackChildren
    const keep = item.active && hasFallback(item)
    if (!!keep === children.has(item)) break
    if (keep && children === emptySet) item.parent.fallbackChildren = new Set([item])
    else if (keep) children.add(item)
    else children.delete(item)
  }
}

function setFallback(instance, job, enabled) {
  if (enabled === instance.fallback.has(job)) return
  if (enabled && instance.fallback === emptySet) instance.fallback = new Set([job])
  else if (enabled) instance.fallback.add(job)
  else instance.fallback.delete(job)
  updateFallback(instance)
}

const byOrder = (left, right) => left.order - right.order

// Both inputs are already unique. Use the live queue for membership tests,
// then run the sorted snapshot so callbacks can enqueue more work safely.
function ordered<T extends { order: number }>(
  queued: Set<T> | undefined, inherited: Set<T> | undefined, mountedBefore: number,
) {
  const items = queued?.size ? [...queued] : []
  if (inherited?.size) for (const item of inherited) {
    if (item.order < mountedBefore && !queued?.has(item)) items.push(item)
  }
  for (let i = 1; i < items.length; i++) {
    if (items[i].order < items[i - 1].order) return items.sort(byOrder)
  }
  return items
}

function runJob(job, force) {
  job.run(force)
  if (job.root && job.active) updateObserverFallback(job)
}

function refresh(work, instance, inherited, mountedBefore) {
  if (!instance.active) { discard(work, instance); return }
  const item = work.entries.get(instance)
  const refreshFallback = work.dirty.delete(instance) || (inherited && !instance.skipInheritedRefresh)
  const jobs = ordered<Job>(item?.jobs, refreshFallback ? instance.fallback : undefined, mountedBefore)
  item?.jobs.clear()
  guarded(instance, () => {
    const afterChildren = []
    for (const job of jobs) {
      if (!instance.active) break
      if (item?.jobs.size) item.jobs.delete(job)
      // Direct bindings cannot lose their dependency during a read. Their
      // own run method still checks for disposal by an earlier job.
      if (job.fixedSource) job.run()
      else if (job.afterChildren) afterChildren.push(job)
      else runJob(job, refreshFallback && instance.fallback.has(job))
    }
    const children = ordered(work.entries.get(instance)?.children,
      refreshFallback ? instance.fallbackChildren : undefined, mountedBefore)
    for (const child of children) refresh(work, child, refreshFallback, mountedBefore)
    for (const job of afterChildren) {
      if (instance.active) job.run(refreshFallback && instance.fallback.has(job))
    }
  })
  const remaining = work.entries.get(instance)
  if (!remaining?.jobs.size && !remaining?.children.size && !work.dirty.has(instance)) discard(work, instance)
}

export function flushSync(fn?: () => unknown) {
  const result = fn && batch(fn)
  if (pendingText) {
    const jobs = pendingText
    pendingText = undefined
    const instance = jobs[0].root
    commit(() => {
      if (committed.failed?.has(rootOf(instance))) return
      try {
        guarded(instance, () => {
          for (const job of jobs) if (job.active) job.run()
        })
      } catch (error) { failCommit(instance, error) }
    })
  } else if (pending.roots.size) {
    const next = pending
    pending = work()
    const mountedBefore = nextOrder
    commit(() => {
      for (const instance of next.dirty) {
        let parent = instance.parent
        while (parent && !next.dirty.has(parent)) parent = parent.parent
        if (!parent && !committed.failed?.has(rootOf(instance))) {
          try { measure(instance) } catch (error) { failCommit(instance, error) }
        }
      }
      const previous = writing
      writing = next
      try {
        while (next.roots.size) {
          for (const root of next.roots) {
            if (!committed.failed?.has(root)) {
              try { refresh(next, root, false, mountedBefore) }
              catch (error) { failCommit(root, error) }
            }
            if (committed.failed?.has(root)) next.roots.delete(root)
          }
        }
      } finally { writing = previous }
    })
  }
  return result
}

function flush() {
  scheduled = false
  flushSync()
}

function requestFlush() {
  if (!scheduled && !batchDepth && (pendingText || pending.roots.size)) {
    scheduled = true
    queueMicrotask(flush)
  }
}

function batch(fn) {
  batchDepth++
  try { return fn() } finally { batchDepth--; requestFlush() }
}

export function invalidate(instance, immediate = false) {
  // Signal subscribers queue their own jobs. Only measurements and untracked
  // work need an additional scope traversal.
  if (!instance.active || (!instance.before && !hasFallback(instance))) return
  const target = (immediate && writing) || pending
  target.dirty.add(instance)
  entry(target, instance)
  requestFlush()
}

function scheduleObserver(observer, immediate) {
  const target = (immediate && writing) || pending
  entry(target, observer.root).jobs.add(observer.job ?? observer)
  requestFlush()
}

// A rising sequence of direct writes in one scope is already unique and
// ordered. Repair small inversions at the tail with bounded work per write.
function scheduleText(job: Observer, immediate: boolean) {
  // entry() promotes the text batch before adding any pending root, so
  // only the first write needs to check for an existing mixed queue.
  if (!immediate && pendingText) {
    const last = pendingText[pendingText.length - 1]
    if (last === job) return
    if (last.root === job.root) {
      if (last.order < job.order) {
        pendingText.push(job)
        return
      }
      // Search before moving anything. A distant inversion still promotes
      // the intact sequence to the normal deduplicating scheduler.
      let i = pendingText.length - 1
      const limit = Math.max(0, pendingText.length - 8)
      while (i > limit && pendingText[i - 1].order > job.order) i--
      if (pendingText[i - 1] === job) return
      if (!i || pendingText[i - 1].order < job.order) {
        pendingText.splice(i, 0, job)
        return
      }
    }
  } else if (!immediate && !pending.roots.size) {
    pendingText = [job]
    requestFlush()
    return
  }
  scheduleObserver(job, immediate)
}

function updateObserverFallback(observer) {
  setFallback(observer.root, observer.job ?? observer,
    observer.always || (!observer.source && !observer.dependencies?.size))
}

function subscription(instance, read, apply, always) {
  return createEffect(instance, read, apply, scheduleObserver, nextOrder++, always)
}

export function observe(instance, read, apply, always = false) {
  const observer = subscription(instance, read, apply, always)
  runJob(observer, true)
  return observer
}

export function observeDirect(instance, source, target, run) {
  return createDirectEffect(instance, source, target, run, scheduleText, nextOrder++)
}

// The queue owns the callback only until commit. Idle effects retain the
// per-job state but share the enqueue function across component instances.
function enqueuePhase(force) {
  this.forced ||= force
  if (this.queued === committed) return
  this.queued = committed
  const { observer, phase } = this
  ;(committed[phase] ??= []).push([observer.root, () => {
    const force = this.forced
    this.forced = false
    this.queued = undefined
    observer.run(force)
    if (observer.active && phase !== 'effects') updateObserverFallback(observer)
  }])
}

function observePhase(instance, read, apply, always, phase) {
  const observer = subscription(instance, read, apply, always)
  const job = {
    order: observer.order, run: enqueuePhase, afterChildren: true,
    observer, phase, queued: undefined, forced: false,
  }
  observer.job = job
  job.run(true)
  return observer
}

export function stopObserving(observer: Observer) {
  const job = observer.job ?? observer
  const instance = observer.root
  observer.dispose()
  setFallback(instance, job, false)
  pending.entries.get(instance)?.jobs.delete(job)
  writing?.entries.get(instance)?.jobs.delete(job)
}

function updateCell(instance, source, next) {
  if (!instance.active) return
  batch(() => {
    const updated = typeof next === 'function' ? next(source.value) : next
    if (writeSignal(source, updated)) invalidate(instance)
  })
}

export function useCell<T>(initial: T | (() => T)): [() => T, Setter<T>] {
  const instance = owner()
  return createSignal(typeof initial === 'function' ? (initial as () => T)() : initial, updateCell, instance)
}

export function useList<T>(initial: readonly T[]) {
  const [read, write] = useCell(initial)
  const source = read[cell]
  // Keep only the uninterrupted run of one transposition. Each mount
  // can compute its own parity without retaining old arrays or an edit log.
  const swap = source.swap = { since: 0, version: -1, first: 0, last: 0 }
  function exchange(a: number, b: number) {
    if (a === b || !Number.isInteger(a) || !Number.isInteger(b)) return
    const first = Math.min(a, b), last = Math.max(a, b)
    const items = source.value
    if (first < 0 || last >= items.length) return
    const next = items.slice()
    next[first] = items[last]
    next[last] = items[first]
    if (swap.version !== source.version || swap.first !== first || swap.last !== last) swap.since = source.version
    swap.first = first
    swap.last = last
    swap.version = source.version + 1
    write(next)
  }
  return [read, write, exchange] as const
}

export function useRef<T>(current: T): Ref<T> { return { current } }

function dependenciesChanged(previous, next) {
  return !previous || !next || previous.length !== next.length ||
    next.some((value, i) => !Object.is(value, previous[i]))
}

function memoize(fn, deps) {
  let previous
  let value
  return () => {
    const next = typeof deps === 'function' ? deps() : deps
    if (dependenciesChanged(previous, next)) {
      value = fn()
      previous = next
    }
    return value
  }
}

function lifecycleEffect(instance, fn, deps) {
  let cleanup
  const clear = () => {
    const release = cleanup
    cleanup = undefined
    if (typeof release === 'function') untrack(release)
  }
  instance.cleanups.push(clear)
  function run() {
    clear()
    if (!instance.active) return
    cleanup = fn()
    // Disposal during setup ran clear before the returned resource existed.
    if (!instance.active) clear()
  }
  return deps ? memoize(run, deps) : run
}

function afterWrite(phase, fn, deps) {
  const instance = owner()
  if (typeof deps === 'function') {
    let values
    const effect = lifecycleEffect(instance, fn, () => values)
    // Dependency callbacks may inspect layout or other non-signal inputs.
    observePhase(instance, deps, next => { values = next; effect() }, true, phase)
    return
  }
  const effect = lifecycleEffect(instance, fn, deps)
  if (deps === undefined && phase !== 'handles') {
    // Evaluate at the usual commit phase, inside the observer. The callback
    // itself reads the branch's dependencies, so no second evaluation is needed.
    observePhase(instance, effect, ignoreResult, false, phase)
    return
  }
  const enqueue = () => { (committed[phase] ??= []).push([instance, effect]) }
  enqueue()
  if (!deps) {
    setFallback(instance, { order: nextOrder++, run: enqueue, afterChildren: true }, true)
  }
}

function ignoreResult() {}

export function useBeforeUpdate(fn, deps) {
  const instance = owner()
  let ready = false
  const read = lifecycleEffect(instance, () => ready ? fn() : undefined, deps)
  read()
  ready = true
  // Only paths with measurements need the pre-write traversal.
  for (let item = instance; item && !item.before; item = item.parent) item.before = []
  instance.before.push(read)
}

export function useLayoutEffect(fn, deps) { afterWrite('layout', fn, deps) }
export function useEffect(fn, deps?: readonly []) {
  if (deps !== undefined && (!Array.isArray(deps) || deps.length)) {
    throw new TypeError('Use useEffect(fn) or useEffect(fn, [])')
  }
  afterWrite('effects', fn, deps)
}

export function useImperativeHandle(ref, create, deps) {
  afterWrite('handles', () => {
    if (!ref) return
    const value = create()
    if (typeof ref === 'function') {
      const cleanup = ref(value)
      return typeof cleanup === 'function' ? cleanup : () => ref(null)
    }
    ref.current = value
    return () => { if (ref.current === value) ref.current = null }
  }, deps)
}

export function useEvent(callback) {
  owner()
  if (!callback[binding]) return callback
  return function (...args) { return callback().apply(this, args) }
}

export function useSyncExternalStore(subscribe, getSnapshot) {
  const instance = owner()
  const [read, write] = createSignal(getSnapshot())
  let ready = false
  function check() {
    if (!instance.active) return
    if (write(getSnapshot()) && ready) invalidate(instance)
  }
  const unsubscribe = subscribe(check)
  if (typeof unsubscribe !== 'function') throw new TypeError('Expected an unsubscribe function')
  instance.cleanups.push(unsubscribe)
  // Close the read/subscribe gap before the first DOM write. Until now the
  // value may have changed, but there is no mounted binding to invalidate.
  check()
  ready = true
  return read
}

let nextId = 0
export function useId() { return 'aot-' + ++nextId }

export function createContext<T>(defaultValue: T) {
  function Provider(props) {
    const instance = owner()
    const [read, write] = createSignal<T>()
    const consumers = new Set()
    instance.provided = { context, read, consumers }
    // The provider refreshes before its children. All consumers, including
    // portals, see the same snapshot until the next commit.
    observe(instance, () => props.value, next => {
      if (write(next, true)) for (const consumer of consumers) invalidate(consumer, true)
    }, true)
    return props.children
  }
  const context = { Provider, defaultValue }
  return context
}

export function useContextReader(context) {
  const instance = owner()
  for (let item = instance; item; item = item.parent) {
    const provider = item.provided
    if (provider?.context === context) {
      if (!provider.consumers.has(instance)) {
        provider.consumers.add(instance)
        instance.cleanups.push(() => provider.consumers.delete(instance))
      }
      return provider.read
    }
  }
  return () => context.defaultValue
}

export function useContext(context, asReader) {
  const read = useContextReader(context)
  return asReader === true ? read : read()
}

export const binding = Symbol('binding')

export function bind(read, deps, stateOnly = false) {
  const memo = deps ? memoize(stateOnly ? () => untrack(read) : read, deps) : read
  const getter = typeof deps === 'function' ? createMemo(memo, true) : () => memo()
  getter[binding] = true
  return getter
}
