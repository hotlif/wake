import assert from 'node:assert/strict'
import { join } from 'node:path'
import { files, sample, snippets } from './blocks.mjs'
import { dev, nodeServer, project, serve, wake, write } from './fixtures.mjs'

// Compile excerpts with the surrounding imports and project files described in the text.
export async function excerpts(browser) {
  const dir = project('excerpts')
  files(dir, 'start/create-aot-dom-app', 'app/project-structure', 'styles/global-styles')
  write(dir, 'src/Message.tsx', sample('app/aot-dom-typescript', 'src/Message.tsx'))
  write(dir, 'src/Counter.tsx', snippets('app/live-reload', 'tsx')[0])
  write(dir, 'src/dashboard.js', snippets('app/live-reload', 'js')[0])
  write(dir, 'wake.config.toml', sample('start/create-aot-dom-app', 'wake.config.toml') +
    snippets('app/aliases-and-proxy', 'toml')[0])
  const [, , , , effect] = snippets('app/aot-dom', 'tsx', 5)
  write(dir, 'src/entry.tsx', `
${sample('app/modules', 'src/App.tsx 中的导入')}
import { mount, useEffect } from '@crab-dev/aot-dom'
import './dashboard'
${snippets('styles/global-styles', 'ts')[0]}
${snippets('styles/composition', 'tsx')[0]}
${snippets('styles/composition', 'ts')[0]}
${snippets('styles/local-styles', 'ts')[0]}
const roomId = 'wake'
function connect(id: string) {
  document.body.dataset.room = id
  return { close() { delete document.body.dataset.room } }
}
function Room() {
  ${effect}
  return <Message title="Wake" />
}
function App() {
  const [open, setOpen] = useState(true)
  return <main className={notice}><div className={className}><Counter /></div>
    {open ? <Room /> : null}
    <button onClick={() => setOpen(false)}>Close</button>
  </main>
}
mount(document.body, <App />)`)
  wake(dir, 'build', '--outdir', 'dist')
  const page = await browser.newPage()
  page.setDefaultTimeout(10000)
  try {
    await serve(join(dir, 'dist'), async origin => {
      await page.goto(origin)
      await page.locator('body[data-room="wake"]').waitFor()
      await page.locator('.is-dragging button').click()
      assert.equal(await page.locator('.is-dragging button').innerText(), '1')
      assert.equal(await page.locator('main').evaluate(el => getComputedStyle(el).transitionDuration), '0.2s')
      assert.equal(await page.locator('body').evaluate(el => getComputedStyle(el).margin), '0px')
      await page.getByText('Close').click()
      await page.locator('body[data-room]').waitFor({ state: 'detached' })
      await page.setContent(snippets('reference/configuration/federation', 'html')[0])
      assert.equal(await page.evaluate(() => globalThis[Symbol.for('wake.federation.runtime-options.v1')].nonce), 'SERVER_NONCE')
    })
    await dev(dir, async origin => {
      await page.goto(origin)
      await page.waitForFunction(() => document.title === 'Dashboard')
      write(dir, 'src/dashboard.js', snippets('app/live-reload', 'js')[0].replace('Dashboard', 'Updated'))
      await page.waitForFunction(() => document.title === 'Updated')
      // Disconnect the live-reload stream before awaiting server shutdown.
      await page.goto('about:blank')
    })
    await nodeServer(dir, snippets('reference/node-api/dev-server', 'ts', 2)[0], '5173', async url => {
      await page.goto(url)
      await page.locator('.is-dragging button').waitFor()
      await page.goto('about:blank')
    })
  } finally {
    await page.close()
  }
  console.log('Contextual imports, effects and cleanup, CSS composition, CSP nonce and hot update OK')
}
