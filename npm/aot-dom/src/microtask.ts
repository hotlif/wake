// Chrome 69 has Promise jobs but no queueMicrotask. Surface errors as uncaught
// exceptions instead of turning scheduler failures into unhandled rejections.
export function enqueueMicrotask(task: () => void) {
  if (typeof queueMicrotask === 'function') return queueMicrotask(task)
  Promise.resolve().then(() => { task() }).catch(error => {
    setTimeout(() => { throw error }, 0)
  })
}
