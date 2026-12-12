import { createBrowserBuildContext, createBrowserPreview } from '/browser.mjs'
import { getFederationRuntime } from '/federation.mjs'

export async function run() {
  const registration = await navigator.serviceWorker.register('/application-service-worker.mjs', { type: 'module', scope: '/' })
  await navigator.serviceWorker.ready
  if (!navigator.serviceWorker.controller) await new Promise(resolve => navigator.serviceWorker.addEventListener('controllerchange', resolve, { once: true }))
  if (await (await fetch('/application-owned')).text() !== 'application handler') throw Error('application Service Worker routing was replaced')
  const dependencies = Object.fromEntries(Object.entries(await (await fetch('/dependencies.json')).json()).map(([path, bytes]) => [path, new Uint8Array(bytes)]))
  const shared = globalThis.__wakeBrowserTestShared
  const hostShared = await (await fetch('/host-shared.json')).json()
  const sharedConfig = Object.fromEntries(Object.keys(shared).map(key => [key, { scope: 'dom-preview', owner: 'host', requiredVersion: hostShared[key].version, singleton: true, strict: true, fallback: false, coherenceGroup: 'dom' }]))
  const builder = await createBrowserBuildContext({ wasmUrl: '/wake.wasm', workerUrl: '/browser-worker.mjs', hostShared, federation: {
    enabled: true, name: 'dom-preview', exposes: { './page': { entry: 'src/page.tsx', mode: 'host-rendered', scope: 'dom-preview' } }, shared: sharedConfig,
  } })
  const source = `
    import { mount, useState } from '@crab-dev/aot-dom'
    import styles from './page.module.css'
    import { css } from '@crab-dev/css'
    import image from './image.svg'
    const pad = css\`padding: 7px;\`
    export const sharedMount = mount
    export const sharedState = useState
    export function Page() {
      const [count, write] = useState(7)
      return <button onClick={() => write(count + 1)} data-count={count} className={styles.root + ' ' + pad}>
        Browser DOM<img src={image} />
      </button>
    }
    export const page = <Page />
    export const lazy = () => import('./lazy.ts')
  `
  const files = { ...dependencies,
    'src/page.tsx': source,
    'src/page.module.css': '.root { color: rgb(0, 128, 0); }',
    'src/image.svg': '<svg xmlns="http://www.w3.org/2000/svg" width="12" height="8"><rect width="12" height="8" fill="green"/></svg>',
    'src/lazy.ts': 'export const value: number = 17;',
  }
  const output = await builder.build(files)
  let rejectedGlobalCss = false
  try {
    await builder.build({ ...files, 'src/page.tsx': `${source}\nimport './global.css';`, 'src/global.css': 'body { color: red; }' })
  } catch (error) { rejectedGlobalCss = error.code === 'FED_CONFIG_INVALID' }
  if (!rejectedGlobalCss) throw Error('host-rendered global CSS policy was bypassed')
  const runtime = getFederationRuntime()
  runtime.registerHostShared(Object.entries(hostShared).map(([shareKey, identity]) => ({
    shareKey, module: shared[shareKey], ...identity,
    scope: 'dom-preview', owner: 'host', singleton: true, strict: true, coherenceGroup: 'dom',
  })))
  const preview = await createBrowserPreview({ registration, name: 'dom-preview', expose: './page', runtime })
  const host = document.createElement('main'); document.body.append(host)
  let namespace
  async function prepare(exports) {
    const dom = shared['@crab-dev/aot-dom']
    if (exports.sharedMount !== dom.mount || exports.sharedState !== dom.useState) throw Error('Preview bundled a second DOM implementation')
    const element = document.createElement('div')
    const dispose = dom.mount(element, exports.page)
    return { commit() { host.replaceChildren(element); namespace = exports }, dispose() { dispose(); element.remove() } }
  }
  await preview.update(output, prepare)
  await host.querySelector('img').decode()
  const styles = getComputedStyle(host.querySelector('button'))
  if (host.querySelector('button').dataset.count !== '7' || styles.paddingTop !== '7px' || styles.color !== 'rgb(0, 128, 0)' || (await namespace.lazy()).value !== 17) throw Error('Hooks, TSX, Wake CSS, CSS Modules or lazy load failed')
  const button = host.querySelector('button')
  button.click()
  button.click()
  await Promise.resolve()
  if (host.querySelector('button') !== button || button.dataset.count !== '9') throw Error('State update lost a write or replaced the button')
  const second = await builder.build({ ...files, 'src/page.tsx': source.replace('Browser DOM', 'Updated DOM') })
  await preview.update(second, prepare)
  if (host.textContent !== 'Updated DOM' || host.querySelector('button').dataset.count !== '7') throw Error('DOM preview did not reset')
  await preview.dispose(); builder.dispose()
  return { ok: true, dom: hostShared['@crab-dev/aot-dom'].version, shared: true, jsx: true, wakeCss: true, cssModules: true, image: true, lazy: true }
}
