import type { Cleanup } from '../types/index.js'
import type { Root } from './reactivity.js'

// Only our own combinators receive the publishing scope. User callbacks
// keep their single argument, and a merged ref is reusable across mounts.
let mergedRefs: WeakMap<Function, (node: unknown, owner?: Root) => Cleanup> | undefined

export function attachRef(node, value, owner?: Root): Cleanup {
  if (typeof value === 'function') {
    const publish = mergedRefs?.get(value)
    const cleanup = publish ? publish(node, owner) : value(node)
    return typeof cleanup === 'function' ? cleanup : () => value(null)
  }
  value.current = node
  return () => { if (value.current === node) value.current = null }
}

export function mergeRefs(...refs) {
  function publish(node, owner?: Root) {
    const cleanups: Cleanup[] = []
    function clear() {
      let failure
      while (cleanups.length) {
        try { cleanups.pop()() } catch (error) { failure ??= { error } }
      }
      if (failure) throw failure.error
    }
    try {
      for (const ref of refs) {
        if (owner && !owner.active) break
        if (ref) cleanups.push(attachRef(node, ref, owner))
      }
    } catch (error) {
      try { clear() } catch { /* Preserve the publication error. */ }
      throw error
    }
    return clear
  }
  const merged = node => publish(node)
  ;(mergedRefs ??= new WeakMap()).set(merged, publish)
  return merged
}
