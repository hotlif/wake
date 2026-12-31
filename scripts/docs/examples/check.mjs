import { excerpts } from './excerpts.mjs'
import { tests } from './testing.mjs'
import { testApi, docsReports, library, modules, buildApi, lint } from './release.mjs'
import { docsUI, federation, isolated, delivery, styleImports, workspaces } from './integrations.mjs'
import assert from 'node:assert/strict'
import { existsSync, readdirSync } from 'node:fs'
import { join } from 'node:path'
import { dev, nodeServer, launch, project, read, run, serve, wake, work, write } from './fixtures.mjs'
import { files, sample, sections, snippets, validate, verifyCoverage } from './blocks.mjs'
import { checkSite } from './site.mjs'

const build = (dir, ...args) => wake(dir, 'build', '--outdir', 'dist', ...args)
const typecheck = dir => run(dir, process.execPath, join(work, 'node_modules/typescript/bin/tsc'), '--noEmit')
const starter = 'start/create-aot-dom-app'
const intro = 'start/how-it-works'
const api = 'app/aot-dom-api'
function app(name, ...pages) {
  const dir = project(name)
  files(dir, starter, ...pages)
  return dir
}
async function visit(dir, check, output = 'dist') {
  const page = await browser.newPage()
  const errors = []
  page.setDefaultTimeout(9000)
  page.on('pageerror', error => errors.push(error.message))
  const logs = []
  page.on('console', msg => logs.push(msg.text()))
  try {
    await serve(join(dir, output), async url => {
      await page.goto(url)
      await check(page, logs)
      assert.deepEqual(errors, [], dir)
    })
  } finally {
    await page.close()
  }
}

async function quickStart() {
  const dir = project('hello')
  const [, commands] = snippets('start/next-steps', 'bash')
  assert.equal(commands.trim(), 'npx wake bundle main.ts --outfile out/main.js\nnode out/main.js')
  files(dir, 'start/next-steps')
  wake(dir, 'bundle', 'main.ts', '--outfile', 'out/main.js')
  assert.equal(run(dir, process.execPath, 'out/main.js').trim(), 'Hello, Wake')
  files(dir, intro)
  assert.equal(snippets('app/production-build', 'bash')[0].trim(), 'npx wake build --outdir dist')
  write(dir, 'public/guide.pdf', 'public fixture')
  build(dir)
  assert.equal(read(join(dir, 'dist/assets/public/guide.pdf')), 'public fixture')
  assert(existsSync(join(dir, 'dist/wake-sw.js')))
  await visit(dir, async page => {
    assert.equal(await page.innerText('body'), 'Hello, Wake')
    await page.setContent(sample('app/assets', '链接固定公开文件'))
    const guide = await page.locator('a').getAttribute('href')
    assert.equal(await (await fetch(new URL(guide, page.url()))).text(), 'public fixture')
  })
  wake(dir, 'build', '--outdir', 'debug-dist', '--sourcemap')
  assert.equal(read(join(dir, 'debug-dist/guide.pdf')), 'public fixture')
  assert(!existsSync(join(dir, 'debug-dist/wake-sw.js')))
  assert(readdirSync(join(dir, 'debug-dist'), { recursive: true }).some(f => f.endsWith('.map')))
  await visit(dir, async page => assert.equal(await page.innerText('body'), 'Hello, Wake'), 'debug-dist')

  const poly = project('polyfill')
  files(poly, 'reference/configuration/project')
  build(poly)
  await visit(poly, async (page, logs) => {
    const sorted = msg => /1, ?2/.test(msg.text())
    if (!logs.some(line => /1, ?2/.test(line))) await page.waitForEvent('console', sorted)
  })
  const pnp = project('pnp')
  files(pnp, 'reference/configuration/project')
  // Use the exact package bytes npm ci verified, without a second registry resolution.
  write(pnp, 'package.json', JSON.stringify({
    name: 'pnp', private: true, packageManager: JSON.parse(read('package.json')).packageManager,
    dependencies: { '@crab-dev/wake-polyfill': 'file:../node_modules/@crab-dev/wake-polyfill' },
    resolutions: { 'core-js': 'file:../node_modules/core-js' },
  }))
  write(pnp, 'yarn.lock', '')
  write(pnp, '.yarnrc.yml', read('.yarnrc.yml') + '\nenableNetwork: false\n')
  run(pnp, 'corepack', 'yarn', 'install', '--no-immutable')
  build(pnp)
  console.log('Quick start → app → public/Source Map; npm and strict PnP polyfill OK')
}

async function cache() {
  const dir = project('cache')
  files(dir, intro, 'app/browser-cache')
  write(dir, 'public/guide.pdf', 'public fixture')
  write(dir, 'wake.config.toml', snippets('app/browser-cache', 'toml')[0] + sample(intro, 'wake.config.toml'))
  build(dir)
  assert(read(join(dir, 'dist/wake-sw.js')).includes(String(128 * 1024 * 1024)))
  assert(readdirSync(join(dir, 'dist/assets'), { recursive: true }).some(f => f.endsWith('m.bin')))
  await visit(dir, async page => {
    const url = page.url()
    await page.evaluate(() => Promise.race([
      navigator.serviceWorker.ready.then(registration => {
        const worker = registration.active
        if (worker.state === 'activated') return
        return new Promise(resolve => {
          worker.onstatechange = () => { if (worker.state === 'activated') resolve() }
        })
      }),
      new Promise((_, reject) => setTimeout(() => reject(Error('Worker activation timeout')), 10000)),
    ]))
    // The installing tab isn't controlled. Exercise a fresh visit after activation.
    await page.goto('about:blank')
    async function load(version) {
      await page.goto(url)
      assert.equal(await page.evaluate(() => navigator.serviceWorker.controller?.scriptURL), url + 'wake-sw.js')
      await page.locator('button').click()
      await page.getByText('报表 v' + version).waitFor()
    }
    await load(1)
    const guide = '/assets/public/guide.pdf'
    assert.equal(await page.evaluate(async path => (await fetch(path)).text(), guide), 'public fixture')
    // The worker commits both entries asynchronously after returning the network response.
    await page.waitForFunction(async path => {
      const keys = await (await caches.open('wake-v84:' + location.origin + '/')).keys()
      const paths = keys.map(request => new URL(request.url).pathname)
      return paths.includes(path) && paths.some(p => p.endsWith('/m.bin'))
    }, guide)
    await load(1)
    const stats = snippets('reference/configuration/docs', 'js')[0]
    const result = page.waitForEvent('console', message => message.type() === 'table')
    await page.evaluate(stats)
    const data = await (await result).args()[0].jsonValue()
    assert(data.hits > 0, JSON.stringify(data))
    const report = sample('app/browser-cache', 'src/report.ts')
    write(dir, 'src/report.ts', report.replace('v1', 'v2'))
    build(dir)
    await load(2)
  })
  console.log('Public file and shard caches, revisit and updated dynamic import OK')
}

async function counter() {
  const dir = app('counter')
  assert.equal(sample('start/tour', 'wake.config.toml'), sample(starter, 'wake.config.toml'))
  for (const name of ['Counter.tsx', 'Counter.test.tsx']) {
    assert.equal(sample('start/tour', name), sample('start/tour', 'src/' + name))
  }
  const scripts = JSON.parse(sample(starter, 'package.json 中的 scripts'))
  const ci = JSON.parse(sample('app/ci', 'package.json 中的 scripts'))
  assert.equal(ci.typecheck, scripts.typecheck)
  assert.equal(ci.build, scripts.build)
  assert.equal(ci.test, snippets('testing/ci', 'bash')[0].trim().slice(4))
  assert.equal(ci['docs:build'], JSON.parse(sample('wake-docs/deployment', 'package.json 中的脚本'))['docs:build'])
  assert.equal(scripts.typecheck, 'tsc --noEmit')
  assert.equal(scripts.build, 'wake build --outdir dist')
  write(dir, 'package.json', JSON.stringify({ name: 'counter', scripts }))
  typecheck(dir)
  build(dir)
  await visit(dir, async page => {
    await page.locator('button').click()
    await page.getByText('点击次数：1').waitFor()
    await page.reload()
    await page.getByText('点击次数：0').waitFor()
  })
  files(dir, 'app/project-structure', 'testing/dom')
  typecheck(dir)
  write(dir, 'wake.config.toml', sample(starter, 'wake.config.toml') + sample('app/dev-server', 'wake.config.toml 中的开发服务配置'))
  await dev(dir, async url => {
    const page = await browser.newPage()
    try {
      page.setDefaultTimeout(10000)
      await page.goto(url)
      await page.locator('button').click()
      await page.getByText('点击次数：1').waitFor()
      let reloads = 0
      page.on('framenavigated', () => reloads++)
      const code = sample('app/project-structure', 'src/Counter.tsx')
      write(dir, 'src/Counter.tsx', code.replace('点击次数', '当前次数'))
      await page.getByText('当前次数：1').waitFor()
      assert.equal(reloads, 0)
    } finally {
      await page.close()
    }
  })
  console.log('Counter, type checking and hot replacement OK')
}

async function bindings() {
  const dir = app('bindings', api)
  typecheck(dir)
  build(dir)
  await visit(dir, async (page, logs) => {
    const button = await page.waitForSelector('button')
    for (let i = 0; i < 2; i++) {
      logs.length = 0
      await button.click()
      await page.waitForFunction(n => document.querySelector('button').title === '次数 ' + n, i + 1)
      assert.deepEqual(logs.filter(l => l.startsWith('提交前')), ['提交前 次数 ' + i])
    }
  })
  write(dir, 'src/entry.tsx', 'import { mount } from "@crab-dev/aot-dom"\nimport { Rows } from "./Rows"\nmount(document.body, <Rows />)')
  build(dir)
  await visit(dir, async page => {
    const first = await page.waitForSelector('li')
    await page.locator('button').click()
    assert(await first.evaluate(el => el === document.querySelectorAll('li')[1]))
  })
  console.log('Getter, spread, pre-commit and keyed row identity OK')
}

async function styles() {
  const dir = app('styles', 'styles/dynamic-values', 'styles/local-styles', 'styles/global-styles', 'styles/static-boundary')
  const demo = read('docs/examples/styles/local-styles.demo.tsx')
  assert.equal(demo.slice(demo.indexOf('const card =')).replace('export default function LocalStylesDemo', 'export function Card'),
    sample('styles/local-styles', 'card.tsx').split('\n\n').slice(1).join('\n\n'))
  write(dir, 'src/Item.tsx', snippets('styles/composition', 'tsx')[0])
  write(dir, 'src/entry.tsx', snippets('styles/animation', 'tsx')[0] + `
import { mount } from "@crab-dev/aot-dom"
import { Meter } from "../meter"
import { Card } from "../card"
import { Item } from "./Item"
import { StaticCard } from "./StaticCard"
import "./global-styles"
mount(document.body, <main className={panel}>
  <Card /><StaticCard /><Item active={true} small={true} />
  <section><Meter color="#2563eb" value={0.5} /></section>
</main>)`)
  typecheck(dir)
  build(dir)
  await visit(dir, async page => {
    await page.waitForSelector('article > h2')
    const meter = page.locator('section > div')
    assert.deepEqual(await meter.evaluate(el => [
      el.getBoundingClientRect().height, el.getBoundingClientRect().width / el.parentElement.clientWidth, getComputedStyle(el).backgroundColor,
    ]), [8, 0.5, 'rgb(37, 99, 235)'])
    assert.equal(await page.getByText('固定间距').evaluate(el => getComputedStyle(el).padding), '8px')
  })
  console.log('CSS modules, animation, variables and computed dimensions OK')
}

async function packages() {
  const docs = project('site')
  files(docs, 'wake-docs/create-site', 'wake-docs/demos')
  write(docs, 'docs/index.mdx', sample('wake-docs/create-site', 'docs/index.mdx') + '\n' + snippets('wake-docs/demos', 'mdx')[0])
  wake(docs, 'docs', 'build', '.', '--outdir', 'docs-dist')
  await visit(docs, async page => {
    const button = page.frameLocator('iframe').locator('button')
    await button.click()
    assert.match(await button.innerText(), /已点击 1 次/)
  }, 'docs-dist')
  const [imports, buildDocs, testDocs] = snippets('reference/node-api/docs', 'ts', 3)
  write(docs, 'build.mjs', imports + buildDocs)
  run(docs, process.execPath, 'build.mjs')
  // Baselines live only in this temporary tutorial, never overwrite reviewed site snapshots.
  docsReports(docs)
  write(docs, 'test.mjs', testDocs)
  run(docs, process.execPath, 'test.mjs')
  console.log('Standalone Docs CLI/API with embedded demo OK')
}

async function components() {
  const dir = app('hooks', 'app/aot-dom-typescript', 'start/existing-project')
  const hooks = snippets('app/aot-dom', 'tsx', 5)
  const scope = snippets('app/aot-dom-scope', 'tsx', 3)
  const examples = {
    Cart: hooks[1], ProductList: hooks[2], Price: hooks[3],
    Picker: scope[0], ScrollArea: scope[1], Action: scope[2],
    Account: snippets('app/aot-dom-typescript', 'tsx')[0],
  }
  for (const [component, code] of Object.entries(examples)) {
    write(dir, 'src/' + component + '.tsx', code.replace('\nfunction ' + component + '(', '\nexport function ' + component + '('))
  }
  write(dir, 'src/entry.tsx', Object.keys(examples).map(c => 'import { ' + c + ' } from "./' + c + '"').join('\n') + `
import { Message } from "./Message"
import { mount } from "@crab-dev/aot-dom"
const products = [{id:1,name:"apple",price:2},{id:2,name:"pear",price:3}]
mount(document.body, <main>
  <Message title="通知" /><Cart products={products} /><ProductList products={products} />
  <Price amount={3} currency="CNY" /><Picker /><ScrollArea entries="条目" />
  <Action onClick={() => { document.body.dataset.clicked = "yes" }} /><Account />
</main>)`)
  typecheck(dir)
  build(dir)
  await visit(dir, async page => {
    await page.locator('input').first().fill('pear')
    await page.getByText('1 件，共 3 元').waitFor()
    await page.locator('input').last().fill('apple')
    await page.getByText('总价 2').waitFor()
    await page.getByText('深色').click()
    await page.getByText('dark').waitFor()
    await page.getByText('ADA').click()
    await page.getByText('未登录').waitFor()
    await page.getByText('执行').click()
    assert.equal(await page.locator('body').getAttribute('data-clicked'), 'yes')
  })
  write(dir, 'src/entry.tsx', hooks[0])
  build(dir)
  await visit(dir, async page => {
    await page.locator('button').click()
    assert.equal(await page.locator('button').innerText(), '2')
  })
  const ts7 = project('ts7')
  write(ts7, 'src/assets.d.ts', sample(starter, 'src/assets.d.ts'))
  files(ts7, 'app/project-structure', 'app/aot-dom-typescript')
  write(ts7, 'scripts/typecheck-ts7.mjs', sample('app/aot-dom-typescript', 'scripts/typecheck-ts7.mjs'))
  run(ts7, process.execPath, 'scripts/typecheck-ts7.mjs')
  console.log('Derived values, context, event forwarding, TypeScript 6 and 7 OK')
}

async function resources() {
  const dir = app('assets', 'app/project-structure', 'app/assets', 'app/performance', 'integration/build-pipeline')
  const alias = 'app/aliases-and-proxy'
  const [paths, proxy] = sections(alias, 'wake.config.toml', 2)
  const config = JSON.parse(sample(starter, 'tsconfig.json'))
  Object.assign(config.compilerOptions, JSON.parse(sample(alias, 'TypeScript 路径配置')))
  write(dir, 'tsconfig.json', JSON.stringify(config))
  write(dir, 'src/logo.svg', '<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16"/>')
  write(dir, 'src/editor.worker.ts', 'postMessage("ready")')
  write(dir, 'src/load.ts', sample('app/performance', '按需功能调用') + sample('app/modules', '按需加载功能'))
  write(dir, 'src/entry.tsx', `
import { mount } from "@crab-dev/aot-dom"
import { Counter } from "@/Counter"
import { Logo } from "./Logo"
import { loadReport, showReport } from "./load"
import "./editor"
mount(document.body, <div><Logo /><Counter /></div>)
Promise.all([loadReport(), showReport()]).then(([a,b]) => { if (a === b) document.title = a })`)
  write(dir, 'wake.config.toml', sample(starter, 'wake.config.toml') + paths)
  typecheck(dir)
  build(dir)
  await visit(dir, async page => {
    await page.waitForFunction(() => document.title === '报告已加载' && document.images[0].naturalWidth > 0)
  })
  await nodeServer(dir, sample(alias, 'tools/api.mjs'), '3000', async backend => {
    write(dir, 'wake.config.toml', sample(starter, 'wake.config.toml') + paths + proxy.replace('http://127.0.0.1:3000', backend))
    await nodeServer(dir, sample('integration/build-pipeline', 'tools/dev.mjs'), '5173', async url => {
      const response = await fetch(url + '/api/health')
      assert.deepEqual(await response.json(), { path: '/health', ok: true })
    })
  })
  console.log('Aliases, proxy, Node dev server, Worker and report import OK')
}

validate()
const browser = await launch()
try {
  const tasks = [
    quickStart, cache, counter, bindings, styles, styleImports, excerpts, testApi, library, modules, buildApi, lint,
    packages, tests, components, resources, docsUI, workspaces, isolated, delivery, federation, checkSite,
  ]
  const selected = tasks.filter(task => !process.argv[3] || task.name === process.argv[3])
  assert(selected.length, 'Unknown scenario ' + process.argv[3])
  for (const task of selected) {
    console.log('Checking', task.name)
    try {
      await task(browser, process.argv[2] ?? 'docs-dist')
    } catch (error) {
      console.error(task.name, error.stack)
      process.exitCode = 1
    }
  }
  if (!process.argv[3]) verifyCoverage()
} finally {
  await browser.close()
}
