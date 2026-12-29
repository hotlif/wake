// node -r ./.pnp.cjs scripts/conformance/check-aot-dom-consumer.mjs
// Requires Node 22+, a built AOT DOM package, Wake CLI and system Chrome.
import assert from 'node:assert/strict'
import { execFile, execFileSync } from 'node:child_process'
import { once } from 'node:events'
import { mkdirSync, mkdtempSync, readdirSync, readFileSync, rmSync, writeFileSync } from 'node:fs'
import { createServer } from 'node:http'
import { createRequire } from 'node:module'
import { tmpdir } from 'node:os'
import { join, resolve } from 'node:path'
import { promisify } from 'node:util'
import { checkAotDomPeers } from './check-aot-dom-peers.mjs'

import { checkerCompiler } from '../shared/native-typescript.mjs'
const require = createRequire(import.meta.url)
const ts = require('typescript/ast')
const { API, formatDiagnostics, ModuleKind, JsxEmit } = require('typescript/sync')
const wake = resolve(process.env.WAKE_CLI ?? 'target/debug/wake' + (process.platform === 'win32' ? '.exe' : ''))
const chrome = process.env.CHROME_PATH || process.env.WAKE_SYSTEM_BROWSER_PATH || (process.platform === 'win32'
  ? 'C:/Program Files/Google/Chrome/Application/chrome.exe' : 'google-chrome')
const runtime = '@crab-dev/aot-dom'
const read = file => readFileSync(file, 'utf8')
const write = (dir, file, source) => writeFileSync(join(dir, file), source)
const windows = process.platform === 'win32'
// The consumer must resolve installed packages, with no PnP or NODE_PATH fallback.
const env = { ...process.env, NODE_OPTIONS: '', NODE_PATH: '' }

const panel = `import { createContext, useState, useContext, useEffect, useSyncExternalStore, type Context, type Mountable } from '@crab-dev/aot-dom'
import { useProgressiveList, type ProgressiveList } from '@crab-dev/aot-dom/scheduler'
export function PanelList(props: { ready: (list: ProgressiveList<number>) => void }): Mountable {
  const list = useProgressiveList([1], { key: (id: number) => id })
  props.ready(list)
  return <span id="rows">{() => list.items().join('')}</span>
}
export const Theme: Context<string> = createContext('unknown')
const listeners = new Set<() => void>()
let suffix = ''
function subscribe(notify: () => void) {
  listeners.add(notify)
  return () => { listeners.delete(notify) }
}
export function publish(value: string): number {
  suffix = value
  for (const notify of listeners) notify()
  return listeners.size
}
interface CounterProps { step: number, disposed: () => void }
export function Counter(props: CounterProps): Mountable {
  const [count, setCount] = useState(0)
  const [label] = useState(() => (value: number) => '#' + value)
  const theme = useContext(Theme)
  const tag = useSyncExternalStore(subscribe, () => suffix)
  useEffect(() => () => props.disposed(), [])
  return <button id="counter" onClick={() => setCount(count + props.step)}>{theme}{label(count)}{tag}</button>
}
`

const application = `import { mount, useState, version } from '@crab-dev/aot-dom'
import { Theme, Counter, PanelList, publish } from 'panel'
import type { ProgressiveList } from '@crab-dev/aot-dom/scheduler'

let disposed = 0
let list: ProgressiveList<number>
function App() {
  const [changed, setChanged] = useState(false)
  return <Theme.Provider value={changed ? 'B' : 'A'}>
    <button id="switch" onClick={() => setChanged(true)}>Switch</button>
    <Counter step={changed ? 2 : 1} disposed={() => { disposed++ }} />
    <PanelList ready={value => { list = value }} />
  </Theme.Provider>
}
async function run() {
  const root = document.getElementById('root')!
  const close = mount(root, <App />)
  const button = document.getElementById('counter')!
  const texts = [button.textContent]
  for (const target of [button, document.getElementById('switch')!, button]) {
    target.click()
    await Promise.resolve()
    texts.push(button.textContent)
  }
  const subscriptions = publish('!')
  await Promise.resolve()
  texts.push(button.textContent)
  const retained = document.getElementById('counter') === button
  const complete = list.transition([2, 1])
  list.finish()
  const rows = document.getElementById('rows')!.textContent
  const interrupted = list.transition([])
  close()
  return [version, texts, retained, disposed, subscriptions, publish('late'), root.childNodes.length,
    rows, await complete, await interrupted]
}
run().then(result => document.title = JSON.stringify(result), error => document.title = String(error))
`

function npm(cwd, ...args) {
  return execFileSync(windows ? 'npm.cmd' : 'npm', [...args, '--offline', '--ignore-scripts'], {
    cwd, env, encoding: 'utf8', shell: windows, windowsHide: true,
  })
}

function pack(cwd, name) {
  const [metadata] = JSON.parse(npm(cwd, 'pack', '--json'))
  assert.equal(metadata.name, name)
  return metadata
}

// Independent of both the .d.ts and emitted JS. Removing the same name from
// both can still break an already compiled component library.
const publicValues = {
  '.': [
    'ErrorBoundary', 'Fragment', 'bind', 'createContext', 'createPortal', 'createTextCell',
    'flushSync', 'isMountable', 'keyed', 'mapElement', 'memo', 'mergeProps', 'mergeRefs',
    'mount', 'useBeforeUpdate', 'useCell', 'useContext', 'useContextReader', 'useEffect',
    'useExternalStoreReader', 'useId', 'useImperativeHandle', 'useLayoutEffect', 'useList',
    'useRef', 'useState', 'useSyncExternalStore', 'version',
  ],
  './jsx-runtime': [
    'Fragment', 'derive', 'hookArgs', 'jsx', 'jsxBasic', 'jsxBasicAttrs', 'jsxFields',
    'jsxHtml', 'jsxRecord', 'jsxRows', 'jsxTemplate', 'jsxs', 'mergeProps',
  ],
  './jsx-dev-runtime': ['Fragment', 'derive', 'hookArgs', 'jsxDEV', 'mergeProps'],
  './static': ['domTemplate', 'jsxStatic', 'jsxStaticAttrs', 'jsxText', 'mountDirect', 'mountMixed', 'mountScalar', 'mountStatic', 'mountText', 'scalarState', 'textState'],
  './scheduler': ['useProgressiveList'],
}

function typecheck(app) {
  const pkg = JSON.parse(read(join(app, 'node_modules', runtime, 'package.json')))
  const paths = Object.keys(publicValues)
  assert.deepEqual(Object.keys(pkg.exports).sort(), [...paths, './package.json'].sort())
  assert.equal(pkg.sideEffects, false)
  const imports = paths.map((path, i) => `import * as ns${i} from '${runtime}${path.slice(1)}'`)
  write(app, 'public.tsx', `${imports.join('\n')}
import * as panel from 'panel'
import { useExternalStoreReader } from '@crab-dev/aot-dom'
import { jsx, jsxRecord, jsxTemplate } from '@crab-dev/aot-dom/jsx-runtime'
import { jsxDEV } from '@crab-dev/aot-dom/jsx-dev-runtime'
import { jsxStatic, mountStatic, jsxText, mountScalar, scalarState } from '@crab-dev/aot-dom/static'
import { Counter } from 'panel'
// @ts-expect-error the generated library must not export its private subscription helper
import { subscribe } from 'panel'
// @ts-expect-error Counter's public signature uses this local interface without exposing it
import type { CounterProps } from 'panel'
const props = { step: 1, disposed: () => {} }
jsx(Counter, props)
jsxDEV(Counter, props)
mountStatic(document.body, jsxStatic('p', null))
mountStatic(document.body, jsxStatic('svg', { children: jsxStatic('circle', null) }))
jsxTemplate(['span', ['className', 0], 1], { get s0() { return 'live' }, s1: () => 'value' })
jsxRecord(['input', ['defaultValue', 0]], { s0: 'draft' }, true)
const [count, setCount] = scalarState(0)
mountScalar(document.body, jsxText('button', {
  get disabled() { return count() > 2 },
  onclick: () => setCount(count() + 1),
  children: () => count() + 1,
}))
const snapshot: () => number = useExternalStoreReader(() => () => {}, () => 1)
// @ts-expect-error published declarations must reject invalid step values
const bad = <Counter {...props} step="wrong" />
`)
  const api = new API({ tsserverPath: checkerCompiler(), cwd:app })
  try {
  const program = api.createProgram([join(app, 'index.tsx'), join(app, 'public.tsx')], {
    module: ModuleKind.NodeNext, target: ts.ScriptTarget.ES2022, types: [],
    jsx: JsxEmit.Preserve, jsxImportSource: runtime, noEmit: true, strict: true,
  })
  const errors = [...program.getProgramDiagnostics(), ...program.getGlobalDiagnostics(),
    ...program.getSyntacticDiagnostics(), ...program.getSemanticDiagnostics()]
  if (errors.length) throw Error(formatDiagnostics(errors, api))
  // Query the value side of every declared module namespace. Type-only
  // re-exports (including JSX) are deliberately absent from this list.
  const checker = program.getProject().checker
  const namespaces = {}
  for (const item of program.getSourceFile(join(app, 'public.tsx')).statements) {
    if (!ts.isImportDeclaration(item)) continue
    const bindings = item.importClause?.namedBindings
    if (!bindings || !ts.isNamespaceImport(bindings)) continue
    const values = checker.getPropertiesOfType(checker.getTypeAtLocation(bindings.name))
    namespaces[item.moduleSpecifier.text] = values.map(symbol => symbol.name).sort()
  }
  for (const path of paths) {
    assert.deepEqual(namespaces[runtime + path.slice(1)], publicValues[path], path)
  }
  return namespaces
  } finally {
    api.close()
  }
}

async function browser(app, expected, exercise) {
  const dist = join(app, 'dist')
  const chunks = readdirSync(dist, {recursive:true}).map(file => file.replaceAll('\\','/')).filter(file => file.endsWith('.js'))
  let html = read(join(dist, 'index.html'))
  // A probe in the application module would invalidate the closed-mount proof.
  if (exercise) html = html.replace('</body>', `<script>
    addEventListener('load', async () => {
      document.title = JSON.stringify(await (${exercise})())
    })
  </script></body>`)
  const files = new Map([['/', html]])
  for (const file of chunks) files.set('/' + file, read(join(dist, file)))
  const server = createServer((request, response) => {
    const url = new URL(request.url, 'http://localhost/').pathname
    if (!files.has(url)) return response.writeHead(404).end()
    response.setHeader('Content-Type', url === '/' ? 'text/html' : 'text/javascript')
    response.end(files.get(url))
  }).listen(0, '127.0.0.1')
  await once(server, 'listening')
  try {
    const { stdout } = await promisify(execFile)(chrome, [
      '--headless=new', '--no-first-run', '--disable-background-networking',
      '--user-data-dir=' + join(app, 'profile'), '--virtual-time-budget=4000', '--dump-dom',
      'http://127.0.0.1:' + server.address().port + '/',
    ], { windowsHide: true, timeout: 30000 })
    const output = stdout.match(/<title>(.*?)<\/title>/s)?.[1]
    assert.equal(output, JSON.stringify(expected), stdout.slice(0, 1000))
  } finally { server.close() }
}

async function check(root) {
  const lib = join(root, 'lib')
  const app = join(root, 'app')
  mkdirSync(lib)
  mkdirSync(app)
  const { filename, version } = pack(resolve('npm/aot-dom'), runtime)
  write(lib, 'package.json', JSON.stringify({
    name: 'panel', version: '1.0.0', type: 'module',
    peerDependencies: { [runtime]: version }, files: ['esm', 'cjs', 'declarations'],
    exports: { '.': { types: './declarations/index.d.ts', import: './esm/index.mjs', require: './cjs/index.cjs' } },
  }))
  mkdirSync(join(lib, 'src'))
  write(lib, 'src/index.tsx', panel)
  execFileSync(wake, ['library', 'build', '.', '--entry', 'src/index.tsx'], { cwd: lib, env })
  for (const file of ['esm/index.mjs', 'cjs/index.cjs']) {
    const js = read(join(lib, file))
    assert.match(js, /['"]@crab-dev\/aot-dom['"]/)
    assert.match(js, /['"]@crab-dev\/aot-dom\/jsx-runtime['"]/)
    assert.match(js, /['"]@crab-dev\/aot-dom\/scheduler['"]/)
    assert.match(js, /\buseCell\b/)
    assert.match(js, /\buseExternalStoreReader\b/)
  }
  const packed = pack(lib, 'panel')
  write(app, 'package.json', JSON.stringify({
    private: true, type: 'module',
    dependencies: { [runtime]: 'file:../' + filename, panel: 'file:../' + packed.filename },
  }))
  npm(app, 'install', '--no-fund', '--no-audit', '--strict-peer-deps')
  checkAotDomPeers([app, join(app, 'node_modules', 'panel')], env, { scheduler: true })
  // Check the installed ESM graph independently of minification markers.
  // Refuse the resolved file, including relative imports into the same file.
  execFileSync(process.execPath, ['--input-type=module', '-e', `
    import assert from 'node:assert/strict'
    import { register } from 'node:module'
    const blocked = import.meta.resolve('@crab-dev/aot-dom/scheduler')
    const loader = 'export function load(url, ctx, next) { if (url === ' + JSON.stringify(blocked) +
      ') throw Error("blocked scheduler"); return next(url, ctx) }'
    register('data:text/javascript,' + encodeURIComponent(loader))
    const core = await import('@crab-dev/aot-dom')
    assert.equal(typeof core.keyed, 'function')
    await assert.rejects(import('panel'), /blocked scheduler/)
  `], { cwd: app, env, stdio: 'inherit' })
  write(app, 'index.tsx', application)
  write(app, 'index.html', '<!doctype html><html><head></head><body><div id="root"></div></body></html>')
  write(app, 'wake.config.toml', '[html]\nentry = "index.tsx"\ntemplate = "index.html"\n')
  const expected = typecheck(app)
  execFileSync(process.execPath, ['--input-type=module', '-e', `
    import assert from 'node:assert/strict'
    import { createRequire } from 'node:module'
    import { version } from '@crab-dev/aot-dom'
    const require = createRequire(import.meta.url)
    assert.equal(require('@crab-dev/aot-dom/package.json').version, version)
    assert.equal(typeof require('panel').Counter, 'function')
    for (const [name, expected] of Object.entries(JSON.parse(process.argv[1]))) {
      assert.deepEqual(Object.keys(await import(name)).sort(), expected, name)
    }
  `, JSON.stringify(expected)], { cwd: app, env, stdio: 'inherit' })
  execFileSync(wake, ['build'], { cwd: app, env })
  await browser(app, [version, ['A#0', 'A#1', 'B#1', 'B#3', 'B#3!'], true, 1, 1, 0, 0, '21', 'completed', 'cancelled'])

  // Build against the installed tarball again to exercise compiler-only
  // imports that aren't used by the shared component above.
  async function closed(body, expected, exercise, imports = '') {
    write(app, 'index.tsx', `import { mount, useState } from '@crab-dev/aot-dom'
      ${imports}
      function App() { ${body} }
      mount(document.getElementById('root')!, <App />)`)
    execFileSync(wake, ['build'], { cwd: app, env })
    await browser(app, expected, exercise)
  }
  // Preserve both generations of template calls through a production build.
  await closed(`const [read, set] = useCell('before')
    return <main>
      <button onClick={() => set('after')}>Update</button>
      {jsxTemplate(['span', ['className', 0], 1], { get s0() { return read() }, s1: read })}
      {jsxRecord(['input', ['defaultValue', 0]], { s0: 'draft' }, true)}
    </main>`,
  ['before', 'after', 'after', true, 'edited'], async () => {
    const span = document.querySelector('span')
    const input = document.querySelector('input')
    const before = span.textContent
    input.value = 'edited'
    document.querySelector('button').click()
    await Promise.resolve()
    return [before, span.textContent, span.className, input === document.querySelector('input'), input.value]
  }, `import { useCell } from '@crab-dev/aot-dom'
    import { jsxTemplate, jsxRecord } from '@crab-dev/aot-dom/jsx-runtime'`)
  await closed(`const [n, set] = useState(0)
    return <button data-count={n} disabled={n >= 2} onClick={() => set(n + 1)}>{n + 1}</button>`,
  ['1', '3', '2', true, true], async () => {
    const button = document.querySelector('button')
    const text = button.firstChild
    const initial = text.data
    button.click()
    button.click()
    await Promise.resolve()
    button.click()
    await Promise.resolve()
    return [initial, text.data, button.dataset.count, button.disabled, button.firstChild === text]
  })
  await closed(`const [a, setA] = useState(0), [b, setB] = useState(2)
    return <div>
      <button title={a+b} onClick={() => setA(a ? 0 : 1)}>{a ? b : 0}</button>
      <button onClick={() => setB(b+1)}>{b+b}</button>
    </div>`,
  [['0', '2', '4'], ['2', '3', '4'], ['3', '4', '6'], ['0', '3', '6'], ['0', '4', '8']], async () => {
    const [toggle, increment] = document.querySelectorAll('button')
    const values = () => [toggle.textContent, toggle.title, increment.textContent]
    const result = [values()]
    for (const button of [toggle, increment, toggle, increment]) {
      button.click()
      await Promise.resolve()
      result.push(values())
    }
    return result
  })
  await closed(`const [n, set] = useState(0)
    return <label className="row" htmlFor={n} onKeyDown={() => set(1)} onKeydown={() => set(n+2)}>{n+1}</label>`,
  ['row', '0', '2', '3'], async () => {
    const label = document.querySelector('label')
    const initial = label.htmlFor
    label.dispatchEvent(new Event('keydown'))
    await Promise.resolve()
    return [label.className, initial, label.htmlFor, label.textContent]
  })
  // Card is a single shared program with two independent state frames.
  await closed(`return <main><Card/><Card/></main>`,
  ['Count0+2', 'Count3+4', '4', '1', 'card', true], async () => {
    const [first, second] = document.querySelectorAll('article')
    const [toggle, increment] = second.querySelectorAll('button')
    const text = toggle.firstChild
    increment.click()
    await Promise.resolve()
    toggle.click()
    await Promise.resolve()
    return [first.textContent, second.textContent, second.title, toggle.dataset.x, second.className, toggle.firstChild === text]
  }, `function Card() {
    const [n, set] = useState(0), [b, change] = useState(2)
    return <article className="card" title={n+b}><header>Count</header><div>
      <button onClick={() => set(n ? 0 : 1)} data-x={n}>{n ? b : 0}</button>
      <button onClick={() => change(b+1)}>+</button>
    </div><footer>{n+b}</footer></article>
  }`)
  await closed(`const [text, set] = useState('')
    return <div><input value={text} onInput={e => set(e.currentTarget.value)} /><label>{text}</label></div>`,
  ['draft', 'draft', true], async () => {
    const input = document.querySelector('input')
    input.focus()
    input.value = 'draft'
    input.dispatchEvent(new Event('input'))
    await Promise.resolve()
    return [input.value, document.querySelector('label').textContent, document.activeElement === input]
  })
  await closed(`const [n, set] = useState(1)
    return <main><button onClick={() => set(n + 1)}>next</button>
      <div className={n === 1 ? 'row' : 'active'} role="listitem" data-id={n}>
        <button type="button" aria-pressed={n === 2}>{n}</button>
        <span>{n}</span><span>{n}</span><strong>{n}</strong>
        <input aria-label={'Note ' + n} defaultValue={'note' + n} />
      </div></main>`,
  ['note1', 'note2', 'draft', true, '2', 'true', 'Note 2', '2'], async () => {
    const row = document.querySelector('[role=listitem]')
    const input = row.querySelector('input')
    const initial = input.value
    input.value = 'draft'
    document.querySelector('button').click()
    await Promise.resolve()
    return [initial, input.defaultValue, input.value, input === document.querySelector('input'), row.dataset.id,
      row.querySelector('button').getAttribute('aria-pressed'), input.getAttribute('aria-label'), row.querySelector('strong').textContent]
  })
  await closed(`const list = useProgressiveList([1,2,3], { key: id => id, batchSize: 1 })
    return <button onClick={() => { list.transition([3,2,1]); list.finish() }}>{() => list.items().join('')}</button>`,
  ['123', '321'], async () => {
    const button = document.querySelector('button')
    const initial = button.textContent
    button.click()
    return [initial, button.textContent]
  }, "import { useProgressiveList } from '@crab-dev/aot-dom/scheduler'")
  await closed(`const list = useProgressiveList([], { key: id => id, batchSize: 4, frameBudgetMs: 32 })
    return <button aria-busy={list.pending} onClick={() => list.transition([1,2,3,4,5,6,7,8,9])}>{() => list.items().join('')}</button>`,
  ['1234', '123456789', 'false'], async () => {
    const button = document.querySelector('button')
    button.click()
    await new Promise(resolve => setTimeout(resolve, 0))
    const first = button.textContent
    // Chrome's virtual-time DOM dump can finish without a rendering frame.
    // Timer tasks must still deliver every intermediate commit.
    for (let i = 0; i < 60 && button.getAttribute('aria-busy') === 'true'; i++) {
      await new Promise(resolve => setTimeout(resolve, 0))
    }
    return [first, button.textContent, button.getAttribute('aria-busy')]
  }, "import { useProgressiveList } from '@crab-dev/aot-dom/scheduler'")
  console.log('AOT DOM ' + version + ' tarballs passed peer, ESM, CJS, type and production Chrome checks')
}

const root = mkdtempSync(join(tmpdir(), 'wake-aot-consumer-'))
env.npm_config_pack_destination = root
try { await check(root) }
finally { rmSync(root, { recursive: true, force: true, maxRetries: 5 }) }
