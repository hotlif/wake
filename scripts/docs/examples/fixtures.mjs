import { spawnSync, spawn } from 'node:child_process'
import { existsSync, mkdirSync, readFileSync, writeFileSync } from 'node:fs'
import { createServer } from 'node:http'
import { extname, join, resolve, sep } from 'node:path'
import { once } from 'node:events'
import { setTimeout as delay } from 'node:timers/promises'
import { chromium } from 'playwright-core'

export const work = import.meta.dirname
export const cli = join(work, 'node_modules/.bin/wake')
export const read = file => readFileSync(file, 'utf8')
export function write(dir, name, body) {
  const path = resolve(dir, name)
  if (!path.startsWith(dir + sep)) throw Error('Unsafe file: ' + name)
  mkdirSync(join(path, '..'), { recursive: true })
  writeFileSync(path, body)
}
export function project(name) {
  const dir = join(work, name)
  write(dir, 'package.json', JSON.stringify({ name, private: true, type: 'module' }))
  return dir
}
export function run(dir, cmd, ...args) {
  return expectExit(0, dir, cmd, ...args)
}
export function expectExit(expected, dir, cmd, ...args) {
  const { status, stdout, stderr, error } = spawnSync(cmd, args, { cwd: dir, encoding: 'utf8', timeout: 60000 })
  if (error) throw error
  if (status !== expected) throw Error('Expected exit ' + expected + ', got ' + status + ': ' + [dir, cmd, ...args].join(' ') + '\n' + stdout + stderr)
  return stdout + stderr
}
export const wake = (dir, ...args) => run(dir, cli, ...args)
export const executablePath = [
  process.env.CHROME_BIN, process.env.WAKE_SYSTEM_BROWSER_PATH,
  '/usr/bin/google-chrome', '/usr/bin/chromium', '/usr/bin/chromium-browser',
].find(p => p && existsSync(p))
export function launch() {
  if (!executablePath) throw Error('Set CHROME_BIN to Chromium or Google Chrome')
  // testDocs() reads CHROME_BIN to compare its screenshots with the CLI's baselines.
  process.env.CHROME_BIN = executablePath
  return chromium.launch({ executablePath })
}

const types = {
  '.html': 'text/html; charset=utf-8', '.mjs': 'text/javascript', '.js': 'text/javascript',
  '.css': 'text/css', '.svg': 'image/svg+xml', '.json': 'application/json',
}
export async function serve(dir, fn) {
  const server = createServer((req, res) => {
    try {
      const path = new URL(req.url, 'http://localhost').pathname
      const file = join(dir, path.endsWith('/') ? path + 'index.html' : path)
      const body = readFileSync(file)
      res.writeHead(200, { 'content-type': types[extname(file)] ?? 'application/octet-stream', 'cache-control': path.startsWith('/assets/') ? 'public, max-age=0' : 'no-cache' })
      res.end(body)
    } catch {
      res.writeHead(404).end()
    }
  })
  server.listen(0, '127.0.0.1')
  await once(server, 'listening')
  const url = 'http://127.0.0.1:' + server.address().port
  try {
    if (dir) return await fn(url)
  } finally {
    server.close()
    server.closeAllConnections()
  }
  return url
}

export async function dev(dir, fn) {
  const url = await serve(null)
  return withServer(dir, url, cli, ['dev', '.', '--port', new URL(url).port], fn)
}

export async function nodeServer(dir, source, port, fn) {
  const url = await serve(null)
  const script = 'tools/dev-' + port + '.mjs'
  write(dir, script, source.replace(port, new URL(url).port))
  return withServer(dir, url, process.execPath, [script], fn)
}

async function withServer(dir, url, command, args, fn) {
  const proc = spawn(command, args, {
    cwd: dir, detached: true, stdio: 'ignore',
  })
  try {
    for (let n = 0; n < 100; n++) {
      if (proc.exitCode !== null) break
      if (await fetch(url, { signal: AbortSignal.timeout(3000) }).then(r => r.ok, () => false)) return await fn(url)
      await delay(100)
    }
    throw Error('Dev server did not start in ' + dir)
  } finally {
    if (proc.exitCode === null && proc.signalCode === null) {
      const exited = once(proc, 'exit')
      process.kill(-proc.pid, 'SIGTERM')
      await Promise.race([exited, delay(5000, undefined, { ref: false })])
      if (proc.exitCode === null && proc.signalCode === null) {
        process.kill(-proc.pid, 'SIGKILL')
        await exited
        throw Error('Dev server ignored SIGTERM in ' + dir)
      }
    }
  }
}
