import assert from 'node:assert/strict'
import { createHash } from 'node:crypto'
import { readFileSync } from 'node:fs'
import test from 'node:test'
import { runInNewContext } from 'node:vm'

const source = ['worker', 'cache', 'public'].map(name =>
  readFileSync(new URL('../src/asset_delivery/' + name + '.js', import.meta.url), 'utf8')
).join('\n')
const scope = 'https://wake.test/app/'
const name = 'wake-v84:' + scope

function browser() {
  const entries = new Map()
  const sizes = []
  let downloads = 0
  const cache = {
    keys: async () => [...entries.values()].map(item => item.key),
    match: async key => entries.get(key.url ?? key)?.response.clone(),
    delete: async key => entries.delete(key.url ?? key),
    async put(key, response) {
      entries.set(key.url, { key, response })
      sizes.push([...entries.values()].reduce((n, item) =>
        n + Number(item.key.headers.get('x-wake-decoded-bytes')), 0))
    },
  }
  const history = new Map()
  const meta = {
    async match(key) { return history.get(key)?.clone() },
    async put(key, response) { history.set(key, response) },
  }
  const caches = {
    async open(key) {
      if (key === name + ':policy') return meta
      assert.equal(key, name)
      return cache
    },
    async delete(key) {
      if (key === name + ':policy') return history.clear()
      assert.equal(key, name)
      entries.clear()
    },
  }
  async function start(limit, assets) {
    const handlers = {}
    const self = { registration: {scope}, addEventListener(type, fn) {
      const prior = handlers[type]
      handlers[type] = prior ? event => { prior(event); fn(event) } : fn
    } }
    runInNewContext(source, {
      TextEncoder, publicFilter: assets ? 'ff' : '00',
      publicRoutes: assets ? [['f'.repeat(32), assets.digest]] : [],
      self, caches, setTimeout, Request, Response, crypto, MAX_CACHE_BYTES: limit,
      async fetch(request) {
        if (assets) return assets.fetch(request)
        downloads++
        return new Response(request.body, { headers: request.headers })
      },
    })
    let done
    handlers.activate({ waitUntil(p) { done = p } })
    await done
    function send(request) {
      let ready, stored
      handlers.fetch({ request, respondWith(p) { ready = p }, waitUntil(p) { stored = p } })
      return { ready, stored }
    }
    const get = (id, length = 10, control = 'public') => {
      const body = 'x'.repeat(length)
      const hash = createHash('sha256').update(body).digest('hex').slice(0, 32)
      const url = scope + 'assets/startup/' + id + '.js?wake=' + hash
      const request = { url, body, headers: new Headers({'Cache-Control': control}),
        destination: 'script', method: 'GET', mode: 'cors', credentials: 'same-origin' }
      return send(request)
    }
    get.send = send
    get.table = (id, revision = 0) => {
      const body = new Uint8Array(64)
      const view = new DataView(body.buffer)
      view.setUint32(16, 0x574b4d33)
      view.setUint32(20, id * 2, true)
      body[63] = revision
      body.set(createHash('sha256').update(body.subarray(16)).digest().subarray(0, 16))
      const hash = Buffer.from(body.subarray(0, 16)).toString('hex')
      return send({ url: scope + 'assets/chunks/01/0' + id.toString(16) + '/m.bin?shard=' + hash,
        method: 'GET', headers: new Headers(), destination: '', body })
    }
    get.message = async data => {
      let value, pending
      handlers.message({ data, source: {url: scope}, ports: [{postMessage(v) { value = v }}],
        waitUntil(p) { pending = p } })
      await pending
      return value
    }
    return get
  }
  return { start, entries, cache, sizes, history, meta, downloads: () => downloads }
}

test('concurrent commits obey byte watermarks and protect repeated hits', async () => {
  const b = browser()
  const get = await b.start(100)
  await get('hot').stored
  await get('hot').stored
  await Promise.all(Array.from({length: 9}, (_, i) => get(i).stored))
  assert.equal(Math.max(...b.sizes), 90)
  assert.equal(b.sizes.at(-1), 80)
  await get('hot').stored
  assert.equal(b.downloads(), 10)
  await get('oversize', 101).stored
  assert.equal(b.entries.size, 8)
})

test('worker restart, lower budget and disabling reuse only this scope', async () => {
  const b = browser()
  const get = await b.start(100)
  await get('a', 32).stored
  await get('b', 15).stored
  const restart = await b.start(100)
  await restart('a', 32).stored
  assert.equal(b.downloads(), 2)
  await b.start(30)
  assert.equal(b.entries.size, 1)
  const off = await b.start(0)
  await off('c').stored
  assert.equal(b.entries.size, 0)
})

test('delivery and duplicate reads do not wait on storage', async () => {
  const b = browser()
  const get = await b.start(100)
  const put = b.cache.put
  let release
  const blocked = new Promise(resolve => { release = resolve })
  b.cache.put = async (...args) => { await blocked; await put(...args) }
  const first = get('a')
  assert.equal(await (await first.ready).text(), 'xxxxxxxxxx')
  assert.equal((await get('a').ready).status, 200)
  assert.equal(b.downloads(), 1)
  release()
  await first.stored
  assert.equal(b.entries.size, 1)
})

test('storage pressure retries once, private and revalidation responses stay out', async () => {
  const b = browser()
  const get = await b.start(100)
  for (const policy of ['no-store', 'private', 'no-cache']) await get(policy, 4, policy).stored
  assert.equal(b.entries.size, 0)
  await get('a').stored
  let attempts = 0
  b.cache.put = async () => { attempts++; throw new DOMException('full', 'QuotaExceededError') }
  const result = get('b')
  await result.stored
  assert.equal(attempts, 2)
  assert.equal((await result.ready).status, 200)
})

test('legacy entries migrate once using decoded size and ignore compressed length', async () => {
  const b = browser()
  const url = scope + 'assets/startup/legacy.js'
  await b.cache.put(new Request(url), new Response('0123456789', {
    headers: { 'Content-Length': '3', 'Content-Encoding': 'gzip' },
  }))
  await b.start(12)
  assert.equal(b.sizes.at(-1), 10)
  const count = b.sizes.length
  await b.start(12)
  assert.equal(b.sizes.length, count)
  await b.start(9)
  assert.equal(b.entries.size, 0)
})

test('older protected entries yield to recent hits under byte pressure', async () => {
  const b = browser()
  const get = await b.start(100)
  for (const id of ['old', 'recent']) {
    await get(id, 40).stored
    await get(id, 40).stored
  }
  await get('new', 20).stored
  await get('recent', 40).stored
  assert.equal(b.downloads(), 3)
  await get('old', 40).stored
  assert.equal(b.downloads(), 4)
  assert.ok(b.sizes.every(n => n <= 100))
})

test('restart retains hot entries before the first eviction, including budget reduction', async () => {
  const b = browser()
  const get = await b.start(200)
  await get('hot').stored
  for (let i = 0; i < 12; i++) await get(i).stored
  await get('hot').stored
  const again = await b.start(100)
  await again('hot').stored
  assert.equal(b.downloads(), 13)
  assert.equal(b.history.size, 1)
  await b.start(0)
  assert.equal(b.history.size, 0)
})

test('a burst writes one bounded checkpoint, corrupt or unavailable policy storage fails open', async () => {
  const b = browser()
  const get = await b.start(100)
  for (const key of ['a', 'b', 'c']) await get(key).stored
  let writes = 0
  const put = b.meta.put
  b.meta.put = async (key, value) => { writes++; await put(key, value) }
  await Promise.all(['a', 'b', 'c'].map(key => get(key).stored))
  assert.equal(writes, 1)
  const [key, value] = b.history.entries().next().value
  assert.ok((await value.arrayBuffer()).byteLength <= 16)
  b.history.set(key, new Response('bad'))
  const again = await b.start(100)
  b.meta.put = async () => { throw new Error('denied') }
  await again('a').stored
  b.meta.match = b.meta.put
  const restart = await b.start(100)
  await restart('b').stored
  assert.equal(b.downloads(), 3)
})

test('a one-off large download cannot evict the entire working set', async () => {
  const b = browser()
  const get = await b.start(100)
  await get('hot', 35).stored
  await get('hot', 35).stored
  await get('large', 80).stored
  await get('hot', 35).stored
  assert.equal(b.downloads(), 2)
  await get('large', 80).stored
  await get('large', 80).stored
  assert.equal(b.downloads(), 3)
})

test('a quick refault gets protection and retains its place across restart', async () => {
  const b = browser()
  const get = await b.start(100)
  for (let i = 0; i < 10; i++) await get(i).stored
  await get(0).stored
  const resume = await b.start(100)
  for (let i = 10; i < 20; i++) await resume(i).stored
  const prior = b.downloads()
  await resume(0).stored
  assert.equal(b.downloads(), prior)
})

test('a changed version cannot inherit the former version’s protected slot', async () => {
  const b = browser()
  const get = await b.start(100)
  await get('app', 10).stored
  await get('app', 10).stored
  const resume = await b.start(100)
  await resume('app', 11).stored
  for (let i = 0; i < 9; i++) await resume(i).stored
  const prior = b.downloads()
  await resume('app', 10).stored
  assert.equal(b.downloads(), prior)
  await resume('app', 11).stored
  assert.equal(b.downloads(), prior + 1)
})

test('shard tables survive scans, coalesce loads and warm only previous exact versions', async () => {
  const b = browser()
  const get = await b.start(2048)
  const one = get.table(1)
  const two = get.table(1)
  await Promise.all([one.stored, two.stored])
  assert.equal(b.downloads(), 1)
  assert.equal((await get.message('wake:table-stats')).joined, 1)
  await get.table(2).stored
  await get.table(3).stored
  for (let i = 0; i < 40; i++) await get(i, 100).stored
  const restart = await b.start(2048)
  const before = b.downloads()
  await restart.message('wake:warm-tables')
  assert.equal(b.downloads(), before)
  await restart.table(1).stored
  await restart.table(2).stored
  await restart.table(3).stored
  assert.equal(b.downloads(), before)
  await restart.table(1, 1).stored
  assert.equal(b.downloads(), before + 1)
  const stats = await restart.message('wake:table-stats')
  assert.deepEqual({...stats}, {hits: 3, misses: 1, joined: 0, warmHits: 2})
})

test('no persistence means no table prewarming or history writes', async () => {
  const b = browser()
  const get = await b.start(0)
  await get.table(1).stored
  await get.message('wake:warm-tables')
  await get.table(1).stored
  assert.equal(b.downloads(), 2)
  assert.equal(b.entries.size + b.history.size, 0)
})

function publicAssets(files) {
  const hash = bytes => createHash('sha256').update(bytes).digest().subarray(0, 16)
  const table = Buffer.concat(Object.entries(files).map(([path, body]) => {
    const size = Buffer.alloc(8)
    size.writeBigUInt64LE(BigInt(Buffer.byteLength(body)))
    return Buffer.concat([hash(path), hash(body), size])
  }).sort(Buffer.compare))
  return {
    digest: hash(table).toString('hex'),
    requests: [],
    fetch(request) {
      if (typeof request === 'string') {
        assert.equal(request, scope + 'assets/chunks/public/' + this.digest + '.bin')
        return new Response(table)
      }
      const path = decodeURIComponent(request.url.slice(scope.length))
      this.requests.push(path)
      return new Response(files[path], {headers: {'Cache-Control': this.control ?? 'public'}})
    },
  }
}

async function readPublic(get, path) {
  const { ready, stored } = get.send(new Request(scope + path))
  const text = await (await ready).text()
  await stored
  return text
}

test('public URLs reuse only unchanged bytes across worker upgrades', async () => {
  const b = browser()
  const logo = 'assets/public/图 标.svg'
  const files = {[logo]: 'first', 'assets/list.json': '[]'}
  const v1 = publicAssets(files)
  const get = await b.start(256, v1)
  for (const path in files) {
    assert.equal(await readPublic(get, path), files[path])
    assert.equal(await readPublic(get, path), files[path])
  }
  assert.deepEqual(v1.requests, Object.keys(files))
  const v2 = publicAssets({...files, [logo]: 'other'})
  const next = await b.start(256, v2)
  assert.equal(await readPublic(next, logo), 'other')
  assert.equal(await readPublic(next, 'assets/list.json'), '[]')
  assert.deepEqual(v2.requests, [logo])
  assert.ok(Math.max(...b.sizes) <= 256)
  await b.start(0)
  assert.equal(b.entries.size, 0)
})

test('public cache bypasses special requests and rejects private or mismatched bytes', async () => {
  const b = browser()
  const path = 'assets/public/file.js'
  const files = {[path]: 'new'}
  const assets = publicAssets(files)
  const get = await b.start(256, assets)
  for (const opts of [{headers: {Range: 'bytes=0-1'}}, {headers: {Authorization: 'test'}},
    {cache: 'no-store'}, {method: 'POST'}]) {
    assert.equal(get.send(new Request(scope + path, opts)).ready, undefined)
  }
  assert.equal(get.send(new Request(scope + path + '?x')).ready, undefined)
  files[path] = 'old'
  assert.equal(await readPublic(get, path), 'old')
  files[path] = 'new'
  assets.control = 'private'
  assert.equal(await readPublic(get, path), 'new')
  assets.control = 'public'
  assert.equal(await readPublic(get, path), 'new')
  assert.equal(await readPublic(get, path), 'new')
  assert.equal(assets.requests.length, 3)
})

test('a broken public index falls back to the original URL without storing unverified bytes', async () => {
  const b = browser()
  const path = 'assets/public/a.png'
  const assets = publicAssets({[path]: 'image'})
  assets.digest = '0'.repeat(32)
  const get = await b.start(256, assets)
  assert.equal(await readPublic(get, path), 'image')
  assert.deepEqual(assets.requests, [path])
  assert.equal(b.entries.size, 0)
})

test('a slow public index write does not delay the response', {timeout: 3000}, async () => {
  const b = browser()
  const path = 'assets/public/a.png'
  const get = await b.start(256, publicAssets({[path]: 'image'}))
  const put = b.cache.put
  let release
  const blocked = new Promise(resolve => { release = resolve })
  b.cache.put = async (...args) => { await blocked; await put(...args) }
  const request = get.send(new Request(scope + path))
  try {
    assert.equal(await (await request.ready).text(), 'image')
  } finally {
    release()
  }
  await request.stored
  assert.equal(b.entries.size, 2)
})
