import { enqueueMicrotask } from './microtask.js'
import type { Root, Job, Observer } from './reactivity.js'
import type { Cleanup, Ref, Setter } from '../types/index.js'
import { advancePropagation, cell, createDirectEffect, createEffect, createMemo, createSignal, untrack, writeSignal } from './reactivity.js'
import { attachRef } from './refs.js'

type Commit = Partial<Record<'controls' | 'handles' | 'layout' | 'effects', [Root, Cleanup][]>> & {
  failed?: Map<Root, unknown>
  done?: (drained: boolean) => void
  reports?: ((drained: boolean) => void)[]
}
interface Work {
  entries: Map<Root, { jobs?: Set<Job>; children?: Set<Root> }>
  roots: Set<Root>
  dirty: Set<Root>
  measured?: boolean
  previous?: Work
  failedMeasurements?: Map<Root, unknown>
  prepared?: Map<Job, Cleanup | undefined>
}

// Installed on measured paths only. The scheduler can call the phase
// without retaining its implementation in programs with no measurements.
export interface Measurements {
  count: number
  run: typeof beforeWrite
  stage: (job: Observer, apply: Cleanup, rows, list, patches?) => Set<object> | undefined
}

export { cell }

let current
let committed: Commit | undefined
let scheduled = false
let batchDepth = 0
let nextOrder = 0
let pending = work()
let pendingText: Observer[] | undefined
let processing: Work | undefined

// Only the development JSX entry supplies the counter and diagnostic text.
let inspectJob: (job?: Job | Cleanup, scope?: Root) => void
export function inspectUpdates(inspect: typeof inspectJob) { inspectJob = inspect }

const emptySet = new Set<never>()
export function scope(parent?: Root) {
  const child: Root = {
    parent, order: nextOrder++, active: true, queued: 0, children: emptySet, observers: undefined,
    fallback: emptySet, fallbackChildren: emptySet, cleanups: undefined, domNodes: undefined,
  }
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

// Register immediately, including when the initial mount later fails.
export function onDispose(cleanup: Cleanup) { addCleanup(owner(), cleanup) }

// A single event listener or effect needs only the callback itself.
export function addCleanup(instance: Root, fn: Cleanup | void) {
  if (!fn) return
  const current = instance.cleanups
  if (!current) instance.cleanups = fn
  else if (typeof current === 'function') instance.cleanups = [current, fn]
  else current.push(fn)
}

export function release(instance, collect) {
  if (!instance.active) return
  instance.active = false
  if (pendingText?.[0].root === instance) pendingText = undefined
  // Most rows are settled when removed. Nested commits can still have the
  // same scope in several queues, so a single dirty bit would lose work.
  if (instance.queued) {
    discard(pending, instance)
    for (let work = processing; work; work = work.previous) discard(work, instance)
  }
  if (instance.measurements) {
    for (let item = instance.parent; item?.active; item = item.parent) {
      item.measurements.count -= instance.measurements.count
      if (!item.measurements.count) item.measurements = undefined
    }
  }
  while (instance.observers) instance.observers.dispose()
  // An empty scope cannot be registered in its parent's fallback set.
  if (hasFallback(instance)) updateFallback(instance)
  if (instance.parent?.active) instance.parent.children.delete(instance)
  collect?.(instance)
  // Always run all cleanups, including when a user callback throws.
  let failure
  for (const child of instance.children) {
    try { release(child, collect) } catch (error) { failure ??= { error } }
  }
  instance.children = instance.fallback = instance.fallbackChildren = emptySet
  const cleanups = instance.cleanups
  instance.cleanups = undefined
  if (cleanups) {
    const single = typeof cleanups === 'function'
    for (let i = single ? 0 : cleanups.length - 1; i >= 0; i--) {
      try { (single ? cleanups : cleanups[i])() } catch (error) { failure ??= { error } }
    }
  }
  instance.before = instance.measurements = instance.parent = undefined
  if (failure) throw failure.error
}

function dispatchError(instance: Root, error: unknown) {
  // A boundary releases its branch (including the parent link) before
  // rendering the fallback. Its own errors belong to the next boundary.
  for (let item = instance; item;) {
    const parent = item.parent
    if (item.active && item.catchError) {
      try { return item.catchError(error) } catch (next) { error = next }
    }
    item = parent
  }
  throw error
}

function guarded(instance, fn) {
  if (!instance.active) return
  try { inside(instance, fn) } catch (error) { dispatchError(instance, error) }
}

function rootOf(instance: Root) {
  while (instance.parent) instance = instance.parent
  return instance
}

// Keep failures local to their root until the other roots have committed.
function failCommit(root: Root, error: unknown) {
  const failures = committed.failed ??= new Map()
  if (!failures.has(root)) failures.set(root, error)
}

function runCommitted(instance: Root, fn: Cleanup) {
  if (!instance.active) return
  const root = rootOf(instance)
  if (committed.failed?.has(root)) return
  try { guarded(instance, fn) } catch (error) { failCommit(root, error) }
}

export function commit(fn: () => void) {
  if (committed) return fn()
  const transaction: Commit = committed = {}
  let drained = false
  try {
    fn()
    // A callback may mount another subtree. Drain its new queues as well.
    for (;;) {
      const phase = transaction.controls ? 'controls' : transaction.handles ? 'handles' : transaction.layout ? 'layout' : 'effects'
      const batch = transaction[phase]
      if (!batch) break
      transaction[phase] = undefined
      for (const [instance, effect] of batch) runCommitted(instance, effect)
    }
    drained = true
    if (transaction.failed) throw transaction.failed.values().next().value
  } finally {
    if (!pending.roots.size || transaction.failed) inspectJob?.()
    committed = undefined
    transaction.done?.(drained)
    transaction.failed = undefined
  }
}

// Skipped phase jobs may retain the commit token. Detach the queue first.
function reportCommit(this: Commit, drained: boolean) {
  const reports = this.reports
  this.reports = undefined
  for (const report of reports) report(drained)
}

// Only explicit batch publishers need a receipt. A nested flush can finish
// writing before the outer commit has run even its first layout callback.
export function captureCommit() {
  // A disposed child may outlive its parent through a retained list handle.
  // Keep only its own scope between batches. release() severs the parent link.
  const instance = owner()
  return (write: Cleanup, report: (drained: boolean, failure?: { error: unknown }) => 'handled' | void) => {
    const root = rootOf(instance)
    let handled: Map<Root, unknown> | undefined
    try {
      commit(() => {
        flushSync(write)
        const transaction = committed
        transaction.done = reportCommit
        ;(transaction.reports ??= []).push(drained => {
          const failures = transaction.failed
          const failure = failures?.has(root) ? { error: failures.get(root) } : undefined
          if (report(drained, failure) === 'handled') handled = failures
        })
      })
    } catch (error) {
      // Only a failure delivered to a live asynchronous request is handled.
      // Preserve the first remaining exception in commit order.
      if (!handled) throw error
      for (const [other, reason] of handled) if (other !== root) throw reason
    }
  }
}

function deferFailure(instance: Root, work: Work, error: unknown) {
  let boundary = instance
  while (boundary && !boundary.catchError) boundary = boundary.parent
  if (!boundary) throw error
  // Publishing a fallback here would change the DOM seen by other roots.
  ;(work.failedMeasurements ??= new Map()).set(boundary, error)
  return boundary
}

// Publish data upstream of measurements without running renderers, refs or
// effects. An outer provider can enqueue an inner provider in this same pass.
function prepareInputs(instance: Root, work: Work, inherited: boolean, mountedBefore: number): Root | undefined {
  if (!instance.active || !instance.measurements) return
  const item = work.entries.get(instance)
  const fallback = work.dirty.has(instance) || (inherited && !instance.skipInheritedRefresh)
  for (const job of ordered(item?.jobs, fallback ? instance.fallback : undefined, mountedBefore)) {
    if (!job.prepare || !instance.active) continue
    item?.jobs?.delete(job)
    ;(work.prepared ??= new Map()).set(job, undefined)
    try { inside(instance, () => runJob(job, fallback && instance.fallback.has(job))) }
    catch (error) { return deferFailure(instance, work, error) }
  }
  const children = ordered(work.entries.get(instance)?.children,
    fallback ? instance.fallbackChildren : undefined, mountedBefore)
  for (const child of children) {
    const failed = prepareInputs(child, work, fallback, mountedBefore)
    if (failed) return failed === instance ? undefined : failed
  }
}

// A keyed binding can publish retained props while reading its input.
// Run the structural part at that binding's original place in the write pass.
export function deferMutation(job: Observer, apply: Cleanup) {
  const work = processing
  if (!work?.prepared?.has(job)) return false
  work.prepared.set(job, apply)
  jobsFor(work, job.root).add(job)
  return true
}

function measure(instance: Root, work: Work): Root | undefined {
  if (!instance.measurements || work.failedMeasurements?.has(instance)) return
  if (instance.before) {
    try {
      inside(instance, () => {
        for (const read of instance.before) {
          if (!instance.active) break
          inspectJob?.(read, instance)
          read()
        }
      })
    } catch (error) {
      return deferFailure(instance, work, error)
    }
  }
  for (const child of instance.children) {
    const failed = measure(child, work)
    if (failed) return failed === instance ? undefined : failed
  }
}

function work(): Work { return { entries: new Map(), roots: new Set(), dirty: new Set() } }

// Ancestors normally queue only children, leaves only jobs. Allocate each
// set on its first write, including writes during the measurement phase.
function jobsFor(work, instance) {
  return entry(work, instance).jobs ??= new Set()
}

function entry(work: Work, instance: Root) {
  // Preserve first-scheduled root order when a text batch becomes mixed.
  if (pendingText && work === pending) {
    const batch = pendingText
    pendingText = undefined
    // A text-only batch starts with an empty queue and is promoted on the first entry.
    entry(work, batch[0].root).jobs = new Set(batch)
  }
  let item = work.entries.get(instance)
  if (!item) {
    if (instance.parent) (entry(work, instance.parent).children ??= new Set()).add(instance)
    else work.roots.add(instance)
    item = {}
    work.entries.set(instance, item)
    instance.queued++
  }
  return item
}

function discard(work, instance) {
  if (!work.entries.delete(instance)) return
  instance.queued--
  work.dirty.delete(instance)
  if (instance.parent) work.entries.get(instance.parent)?.children?.delete(instance)
  else work.roots.delete(instance)
}

function hasFallback(instance) {
  return instance.fallback.size || instance.fallbackChildren.size
}

function membership(owner, field, item, enabled) {
  const items = owner[field]
  if (!enabled) return items.delete(item)
  if (items.has(item)) return false
  if (items === emptySet) owner[field] = new Set([item])
  else items.add(item)
  return true
}

function updateFallback(instance) {
  for (let item = instance; item.parent; item = item.parent) {
    if (!membership(item.parent, 'fallbackChildren', item, item.active && hasFallback(item))) break
  }
}

function setFallback(instance, job, enabled) {
  if (membership(instance, 'fallback', job, enabled)) updateFallback(instance)
}

// Option descendants can change independently of their select's own
// subscriptions. Queue once for the entire commit, including later passes.
export function afterChildren(instance: Root, callback: () => void) {
  let queued: Commit | undefined
  const controls = instance.controls ??= new Set()
  const job = {
    order: nextOrder++, afterChildren: true,
    run() {
      if (queued === committed) return
      queued = committed
      ;(committed.controls ??= []).push([instance, () => {
        queued = undefined
        if (controls.has(job)) callback()
      }])
    },
  }
  controls.add(job)
  setFallback(instance, job, true)
  // A control can become controlled midway through a child update.
  // Its new job is newer than the current refresh snapshot.
  if (processing) job.run()
  return () => {
    if (controls.delete(job)) setFallback(instance, job, false)
  }
}

const noJobs: never[] = []
const byOrder = (left, right) => left.order - right.order

// Both inputs are already unique. Use the live queue for membership tests,
// then run the sorted snapshot so callbacks can enqueue more work safely.
function ordered<T extends { order: number }>(
  queued: Set<T> | undefined, inherited: Set<T> | undefined, mountedBefore: number,
) {
  if (!queued?.size && !inherited?.size) return noJobs
  const items = queued ? [...queued] : []
  if (inherited?.size) for (const item of inherited) {
    if (item.order < mountedBefore && !queued?.has(item)) items.push(item)
  }
  for (let i = 1; i < items.length; i++) {
    if (items[i].order < items[i - 1].order) return items.sort(byOrder)
  }
  return items
}

export function runJob(job, force) {
  // Polling dependencies need a version check, not a forced render.
  const observer = job.observer ?? job
  inspectJob?.(job, observer.root)
  job.run(force && (!observer.poll || observer.always))
  if (job.root && job.active) updateObserverFallback(job)
}

function refresh(work, instance, inherited, mountedBefore) {
  if (!instance.active) { discard(work, instance); return }
  const item = work.entries.get(instance)
  const refreshFallback = work.dirty.delete(instance) || (inherited && !instance.skipInheritedRefresh)
  const jobs = ordered<Job>(item?.jobs, refreshFallback && instance.fallback, mountedBefore)
  guarded(instance, () => {
    let deferred: Job[] | undefined
    for (const job of jobs) {
      if (!instance.active) break
      // Until its turn, the job remains queued and absorbs earlier publications.
      // A later publication can enqueue it again after this deletion.
      item?.jobs?.delete(job)
      if (job.prepare && work.prepared?.has(job)) {
        const apply = work.prepared.get(job)
        work.prepared.delete(job)
        if (apply) untrack(apply)
        continue
      }
      // Direct bindings cannot lose their dependency during a read. Their
      // own run method still checks for disposal by an earlier job.
      if (job.fixedSource) job.run()
      else if (job.afterChildren) (deferred ??= []).push(job)
      else runJob(job, refreshFallback && instance.fallback.has(job))
    }
    // An inherited scope may gain its first entry while a binding publishes.
    // Otherwise its queue entry is stable through this traversal.
    const children = ordered((item ?? work.entries.get(instance))?.children,
      refreshFallback && instance.fallbackChildren, mountedBefore)
    for (const child of children) refresh(work, child, refreshFallback, mountedBefore)
    if (!refreshFallback && instance.active && instance.controls) {
      for (const job of instance.controls) if (job.order < mountedBefore) job.run()
    }
    if (deferred) for (const job of deferred) {
      if (instance.active) runJob(job, refreshFallback && instance.fallback.has(job))
    }
  })
  const remaining = item ?? work.entries.get(instance)
  if (!remaining?.jobs?.size && !remaining?.children?.size && !work.dirty.has(instance)) discard(work, instance)
}

function beforeWrite(next: Work, mountedBefore: number) {
  for (const root of next.roots) {
    if (!root.measurements || committed.failed?.has(root)) continue
    try { prepareInputs(root, next, false, mountedBefore) }
    catch (error) { failCommit(root, error) }
  }
  for (const instance of next.dirty) {
    if (!instance.measurements) continue
    let parent = instance.parent
    while (parent && !next.dirty.has(parent) && !next.failedMeasurements?.has(parent)) parent = parent.parent
    if (parent) continue
    const root = rootOf(instance)
    if (!committed.failed?.has(root)) {
      try { measure(instance, next) } catch (error) { failCommit(root, error) }
    }
  }
  next.measured = true
  if (next.failedMeasurements) for (const [boundary, error] of next.failedMeasurements) {
    if (!boundary.active) continue
    const root = rootOf(boundary)
    try { dispatchError(boundary, error) } catch (nextError) { failCommit(root, nextError) }
  }
}

export function flushSync(fn?: () => unknown) {
  const result = fn && batch(fn)
  if (pendingText) {
    const jobs = pendingText
    pendingText = undefined
    const instance = jobs[0].root
    commit(() => runCommitted(instance, () => {
      for (const job of jobs) if (job.active) job.run()
      for (let item = instance; item?.active; item = item.parent) {
        if (item.controls) for (const job of item.controls) job.run()
      }
    }))
  } else if (pending.roots.size) {
    const next = pending
    pending = work()
    // A callback can enqueue another write before this commit fails.
    advancePropagation()
    const mountedBefore = nextOrder
    commit(() => {
      next.previous = processing
      processing = next
      try {
        // Every root in this queue shares a scheduler. Run the cross-root
        // phase once, including roots queued before the first measured one.
        for (const root of next.roots) if (root.measurements) {
          root.measurements.run(next, mountedBefore)
          break
        }
        while (next.roots.size) {
          for (const root of next.roots) {
            if (committed.failed?.has(root)) next.roots.delete(root)
            else {
              try { refresh(next, root, false, mountedBefore) }
              catch (error) { failCommit(root, error) }
            }
          }
        }
      } finally {
        // A failed root may abandon jobs without visiting their scopes.
        for (const instance of next.entries.keys()) instance.queued--
        processing = next.previous
      }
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
    enqueueMicrotask(flush)
  }
}

function batch(fn) {
  batchDepth++
  try { return fn() } finally { batchDepth--; requestFlush() }
}

export function invalidate(instance, immediate = false) {
  // Signal subscribers queue their own jobs. Only measurements and untracked
  // work need an additional scope traversal.
  if (!instance.active || (!instance.measurements && !hasFallback(instance))) return
  const target = (immediate && processing) || pending
  target.dirty.add(instance)
  entry(target, instance)
  requestFlush()
}

function scheduleObserver(observer, immediate) {
  const target = (immediate && processing) || pending
  // A spread can publish slots during refresh. Queue their bindings, but
  // don't restart fallback reads for a measurement phase that already ran.
  if (observer.root.before && !target.measured) target.dirty.add(observer.root)
  const job = observer.job ?? observer
  if (job.prepare) target.prepared?.delete(job)
  jobsFor(target, observer.root).add(job)
  requestFlush()
}

// A rising sequence of direct writes in one scope is already unique and
// ordered. Repair small inversions at the tail with bounded work per write.
function scheduleText(job: Observer, immediate: boolean) {
  if (!immediate && !job.root.before && !pending.roots.size) {
    const jobs = pendingText
    if (!jobs) {
      pendingText = [job]
      requestFlush()
      return
    }
    let i = jobs.length - 1
    const last = jobs[i]
    if (last === job) return
    if (last.root === job.root) {
      if (last.order < job.order) {
        jobs.push(job)
        return
      }
      // Search before moving anything. A distant inversion still promotes
      // the intact sequence to the normal deduplicating scheduler.
      const limit = Math.max(0, i - 7)
      while (i > limit && jobs[i - 1].order > job.order) i--
      if (jobs[i - 1] === job) return
      if (!i || jobs[i - 1].order < job.order) {
        jobs.splice(i, 0, job)
        return
      }
    }
  }
  scheduleObserver(job, immediate)
}

function updateObserverFallback(observer) {
  setFallback(observer.root, observer.job ?? observer,
    observer.always || observer.poll || (!observer.source && !observer.dependencies?.size))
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
    if (observer.active && (phase !== 'effects' || observer.poll)) updateObserverFallback(observer)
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
  pending.entries.get(instance)?.jobs?.delete(job)
  for (let work = processing; work; work = work.previous) work.entries.get(instance)?.jobs?.delete(job)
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
  const hot = instance.hotCells
  const value = hot && hot.cells.length < hot.values.length
    ? hot.values[hot.cells.length] as T
    : typeof initial === 'function' ? (initial as () => T)() : initial
  const pair = createSignal(value, updateCell, instance)
  if (hot) {
    hot.layout += 'c'
    hot.cells.push(pair[0][cell])
  }
  return pair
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

export function useRef<T>(initial: T): Ref<T> {
  const hot = current?.hotCells
  if (!hot) return { current: initial }
  hot.layout += 'r'
  const ref = hot.restoring?.refs[hot.refs.length] ?? { current: initial }
  hot.refs.push(ref)
  return ref as Ref<T>
}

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
  addCleanup(instance, clear)
  function run() {
    clear()
    if (!instance.active) return
    cleanup = fn()
    // Disposal during setup ran clear before the returned resource existed.
    if (!instance.active) clear()
  }
  return deps ? memoize(run, deps) : run
}

function afterWrite(phase, fn, deps, instance = owner()) {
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

export function registerMeasurement(fn, deps, stage: Measurements['stage']) {
  const instance = owner()
  let ready = false
  const run = () => ready ? fn() : undefined
  let read
  if (typeof deps === 'function') {
    // Register dependencies even when this is the only use of an external
    // signal. The job merely invalidates the measurement, never writes DOM.
    let values
    const effect = lifecycleEffect(instance, run, () => values)
    const observer = createEffect(instance, deps, next => { values = next; effect() },
      (_, immediate) => invalidate(instance, immediate))
    read = () => observer.run(true)
  } else read = lifecycleEffect(instance, run, deps)
  read()
  ready = true
  // Count the callbacks in each live subtree so release can unlink a whole
  // branch without leaving empty measurement paths scheduled on its ancestors.
  for (let item = instance; item; item = item.parent) {
    if (item.measurements) item.measurements.count++
    else item.measurements = { count: 1, run: beforeWrite, stage }
  }
  ;(instance.before ??= []).push(read)
}

export function useLayoutEffect(fn, deps) { afterWrite('layout', fn, deps) }
export function useEffect(fn, deps?: readonly []) {
  if (deps !== undefined && (!Array.isArray(deps) || deps.length)) {
    throw new TypeError('Use useEffect(fn) or useEffect(fn, [])')
  }
  afterWrite('effects', fn, deps)
}

export function useImperativeHandle(ref, create, deps) {
  const instance = owner()
  afterWrite('handles', () => {
    if (!ref) return
    const value = create()
    if (instance.active) return attachRef(value, ref, instance)
  }, deps, instance)
}

export function useSyncExternalStore(subscribe, getSnapshot) {
  const instance = owner()
  const [read, write] = createSignal(getSnapshot())
  let ready = false
  function check() {
    if (!instance.active) return
    if (write(getSnapshot()) && ready) invalidate(instance)
  }
  if (!instance.active) return read
  const unsubscribe = subscribe(check)
  if (typeof unsubscribe !== 'function') throw new TypeError('Expected an unsubscribe function')
  if (!instance.active) { unsubscribe(); return read }
  addCleanup(instance, unsubscribe)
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
    const consumers = new Set<Root>()
    instance.provided = { context, read, consumers }
    // The provider refreshes before its children. All consumers, including
    // portals, see the same snapshot until the next commit.
    const update = observe(instance, () => props.value, next => {
      if (write(next, true)) for (const consumer of consumers) invalidate(consumer, true)
    }, true)
    update.prepare = true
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
        addCleanup(instance, () => provider.consumers.delete(instance))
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
  const getter = typeof deps === 'function' ? createMemo(memo, !stateOnly) : () => memo()
  getter[binding] = true
  return getter
}
