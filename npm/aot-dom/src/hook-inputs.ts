import { createMemo } from './reactivity.js'

// The call boundary always passes actual JS values. Only the matching
// compiled Hook captures readers, and nested calls restore the outer frame.
type Input = { read: () => unknown; value: unknown }
type Frame = { hook: Function; inputs: Map<number, () => unknown> }
let frame: Frame | undefined
const liveInputs = new WeakMap<object, Input>()

export const hookArgs = {
  live(read: () => unknown) {
    const token = {}
    liveInputs.set(token, { read, value: read() })
    return token
  },
  invoke(hook: Function, receiver: unknown, ...args: unknown[]) {
    const inputs = new Map<number, () => unknown>()
    for (let i = 0; i < args.length; i++) {
      const input = liveInputs.get(args[i] as object)
      if (input) {
        inputs.set(i, input.read)
        args[i] = input.value
      }
    }
    const previous = frame
    frame = { hook, inputs }
    try { return Reflect.apply(hook, receiver ?? undefined, args) } finally { frame = previous }
  },
  capture(hook: Function) {
    if (frame?.hook !== hook) return staticInput
    const { inputs } = frame
    frame = undefined
    let restRead
    return (index: number, initial: unknown, fallback?: unknown, rest?: boolean) => {
      if (rest) {
        restRead ??= createMemo(() => (initial as unknown[]).map((value, i) => {
          const input = inputs.get(index + i)
          return input ? input() : value
        }))
        return restRead()
      }
      const input = inputs.get(index)
      if (!input) return initial
      const value = input()
      return value === undefined ? fallback : value
    }
  },
}

function staticInput(_index: number, initial: unknown) { return initial }
