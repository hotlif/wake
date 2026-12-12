import { createServer } from 'node:http'
import { once } from 'node:events'
import { readFileSync } from 'node:fs'
import { join } from 'node:path'
import assert from 'node:assert/strict'
import { encode, digest } from './report.mjs'

const mime = {
  html: 'text/html; charset=utf-8',
  js: 'text/javascript',
  entry: 'text/javascript',
  runtime: 'text/javascript',
  mapping: 'text/javascript',
  css: 'text/css',
  manifest: 'application/json',
}

export function deployment(root, files) {
  return new Map(
    files.map((f) => {
      const body = readFileSync(join(root, f.url.slice(1)))
      assert.equal(digest(body), f.hash)
      const bytes = encode(body)
      assert.equal(bytes.length, f.gzip)
      return [f.url, { ...f, bytes, tag: '"' + digest(bytes) + '"' }]
    }),
  )
}

export async function serve() {
  const state = { step: 0, sent: [], pending: 0, fail: null }
  const server = createServer((req, res) => {
    const url = new URL(req.url, 'http://localhost').pathname
    if (url === '/favicon.ico') {
      res.writeHead(204)
      res.end()
      return
    }
    const f = state.files.get(url === state.route ? '/index.html' : url)
    if (!f) {
      res.writeHead(404)
      res.end()
      return
    }
    const fail = url === state.fail
    if (fail) state.fail = null
    const status = fail ? 503 : req.headers['if-none-match'] === f.tag ? 304 : 200
    state.sent.push({ url, status, step: state.step, body: status === 200 ? f.bytes.length : 0 })
    state.pending++
    res.once('close', () => {
      state.pending--
    })
    res.writeHead(status, {
      'Content-Type': mime[f.kind] ?? 'application/octet-stream',
      Vary: 'Accept-Encoding',
      'Cache-Control': fail ? 'no-store' : f.reusable ? 'public,max-age=31536000,immutable' : 'no-cache',
      ...(fail ? {} : { ETag: f.tag, 'Content-Encoding': 'gzip' }),
      ...(status === 200 ? { 'Content-Length': f.bytes.length } : {}),
    })
    res.end(status === 200 ? f.bytes : undefined)
  })
  server.listen(0, '127.0.0.1')
  await once(server, 'listening')
  return Object.assign(state, {
    origin: 'http://127.0.0.1:' + server.address().port,
    reset(files, route) {
      assert.equal(this.pending, 0)
      this.files = files
      this.route = '/' + route
      this.sent = []
      this.step = 0
      this.fail = null
    },
    close() {
      server.close()
      server.closeAllConnections()
    },
  })
}
