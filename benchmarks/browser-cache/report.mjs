// Read-only ADR 0094 accounting. Each inventory describes one response variant per URL.
import { createHash } from 'node:crypto'
import { readFileSync, readdirSync } from 'node:fs'
import { join, resolve } from 'node:path'
import { pathToFileURL } from 'node:url'
import { gzipSync } from 'node:zlib'

export const digest = (data) => createHash('sha256').update(data).digest('hex')
export const encode = (data) => gzipSync(data, { level: 9 })
export const jsKinds = new Set(['entry', 'mapping', 'runtime', 'js'])
const sum = (items, key) => items.reduce((n, x) => n + x[key], 0)
const check = (ok, message) => {
  if (!ok) throw new Error(message)
}
const size = (n) => Number.isSafeInteger(n) && n >= 0

export function validateInventory(files) {
  const seen = new Map()
  for (const f of files) {
    check(
      f.url &&
        f.group &&
        f.hash &&
        f.variant &&
        size(f.bytes) &&
        size(f.gzip) &&
        typeof f.reusable === 'boolean' &&
        !seen.has(f.url),
      'invalid or duplicate resource ' + f.url,
    )
    check(
      jsKinds.has(f.kind) || ['html', 'css', 'asset', 'manifest', 'map'].includes(f.kind),
      'unknown kind ' + f.kind,
    )
    for (const m of f.modules ?? []) check(m.id && m.hash && size(m.bytes), 'invalid linked module ' + f.url)
    seen.set(f.url, f)
  }
  return seen
}

// Offsets are bytes in the deployed JS, never character indices or estimates from a source map.
export function inventory(root, evidence = {}, policy = () => false) {
  root = resolve(root)
  const files = []
  for (const name of readdirSync(root, { recursive: true, withFileTypes: true })) {
    if (!name.isFile() || name.name === '.wake-output.json') continue
    const path = join(name.parentPath, name.name)
    const file = path.slice(resolve(root).length + 1).replaceAll('\\', '/')
    const body = readFileSync(path)
    const fact = evidence[file]
    const kind =
      fact?.kind ??
      (file === 'manifest.json'
        ? 'manifest'
        : file.endsWith('.html')
          ? 'html'
          : file.endsWith('.css')
            ? 'css'
            : file.endsWith('.js')
              ? 'js'
              : file.endsWith('.map')
                ? 'map'
                : 'asset')
    let end = 0
    const modules =
      fact?.modules?.map((m) => {
        check(
          size(m.start) && size(m.end) && m.start >= end && m.end >= m.start && m.end <= body.length,
          'invalid range ' + file,
        )
        end = m.end
        return { ...m, hash: digest(body.subarray(m.start, m.end)), bytes: m.end - m.start }
      }) ?? null
    const encoded = encode(body)
    files.push({
      url: '/' + file,
      group: fact?.group ?? file.replace(/\.[a-f0-9]{8,64}(?=\.)/i, ''),
      kind,
      variant: 'gzip',
      reusable: policy(file, kind),
      hash: digest(body),
      bytes: body.length,
      gzip: encoded.length,
      wireHash: digest(encoded),
      modules,
    })
  }
  files.sort((a, b) => a.url.localeCompare(b.url))
  validateInventory(files)
  return files
}

function select(files, visits) {
  const all = validateInventory(files)
  if (visits === undefined) return files
  check(Array.isArray(visits), 'a path requires both access logs')
  const selected = new Map()
  for (const { url, step } of visits) {
    check(all.has(url) && size(step), 'missing URL or step ' + url)
    if (!selected.has(url) || selected.get(url).step > step) selected.set(url, { ...all.get(url), step })
  }
  return [...selected.values()]
}

function linked(files) {
  const result = new Map()
  for (const f of files.filter((x) => jsKinds.has(x.kind))) {
    if (!Array.isArray(f.modules)) return null
    for (const m of f.modules) {
      if (result.has(m.id)) return null
      result.set(m.id, m)
    }
  }
  return result
}

function amplification(old, next, invalidatedJS) {
  const before = linked(old),
    after = linked(next)
  const na = (unavailable) => ({ changedModules: null, amplification: null, unavailable })
  if (!before || !after) return na('missing, concatenated or ambiguous linked bodies')
  const changed = []
  for (const m of after.values()) {
    if (m.hash === before.get(m.id)?.hash || m.addressOnly) continue
    if (m.unattributed) return na('unattributed physical address or cross-module optimization')
    changed.push(m)
  }
  const bytes = sum(changed, 'bytes')
  if (!bytes)
    return na([...before.keys()].some((k) => !after.has(k)) ? 'deletion only' : 'no changed body bytes')
  return { changedModules: bytes, changed, amplification: invalidatedJS / bytes, unavailable: null }
}

export function compare(a, b, path) {
  if (path) check(Array.isArray(path.old) && Array.isArray(path.next), 'a path requires both access logs')
  const routed = (files) =>
    path?.documentURL ? files.map((f) => (f.kind === 'html' ? { ...f, url: path.documentURL } : f)) : files
  const old = select(routed(a), path?.old),
    next = select(routed(b), path?.next)
  const pending = new Map(old.map((f) => [f.url, f]))
  const exact = new Set(next.map((f) => f.url))
  const rows = []
  for (const f of next) {
    const prior =
      pending.get(f.url) ?? old.find((x) => x.group === f.group && !exact.has(x.url) && pending.has(x.url))
    if (prior) pending.delete(prior.url)
    const reason = !prior
      ? 'new to scope'
      : prior.hash !== f.hash
        ? 'content changed'
        : prior.url !== f.url
          ? 'URL changed'
          : prior.variant !== f.variant
            ? 'variant changed'
            : prior.gzip !== f.gzip || prior.wireHash !== f.wireHash
              ? 'encoded bytes changed'
              : !(prior.reusable && f.reusable)
                ? 'cache policy'
                : 'identical cacheable representation'
    const status = !prior ? 'added' : reason === 'identical cacheable representation' ? 'reusable' : 'changed'
    const expected = Object.hasOwn(path?.expected ?? {}, f.url)
      ? path.expected[f.url]
      : path?.expected?.[f.group]
    const early = expected !== undefined && (expected === null || f.step < expected)
    rows.push({ ...f, status, reason, previous: prior?.url ?? null, early })
  }
  for (const f of pending.values()) rows.push({ ...f, status: 'removed', reason: 'no longer in scope' })
  const byKind = {}
  let reusable = 0,
    invalidatedJS = 0
  for (const f of rows) {
    if (f.status === 'removed') continue
    const bucket = (byKind[f.kind] ??= { gzip: 0, reusable: 0, invalidated: 0 })
    bucket.gzip += f.gzip
    if (f.status === 'reusable') {
      bucket.reusable += f.gzip
      reusable += f.gzip
    } else {
      bucket.invalidated += f.gzip
      if (jsKinds.has(f.kind)) invalidatedJS += f.bytes
    }
  }
  const gzip = sum(next, 'gzip')
  return {
    scope: path ? 'path' : 'inventory',
    rows,
    byKind,
    gzip,
    reusable,
    reuse: gzip ? reusable / gzip : null,
    invalidatedJS,
    ...amplification(old, next, invalidatedJS),
  }
}

export function classify(response, status) {
  if (response.fromServiceWorker) return 'worker'
  if (status === 304) return 'revalidated'
  if (response.fromDiskCache || response.fromPrefetchCache || response.servedFromCache) return 'local'
  if (status >= 200 && status < 300) return 'download'
  throw new Error('unattributed request')
}

// Interval scheduling yields the longest sequence of non-overlapping transfers.
export function serialDepth(intervals) {
  let depth = 0,
    end = -Infinity
  for (const [start, finish] of [...intervals].sort((a, b) => a[1] - b[1])) {
    if (start >= end) {
      depth++
      end = finish
    }
  }
  return depth
}

if (process.argv[1] && pathToFileURL(process.argv[1]).href === import.meta.url) {
  const [a, b, visits] = process.argv.slice(2)
  const read = (file) => JSON.parse(readFileSync(file, 'utf8'))
  console.log(
    JSON.stringify(compare(read(a), read(b), visits ? observation(read(visits)) : undefined), null, 2),
  )
}

// Route HTML is served from index.html without redirecting the document URL.
export function observation(input) {
  if (!input.metrics) return input
  check(input.mode === 'warm' && input.record, 'a standalone cold visit has no previous observation')
  return { ...input.record, documentURL: input.requests.find((r) => r.kind === 'html').url }
}
