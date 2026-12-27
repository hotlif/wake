import assert from 'node:assert/strict'
import { createHash } from 'node:crypto'
import test from 'node:test'
import { createDependencyCenter } from '@crab-dev/dependencies/runtime'

const asset = (data, url = 'https://a.test/x') => ({
  url, size: data.length, kind: 'javascript', mime: 'text/javascript',
  integrity: 'sha384-' + createHash('sha384').update(data).digest('base64'),
})
const response = data => new Response(data, { headers: { 'content-type': 'text/javascript' } })

test('verified bytes are immutable across consumers, bounded and released on disposal', async () => {
  let calls = 0
  const center = createDependencyCenter({ maxBytes: 2, fetch: async url => {
    calls++
    return response(url.endsWith('/y') ? 'yy' : 'xx')
  } })
  const first = await center.load(asset('xx'))
  first.fill(0)
  assert.equal(new TextDecoder().decode(await center.load(asset('xx', 'https://b.test/x'))), 'xx')
  assert.equal(calls, 1)
  await center.load(asset('yy', 'https://a.test/y'))
  await center.load(asset('xx'))
  assert.equal(calls, 3)
  center.dispose()
  await assert.rejects(center.load(asset('xx')), { name: 'AbortError' })
})

test('dispose aborts outstanding fetches even if the transport ignores cancellation', async () => {
  const start = Promise.withResolvers()
  const center = createDependencyCenter({ fetch: (_, { signal }) => {
    start.resolve(signal)
    return new Promise(() => {})
  } })
  const task = center.load(asset('xx'))
  const signal = await start.promise
  center.dispose()
  assert.ok(signal.aborted)
  await assert.rejects(task, { name: 'AbortError' })
})

test('verified blobs reuse storage across mirrors, isolate mutable loads and respect eviction', async () => {
  let calls = 0
  const center = createDependencyCenter({ maxBytes: 4, fetch: async url => {
    calls++
    return response(url.endsWith('/y') ? 'yyyy' : 'xxxx')
  } })
  const first = asset('xxxx')
  const [a, b] = await Promise.all([center.loadBlob(first), center.loadBlob(asset('xxxx', 'https://b.test/x'))])
  assert.equal(a, b)
  assert.equal(a.type, 'text/javascript')
  const bytes = await center.load(first)
  bytes.fill(0)
  assert.equal(await b.text(), 'xxxx')
  assert.equal(calls, 1)
  await center.loadBlob(asset('yyyy', 'https://a.test/y'))
  assert.notEqual(await center.loadBlob(first), a)
  assert.equal(calls, 3)
  await assert.rejects(center.loadBlob(asset('zzzz')), { code: 'ASSET_INTEGRITY' })
  center.dispose()
  await assert.rejects(center.loadBlob(first), { name: 'AbortError' })
})

test('persistent mode verifies a stale browser response and reloads only once', async () => {
  const modes = []
  const center = createDependencyCenter({ persistent:true, fetch: async (_, init) => {
    modes.push(init.cache)
    return response(init.cache === 'reload' ? 'good' : 'evil')
  } })
  assert.equal(await (await center.loadBlob(asset('good'))).text(), 'good')
  assert.deepEqual(modes, ['force-cache', 'reload'])
  await assert.rejects(center.load(asset('nope')), { code: 'ASSET_INTEGRITY' })
  assert.equal(modes.length, 4)
  center.dispose()
})
