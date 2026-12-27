// See engineering/TESTING.md §3.4. Each sample has a fresh HTTP cache.
import assert from 'node:assert/strict'
import { execFileSync, spawn } from 'node:child_process'
import { createHash, X509Certificate } from 'node:crypto'
import { once } from 'node:events'
import { mkdtemp, readFile, rm, writeFile } from 'node:fs/promises'
import { createSecureServer } from 'node:http2'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { test } from 'node:test'
import { buildFederation } from '@crab-dev/wake'
import { prepareFederationDelivery, selectFederationResponse } from '@crab-dev/wake/federation/delivery'

const sources = {
  'demo.ts': `
    export async function mount(ctx: {mountRoot: HTMLElement}): Promise<unknown> {
      const {label, more} = await import('./view')
      const button = document.createElement('button')
      button.textContent = label
      ctx.mountRoot.append(button)
      return {color: getComputedStyle(button).color, more, base: import.meta.url}
    }
    export function update(): void {}
    export function unmount(): void {}
    export const unused: Array<() => Promise<unknown>> = [
      () => import('./unusedLeft'), () => import('./unusedRight'), () => import('./unusedMiddle')
    ]
  `,
  'view.ts': `
    import {left} from './left'
    import {right} from './right'
    import './view.css'
    import {middle} from './middle'
    export const label = left + middle + right
    export const more = () => import('./nested')
  `,
  'left.ts': "import './left.css'; export const left = 'L'",
  'right.ts': "import './right.css'; export const right = 'R'",
  'middle.ts': "import './middle.css'; export const middle = 'M'",
  'middle.css': 'button { color: green }',
  'left.css': 'button { color: red }',
  'right.css': 'button { color: blue }',
  'view.css': 'button { color: rgb(1, 2, 3) }',
  'unusedLeft.ts': "export {left} from './left'",
  'unusedRight.ts': "export {right} from './right'",
  'unusedMiddle.ts': "export {middle} from './middle'",
  'nested.ts': "export const value = 'nested'",
}

async function exercise() {
  const { getFederationRuntime } = await import('/federation.mjs')
  const { createTrustedContainerBridge } = await import('/federation-dom.mjs')
  const runtime = getFederationRuntime({ nonce: 'wake' })
  const lock = await (await fetch('/lock.json')).json()
  runtime.registerRemote({
    name: 'catalog', mode: 'production', manifestUrl: location.origin + '/wake-federation.json', lock, assetPreflight: 'verified-get',
  })
  const mounts = await Promise.all(Array.from({ length: 6 }, async () => {
    const bridge = await createTrustedContainerBridge(runtime, 'catalog/demo')
    const host = document.createElement('div')
    document.body.append(host)
    const instance = await bridge.mount(host)
    return {
      bridge, host, instance, ready: performance.now(), label: host.shadowRoot.querySelector('button').textContent,
      styles: [...host.shadowRoot.querySelectorAll('link')].map(link => link.integrity),
    }
  }))
  const timing = performance.getEntriesByType('resource').filter(t => t.name.startsWith(location.origin + '/federation/'))
    .map(t => [t.name.split('/').pop(), t.initiatorType, t.startTime, t.responseEnd, t.transferSize, t.nextHopProtocol])
  // Corrupt the first nested GET after the measured mount, then retry from the sibling.
  const scripts = document.scripts.length
  const failure = await mounts[0].instance.more().then(() => 'unexpected success', error => error.code)
  const installed = document.scripts.length !== scripts
  const nested = (await mounts[1].instance.more()).value
  await Promise.all(mounts.map(m => m.bridge.unmount()))
  if (mounts.some(m => m.bridge.shadowRoot !== undefined)) throw Error("Disposed bridge retained a root")
  return {
    timing, failure, installed, nested, base: mounts[0].instance.base,
    ready: Math.min(...mounts.map(m => m.ready)), allReady: Math.max(...mounts.map(m => m.ready)),
    roots: mounts.map(m => [m.label, m.instance.color, m.styles, m.host.shadowRoot.childNodes.length]),
  }
}

const digest = (algorithm, data) => createHash(algorithm).update(data).digest('base64')
const immutable = 'private, max-age=31536000, immutable'
const policies = [immutable, 'disabled', 'no-store']
const samples = Number(process.env.WAKE_FEDERATION_SAMPLES ?? 1)
assert.ok(Number.isSafeInteger(samples) && samples > 0, 'WAKE_FEDERATION_SAMPLES must be a positive integer')

test('verified GET transfers each activated body once without HTTP caching and respects CSP', {
  timeout: 60000 * samples,
}, async t => {
  const root = await mkdtemp(join(tmpdir(), 'wake-fed-'))
  t.after(() => rm(root, { recursive: true, force: true, maxRetries: 5 }))
  for (const [path, source] of Object.entries(sources)) await writeFile(join(root, path), source)
  await writeFile(join(root, 'wake.config.toml'), '')
  const { outputDir } = await buildFederation({ cwd: root, federation: {
    enabled: true, name: 'catalog',
    exposes: { './demo': { entry: 'demo.ts', mode: 'isolated', scope: 'demo', shadow: 'open' } },
  } })
  const delivery = await prepareFederationDelivery(outputDir)
  const manifest = JSON.parse(delivery.get('/wake-federation.json').identity)
  const demo = manifest.exposes['./demo']
  const assets = [manifest.remoteEntry, demo.entry, ...demo.css, ...demo.synchronousAssets, ...demo.asynchronousAssets]
  const files = new Map()
  for (const name of ['federation.mjs', 'federation-dom.mjs']) {
    files.set('/' + name, ['text/javascript', await readFile(join(import.meta.dirname, '../dist', name))])
  }
  files.set('/', ['text/html', '<!doctype html><body><script type="module" nonce="wake" src="/exercise.mjs"></script>'])
  files.set('/exercise.mjs', ['text/javascript', `
    (${exercise})().catch(e => ({error: String(e) + e.stack + e.cause?.stack}))
      .then(result => fetch('/done', {method:'POST', body: JSON.stringify(result)}))
  `])

  // Pin only this ephemeral test key, without changing the system trust store.
  execFileSync(process.env.OPENSSL ?? 'openssl', ['req', '-x509', '-newkey', 'rsa:2048', '-nodes',
    '-keyout', 'key.pem', '-out', 'cert.pem', '-days', '1', '-subj', '/CN=127.0.0.1',
    '-addext', 'subjectAltName=IP:127.0.0.1'], { cwd: root, stdio: 'pipe' })
  const cert = await readFile(join(root, 'cert.pem'))
  const pin = digest('sha256', new X509Certificate(cert).publicKey.export({ type: 'spki', format: 'der' }))
  const key = await readFile(join(root, 'key.pem'))
  const results = []
  for (let i = 0; i < samples; i++) {
    const runs = i % 2 ? policies.toReversed() : [...policies]
    if (i === 0) runs.push('self-only')
    for (const cache of runs) {
      const done = Promise.withResolvers()
      const requests = [], metadata = []
      let corrupt = true
      let available = 0
      const server = createSecureServer({ cert, key }, async (req, res) => {
        if (req.url === '/done') {
          let json = ''
          for await (const part of req) json += part
          res.end()
          return done.resolve(JSON.parse(json))
        }
        const file = delivery.get(req.url)
        if (!file && !files.has(req.url)) { res.writeHead(404); return res.end() }
        const tamper = corrupt && req.url.split('/').pop().startsWith('nested.')
        if (tamper) corrupt = false
        const response = file && selectFederationResponse(file, tamper ? 'identity' : req.headers['accept-encoding'])
        const [mime, data] = file ? [file.mime, response.body] : files.get(req.url)
        const asset = req.url.startsWith('/federation/')
        const start = performance.now()
        // 300 ms per round trip and 20 Mbps shared payload bandwidth on loopback HTTP/2.
        available = Math.max(available, start + 300) + Buffer.byteLength(data) / 2500
        const record = { file: req.url.split('/').pop(), dest: req.headers['sec-fetch-dest'], start,
          encoding: response?.headers['Content-Encoding'] }
        if (asset) requests.push(record)
        else if (req.url.endsWith('.json')) metadata.push(record)
        setTimeout(() => {
          record.end = performance.now()
          res.writeHead(200, {
            ...(response?.headers ?? { 'content-type': mime }),
            'cache-control': asset && !tamper && cache !== 'no-store' ? immutable : 'no-store',
            'content-security-policy': cache === 'self-only' ? "default-src 'self'"
              : "default-src 'self'; script-src 'nonce-wake' 'strict-dynamic'; style-src 'self' blob:",
          })
          res.end(tamper ? data.toString().replace('nested', 'broken') : data)
        }, available - start)
      })
      server.listen(0, '127.0.0.1')
      await once(server, 'listening')
      const origin = 'https://127.0.0.1:' + server.address().port
      const profile = join(root, 'profile-' + results.length)
      const browser = spawn(process.env.WAKE_SYSTEM_BROWSER_PATH, ['--headless', '--no-first-run',
        '--disable-background-networking', '--ignore-certificate-errors-spki-list=' + pin,
        '--user-data-dir=' + profile, ...(cache === 'disabled' ? ['--remote-debugging-port=0', 'about:blank'] : [origin])],
        { windowsHide: true, stdio: 'ignore' })
      browser.on('error', done.reject)
      const timer = setTimeout(() => done.reject(Error('timeout ' + JSON.stringify(requests))), 18000)
      let debuggerSocket
      try {
        if (cache === 'disabled') debuggerSocket = await navigateWithoutCache(profile, origin)
        const result = await done.promise
        assert.ifError(result.error)
        assert.equal(result.base, new URL('.', origin + '/' + manifest.remoteEntry.url).href)
        if (cache === 'self-only') {
          assert.ok(result.timing.some(t => t[1] === 'script'), 'retry blocked modules at the original URL')
          assert.ok(result.timing.some(t => t[1] === 'link'), 'retry blocked styles at the original URL')
        }
        results.push({ ...result, cache, requests, metadata })
        t.diagnostic(JSON.stringify(results.at(-1)))
      } finally {
        debuggerSocket?.close()
        clearTimeout(timer)
        server.close()
        if (browser.exitCode === null && browser.kill()) await once(browser, 'exit')
      }
    }
  }
  for (const { timing, failure, installed, nested, roots, cache, requests, metadata } of results) {
    assert.deepEqual(metadata.map(r => r.file), ['lock.json'])
    assert.equal(metadata[0].encoding, 'br')
    assert.deepEqual([failure, installed, nested], ['FED_ASSET_INTEGRITY', false, 'nested'])
    assert.equal(roots.length, 6)
    for (const root of roots.slice(1)) assert.deepEqual(root, roots[0])
    const [label, color, styles, remaining] = roots[0]
    assert.deepEqual([label, color, remaining], ['LMR', 'rgb(1, 2, 3)', 0])
    assert.deepEqual(styles.map(hash => assets.find(a => a.integrity === hash).url.split('/').pop().split('.')[0]),
      ['shared', 'shared_2', 'shared_3', 'view'])
    assert.equal(timing.filter(t => t[1] === 'fetch').length, 10)
    assert.ok(timing.every(([file]) => !/unused|nested/.test(file)))
    assert.ok(!requests.some(r => r.file.includes('unused')))
    assert.equal(requests.filter(r => r.file.startsWith('nested.') && r.dest === 'empty').length, 2)
    const first = requests.filter(r => !r.file.startsWith('nested.'))
    assert.equal(first.length, 10, cache)
    assert.ok(first.some(r => r.encoding === 'br'))
    const verified = first.filter(r => r.dest === 'empty')
    assert.equal(verified.length, 10)
    assert.equal(new Set(verified.map(r => r.file)).size, verified.length)
    for (const { file } of verified) {
      const bodies = first.filter(r => r.file === file)
      assert.equal(bodies.length, 1, cache + ': ' + file)
      assert.equal(timing.filter(t => t[0] === file && t[4] > 0 && t[5] === 'h2').length, bodies.length, file)
    }
    const graph = verified.filter(r => /^(view\.|shared[._])/.test(r.file))
    assert.equal(graph.length, 8)
    const startup = verified.filter(r => !graph.includes(r))
    for (const batch of [startup, graph]) {
      assert.ok(Math.max(...batch.map(r => r.start)) < Math.min(...batch.map(r => r.end)),
        'independent GETs must overlap: ' + batch.map(r => r.file).join(', '))
    }
  }
  for (const cache of policies) {
    for (const key of ['ready', 'allReady']) {
      const ready = results.filter(r => r.cache === cache).map(r => r[key]).sort((a, b) => a - b)
      const median = (ready[Math.floor((samples - 1) / 2)] + ready[Math.floor(samples / 2)]) / 2
      t.diagnostic(`${cache} ${key} n=${samples} median=${median.toFixed(1)}ms p95=${ready[Math.ceil(samples * .95) - 1].toFixed(1)}ms`)
    }
  }
})

async function navigateWithoutCache(profile, url) {
  for (let attempt = 0; attempt < 200; attempt++) {
    const port = await readFile(join(profile, 'DevToolsActivePort'), 'utf8').catch(() => '')
    if (port) {
      const response = await fetch('http://127.0.0.1:' + port.split('\n')[0].trim() + '/json/list')
      const tab = (await response.json()).find(item => item.type === 'page')
      if (tab) {
        const socket = new WebSocket(tab.webSocketDebuggerUrl)
        await once(socket, 'open')
        let id = 0
        async function send(method, params) {
          socket.send(JSON.stringify({ id: ++id, method, params }))
          for (;;) {
            const [event] = await once(socket, 'message')
            const message = JSON.parse(event.data)
            if (message.id !== id) continue
            assert.ifError(message.error)
            return
          }
        }
        await send('Network.enable')
        await send('Network.setCacheDisabled', { cacheDisabled: true })
        await send('Page.navigate', { url })
        return socket
      }
    }
    await new Promise(resolve => setTimeout(resolve, 25))
  }
  throw Error('No Chromium debug endpoint')
}
