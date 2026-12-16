// Run from the repository root with Node 22+, a built CLI and the system Chrome.
// Exercise the real DevTools frontend: CDP alone only understands generated locations.
import assert from 'node:assert/strict'
import { spawn } from 'node:child_process'
import { once } from 'node:events'
import { cpSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs'
import { SourceMap } from 'node:module'
import { createServer } from 'node:net'
import { resolve } from 'node:path'
import { setTimeout as wait } from 'node:timers/promises'

const chrome = process.env.CHROME_PATH || (process.platform === 'win32'
  ? 'C:/Program Files/Google/Chrome/Application/chrome.exe' : 'google-chrome')
const wake = process.env.WAKE_CLI || resolve('target/debug/wake' + (process.platform === 'win32' ? '.exe' : ''))
const input = `import { useState as state } from '@crab-dev/aot-dom'
export function App() {
  const [count, setCount] = state(0)
  function increment(n: number) {
    return n + 1
  }
  function handleClick() {
    const next = increment(count)
    setCount(next)
    if (next === 6) throw new Error('click-probe')
  }
  function slowProbe() {
    const end = performance.now() + 100
    while (performance.now() < end) Math.random()
  }
  return <main>
    <button onClick={handleClick}>{count}</button>
    <button id="inline" onClick={() => setCount(count + 4)}>inline</button>
    <button id="profile" onClick={slowProbe}>profile</button>
    <a onClick={() => import('./lazy').then(m => m.run())}>lazy</a>
  </main>
}
`
const line = token => input.split('\n').findIndex(s => s.includes(token))
const children = []
const sockets = []
function start(file, args) {
  const child = spawn(file, args, { windowsHide: true, stdio: ['pipe', 'inherit', 'inherit'] })
  children.push(child)
  return child
}

async function until(check) {
  const deadline = Date.now() + 15000
  let error
  do {
    try {
      const value = await check()
      if (value) return value
    } catch (e) { error = e }
    await wait(60)
  } while (Date.now() < deadline)
  throw error || Error('Timeout waiting for ' + check)
}

async function connect(url) {
  const ws = new WebSocket(url)
  sockets.push(ws)
  await once(ws, 'open')
  const events = []
  const pending = new Map()
  let id = 0
  ws.onmessage = ({ data }) => {
    const item = JSON.parse(data)
    if (!item.id) return events.push(item)
    pending.get(item.id)?.(item)
    pending.delete(item.id)
  }
  function send(method, params = {}) {
    return new Promise((done, reject) => {
      const key = ++id
      const timer = setTimeout(() => reject(Error('CDP timeout ' + method)), 20000)
      pending.set(key, reply => {
        clearTimeout(timer)
        if (reply.error) reject(Error(reply.error.message))
        else done(reply.result)
      })
      ws.send(JSON.stringify({ id: key, method, params }))
    })
  }
  async function evaluate(expression) {
    const value = await send('Runtime.evaluate', { expression, returnByValue: true, awaitPromise: true })
    if (value.exceptionDetails) throw Error(value.exceptionDetails.exception?.description)
    return value.result.value
  }
  const event = method => until(() => events.findLast(p => p.method === method)?.params)
  return { send, evaluate, event, events }
}

async function check(root) {
  const app = root + '/app'
  const pkg = app + '/node_modules/@crab-dev/aot-dom'
  mkdirSync(app + '/src', { recursive: true })
  mkdirSync(pkg, { recursive: true })
  cpSync('npm/aot-dom/dist', pkg + '/dist', { recursive: true })
  cpSync('npm/aot-dom/package.json', pkg + '/package.json')
  writeFileSync(app + '/wake.config.toml', '[html]\nentry = "src/entry.tsx"\n[aot_dom]\nenabled = true\n')
  writeFileSync(app + '/src/entry.tsx', `import { mount } from '@crab-dev/aot-dom'
import { App } from './App'
mount(document.getElementById('root')!, <App />)`)
  writeFileSync(app + '/src/App.tsx', input)
  writeFileSync(app + '/src/lazy.ts', 'export function run() {\n  throw new Error("lazy-probe")\n}')
  const listener = createServer().listen(0, '127.0.0.1')
  await once(listener, 'listening')
  const port = listener.address().port
  const base = 'http://127.0.0.1:' + port
  await new Promise(done => listener.close(done))
  start(wake, ['dev', app, '--port', String(port), '--ui', 'plain'])
  await until(async () => (await fetch(base + '/bundle.js')).headers.get('sourcemap'))
  start(chrome, ['--headless=new', '--remote-allow-origins=devtools://devtools', '--disable-gpu',
    '--no-first-run', '--disable-background-networking', '--user-data-dir=' + root + '/profile',
    '--remote-debugging-port=0', 'about:blank'])
  const debugPort = await until(() => readFileSync(root + '/profile/DevToolsActivePort', 'utf8').split('\n')[0].trim())
  const debug = 'http://127.0.0.1:' + debugPort
  const tab = (await (await fetch(debug + '/json/list')).json()).find(t => t.type === 'page')
  const page = await connect(tab.webSocketDebuggerUrl)
  await page.send('Runtime.enable')
  await page.send('Page.enable')
  await page.send('Page.navigate', { url: base + '/' })
  await until(() => page.evaluate('!!document.querySelector("button")'))
  const script = id => page.events.find(p => p.method === 'Debugger.scriptParsed' && p.params.scriptId === id)?.params
  async function original(location) {
    const s = script(location.scriptId)
    const map = await (await fetch(new URL(s.sourceMapURL, s.url))).json()
    return new SourceMap(map).findEntry(location.lineNumber, location.columnNumber)
  }
  const url = 'devtools://devtools/bundled/inspector.html?ws=' + tab.webSocketDebuggerUrl.slice(5)
  const tool = await (await fetch(debug + '/json/new?' + encodeURIComponent(url), { method: 'PUT' })).json()
  const front = await connect(tool.webSocketDebuggerUrl)
  const ui = front.evaluate
  await until(() => ui(`(async () => {
    const W = await import('./models/workspace/workspace.js')
    const B = await import('./models/bindings/bindings.js')
    const BP = await import('./models/breakpoints/breakpoints.js')
    const S = await import('./core/sdk/sdk.js')
    globalThis.app = () => W.Workspace.WorkspaceImpl.instance().uiSourceCodes().find(s => s.url().endsWith('/src/App.tsx'))
    globalThis.manager = BP.BreakpointManager.BreakpointManager.instance()
    globalThis.stopAt = line => manager.setBreakpoint(app(), line, undefined, '', true, false, 'user-action').then(Boolean)
    globalThis.resolved = line => manager.allBreakpointLocations().some(({ uiLocation: loc }) =>
      loc.uiSourceCode === app() && loc.lineNumber === line && loc.columnNumber > 0)
    globalThis.paused = () => S.TargetManager.TargetManager.instance().models(S.DebuggerModel.DebuggerModel).find(m => m.isPaused())
    globalThis.position = async () => {
      const frame = paused()?.selectedCallFrame()
      if (!frame) return null
      const pos = await B.DebuggerWorkspaceBinding.DebuggerWorkspaceBinding.instance().rawLocationToUILocation(frame.location())
      return [pos.uiSourceCode.url(), pos.lineNumber, pos.columnNumber]
    }
    globalThis.preview = async () => {
      const m = paused()
      const f = m.selectedCallFrame()
      const map = m.sourceMapManager().sourceMapForClient(f.script)
      const scopes = map.resolveScopeChain(f)
      const state = scopes.find(s => s.name() === 'App')
      const vars = await state.object().getAllProperties(false, false)
      return vars.properties.find(p => p.name === 'count').value.value
    }
    return Boolean(app() && B.DebuggerWorkspaceBinding.DebuggerWorkspaceBinding.instance())
  })()`))
  assert.equal(await ui('app().requestContentData().then(c => c.text)'), input)
  const click = selector => page.evaluate('document.querySelector(' + JSON.stringify(selector) + ').click()')
  async function pauseAt(token) {
    const [source, row, column] = await until(() => ui('position()'))
    assert.equal(source, base + '/src/App.tsx')
    assert.equal(row, line(token), token)
    return column
  }
  async function breakpoint(token) {
    assert.equal(await ui('stopAt(' + line(token) + ')'), true)
    await until(() => ui('resolved(' + line(token) + ')'))
  }
  async function step(method) {
    await ui(`(globalThis.lastFrame = paused().selectedCallFrame(), paused().${method}())`)
    await until(() => ui('!!paused() && paused().selectedCallFrame() !== lastFrame'))
  }
  await breakpoint('const next')
  await breakpoint('setCount(next)')
  await breakpoint('id="inline"')
  let job = click('button')
  await pauseAt('const next')
  await step('stepInto')
  assert.equal(await ui('paused().debuggerPausedDetails().callFrames[0].functionName'), 'increment')
  await pauseAt('return n + 1')
  await step('stepOut')
  await pauseAt('setCount(next)')
  await ui(`(async () => {
    for (const { breakpoint, uiLocation } of manager.allBreakpointLocations()) {
      if (uiLocation.lineNumber === ${line('const next')}) await breakpoint.remove(false)
    }
  })()`)
  assert.equal(await ui('preview()'), 0)
  await step('stepOver')
  await pauseAt('if (next')
  await ui('paused().resume()')
  await job
  job = click('#inline')
  const hit = await pauseAt('id="inline"')
  assert.equal(hit, input.split('\n')[line('id="inline"')].indexOf('setCount'))
  assert.equal(await ui('preview()'), 1)
  await ui('paused().resume()')
  await job
  assert.equal(await page.evaluate('document.querySelector("button").textContent'), '5')
  job = click('button')
  await pauseAt('setCount(next)')
  await ui('paused().resume()')
  await job
  await page.send('Debugger.enable')
  const thrown = (await page.event('Runtime.exceptionThrown')).exceptionDetails
  assert.equal((await original(thrown)).originalLine, line('throw new Error'))
  await click('a')
  const lazy = await until(() => page.events.find(e => e.params?.exceptionDetails?.exception?.description?.includes('lazy-probe')))
  const lazyEntry = await original(lazy.params.exceptionDetails)
  assert.equal(lazyEntry.originalSource, 'src/lazy.ts')
  assert.equal(lazyEntry.originalLine, 1)
  await page.send('Profiler.enable')
  await page.send('Profiler.start')
  await click('#profile')
  const { profile } = await page.send('Profiler.stop')
  const sample = profile.nodes.find(n => n.callFrame.functionName === 'slowProbe')
  assert.ok(sample)
  const position = await original(sample.callFrame)
  assert.equal(position.originalSource, 'src/App.tsx')
  assert.equal(position.originalLine, line('function slowProbe'))
  page.events.length = 0
  writeFileSync(app + '/src/App.tsx', input.replace('n + 1', 'n + 3'))
  await page.event('Page.loadEventFired')
  await until(() => ui('app()?.requestContentData().then(c => c.text.includes("n + 3"))'))
  await until(() => ui('resolved(' + line('setCount(next)') + ')'))
  job = click('button')
  await pauseAt('setCount(next)')
  assert.equal(await ui('preview()'), 0)
  await ui('paused().resume()')
  await job
  assert.equal(await page.evaluate('document.querySelector("button").textContent'), '3')
  console.log('Passed TSX breakpoints, scope values, stepping, exceptions, CPU sampling and live reload')
}

mkdirSync('.tmp', { recursive: true })
const root = mkdtempSync(resolve('.tmp/devtools-'))
try {
  await check(root)
} finally {
  for (const socket of sockets) socket.close()
  for (const child of children.reverse()) {
    if (child.exitCode === null && child.signalCode === null) {
      const closed = once(child, 'exit')
      child.kill()
      await closed
    }
  }
  rmSync(root, { recursive: true, force: true, maxRetries: 8, retryDelay: 150 })
}
