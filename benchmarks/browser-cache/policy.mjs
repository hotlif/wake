// Compare work counts, not latency. Replay the actual worker policy with an
// in-memory store, a fixed navigation schedule and explicit worker restarts.
import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import { runInNewContext } from 'node:vm'

const [trace, path = 'crates/wake_app/src/asset_delivery/cache.js'] = process.argv.slice(2)
const pages = Object.values(JSON.parse(readFileSync(trace))).sort((a,b) => a[2]?.[0]?.localeCompare(b[2]?.[0] ?? '') ?? 0)
const source = readFileSync(path, 'utf8')
const scope = 'https://local.test/'
const body = {clone() { return this }}
const MiB = 1024 ** 2

async function replay(workload, limit, interval) {
  const entries = new Map()
  let snapshot, hits = 0, downloaded = 0, deletes = 0, batches = 0, peak = 0
  const store = {
    keys: () => entries.values(),
    match: url => entries.has(url),
    put: key => entries.set(key.url, key),
    delete(url) { deletes++; entries.delete(url) },
  }
  const policy = {
    match: () => snapshot,
    put(key, data) { snapshot = data },
  }
  const Policy = runInNewContext(source + '\nAssetCache', {
    MAX_CACHE_BYTES: limit, scope, cacheName: 'test', self: {addEventListener() {}},
    caches: {open: () => policy}, setTimeout: queueMicrotask,
    Request: class { constructor(url, {headers}) { this.url = url; this.headers = { get: k => headers[k] } } },
    Response: class { constructor(data) { this.arrayBuffer = () => data.buffer } },
  })
  let cache = await new Policy(store).restore()
  let touched = false
  for (const [i, [key, size]] of workload.entries()) {
    if (i && i % interval === 0) {
      if (touched) await cache.checkpoint?.()
      cache = await new Policy(store).restore()
      touched = false
    }
    const url = scope + key
    if (await cache.match(url)) {
      hits++
      touched = true
    } else {
      downloaded += size
      const prior = deletes
      if (size <= limit) await cache.put(url, body, size)
      if (prior !== deletes) batches++
      peak = Math.max(peak, deletes - prior)
      assert.ok(cache.bytes <= limit && entries.size <= 4096)
    }
  }
  return {requests: workload.length, hits, downloaded, deletes, batches, peak}
}

const docs = pages.flat()
const rotating = []
const scan = []
const mixed = []
for (let i = 0; i < 12000; i++) {
  const section = Math.floor(i / 600) % 8
  rotating.push(...pages[(section * 12 + i % 12) % pages.length])
  scan.push(...docs.slice(0, 2), ['route-' + i, docs[i % docs.length][1]])
  mixed.push(...pages[(i * 17) % pages.length])
  if (i % 50 === 0) mixed.push(['editor-' + i, 768 * 1024])
}
for (const [name, requests, budget, restart] of [
  ['docs', docs, MiB / 2, 48],
  ['switch', rotating, MiB / 2, 128],
  ['scan', scan, 16 * MiB, 512],
  ['mixed', mixed, MiB, 256],
  ['default', scan, 300 * MiB, 1024],
]) console.log(name, JSON.stringify(await replay(requests, budget, restart)))
