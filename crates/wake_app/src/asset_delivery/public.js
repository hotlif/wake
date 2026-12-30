// Public URLs stay fixed. Only the internal cache key carries the content version.
const publicTables = new Map();
const publicEncoder = new TextEncoder();

async function publicHash(bytes) {
  return hex(new Uint8Array(await crypto.subtle.digest("SHA-256", bytes), 0, 16));
}

// Stop verification if a server returns a larger payload than the build indexed.
async function publicBytes(response, limit) {
  if (!response.body) return new Uint8Array();
  const reader = response.clone().body.getReader();
  const chunks = [];
  let size = 0;
  for (;;) {
    const {done, value} = await reader.read();
    if (done) break;
    size += value.byteLength;
    if (size > limit) {
      reader.cancel().catch(() => {});
      return;
    }
    chunks.push(value);
  }
  const bytes = new Uint8Array(size);
  let offset = 0;
  for (const chunk of chunks) {
    bytes.set(chunk, offset);
    offset += chunk.length;
  }
  return bytes;
}

async function readPublicTable(cache, digest) {
  const url = scope + "assets/chunks/public/" + digest + ".bin";
  const cached = await cache.match(url).catch(() => null);
  const response = cached || await fetch(url, {credentials:"omit", redirect:"error", cache:"no-store"});
  if (response.status !== 200) return;
  const bytes = await publicBytes(response, 16384);
  if (!bytes || bytes.byteLength % 40 || await publicHash(bytes) !== digest) return;
  const result = {table: new DataView(bytes.buffer)};
  if (!cached && bytes.byteLength <= MAX_CACHE_BYTES && cacheable(response)) {
    const task = {};
    result.saved = Promise.resolve(enqueue(cache, url, response, bytes.byteLength, task))
      .then(() => task.history);
  }
  return result;
}

async function publicRecord(cache, path, task) {
  const id = await publicHash(publicEncoder.encode(path));
  const route = publicRoutes.find(([last]) => id <= last);
  if (!route) return;
  const digest = route[1];
  if (!publicTables.has(digest)) {
    const pending = readPublicTable(cache, digest);
    publicTables.set(digest, pending);
    const release = () => publicTables.delete(digest);
    pending.then(result => result?.saved).then(release, release);
  }
  const result = await publicTables.get(digest);
  if (!result) return;
  task.index = result.saved;
  const table = result.table;
  // Sorted 40-byte rows: path digest, content digest, decoded byte count.
  let lo = 0, hi = table.byteLength / 40;
  while (lo < hi) {
    const mid = (lo + hi) >>> 1;
    const offset = mid * 40;
    const candidate = hex(new Uint8Array(table.buffer, offset, 16));
    if (candidate === id) return {
      version: hex(new Uint8Array(table.buffer, offset + 16, 16)),
      size: Number(table.getBigUint64(offset + 32, true)),
    };
    if (candidate < id) lo = mid + 1;
    else hi = mid;
  }
}

async function storePublic(cache, key, response, record) {
  const bytes = await publicBytes(response, record.size);
  if (!bytes || bytes.byteLength !== record.size || await publicHash(bytes) !== record.version) return;
  const task = {};
  await enqueue(cache, key, response, bytes.byteLength, task);
  await task.history;
}

async function publicResponse(request, path, task) {
  const cache = await openAssets();
  const record = cache && await publicRecord(cache, path, task).catch(() => null);
  if (!record || record.size > MAX_CACHE_BYTES) return fetch(request);
  const key = request.url + "?wake-public=" + record.version;
  const hit = await cache.match(key).catch(() => null);
  if (hit) {
    task.done = cache.checkpoint();
    return hit;
  }
  // Ignore stale HTTP cache entries. Stream the network response immediately;
  // a partial deployment or a transformed response must never poison this version.
  const response = await fetch(request, {cache:"no-store"});
  if (response.status === 200 && !response.redirected && cacheable(response))
    task.done = storePublic(cache, key, response.clone(), record).catch(() => {});
  return response;
}

self.addEventListener("fetch", event => {
  const request = event.request;
  if (request.method !== "GET" || !request.url.startsWith(scope) ||
      request.mode === "navigate" || request.cache !== "default" ||
      request.headers.has("Range") || request.headers.has("Authorization")) return;
  const raw = request.url.slice(scope.length);
  if (!raw || /[?#]|%2f|%5c/i.test(raw) || raw.startsWith("assets/chunks/") ||
      raw.startsWith("assets/startup/")) return;
  let path;
  try { path = decodeURIComponent(raw); } catch { return; }
  const tag = policyTag(scope + path);
  const index = ((tag >>> 3) % (publicFilter.length / 2)) * 2;
  if (!(parseInt(publicFilter.slice(index, index + 2), 16) & (1 << (tag & 7)))) return;
  const task = {};
  const response = publicResponse(request, path, task);
  event.respondWith(response);
  event.waitUntil(response.catch(() => {}).then(() => Promise.all([task.index, task.done])));
});
