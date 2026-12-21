import type { Key } from '../types/index.js'
import type { ProgressiveList, ProgressiveListOptions } from '../types/scheduler.js'
import { untrack } from './reactivity.js'
import { captureCommit, onDispose, useCell } from './scope.js'
import { checkListKey } from './dom.js'

function indexKeys<T>(items: readonly T[], key: (item: T) => Key) {
  const positions = new Map<Key, number>()
  for (let i = 0; i < items.length; i++) {
    const id = key(items[i])
    checkListKey(id)
    if (positions.has(id)) throw new Error('Duplicate key: ' + String(id))
    positions.set(id, i)
  }
  return positions
}

// If the key set survives, exchange records at their current positions.
// A prefix insertion would shift the whole remaining list on every frame.
function permutation<T>(source: readonly T[], target: readonly T[], ranks: number[], size: number) {
  const at = new Array<number>(ranks.length)
  for (let i = 0; i < ranks.length; i++) at[ranks[i]] = i
  let cursor = 0
  return (limit = size) => {
    if (target.length - cursor <= limit) return target
    const next = source.slice()
    let left = limit
    while (cursor < target.length) {
      const from = at[cursor]
      if (from !== cursor) {
        if (left < 2) break
        // An exchange can settle both positions. Publish both final values
        // now so a moved subtree never needs a second pass just for its props.
        // In a longer cycle the displaced record has not reached its slot yet.
        const rank = ranks[cursor]
        next[from] = rank === from ? target[from] : next[cursor]
        ranks[from] = rank
        at[rank] = from
        left--
      } else if (Object.is(next[cursor], target[cursor])) {
        cursor++
        continue
      }
      if (!left) break
      next[cursor] = target[cursor]
      cursor++
      left--
    }
    source = next
    return cursor === target.length ? target : next
  }
}

// For membership changes use a target prefix plus the remaining source
// records in their original order. No key can occur on both sides.
// Negative ranks number deletions so the last obsolete rows retire first.
function plan<T>(source: readonly T[], target: readonly T[], key: (item: T) => Key, size: number, hints?: PlanHints) {
  if (source === target) return () => target
  const positions = indexKeys(target, key)
  // Starting at zero would publish a copy of the unchanged list before
  // reaching the first insertion. A shared prefix needs no key remapping.
  let common = 0
  while (common < source.length && common < target.length && Object.is(source[common], target[common])) common++
  if (common === target.length) {
    let remaining = source.length
    return (limit = size) => (remaining -= limit) > common ? source.slice(0, remaining) : target
  }
  if (common === source.length) {
    let length = common
    return (limit = size) => (length += limit) < target.length ? target.slice(0, length) : target
  }
  let removals = 0, prefix = common
  // Equal lengths alone cannot distinguish content refreshes from swaps
  // or replacements. Reuse the ranks without reading any key twice.
  let aligned = true
  let replacements = 0
  const ranks = source.map((item, i) => {
    if (i < common) return i
    const rank = positions.get(key(item)) ?? -(++removals)
    if (rank !== i) aligned = false
    else if (hints && aligned && replacements <= size && !Object.is(item, target[i])) replacements++
    return rank
  })
  const sameKeys = !removals && source.length === target.length
  if (hints && sameKeys) {
    if (aligned && replacements > size) hints.refresh = true
    if (!aligned && size > 1) hints.exchange = true
  }
  if (sameKeys && size > 1) {
    return permutation(source, target, ranks, size)
  }
  return (limit = size) => {
    if (removals) removals = Math.max(0, removals - limit)
    else prefix = Math.min(target.length, prefix + limit)
    if (!removals && prefix === target.length) return target
    const next = target.slice(0, prefix)
    for (let i = common; i < source.length; i++) {
      const rank = ranks[i]
      if (rank >= prefix || (rank < 0 && -rank <= removals)) next.push(source[i])
    }
    if (!removals) {
      while (prefix < next.length && prefix < target.length && Object.is(next[prefix], target[prefix])) prefix++
      if (prefix === target.length) return target
    }
    return next
  }
}

interface PlanHints {
  refresh?: boolean
  exchange?: boolean
}

interface Feedback extends PlanHints {
  budget: number
  maximum: number
  size: number
  start?: number
  frame?: number
  yielded?: boolean
  commits: number
  shortfall?: number
  write?: number
  yieldEarly?: boolean
}

// A stable key can hide a whole subtree of new controls. Probe with a
// smaller first commit, then estimate throughput from single-commit windows.
// The residual includes timer delay and unrelated work, not just rendering.
function refreshSize(probe: Feedback, elapsed: number) {
  const { budget, maximum, size, write } = probe
  probe.yieldEarly = !probe.commits || elapsed >= budget / 2
  if (!probe.commits) return Math.ceil(maximum / 2)
  if (elapsed <= 0) return size
  const shortWrite = write !== undefined && write >= 0 && write < budget / 4
  // Avoid paying a substantial per-frame delay twice for two small
  // commits. Back off normally after a large overrun or expensive write.
  const amortize = shortWrite && elapsed - write >= budget / 2 && elapsed < budget * 1.5
  const floor = Math.ceil(maximum * (amortize ? 0.75 : 0.5))
  return Math.min(maximum, Math.max(floor, Math.ceil(size * budget / elapsed)))
}

// A frame callback runs before paint. Sample at the next timer task so
// layout and rendering after the callback are reflected in the interval.
// A timer always owns progress, even if a hidden tab receives no frames.
function allowance(probe: Feedback) {
  const now = Date.now()
  const elapsed = now - (probe.start ?? now)
  if (probe.frame !== undefined) {
    // Some hosts perform layout between tasks before delivering the
    // callback. Offer one extra turn, never wait indefinitely for a frame.
    if (!probe.yielded && (probe.yieldEarly || elapsed >= Math.min(16, probe.budget / 2))) {
      probe.yielded = true
      return 0
    }
    probe.commits++
    // Even after yielding, a second timer can beat the frame callback.
    // Spend only the remaining fraction once. A hidden tab must still
    // progress at the normal rate if no frame arrives for later timers.
    if (probe.commits === 2 && probe.yielded && (probe.refresh || probe.exchange)
      && elapsed >= probe.budget / 2) {
      const remaining = Math.floor(probe.size * (1 - elapsed / probe.budget))
      const limit = Math.min(probe.size, Math.max(2, remaining))
      probe.shortfall = probe.size - limit
      return limit
    }
    return probe.size
  }
  probe.yielded = false
  const issued = probe.size * probe.commits - (probe.shortfall ?? 0)
  probe.shortfall = undefined
  probe.start = now
  // With multiple commits we cannot attribute the gap to a single write.
  // If waiting dominated a moderate overrun, splitting work can repeat
  // that cost. Reserve half the target for rendering and only expand to
  // what the measured synchronous throughput supports. Zero may indicate
  // a coarse clock, so it cannot justify increasing the allowance.
  const write = probe.write
  if (probe.commits === 1 && write !== undefined && write > 0 && write <= probe.budget / 3 &&
      elapsed >= probe.budget && elapsed < probe.budget * 2) {
    probe.yieldEarly = true
    probe.size = Math.min(probe.maximum, Math.floor(probe.size * (probe.budget / 2 / write)))
    return probe.size
  }
  if (probe.refresh && probe.commits <= 1) {
    probe.size = refreshSize(probe, elapsed)
    probe.commits = 1
    return probe.size
  }
  const busy = elapsed >= probe.budget * 0.7
  probe.yieldEarly = busy
  if (elapsed > probe.budget * 1.15) {
    // Keep exchange pairs intact and bound the extra number of commits.
    const floor = Math.min(probe.maximum, Math.max(2, Math.ceil(probe.maximum / 2)))
    // Several timer tasks can share one render. Estimate throughput from
    // the whole window. Never increase the batch after an overrun.
    probe.size = Math.min(probe.size, Math.max(floor,
      Math.ceil(issued * probe.budget / elapsed)))
  } else if (elapsed >= 0 && !busy) {
    probe.size = Math.min(probe.maximum, Math.ceil(probe.size * 1.25))
  }
  probe.commits = 1
  return probe.size
}

interface Request<T> {
  next: (limit?: number) => readonly T[]
  feedback?: Feedback
  target: readonly T[]
  resolve: (status: 'completed' | 'cancelled') => void
  reject: (error: unknown) => void
  timer?: number
  phase?: 'finishing' | 'completed' | 'cancelled' | 'failed'
  fastStart?: number
}

function checkSize(size: number) {
  if (!Number.isSafeInteger(size) || size < 1) throw new RangeError('Invalid batchSize')
}

function checkBudget(value?: number) {
  if (value !== undefined && (!Number.isFinite(value) || value <= 0)) throw new RangeError('Invalid frameBudgetMs')
}

function stopFeedback(request: Request<unknown>) {
  const probe = request.feedback
  if (probe?.frame !== undefined) cancelAnimationFrame(probe.frame)
}

// Timing hints affect only the next timer. A slow exchange invalidates
// the previous fast write even when the next batch has the same length.
function canOverlap({ feedback, fastStart }: Request<unknown>, delta: number | undefined) {
  return feedback?.refresh || feedback?.exchange || (fastStart !== undefined &&
    (delta !== 0 || Date.now() - fastStart < 16))
}

function recordWrite(request: Request<unknown>, start: number | undefined) {
  const probe = request.feedback
  const elapsed = start === undefined ? -1 : Date.now() - start
  if (probe?.refresh || probe?.exchange) probe.write = elapsed
  else {
    const overlap = probe ? Math.min(16, probe.budget / 4) : 8
    request.fastStart = elapsed >= 0 && elapsed < overlap ? start : undefined
  }
}

export function useProgressiveList<T>(initial: readonly T[], {
  key, batchSize = 1024, frameBudgetMs,
}: ProgressiveListOptions<T>): ProgressiveList<T> {
  checkSize(batchSize)
  checkBudget(frameBudgetMs)
  indexKeys(initial, key)
  const [items, write] = useCell(initial)
  const [pending, mark] = useCell(false)
  const publish = captureCommit()
  let current: Request<T> | undefined
  let disposed = false

  function retire(request: Request<T>, status: 'completed' | 'cancelled' | 'failed', error?: unknown) {
    if (current !== request) return
    current = undefined
    request.phase = status
    clearTimeout(request.timer)
    stopFeedback(request)
    if (status !== 'completed') mark(false)
    if (status === 'failed') request.reject(error)
    else request.resolve(status)
  }
  function cancel() { if (current) retire(current, 'cancelled') }
  onDispose(() => { disposed = true; cancel() })

  function schedule(request: Request<T>) {
    try { request.timer = setTimeout(() => run(request, false), 0) }
    catch (error) { retire(request, 'failed', error) }
  }

  function run(request: Request<T>, finish: boolean) {
    if (current !== request || request.phase) return
    let reported = false
    try {
      const probe = request.feedback
      const limit = !finish && probe ? allowance(probe) : undefined
      if (limit === 0) return schedule(request)
      const next = finish ? request.target : request.next(limit)
      const last = next === request.target
      if (!last && probe && probe.frame === undefined) {
        probe.frame = requestAnimationFrame(() => { probe.frame = undefined })
      }
      // Adaptive batches measure the whole interval in allowance().
      const delta = last || probe ? undefined : next.length - items().length
      const sample = !last && (delta === undefined || delta >= 0)
      const early = sample && canOverlap(request, delta)
      if (early) {
        schedule(request)
        if (current !== request) return
      }
      const start = sample ? Date.now() : undefined
      if (last) request.phase = 'finishing'
      publish(() => {
        write(next)
        if (last) mark(false)
      }, (drained, failure) => {
        reported = true
        if (failure) {
          retire(request, 'failed', failure.error)
          // A nested finish and its enclosing timer can report the same
          // failure. A cancelled promise cannot receive either report.
          if (!finish && request.phase === 'failed') return 'handled'
          return
        }
        if (current !== request) return
        if (!drained) return retire(request, 'cancelled')
        if (last) return retire(request, 'completed')
        // An effect can finish this same request from inside a partial
        // commit. Only the final batch owns the remaining settlement.
        if (request.phase) return
        recordWrite(request, start)
        if (!early) schedule(request)
      })
    } catch (error) {
      // Once reported, the exception belongs to the synchronous caller
      // or a different root. A successful continuation must stay live.
      if (!reported) retire(request, 'failed', error)
      if (finish || reported) throw error
    }
  }

  return {
    items,
    pending: () => !disposed && pending(),
    set(next) {
      if (disposed) return
      untrack(() => indexKeys(next, key))
      cancel()
      write(next)
    },
    transition(target, { batchSize: size = batchSize, frameBudgetMs: budget = frameBudgetMs } = {}) {
      if (disposed) return Promise.resolve('cancelled')
      checkSize(size)
      checkBudget(budget)
      const feedback: Feedback | undefined = budget !== undefined && typeof requestAnimationFrame === 'function'
        && typeof cancelAnimationFrame === 'function' ? { budget, maximum: size, size, commits: 0 } : undefined
      const next = untrack(() => plan(items(), target, key, size, feedback))
      cancel()
      return new Promise<'completed' | 'cancelled'>((resolve, reject) => {
        current = { next, target, resolve, reject, feedback }
        mark(true)
        schedule(current)
      })
    },
    cancel,
    finish() {
      if (!current || current.phase) return
      run(current, true)
    },
  }
}
