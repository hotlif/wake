export { satisfiesRange } from './range.js'

export function throwIfAborted(signal?) {
  if (signal?.aborted) throw signal.reason ?? new DOMException('Operation aborted', 'AbortError')
}

export function waitWithSignal(promise, signal?) {
  if (!signal) return promise
  return new Promise((resolve, reject) => {
    function abort() {
      reject(signal.reason ?? new DOMException('Operation aborted', 'AbortError'))
    }
    signal.addEventListener('abort', abort, { once: true })
    promise.then(resolve, reject).then(() => signal.removeEventListener('abort', abort))
    if (signal.aborted) abort()
  })
}

// Keep pending work separate from the bounded LRU. Never evict a live request.
export function createRequestCache<T>({ maxEntries, maxBytes = Infinity, size = () => 0,
  expired = () => false, timeoutMs = 15000 }: {
    maxEntries: number, maxBytes?: number, size?: (value: T) => number,
    expired?: (value: T) => boolean, timeoutMs?: number
  }) {
  if (!Number.isSafeInteger(maxEntries) || maxEntries < 1 || !(maxBytes >= 0) ||
    !Number.isSafeInteger(timeoutMs) || timeoutMs < 1 || timeoutMs > 2147483647) {
    throw new RangeError('Invalid request budget')
  }
  const ready = new Map<string, T>()
  const active = new Map<string, { controller: AbortController, task: Promise<T>, readers: number, source?: string }>()
  let retained = 0
  let disposed = false
  function forget(key) {
    retained -= size(ready.get(key))
    ready.delete(key)
  }
  async function read(key, start, signal?, source?, retry = true): Promise<T> {
    throwIfAborted(signal)
    if (disposed) throw new DOMException('Cache disposed', 'AbortError')
    if (ready.has(key)) {
      const value = ready.get(key)
      if (!expired(value)) {
        ready.delete(key)
        ready.set(key, value)
        return value
      }
      forget(key)
    }
    let entry = active.get(key)
    if (!entry) {
      if (active.size >= maxEntries) throw new RangeError('Concurrent request limit reached')
      const controller = new AbortController()
      const request = controller.signal
      let timedOut = false
      const timer = setTimeout(() => { timedOut = true; controller.abort() }, timeoutMs)
      const task = waitWithSignal(Promise.resolve().then(() => {
        throwIfAborted(request)
        return start(request)
      }), request).then(value => {
        throwIfAborted(request)
        const bytes = size(value)
        if (!Number.isSafeInteger(bytes) || bytes < 0) throw new RangeError('Invalid entry size')
        if (bytes <= maxBytes) {
          while (ready.size && (ready.size >= maxEntries || retained + bytes > maxBytes)) {
            forget(ready.keys().next().value)
          }
          ready.set(key, value)
          retained += bytes
        }
        return value
      }, error => {
        if (timedOut) throw new DOMException('Request timed out', 'TimeoutError')
        throw error
      }).finally(() => {
        clearTimeout(timer)
        if (active.get(key) === entry) active.delete(key)
      })
      entry = { controller, task, source, readers: 0 }
      active.set(key, entry)
    }
    entry.readers++
    try {
      return await waitWithSignal(entry.task, signal)
    } catch (error) {
      if (retry && source && entry.source !== source && !signal?.aborted && !disposed) {
        return read(key, start, signal, source, false)
      }
      throw error
    } finally {
      if (--entry.readers === 0 && active.get(key) === entry) {
        active.delete(key)
        entry.controller.abort()
      }
    }
  }
  return {
    read,
    dispose() {
      disposed = true
      for (const entry of active.values()) entry.controller.abort()
      active.clear()
      ready.clear()
      retained = 0
    },
  }
}

export const maxAssetSize = 64 * 1024 * 1024
export function sha384Digest(value) {
  return typeof value === 'string' && /^sha384-[A-Za-z0-9+/]{64}$/u.test(value)
}

export class ResourceError extends Error {
  constructor(readonly code: string, message: string) { super(message) }
}

export async function verifyIntegrity(bytes, integrity) {
  if (!sha384Digest(integrity) || !globalThis.crypto?.subtle) {
    throw new ResourceError('ASSET_INTEGRITY', 'SHA-384 and Web Crypto are required')
  }
  const digest = new Uint8Array(await globalThis.crypto.subtle.digest('SHA-384', bytes))
  if ('sha384-' + btoa(String.fromCharCode(...digest)) !== integrity) {
    throw new ResourceError('ASSET_INTEGRITY', 'SHA-384 integrity verification failed')
  }
}

export async function readBounded(response, maximum, expected?) {
  const invalid = () => new ResourceError('ASSET_SIZE', 'Unexpected resource length')
  const raw = response.headers.get('content-length')
  const encoding = response.headers.get('content-encoding')?.toLowerCase()
  if (raw !== null && (!/^\d+$/u.test(raw) || Number(raw) > maximum ||
      ((!encoding || encoding === 'identity') && expected !== undefined && Number(raw) !== expected))) throw invalid()
  const chunks = []
  let total = 0
  if (response.body !== null) {
    const reader = response.body.getReader()
    try {
      while (true) {
        const { value, done } = await reader.read()
        if (done) break
        total += value.byteLength
        if (total > maximum || total > expected) throw invalid()
        chunks.push(value)
      }
    } catch (error) {
      void reader.cancel().catch(() => {})
      throw error
    } finally { reader.releaseLock() }
  }
  if (expected !== undefined && total !== expected) throw invalid()
  const data = new Uint8Array(total)
  let offset = 0
  for (const chunk of chunks) {
    data.set(chunk, offset)
    offset += chunk.byteLength
  }
  return data
}

export function resourceIdentity(asset) {
  const { integrity, size, kind, mime } = asset
  if (!sha384Digest(integrity) || !Number.isSafeInteger(size) || size < 0 || size > maxAssetSize ||
    !(kind === 'css' && mime === 'text/css' || kind === 'javascript' &&
      ['text/javascript', 'application/javascript'].includes(mime))) {
    throw new ResourceError('INVALID_RESOURCE', 'Invalid resource descriptor')
  }
  return JSON.stringify([integrity, size, kind, mime])
}

// A structural lookalike could skip integrity checks. Keep the brand private.
const centers = new WeakSet()
export function isDependencyCenter(value) { return centers.has(value) }

// The caller owns URL approval. Only verified bytes cross the cache boundary.
export function createDependencyCenter({ fetch = globalThis.fetch.bind(globalThis),
  maxBytes = 32 * 1024 * 1024, maxEntries = 512, persistent = false } = {}) {
  if (!Number.isSafeInteger(maxBytes) || maxBytes < 0 || !Number.isSafeInteger(maxEntries) || maxEntries < 1) {
    throw new RangeError('Invalid cache budget')
  }
  // Promote a verified resource in place. Keeping both representations would
  // double retention without charging the second copy to the LRU.
  type Stored = { data: Uint8Array<ArrayBuffer> | Blob; size: number; mime: string }
  const cache = createRequestCache<Stored>({ maxEntries, maxBytes, size: item => item.size })
  async function read(input, signal?) {
    const { url, integrity, size, kind, mime } = input
    const key = resourceIdentity({ integrity, size, kind, mime })
    return cache.read(key, async request => {
      async function transfer(mode?: 'force-cache' | 'reload') {
        const response = await fetch(url, { credentials: 'omit', redirect: 'error', mode: 'cors',
          referrerPolicy: 'no-referrer', signal: request, ...(mode ? { cache: mode } : {}) })
        try {
          if (!response.ok) throw new ResourceError('NETWORK', 'Resource unavailable')
          const actual = response.headers.get('content-type')?.split(';')[0].trim().toLowerCase()
          if (kind === 'css' ? actual !== 'text/css' : !['text/javascript', 'application/javascript'].includes(actual)) {
            throw new ResourceError('ASSET_MIME', 'Unexpected resource type')
          }
          const bytes = await readBounded(response, maxAssetSize, size)
          await verifyIntegrity(bytes, integrity)
          return { data: bytes, size, mime }
        } catch (error) {
          void response.body?.cancel().catch(() => {})
          throw error
        }
      }
      if (!persistent) return transfer()
      try {
        return await transfer('force-cache')
      } catch (error) {
        // A stale response may have been cached under the same URL. Never
        // serve it, and never retry aborts or connectivity failures.
        if (!(error instanceof ResourceError) || !error.code.startsWith('ASSET_')) throw error
        throwIfAborted(request)
        return transfer('reload')
      }
    }, signal, url)
  }
  const center = Object.freeze({
    async load(asset, signal?) {
      const { data } = await read(asset, signal)
      if (data instanceof Uint8Array) return data.slice()
      return new Uint8Array(await waitWithSignal(data.arrayBuffer(), signal))
    },
    async loadBlob(asset, signal?) {
      const item = await read(asset, signal)
      if (item.data instanceof Uint8Array) item.data = new Blob([item.data], { type: item.mime })
      return item.data
    },
    async preload(asset, signal?) { await read(asset, signal) },
    dispose: cache.dispose,
  })
  centers.add(center)
  return center
}
