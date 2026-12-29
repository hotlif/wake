// WKM3. Only public, versioned GETs owned by this application participate.
const scope = self.registration.scope;
const cacheName = "wake-v84:" + scope;
const pending = new Map();
const asset = /^assets\/(?:startup\/[^/?#]+|chunks\/0[12]\/0[a-f0-9]+\/[a-f0-9]{16}\/[^/?#]+)\.(?:js|css)\?wake=([a-f0-9]{32})$/;
const table = /^assets\/chunks\/0([12])\/0([a-f0-9]+)\/m\.bin\?(shard|release)=([a-f0-9]{32})$/;

const tableStats = {hits:0, misses:0, joined:0, warmHits:0};
self.addEventListener("message", event => {
  if (!event.source?.url?.startsWith(scope)) return;
  if (event.data === "wake:table-stats") event.ports[0]?.postMessage({...tableStats});
  if (event.data === "wake:warm-tables" && MAX_CACHE_BYTES)
    event.waitUntil(openAssets().then(cache => cache?.warmTables()).catch(() => {}));
});

function hex(bytes) {
  return Array.from(bytes, b => b.toString(16).padStart(2,"0")).join("");
}
async function download(request, version, metadata, task) {
  const cache = await openAssets();
  const path = request.url.slice(scope.length);
  const key = !metadata && path.startsWith("assets/chunks/")
    ? scope + "assets/.wake-cache/" + path.split("/").slice(-2).join("/") : request.url;
  const warmed = metadata && cache?.warmed.has(key);
  const cached = cache && await cache.match(key).catch(() => null);
  if (metadata) {
    if (cached) tableStats.hits++; else tableStats.misses++;
    if (warmed && cached) tableStats.warmHits++;
  }
  if (cached) {
    task.history = cache.checkpoint();
    return cached.url === request.url ? cached : new Response(cached.body, {headers:cached.headers});
  }
  const response = await fetch(request, {cache:"no-store"});
  if (!response.ok) return response;
  if (response.status !== 200 || response.redirected) return Response.error();
  const bytes = new Uint8Array(await response.clone().arrayBuffer());
  if (metadata && (bytes.length > 16384 || bytes.length < 48 ||
      new DataView(bytes.buffer).getUint32(16) !== 0x574b4d33 ||
      new DataView(bytes.buffer).getUint32(20,true) !== parseInt(metadata[2],16)*2+Number(metadata[1])-1 ||
      (metadata[3] === "shard" ? hex(bytes.subarray(0,16)) :
      hex(bytes.subarray(32,48))) !== version)) return Response.error();
  const digest = await crypto.subtle.digest("SHA-256",metadata ? bytes.subarray(16) : bytes);
  if (hex(new Uint8Array(digest,0,16)) !== (metadata ? hex(bytes.subarray(0,16)) : version))
    return Response.error();
  if (cache && bytes.length <= MAX_CACHE_BYTES && cacheable(response)) {
    task.stored = enqueue(cache, key, response, bytes.length, task);
  }
  return response;
}
self.addEventListener("fetch", event => {
  const request = event.request;
  if (!request.url.startsWith(scope) || request.method !== "GET" ||
      request.headers.has("Range") || request.headers.has("Authorization")) return;
  const path = request.url.slice(scope.length);
  if (!path.startsWith("assets/")) return;
  const metadata = table.exec(path);
  const match = metadata || asset.exec(path);
  if (!match) return;
  const destination = metadata ? "" : path.endsWith(".css?wake=" + match[1]) ? "style" : "script";
  if (request.destination !== destination) return;
  const key = request.url + " " + request.mode + " " + request.credentials;
  let task = pending.get(key);
  if (task && metadata) tableStats.joined++;
  if (!task) {
    task = {};
    pending.set(key, task);
    task.ready = download(request, metadata ? metadata[4] : match[1], metadata, task);
    // Keep deduplicating until the asynchronous cache commit finishes.
    const commit = task.ready.then(() => task.stored, () => {}).finally(() => pending.delete(key));
    task.done = commit.then(() => task.history);
  }
  event.waitUntil(task.done);
  event.respondWith(task.ready.then(response => response.clone()));
});
