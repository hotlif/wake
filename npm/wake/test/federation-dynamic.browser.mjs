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

const sources = {
  'demo.ts': `
    export async function mount(ctx: {mountRoot: HTMLElement}): Promise<unknown> {
      const {label, more} = await import('./view')
      const button = document.createElement('button')
      button.textContent = label
      ctx.mountRoot.append(button)
      return {color: getComputedStyle(button).color, more}
    }
    export function update(): void {}
    export function unmount(): void {}
    export const unused: Array<() => Promise<unknown>> = [() => import('./unusedLeft'), () => import('./unusedRight')]
  `,
  'view.ts': `
    import {left} from './left'
    import {right} from './right'
    import './view.css'
    export const label = left + right
    export const more = () => import('./nested')
  `,
  'left.ts': "import './left.css'; export const left = 'L'",
  'right.ts': "import './right.css'; export const right = 'R'",
  'left.css': 'button { color: red }',
  'right.css': 'button { color: blue }',
  'view.css': 'button { color: rgb(1, 2, 3) }',
  'unusedLeft.ts': "export {left} from './left'",
  'unusedRight.ts': "export {right} from './right'",
  'nested.ts': "export const value = 'nested'",
}

async function exercise() {
  const { getFederationRuntime } = await import('/federation.mjs')
  const { createFederatedIsolatedBridge } = await import('/federation-dom.mjs')
  const runtime = getFederationRuntime({ nonce: 'wake' })
  const lock = await (await fetch('/lock.json')).json()
  runtime.registerRemote({
    name: 'catalog', mode: 'production', manifestUrl: lock.manifestUrl, lock, assetPreflight: 'verified-get',
  })
  const mounts = await Promise.all([0, 1].map(async () => {
    const bridge = await createFederatedIsolatedBridge(runtime, 'catalog/demo')
    const host = document.createElement('div')
    document.body.append(host)
    const instance = await bridge.mount(host)
    return {
      bridge, instance, ready: performance.now(), label: host.shadowRoot.querySelector('button').textContent,
      styles: [...host.shadowRoot.querySelectorAll('link')].map(link => link.href.split('/').pop()),
    }
  }))
  const timing = performance.getEntriesByType('resource').filter(t => t.name.includes('/federation/'))
    .map(t => [t.name.split('/').pop(), t.initiatorType, t.startTime, t.responseEnd, t.transferSize, t.nextHopProtocol])
  // Corrupt the first nested GET after the measured mount, then retry from the sibling.
  const failure = await mounts[0].instance.more().then(() => 'unexpected success', error => error.code)
  const installed = [...document.scripts].some(script => script.src.includes('/nested.'))
  const nested = (await mounts[1].instance.more()).value
  await Promise.all(mounts.map(m => m.bridge.unmount()))
  return {
    timing, failure, installed, nested, ready: Math.min(...mounts.map(m => m.ready)),
    roots: mounts.map(m => [m.label, m.instance.color, m.styles, m.bridge.shadowRoot.childNodes.length]),
  }
}

const digest = (algorithm, data) => createHash(algorithm).update(data).digest('base64')
const immutable = 'private, max-age=31536000, immutable'
const samples = Number(process.env.WAKE_FEDERATION_SAMPLES ?? 1)
assert.ok(Number.isSafeInteger(samples) && samples > 0, 'WAKE_FEDERATION_SAMPLES must be a positive integer')

test('production verified GET overlaps only the activated import graph and respects HTTP caching', {
  timeout: 45000 * samples,
}, async t => {
  const root = await mkdtemp(join(tmpdir(), 'wake-fed-'))
  t.after(() => rm(root, { recursive: true, force: true, maxRetries: 5 }))
  for (const [path, source] of Object.entries(sources)) await writeFile(join(root, path), source)
  await writeFile(join(root, 'wake.config.toml'), '')
  const { outputDir } = await buildFederation({ cwd: root, federation: {
    enabled: true, name: 'catalog',
    exposes: { './demo': { entry: 'demo.ts', mode: 'isolated', scope: 'demo', shadow: 'open' } },
  } })
  const body = await readFile(join(outputDir, 'wake-federation.json'))
  const manifest = JSON.parse(body)
  const demo = manifest.exposes['./demo']
  const assets = [manifest.remoteEntry, demo.entry, ...demo.css, ...demo.synchronousAssets, ...demo.asynchronousAssets]
  const files = new Map()
  for (const asset of assets) files.set(asset.url.slice(1), [asset.mime, await readFile(join(outputDir, asset.url))])
  for (const name of ['federation.mjs', 'federation-dom.mjs']) {
    files.set('/' + name, ['text/javascript', await readFile(join(import.meta.dirname, '../dist', name))])
  }
  files.set('/wake-federation.json', ['application/json', body])
  files.set('/', ['text/html', `<!doctype html><body><script type="module" nonce="wake">
    (${exercise})().catch(e => ({error: String(e) + e.stack + e.cause?.stack}))
      .then(result => fetch('/done', {method:'POST', body: JSON.stringify(result)}))
  </script>`])

  // Pin only this ephemeral test key, without changing the system trust store.
  execFileSync(process.env.OPENSSL ?? 'openssl', ['req', '-x509', '-newkey', 'rsa:2048', '-nodes',
    '-keyout', 'key.pem', '-out', 'cert.pem', '-days', '1', '-subj', '/CN=127.0.0.1',
    '-addext', 'subjectAltName=IP:127.0.0.1'], { cwd: root, stdio: 'pipe' })
  const cert = await readFile(join(root, 'cert.pem'))
  const pin = digest('sha256', new X509Certificate(cert).publicKey.export({ type: 'spki', format: 'der' }))
  const key = await readFile(join(root, 'key.pem'))
  const results = []
  for (let i = 0; i < samples; i++) {
    for (const cache of i % 2 ? ['no-store', immutable] : [immutable, 'no-store']) {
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
        if (!files.has(req.url)) { res.writeHead(404); return res.end() }
        const [mime, data] = files.get(req.url)
        const asset = req.url.startsWith('/federation/')
        const start = performance.now()
        // 80 ms per round trip and 1 MB/s shared payload bandwidth on loopback HTTP/2.
        available = Math.max(available, start + 80) + Buffer.byteLength(data) / 1000
        const record = { file: req.url.split('/').pop(), dest: req.headers['sec-fetch-dest'], start }
        const tamper = corrupt && record.file.startsWith('nested.')
        if (tamper) corrupt = false
        if (asset) requests.push(record)
        else if (req.url.endsWith('.json')) metadata.push(record)
        setTimeout(() => {
          record.end = performance.now()
          res.writeHead(200, {
            'content-type': mime, 'cache-control': asset && !tamper ? cache : 'no-store',
            'content-security-policy': "default-src 'self'; script-src 'nonce-wake' 'strict-dynamic'; style-src 'self'",
          })
          res.end(tamper ? data.toString().replace('nested', 'broken') : data)
        }, available - start)
      })
      server.listen(0, '127.0.0.1')
      await once(server, 'listening')
      const origin = 'https://127.0.0.1:' + server.address().port
      files.set('/lock.json', ['application/json', JSON.stringify({
        buildId: manifest.buildId, manifestUrl: origin + '/wake-federation.json', hasExposes: true,
        typesIntegrity: manifest.types.integrity, manifestIntegrity: 'sha384-' + digest('sha384', body),
        allowedAssets: Object.fromEntries([...assets, manifest.types].map(a => [a.url, a.integrity])),
      })])
      const browser = spawn(process.env.WAKE_SYSTEM_BROWSER_PATH, ['--headless', '--no-first-run',
        '--disable-background-networking', '--ignore-certificate-errors-spki-list=' + pin,
        '--user-data-dir=' + join(root, 'profile-' + results.length), origin], { windowsHide: true, stdio: 'ignore' })
      browser.on('error', done.reject)
      const timer = setTimeout(() => done.reject(Error('timeout ' + JSON.stringify(requests))), 18000)
      try {
        const result = await done.promise
        assert.ifError(result.error)
        results.push({ ...result, cache, requests, metadata })
        t.diagnostic(JSON.stringify(results.at(-1)))
      } finally {
        clearTimeout(timer)
        server.close()
        if (browser.exitCode === null && browser.kill()) await once(browser, 'exit')
      }
    }
  }
  for (const { timing, failure, installed, nested, roots, cache, requests, metadata } of results) {
    assert.deepEqual(metadata.map(r => r.file), ['lock.json', 'wake-federation.json'])
    assert.deepEqual([failure, installed, nested], ['FED_ASSET_INTEGRITY', false, 'nested'])
    assert.deepEqual(roots[0], roots[1])
    const [label, color, styles, remaining] = roots[0]
    assert.deepEqual([label, color, remaining], ['LR', 'rgb(1, 2, 3)', 0])
    assert.deepEqual(styles.map(file => file.split('.')[0]), ['shared', 'shared_2', 'view'])
    assert.equal(timing.filter(t => t[1] === 'fetch').length, 8)
    assert.ok(timing.every(([file]) => !/unused|nested/.test(file)))
    assert.ok(!requests.some(r => r.file.includes('unused')))
    assert.equal(requests.filter(r => r.file.startsWith('nested.') && r.dest === 'empty').length, 2)
    const first = requests.filter(r => !r.file.startsWith('nested.'))
    const verified = first.filter(r => r.dest === 'empty')
    assert.equal(verified.length, 8)
    assert.equal(new Set(verified.map(r => r.file)).size, verified.length)
    for (const { file } of verified) {
      const bodies = first.filter(r => r.file === file)
      assert.equal(bodies.length, cache === immutable ? 1 : 2, file)
      assert.equal(timing.filter(t => t[0] === file && t[4] > 0 && t[5] === 'h2').length, bodies.length, file)
    }
    const graph = verified.filter(r => /^(view\.|shared[._])/.test(r.file))
    assert.equal(graph.length, 6)
    assert.ok(Math.max(...graph.map(r => r.start)) < Math.min(...graph.map(r => r.end)), 'dynamic GETs must overlap')
  }
  for (const cache of [immutable, 'no-store']) {
    const ready = results.filter(r => r.cache === cache).map(r => r.ready).sort((a, b) => a - b)
    const median = (ready[Math.floor((samples - 1) / 2)] + ready[Math.floor(samples / 2)]) / 2
    t.diagnostic(`${cache} n=${samples} median=${median.toFixed(1)}ms p95=${ready[Math.ceil(samples * .95) - 1].toFixed(1)}ms`)
  }
})
