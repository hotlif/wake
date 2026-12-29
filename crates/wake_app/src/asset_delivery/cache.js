// A single active worker owns this scope. Keep the byte count on the stored
// Request, never on the network request or the response seen by the application.
const sizeHeader = "x-wake-decoded-bytes";
const highWater = Math.floor(MAX_CACHE_BYTES * 0.96);
const lowWater = Math.floor(MAX_CACHE_BYTES * 0.88);
const maxEntries = 4096;
const protectedFraction = 0.75;
const policyName = cacheName + ":policy";
const policyKey = scope + "assets/.wake-cache/recency-v1";

// These tags are eviction hints only. Never use them to look up resource bytes.
// Ambiguous tags are ignored on restore. Keys include the exact content version.
function policyTag(url) {
  let tag = 2166136261;
  for (let i = scope.length; i < url.length; i++)
    tag = Math.imul(tag ^ url.charCodeAt(i), 16777619);
  return tag >>> 0;
}
let opening;
let writes = Promise.resolve();
let queuedBytes = 0;

// Bound the responses retained behind a slow disk. An idle writer can still
// admit one large asset. Skipping a commit never delays a verified response.
function enqueue(cache, url, response, size, task) {
  if (queuedBytes && queuedBytes + size > 16 * 1024 * 1024) return;
  const copy = response.clone();
  queuedBytes += size;
  writes = writes.then(() => cache.put(url, copy, size))
    .then(promoted => { if (promoted) task.history = cache.checkpoint(); })
    .catch(() => {}) // A quota or I/O error must not poison subsequent commits.
    .finally(() => { queuedBytes -= size; });
  return writes;
}

function cacheable(response) {
  return !/no-store|private|no-cache/i.test(response.headers.get("Cache-Control") || "") &&
    /^(accept-encoding)?$/i.test(response.headers.get("Vary") || "");
}

function storedKey(url, size) {
  return new Request(url, {headers: {[sizeHeader]: String(size)}});
}

class AssetCache {
  constructor(cache) {
    this.cache = cache;
    this.cold = new Map();
    this.hot = new Map();
    this.bytes = this.hotBytes = 0;
    this.ghosts = new Set();
    this.tags = new Map();
    this.warmed = new Map();
    this.tableBytes = 0;
    this.tableCount = 0;
    this.saving = Promise.resolve();
  }

  // Batch a burst of hits into one atomic replacement. A hit arriving during
  // a write starts a new batch, ordered after the previous replacement.
  checkpoint() {
    if (!this.batch) {
      this.batch = new Promise(resolve => setTimeout(resolve, 40)).then(() => {
        this.batch = null;
        this.saving = this.saving.then(async () => {
          const order = new Uint32Array(1 + this.cold.size + this.hot.size);
          order[0] = this.hot.size;
          let i = 1;
          for (const queue of [this.hot, this.cold]) {
            for (const url of queue.keys()) order[i++] = this.tags.get(url);
          }
          const store = await caches.open(policyName);
          await store.put(policyKey, new Response(order));
        }).catch(() => {}); // Losing recency must not disable the asset cache.
        return this.saving;
      });
    }
    return this.batch;
  }

  async readOrder() {
    const store = await caches.open(policyName);
    const record = await store.match(policyKey);
    if (!record) return;
    const data = await record.arrayBuffer();
    if (data.byteLength > 4 * (1 + maxEntries) || data.byteLength % 4) return;
    const order = new Uint32Array(data);
    if (order.length && order[0] < order.length) return order;
  }

  restoreOrder(order) {
    if (!order) return;
    const urls = new Map();
    for (const [url, tag] of this.tags) urls.set(tag, urls.has(tag) ? null : url);
    const cold = new Map();
    for (let i = 1; i < order.length; i++) {
      const url = urls.get(order[i]);
      if (!url || !this.cold.has(url)) continue;
      const size = this.cold.get(url);
      this.cold.delete(url);
      if (i <= order[0]) {
        this.hot.set(url, size);
        this.hotBytes += size;
        this.trackTable(url, size, 1);
      } else cold.set(url, size);
    }
    // New entries since the checkpoint are the most recent cold entries.
    for (const [url, size] of this.cold) cold.set(url, size);
    this.cold = cold;
    this.balance();
  }

  async restore() {
    const order = this.readOrder().catch(() => null);
    for (const key of await this.cache.keys()) {
      const count = key.headers.get(sizeHeader);
      let size = Number(count);
      if (count === null || !Number.isSafeInteger(size) || size < 0) {
        // Upgrade pre-budget V8.4 entries once. Content-Length may be compressed.
        const response = await this.cache.match(key);
        if (!response) continue;
        if (!cacheable(response)) {
          await this.cache.delete(key);
          continue;
        }
        size = (await response.clone().arrayBuffer()).byteLength;
        if (size > MAX_CACHE_BYTES) {
          await this.cache.delete(key);
          continue;
        }
        await this.cache.put(storedKey(key.url, size), response);
      }
      if (size > MAX_CACHE_BYTES) {
        await this.cache.delete(key);
        continue;
      }
      this.tags.set(key.url, policyTag(key.url));
      this.cold.set(key.url, size);
      this.bytes += size;
    }
    this.restoreOrder(await order);

    if (this.bytes > MAX_CACHE_BYTES || this.cold.size + this.hot.size > maxEntries)
      await this.trim(lowWater, maxEntries);
    return this;
  }

  trackTable(url, bytes, delta) {
    if (!url.includes("/m.bin?")) return;
    this.tableBytes += delta * bytes;
    this.tableCount += delta;
  }

  // Read only exact, previously protected versions. The idle pass never fetches
  // from the network, promotes an entry or records a demand hit.
  async warmTables() {
    if (this.warmed.size) return;
    let budget = 16384;
    const recent = Array.from(this.hot.keys()).reverse();
    for (const url of recent) {
      const size = this.hot.get(url);
      if (!url.includes("/m.bin?") || size > budget) continue;
      budget -= size;
      this.warmed.set(url, this.cache.match(url).catch(() => null));
      if (this.warmed.size === 2) break;
    }
    await Promise.all(this.warmed.values());
  }

  forget(url) {
    const size = this.hot.get(url) ?? this.cold.get(url) ?? 0;
    if (this.hot.delete(url)) {
      this.hotBytes -= size;
      this.trackTable(url, size, -1);
    }
    this.cold.delete(url);
    this.bytes -= size;
    return size;
  }

  async match(url) {
    const warmed = this.warmed.get(url);
    this.warmed.delete(url);
    const response = (warmed && await warmed) || await this.cache.match(url);
    if (!response || !(this.cold.has(url) || this.hot.has(url))) return response;
    const size = this.forget(url);
    this.promote(url, size);
    this.bytes += size;
    return response;
  }

  promote(url, size) {
    if (size > MAX_CACHE_BYTES * protectedFraction) {
      this.cold.set(url, size);
      return;
    }
    this.hot.set(url, size);
    this.hotBytes += size;
    this.trackTable(url, size, 1);
    this.balance();
  }

  balance() {
    // Repeated hits earn protection, but old hot entries must be able to age out.
    while (this.hotBytes > MAX_CACHE_BYTES * protectedFraction || this.hot.size > maxEntries * protectedFraction) {
      const [oldest, bytes] = this.hot.entries().next().value;
      this.hot.delete(oldest);
      this.hotBytes -= bytes;
      this.trackTable(oldest, bytes, -1);
      this.cold.set(oldest, bytes);
    }
  }

  async trim(target, entries) {
    while (this.bytes > target || this.cold.size + this.hot.size > entries) {
      const url = (this.cold.size ? this.cold : this.hot).keys().next().value;
      if (!url) break;
      await this.cache.delete(url);
      this.forget(url);
      this.warmed.delete(url);
      this.remember(this.tags.get(url));
      this.tags.delete(url);
    }
  }

  // Keep a bounded ghost queue. A quick refault signals a working set change.
  remember(tag) {
    this.ghosts.add(tag);
    if (this.ghosts.size > 512) this.ghosts.delete(this.ghosts.values().next().value);
  }

  async put(url, response, size) {
    const tag = policyTag(url);
    const returning = this.ghosts.delete(tag);
    // A one-off large import must demonstrate reuse before displacing hot data.
    if (!returning && size > MAX_CACHE_BYTES / 2 && this.hotBytes > MAX_CACHE_BYTES - size) {
      this.remember(tag);
      return;
    }
    // Only commits are serialized. Network transfers and cache hits stay parallel.
    const remaining = MAX_CACHE_BYTES - size;
    if (this.bytes > highWater - size) {
      // Do not evict hot items just to create speculative headroom.
      const target = Math.min(remaining, Math.max(this.hotBytes, lowWater - size));
      await this.trim(target, maxEntries - 1);
    }
    if (this.cold.size + this.hot.size >= maxEntries)
      await this.trim(remaining, maxEntries - 1);
    if (this.bytes > remaining) return;
    const key = storedKey(url, size);
    try {
      await this.cache.put(key, response.clone());
    } catch (error) {
      if (error.name !== "QuotaExceededError" || !this.bytes) throw error;
      await this.trim(Math.max(0, this.bytes - Math.max(size, Math.ceil(this.bytes / 4))), maxEntries);
      await this.cache.put(key, response);
    }
    this.forget(url);
    this.tags.set(url, tag);
    // Bound first-touch promotion so a scan cannot crowd out popular JS/CSS.
    const priority = url.includes("/m.bin?") && this.tableCount < 128 &&
      this.tableBytes + size <= MAX_CACHE_BYTES / 8;
    if (returning || priority) this.promote(url, size);
    else this.cold.set(url, size);
    this.bytes += size;
    return returning || priority;
  }
}

function openAssets() {
  if (!MAX_CACHE_BYTES) return null;
  if (!opening) opening = caches.open(cacheName)
    .then(cache => new AssetCache(cache).restore())
    .catch(() => { opening = null; return null; });
  return opening;
}

self.addEventListener("activate", event => {
  event.waitUntil(MAX_CACHE_BYTES ? openAssets() : Promise.allSettled([caches.delete(cacheName), caches.delete(policyName)]));
});
