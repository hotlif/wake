// Measure a prebuilt Crab UI docs site without changing or uploading its files.
import assert from 'node:assert/strict'
import { execFileSync, spawn } from 'node:child_process'
import { createHash, X509Certificate } from 'node:crypto'
import { once } from 'node:events'
import { mkdtemp, readFile, realpath, rm, stat, writeFile } from 'node:fs/promises'
import { createSecureServer } from 'node:http2'
import { tmpdir } from 'node:os'
import { extname, join, relative, resolve, isAbsolute } from 'node:path'
import { setTimeout as sleep } from 'node:timers/promises'
import { sampleEstimate } from './northstar-app.mjs'

const site = await realpath(process.argv[2])
const rounds = Number(process.argv[3] ?? 3)
assert.ok(Number.isInteger(rounds) && rounds >= 1 && rounds <= 100)
assert.ok(process.env.WAKE_SYSTEM_BROWSER_PATH)
const path = '/components/rc-avatar/'
const html = await readFile(join(site, path, 'index.html'), 'utf8')
assert.match(html, /Avatar/)
const mime = { '.js': 'text/javascript', '.mjs': 'text/javascript', '.css': 'text/css', '.json': 'application/json',
  '.html': 'text/html; charset=utf-8', '.svg': 'image/svg+xml', '.png': 'image/png', '.woff2': 'font/woff2', '.wasm': 'application/wasm' }

// Run inside the fresh browser document, before the docs runtime starts.
function observe() {
  const started = new Map()
  let first
  const observer = new MutationObserver(() => {
    const demos = [...document.querySelectorAll('[data-presentation="interactive"] [data-federated-demo]')]
    const now = performance.now()
    const ready = demos.filter(node => {
      if (!started.has(node)) started.set(node, now)
      return !node.hidden && node.getAttribute('aria-busy') !== 'true' && node.shadowRoot?.childElementCount
    })
    if (!first && ready.length) first = { firstMs: now, loadingMs: now - started.get(ready[0]) }
    if (ready.length === 6 && demos.length === 6) {
      observer.disconnect()
      requestAnimationFrame(() => requestAnimationFrame(() => {
        window.__wakeAvatarResult = { ...first, allMs: now, frameMs: performance.now() }
      }))
    }
  })
  observer.observe(document, { childList: true, subtree: true, attributes: true })
}

async function session(profile, url, pin, disable) {
  const chrome = spawn(process.env.WAKE_SYSTEM_BROWSER_PATH, ['--headless', '--no-first-run', '--disable-background-networking',
    '--ignore-certificate-errors-spki-list=' + pin, '--user-data-dir=' + profile, '--remote-debugging-port=0', 'about:blank'],
  { windowsHide: true, stdio: 'ignore' })
  const stopped = once(chrome, 'exit').catch(() => {})
  let socket
  try {
    for (let i = 0; i < 300 && !socket; i++) {
      await sleep(50)
      const port = (await readFile(join(profile, 'DevToolsActivePort'), 'utf8').catch(() => '')).split('\n')[0].trim()
      if (!port) continue
      const tabs = await fetch('http://127.0.0.1:' + port + '/json/list').then(r => r.json())
      const tab = tabs.find(tab => tab.type === 'page')
      if (tab) socket = new WebSocket(tab.webSocketDebuggerUrl)
    }
    assert.ok(socket, 'Chrome did not start')
    await once(socket, 'open', { signal: AbortSignal.timeout(5000) })
    let id = 0
    async function send(method, params = {}) {
      const signal = AbortSignal.timeout(10000)
      socket.send(JSON.stringify({ id: ++id, method, params }))
      for (;;) {
        const [event] = await once(socket, 'message', { signal })
        const message = JSON.parse(event.data)
        if (message.id !== id) continue
        assert.ifError(message.error)
        return message.result
      }
    }
    await send('Page.enable')
    // The site lazy-loads only visible cards. Show all six, excluding the hero artwork.
    await send('Emulation.setDeviceMetricsOverride', { width: 1440, height: 10000, deviceScaleFactor: 1, mobile: false })
    if (disable) {
      await send('Network.enable')
      await send('Network.setCacheDisabled', { cacheDisabled: true })
    }
    await send('Page.addScriptToEvaluateOnNewDocument', { source: '(' + observe.toString() + ')()' })
    await send('Page.navigate', { url })
    for (let i = 0; i < 240; i++) {
      await sleep(125)
      const { result } = await send('Runtime.evaluate', { expression: 'window.__wakeAvatarResult', returnByValue: true })
      if (result.value) return result.value
    }
    const details = await send('Runtime.evaluate', {
      expression: 'JSON.stringify([...document.querySelectorAll("[data-federated-demo]")].map(n=>[n.parentNode.closest("[data-presentation]")?.dataset.presentation,n.ariaBusy,n.hidden,n.shadowRoot?.childElementCount]))',
    })
    throw Error('Expected six ready Avatar demos. Observed ' + details.result.value)
  } finally {
    socket?.close()
    if (chrome.exitCode === null) chrome.kill()
    await stopped
  }
}

const temp = await mkdtemp(join(tmpdir(), 'wake-avatar-'))
const results = []
try {
  execFileSync(process.env.OPENSSL ?? 'openssl', ['req', '-x509', '-newkey', 'rsa:2048', '-nodes',
    '-keyout', 'key.pem', '-out', 'cert.pem', '-days', '1', '-subj', '/CN=127.0.0.1',
    '-addext', 'subjectAltName=IP:127.0.0.1'], { cwd: temp, stdio: 'pipe' })
  const cert = await readFile(join(temp, 'cert.pem'))
  const key = await readFile(join(temp, 'key.pem'))
  const pin = createHash('sha256').update(new X509Certificate(cert).publicKey.export({ type: 'spki', format: 'der' })).digest('base64')
  const policies = ['default', 'disabled', 'no-store']
  for (let i = 0; i < rounds; i++) for (const cache of i % 2 ? policies.toReversed() : policies) {
    let available = 0
    const resources = []
    const server = createSecureServer({ key, cert }, async (req, res) => {
      try {
        const name = decodeURIComponent(new URL(req.url, 'https://localhost').pathname)
        const file = await realpath(join(site, name.endsWith('/') ? name + 'index.html' : name))
        const local = relative(site, file)
        if (isAbsolute(local) || local.startsWith('..') || !(await stat(file)).isFile()) throw Error()
        const bytes = await readFile(file)
        const now = performance.now()
        const size = req.method === 'HEAD' ? 0 : bytes.length
        available = Math.max(now + 300, available) + size / 2500
        resources.push({ name, size, method: req.method, start: now, sha256: createHash('sha256').update(bytes).digest('hex') })
        await sleep(available - now)
        if (res.destroyed) return
        res.writeHead(200, { 'content-type': mime[extname(file)] ?? 'application/octet-stream',
          'cache-control': cache === 'no-store' ? 'no-store' : 'public, max-age=3600' })
        res.end(bytes)
      } catch { if (!res.destroyed) res.writeHead(404).end() }
    })
    server.listen(0, '127.0.0.1')
    await once(server, 'listening')
    try {
      const timing = await session(join(temp, 'p' + results.length),
        'https://127.0.0.1:' + server.address().port + path, pin, cache === 'disabled')
      const assets = resources.filter(r => r.method === 'GET' && r.name.startsWith('/federated-demos/'))
      assert.ok(assets.length)
      results.push({ cache, ...timing, requests: assets.length, duplicates: assets.length - new Set(assets.map(r => r.name)).size,
        bytes: assets.reduce((sum, file) => sum + file.size, 0), resources })
    } finally { server.close() }
  }
  const summary = policies.map(cache => {
    const rows = results.filter(row => row.cache === cache)
    const metrics = ['firstMs', 'allMs', 'loadingMs', 'frameMs', 'requests', 'bytes']
    return { cache, ...Object.fromEntries(metrics.map(k => [k, sampleEstimate(rows.map(r => r[k])).median])),
      duplicateGetsPerRun: rows.reduce((sum, row) => sum + row.duplicates, 0) / rows.length }
  })
  console.table(summary)
  const environment = { rounds, latencyMs: 300, bandwidthMbps: 20, viewport: [1440, 10000],
    htmlSha256: createHash('sha256').update(html).digest('hex'), node: process.version }
  await writeFile(resolve(process.argv[4] ?? 'avatar.json'), JSON.stringify({ environment, summary, results }, null, 2))
} finally {
  await rm(temp, { recursive: true, force: true, maxRetries: 5, retryDelay: 250 })
}
