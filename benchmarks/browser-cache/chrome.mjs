import { spawn } from 'node:child_process'
import { once, EventEmitter } from 'node:events'
import { readFileSync } from 'node:fs'
import { join } from 'node:path'
import { setTimeout as sleep } from 'node:timers/promises'

// Dedicated, ephemeral headless browser. A context is kept only for one A -> B pair.
export async function launch(profile) {
  const child = spawn(
    process.env.WAKE_SYSTEM_BROWSER_PATH,
    [
      '--headless=new',
      '--remote-debugging-port=0',
      '--user-data-dir=' + profile,
      '--no-first-run',
      '--disable-background-networking',
      '--disable-default-apps',
      '--disable-extensions',
      '--no-default-browser-check',
      '--disable-background-timer-throttling',
      '--disable-renderer-backgrounding',
      'about:blank',
    ],
    { stdio: 'ignore', windowsHide: true },
  )
  let socket
  try {
    let endpoint
    for (let i = 0; i < 300; i++) {
      if (child.exitCode !== null) throw new Error('Chrome exited: ' + child.exitCode)
      try {
        endpoint = readFileSync(join(profile, 'DevToolsActivePort'), 'utf8').trim().split(/\r?\n/)
        break
      } catch {
        await sleep(50)
      }
    }
    if (!endpoint) throw new Error('Chrome startup timeout')
    socket = new WebSocket('ws://127.0.0.1:' + endpoint[0] + endpoint[1])
    await once(socket, 'open')
    let id = 0
    const waiting = new Map(),
      events = new EventEmitter()
    socket.onmessage = ({ data }) => {
      const m = JSON.parse(data)
      if (m.id) waiting.get(m.id)?.(m)
      else events.emit('message', m)
    }
    function send(method, params = {}, sessionId) {
      return new Promise((resolve, reject) => {
        const n = ++id
        const timeout = setTimeout(() => {
          waiting.delete(n)
          reject(new Error('CDP timeout ' + method))
        }, 20000)
        waiting.set(n, (m) => {
          clearTimeout(timeout)
          waiting.delete(n)
          if (m.error) reject(new Error(method + ' ' + JSON.stringify(m.error)))
          else resolve(m.result)
        })
        socket.send(JSON.stringify({ id: n, method, params, sessionId }))
      })
    }
    async function page(browserContextId) {
      const { targetId } = await send('Target.createTarget', { browserContextId, url: 'about:blank' })
      const { sessionId } = await send('Target.attachToTarget', { targetId, flatten: true })
      const call = (method, params) => send(method, params, sessionId)
      const log = []
      const listener = (m) => {
        if (m.sessionId === sessionId) log.push(m)
      }
      events.on('message', listener)
      await Promise.all(
        ['Performance', 'Page', 'Runtime', 'Network'].map((domain) => call(domain + '.enable')),
      )
      async function evaluate(expression, byValue = true) {
        const { result, exceptionDetails } = await call('Runtime.evaluate', {
          expression,
          awaitPromise: true,
          returnByValue: byValue,
        })
        if (exceptionDetails)
          throw new Error(exceptionDetails.exception?.description ?? exceptionDetails.text)
        return byValue ? result.value : result.objectId
      }
      async function finishTrace() {
        await call('Tracing.end')
        for (let i = 0; i < 300; i++) {
          if (log.some((m) => m.method === 'Tracing.tracingComplete')) {
            return log.filter((m) => m.method === 'Tracing.dataCollected').flatMap((m) => m.params.value)
          }
          await sleep(20)
        }
        throw new Error('incomplete trace')
      }
      return {
        call,
        log,
        evaluate,
        finishTrace,
        close: async () => {
          events.off('message', listener)
          await send('Target.closeTarget', { targetId })
        },
      }
    }
    return {
      version: await send('Browser.getVersion'),
      async isolated(run) {
        const { browserContextId } = await send('Target.createBrowserContext', { disposeOnDetach: true })
        try {
          return await run(() => page(browserContextId))
        } finally {
          await send('Target.disposeBrowserContext', { browserContextId })
        }
      },
      async close() {
        try {
          await send('Browser.close')
        } finally {
          socket.close()
          if (child.exitCode === null)
            await Promise.race([once(child, 'exit'), sleep(2000, {}, { ref: false })])
          if (child.exitCode === null) child.kill()
        }
      },
    }
  } catch (e) {
    socket?.close()
    child.kill()
    throw e
  }
}
