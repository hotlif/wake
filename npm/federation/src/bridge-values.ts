import { FederationError, code } from './federation-component-contract.js'

export function lifecycleDeadline(ms = 15_000) {
  if (!Number.isSafeInteger(ms) || ms < 1 || ms > 2_147_483_647) {
    throw bridgeError(code.CONFIG_INVALID, 'Invalid lifecycleTimeoutMs', { ms })
  }
  return function run(phase, invoke, late?) {
    return new Promise((resolve, reject) => {
      let expired = false
      const timer = setTimeout(() => {
        expired = true
        reject(new FederationError(code.TIMEOUT, 'Remote lifecycle timed out', {
          phase, retryable: false, details: { timeoutMs: ms },
        }))
      }, ms)
      const fail = error => {
        clearTimeout(timer)
        reject(error)
      }
      try {
        Promise.resolve(invoke()).then(value => {
          clearTimeout(timer)
          if (!expired) resolve(value)
          else if (late) void Promise.resolve().then(() => late(value)).catch(() => {})
        }, fail)
      } catch (error) { fail(error) }
    })
  }
}

function isRecord(value) {
  return value !== null && typeof value === 'object' && !Array.isArray(value)
}

function bridgeError(code: string, message: string, details: Record<string, unknown>, cause?: unknown) {
  return new FederationError(code, message, {
    phase: 'dom-bridge',
    retryable: false,
    details,
    cause,
  })
}

function cloneStructured(value, path = 'props', seen = new Set()) {
  if (value === null || typeof value === 'string' || typeof value === 'boolean') return value
  if (typeof value === 'number' && Number.isFinite(value)) return value
  if (typeof value !== 'object') {
    throw bridgeError(code.BRIDGE_PROPS, 'Isolated props must contain only structured data', {
      path,
      valueType: typeof value,
    })
  }
  if (seen.has(value)) {
    throw bridgeError(code.BRIDGE_PROPS, 'Isolated props must not contain cycles', { path })
  }
  if (Object.getOwnPropertySymbols(value).length > 0) {
    throw bridgeError(code.BRIDGE_PROPS, 'Symbol-keyed values cannot cross an isolated federation boundary', { path })
  }
  const descriptors = Object.getOwnPropertyDescriptors(value)
  const propertyNames = Object.keys(descriptors)
  const looksLikeRef = Object.prototype.hasOwnProperty.call(descriptors, 'current') && propertyNames.length === 1
  if (looksLikeRef) {
    throw bridgeError(code.BRIDGE_PROPS, 'Refs cannot cross an isolated federation boundary', { path })
  }
  seen.add(value)
  try {
    if (Array.isArray(value)) {
      const clone = []
      for (let index = 0; index < value.length; index += 1) {
        const descriptor = descriptors[String(index)]
        if (!hasOwnDataValue(descriptor) || !descriptor.enumerable) {
          throw bridgeError(code.BRIDGE_PROPS, 'Structured arrays must be dense own data values', {
            path: `${path}[${index}]`,
          })
        }
        clone.push(cloneStructured(descriptor.value, `${path}[${index}]`, seen))
      }
      if (propertyNames.length !== value.length + 1 || !hasOwnDataValue(descriptors.length)) {
        throw bridgeError(code.BRIDGE_PROPS, 'Structured arrays must not contain extra properties or accessors', {
          path,
        })
      }
      return Object.freeze(clone)
    }
    const prototype = Object.getPrototypeOf(value)
    if (prototype !== Object.prototype && prototype !== null) {
      throw bridgeError(code.BRIDGE_PROPS, 'Isolated props must use plain objects and arrays', {
        path,
        prototype: 'non-plain',
      })
    }
    const clone = {}
    for (const [key, descriptor] of Object.entries(descriptors)) {
      if (!descriptor.enumerable) continue
      if (!hasOwnDataValue(descriptor)) {
        throw bridgeError(code.BRIDGE_PROPS, 'Structured objects must contain only own data values', {
          path: `${path}.${key}`,
        })
      }
      Object.defineProperty(clone, key, { enumerable: true, value: cloneStructured(descriptor.value, `${path}.${key}`, seen) })
    }
    return Object.freeze(clone)
  } finally {
    seen.delete(value)
  }
}

function isDomNode(value, document) {
  if (!isRecord(value)) return false
  const constructors = [
    value.ownerDocument?.defaultView?.Node,
    document?.defaultView?.Node,
    globalThis.Node,
  ]
  let hasNodeConstructor = false
  for (const NodeConstructor of constructors) {
    if (typeof NodeConstructor !== 'function') continue
    hasNodeConstructor = true
    if (value instanceof NodeConstructor) return true
  }
  if (hasNodeConstructor) return false
  return Number.isInteger(value.nodeType) && typeof value.nodeName === 'string' &&
    typeof value.cloneNode === 'function'
}

function normalizeSlots(value, document) {
  if (value === undefined) return Object.freeze({})
  if (!isRecord(value)) {
    throw bridgeError(code.BRIDGE_PROPS, 'Isolated slots must be a plain record of DOM Nodes', {})
  }
  const prototype = Object.getPrototypeOf(value)
  if (prototype !== Object.prototype && prototype !== null) {
    throw bridgeError(code.BRIDGE_PROPS, 'Isolated slots must use a plain record', {})
  }
  if (Object.getOwnPropertySymbols(value).length > 0) {
    throw bridgeError(code.BRIDGE_PROPS, 'Isolated slot names must be strings', {})
  }
  const slots = {}
  for (const [name, descriptor] of Object.entries(Object.getOwnPropertyDescriptors(value))) {
    if (!hasOwnDataValue(descriptor) || !descriptor.enumerable || !isDomNode(descriptor.value, document)) {
      throw bridgeError(code.BRIDGE_PROPS, 'Each isolated slot must be an own DOM Node value', {
        slot: name,
      })
    }
    Object.defineProperty(slots, name, { enumerable: true, value: descriptor.value })
  }
  return Object.freeze(slots)
}

function hasOwnDataValue(descriptor) {
  return descriptor !== undefined && Object.prototype.hasOwnProperty.call(descriptor, 'value')
}

export { cloneStructured as clone, normalizeSlots }
