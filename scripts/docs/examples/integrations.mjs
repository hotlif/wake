import assert from 'node:assert/strict'
import { readdirSync, existsSync } from 'node:fs'
import { join } from 'node:path'
import { dev, nodeServer, project, read, serve, wake, write, run, work, expectExit } from './fixtures.mjs'
import { files, sample, snippets } from './blocks.mjs'

export function styleImports() {
  const dir = project('style-imports')
  const component = 'node_modules/@crab-dev/rc-demo/'
  const theme = 'node_modules/@example/ui-demo/'
  write(dir, component + 'package.json', JSON.stringify({ name: '@crab-dev/rc-demo', type: 'module' }))
  write(dir, component + 'esm/card.mjs', 'export const card = "Card"')
  write(dir, component + 'cjs/button.cjs', 'exports.button = "Button"')
  write(dir, component + 'css/card.css', ':root { --docs-card: yes }')
  write(dir, component + 'css/button.css', ':root { --docs-button: yes }')
  write(dir, component + 'css/unused.css', ':root { --docs-unused: yes }')
  write(dir, theme + 'package.json', JSON.stringify({ name: '@example/ui-demo', type: 'module', main: 'index.js' }))
  write(dir, theme + 'index.js', 'export const title = "Theme"')
  write(dir, theme + 'dist/theme.css', ':root { --docs-theme: yes }')
  write(dir, 'src/main.ts', `
import { card } from "@crab-dev/rc-demo/esm/card.mjs"
import { button } from "@crab-dev/rc-demo/cjs/button.cjs"
import { title } from "@example/ui-demo"
document.body.textContent = [card, button, title].join(" ")`)
  const rules = snippets('reference/configuration/project', 'toml').filter(code => code.includes('auto_import_style'))
  assert.equal(rules.length, 2)
  const [custom, disabled] = rules
  for (const [name, config, expected] of [
    ['default', '', ['button', 'card']],
    ['custom', custom, ['button', 'card', 'theme']],
    ['disabled', disabled, []],
  ]) {
    write(dir, 'wake.config.toml', sample('start/how-it-works', 'wake.config.toml') + config)
    wake(dir, 'build', '--outdir', name)
    const output = join(dir, name)
    const css = readdirSync(output, { recursive: true }).filter(f => f.endsWith('.css'))
      .map(f => read(join(output, f))).join('\n')
    const styles = Array.from(css.matchAll(/--docs-(\w+)/g), match => match[1])
    assert.deepEqual(styles.sort(), expected, name)
  }
  console.log('ESM and CommonJS module styles, custom and disabled mappings OK')
}

export async function federation(browser) {
  const base = 'integration/federation'
  const components = 'integration/remote-aot-dom'
  const dir = project('federation')
  const remote = join(dir, 'remote')
  const host = join(dir, 'host')
  const shared = sample(components, 'host/wake.config.toml 与 remote/wake.config.toml')
  const { version } = JSON.parse(read(join(work, 'node_modules/@crab-dev/aot-dom/package.json')))
  assert.equal(snippets(components, 'bash')[0].trim(), 'npm install --save-exact @crab-dev/aot-dom@' + version)
  const tsconfig = JSON.parse(sample(base, 'host/tsconfig.json 与 remote/tsconfig.json'))
  for (const component of [false, true]) {
    if (component) {
      tsconfig.compilerOptions.jsx = 'preserve'
      tsconfig.compilerOptions.jsxImportSource = '@crab-dev/aot-dom'
    }
    for (const scope of ['remote', 'host']) {
      write(dir, scope + '/package.json', JSON.stringify({
        name: scope, private: true, dependencies: { '@crab-dev/aot-dom': version },
      }))
      write(dir, scope + '/tsconfig.json', JSON.stringify(tsconfig))
    }
    write(remote, 'src/greeting.ts', sample(base, 'remote/src/greeting.ts'))
    write(remote, 'src/entry.ts', sample(base, 'remote/src/entry.ts'))
    if (component) write(remote, 'src/Button.tsx', sample(components, 'remote/src/Button.tsx'))
    write(remote, 'wake.config.toml', sample(base, 'remote/wake.config.toml') +
      (component ? sample(components, 'remote/wake.config.toml') + shared : ''))
    await dev(remote, async endpoint => {
      const entry = component ? 'src/entry.tsx' : 'src/entry.ts'
      write(host, entry, sample(component ? components : base, 'host/' + entry))
      write(host, 'wake.config.toml', sample(base, 'host/wake.config.toml')
        .replaceAll('http://127.0.0.1:4174', endpoint).replace('src/entry.ts', entry) + (component ? shared : ''))
      if (!component) {
        wake(host, 'federation', 'init', '.')
        const [lifecycle, options] = snippets('reference/node-api/dev-server', 'ts', 2)
        // Supply the host's ephemeral ports and reuse the documented shutdown handlers.
        const source = lifecycle.replace(/const server = .*;/,
          options.replace('startDevServer({', 'startDevServer({ port: 5173,')
            .replaceAll('http://localhost:4174', endpoint))
        await nodeServer(host, source, '5173', async url => {
          assert((await fetch(url)).ok)
          assert(existsSync(join(host, '.wake/federation/types/index.d.ts')))
        })
      }
      await dev(host, async url => {
        const page = await browser.newPage()
        try {
          page.setDefaultTimeout(12000)
          await page.goto(url)
          await page.locator('button').click()
          await page.getByText(component ? '远程计数：1' : 'Hello, Wake').waitFor()
          for (const app of [host, remote]) {
            run(app, process.execPath, join(work, 'node_modules/typescript/bin/tsc'), '--noEmit')
          }
        } finally {
          await page.close()
        }
      })
    })
  }
  console.log('Federated module and AOT DOM button OK')
}

export async function isolated(browser) {
  const dir = project('isolated')
  files(dir, 'integration/remote-isolated')
  wake(dir, 'federation', 'build', '--components', 'components.json')
  const dist = join(dir, 'dist-federation')
  const lock = readdirSync(dist, { recursive: true }).find(f => f.endsWith('wake-components.lock.json'))
  assert(lock, 'Missing component lock')
  write(dir, 'host/src/wake-components.lock.json', read(join(dist, lock)))
  const host = join(dir, 'host')
  write(host, 'src/entry.js', `
document.body.innerHTML = '<div id="card"></div>'
import('./card').then(module => { window.disposeCard = module.dispose })`)
  write(host, 'wake.config.toml', '[html]\nentry="src/entry.js"')
  wake(host, 'build', '--outdir', 'dist')
  await serve(join(host, 'dist'), async url => {
    const page = await browser.newPage()
    try {
      page.setDefaultTimeout(12000)
      // Resolve the tutorial's placeholder origin locally, using the generated release and lock.
      await page.route('https://components.example.com/**', route => {
        const path = new URL(route.request().url()).pathname
        return route.fulfill({
          path: join(dist, path), headers: { 'access-control-allow-origin': '*' },
          contentType: path.endsWith('.mjs') ? 'text/javascript' : 'application/json',
        })
      })
      await page.goto(url)
      const iframe = page.locator('#card iframe')
      await iframe.contentFrame().getByText('选择另一件商品').click()
      assert.equal(await iframe.getAttribute('sandbox'), 'allow-scripts')
      assert(await iframe.evaluate(el => !el.hasAttribute('src') && el.contentDocument === null))
      await page.getByText('选择另一件商品').waitFor()
      await page.evaluate(() => window.disposeCard())
      await iframe.waitFor({ state: 'detached' })
      await page.getByText('选择另一件商品').waitFor({ state: 'detached' })
    } finally {
      await page.close()
    }
  })
  console.log('Isolated remote, host dialog and teardown OK')
}

export async function docsUI(browser) {
  const dir = project('custom-docs')
  files(dir, 'wake-docs/create-site', 'wake-docs/theming', 'wake-docs/ui', 'wake-docs/preview',
    'wake-docs/ui-content', 'wake-docs/ui-layout', 'wake-docs/ui-navigation', 'wake-docs/props-api')
  const config = [
    sample('wake-docs/create-site', 'wake.config.toml'),
    sample('wake-docs/theming', 'wake.config.toml'),
    sample('wake-docs/ui', 'wake.config.toml 中的 Docs 配置'),
    sample('wake-docs/preview', 'wake.config.toml 中的 Docs 配置'),
  ].map(text => text.replace('[docs]', '').replace('source_dir = "docs"', '')).join('\n')
  write(dir, 'wake.config.toml', '[docs]\nsource_dir = "docs"\n' + config)
  write(dir, 'docs/index.mdx', sample('wake-docs/create-site', 'docs/index.mdx') +
    '\n' + snippets('wake-docs/props-api', 'mdx')[0].replace('../../src/', '../src/'))
  files(dir, 'wake-docs/pages-and-navigation')
  for (const name of ['install', 'configuration']) {
    write(dir, 'docs/guide/' + name + '.mdx', name === 'install' ? snippets('wake-docs/mdx', 'mdx')[0] : sample('wake-docs/create-site', 'docs/index.mdx').replaceAll('My Docs', name))
  }
  for (const variant of ['ui', 'crab-ui', 'reference']) {
    let ui = variant === 'reference' ? snippets('reference/docs-ui', 'tsx')[0] : sample('wake-docs/' + variant, 'site/ui.tsx')
    if (variant === 'ui') {
      const modules = ['shell', 'navigation', 'dialogs', 'states', 'code', 'api-table', 'demo']
      const imports = modules.map((name, n) => 'import * as m' + n + ' from "./' + name + '"').join('\n')
      const slots = 'Root: m0.Root, Layout: m0.Layout, Page: m0.Page, ...m1, ...m2, ...m3, ...m4, ...m5, ...m6'
      ui = imports + '\n' + ui.replace('{ Header }', '{ Header, ' + slots + ' }')
    }
    write(dir, 'site/ui.tsx', ui)
    wake(dir, 'docs', 'build', '.', '--outdir', 'docs-dist')
    await serve(join(dir, 'docs-dist'), async url => {
      const page = await browser.newPage()
      try {
        const errors = []
        page.on('pageerror', error => errors.push(error.message))
        page.setDefaultTimeout(8000)
        await page.goto(url)
        await page.locator('header').first().waitFor()
        if (variant !== 'reference') await page.locator('header button').first().click()
        await page.locator('h1').first().waitFor()
        assert.deepEqual(errors, [])
      } finally {
        await page.close()
      }
    })
  }
  console.log('Both document headers, theme, layout, preview and content slots OK')
}

// Use a real container but keep the delivery server on loopback. Fetch a known
// asset and exercise all three response branches from the reference handler.
export function delivery() {
  const dir = project('delivery')
  const page = 'reference/node-api/federation'
  const [build, init, lock] = snippets(page, 'ts', 3)
  write(dir, 'src/greeting.ts', sample('integration/federation', 'remote/src/greeting.ts'))
  write(dir, 'delivery.mjs', build + snippets(page, 'js')[0] + `
import assert from "node:assert/strict"
import { createServer } from "node:http"
import { once } from "node:events"
const server = createServer(serve)
server.listen(0, "127.0.0.1")
await once(server, "listening")
try {
  const origin = "http://127.0.0.1:" + server.address().port
  const manifest = origin + "/wake-federation.json"
  const response = await fetch(manifest)
  assert.equal(response.status, 200)
  assert.equal((await response.json()).name, "catalog")
  assert.equal((await fetch(origin + "/unknown")).status, 404)
  assert.equal((await fetch(manifest, { headers: { "Accept-Encoding": "*;q=0, identity;q=0" } })).status, 406)
  assert.equal(await (await fetch(manifest, { method: "HEAD" })).text(), "")
} finally {
  server.close()
  server.closeAllConnections()
}`)
  run(dir, process.execPath, 'delivery.mjs')
  write(dir, 'wake.config.toml', sample('integration/federation', 'remote/wake.config.toml'))
  write(dir, 'init.mjs', init)
  write(dir, 'lock.mjs', lock)
  assert.match(run(dir, process.execPath, 'init.mjs'), /created/)
  assert.match(run(dir, process.execPath, 'init.mjs'), /unchanged/)
  // A publisher without HTTPS remotes must reject lock generation, never write an empty lock.
  assert.match(expectExit(1, dir, process.execPath, 'lock.mjs'), /FED_CONFIG_INVALID/)
  assert(!existsSync(join(dir, 'wake-federation.lock')))
  console.log('Federation build, HTTP delivery, init and missing-remote rejection OK')
}

export function workspaces() {
  const dir = project('workspaces')
  const page = 'wake-docs/workspaces'
  const names = ['rc-button', 'rc-card']
  files(dir, 'wake-docs/create-site')
  write(dir, 'wake.config.toml', sample(page, '主站 wake.config.toml'))
  for (const name of names) {
    const sub = join(dir, 'components', name)
    files(sub, 'wake-docs/create-site', 'wake-docs/demos')
    write(sub, 'package.json', JSON.stringify({ name, private: true }))
    write(sub, 'src/index.ts', 'export const value = 1')
    wake(sub, 'docs', 'build', '.', '--mode', 'components', '--outdir', 'docs-dist')
    assert(existsSync(join(sub, 'docs-dist/index.html')))
  }
  wake(dir, 'docs', 'build', '.', '--outdir', 'docs-dist')
  for (const name of names) {
    const path = 'components/' + name + '/workbench/'
    assert(read(join(dir, 'docs-dist', path, 'index.html')).includes('/handbook/' + path))
  }
  console.log('Two standalone component workbenches and their aggregated base paths OK')
}
