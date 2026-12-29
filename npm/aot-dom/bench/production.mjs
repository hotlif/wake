import { browserOutput } from './browser-output.mjs'
import { spawnSync } from 'node:child_process'
import { mkdirSync, mkdtempSync, readFileSync, writeFileSync } from 'node:fs'
import { join, resolve } from 'node:path'
import { fileURLToPath } from 'node:url'
import { brotliCompressSync, constants, gzipSync } from 'node:zlib'
import { checkProduction } from './production-budget.mjs'

const repo = fileURLToPath(new URL('../../../', import.meta.url))
const binary = resolve(process.argv[2] ?? join(repo, 'target/release', process.platform === 'win32' ? 'wake.exe' : 'wake'))
const output = join(repo, '.tmp/aot-dom')
mkdirSync(output, { recursive: true })
const scratch = mkdtempSync(join(output, 'production-'))
const version = JSON.parse(readFileSync(join(repo, 'npm/aot-dom/package.json'), 'utf8')).version
const fixture = join(repo, 'fixtures/aot-dom-ts-app')
const counter = `import { mount, useState } from '@crab-dev/aot-dom'
function Counter() {
  const [count, setCount] = useState(0)
  return <button onClick={() => setCount(count + 1)}>{count}</button>
}
`
const cases = {
  native: `const main = document.createElement('main')
const heading = document.createElement('h1')
const message = document.createElement('p')
heading.textContent = 'Wake'
message.textContent = 'Ready'
main.append(heading, message)
document.getElementById('root')!.append(main)`,
  static: `import { mount } from '@crab-dev/aot-dom'
mount(document.getElementById('root')!, <main><h1>Wake</h1><p>Ready</p></main>)`,
  decorated: `import { mount } from '@crab-dev/aot-dom'
mount(document.getElementById('root')!, <main id="app" className="page"><h1 title="Hello">Wake</h1><p role="status" data-state="ok">Ready</p></main>)`,
  defaults: `import { mount } from '@crab-dev/aot-dom'
mount(document.getElementById('root')!, <main {...{id: 'app', title: 'covered'}} title="Hello" />)`,
  layered: `import { mount } from '@crab-dev/aot-dom'
mount(document.getElementById('root')!, <main id="old" {...{ "id": "app", "data-kind": "old" }}
  {...{role: "main", "aria-label": "Inbox"}} data-kind="inbox" />)`,
  layeredCounter: counter.replace('<button ', '<button id="old" {...{id: "save", "data-kind": "old"}} data-kind="save" {...{"aria-label": "Save", title: "old"}} title={count} ') +
    `mount(document.getElementById('root')!, <Counter />)`,
  labeled: counter.replace('<button ', '<button className="primary" aria-label="Increment" ') +
    `mount(document.getElementById('root')!, <Counter />)`,
  counter: counter + `mount(document.getElementById('root')!, <Counter />)`,
  cell: counter.replaceAll('useState', 'useCell').replace('count + 1', 'count() + 1') +
    `mount(document.getElementById('root')!, <Counter />)`,
  templateCards: `import {mount, useState} from '@crab-dev/aot-dom'
function Card() {
  const [n, set] = useState(0), [b, change] = useState(2)
  return <article className="card" title={n+b}><header>Count</header><div><button onClick={()=>set(n?0:1)} data-x={n}>{n?b:0}</button><button onClick={()=>change(b+1)}>+</button></div><footer>{n+b}</footer></article>
}
mount(document.getElementById('root')!, <main><Card/><Card/></main>)`,
  fixedInputs: `import { mount, useState } from '@crab-dev/aot-dom'
function Pair() {
  const [a, setA] = useState(1)
  const [b, setB] = useState(2)
  return <button title={a+b} data-delta={a ? b+1 : b-1}
    onClick={() => { setA(a+1); setB(b+2) }}>{a+a+b}</button>
}
mount(document.getElementById('root')!, <Pair />)`,
  switchingInputs: `import { mount, useState } from '@crab-dev/aot-dom'
function Switch() {
  const [first, choose] = useState(true)
  const [a, setA] = useState(1)
  const [b, setB] = useState(2)
  return <div><button onClick={() => choose(first ? false : true)}>{first ? a : b}</button>
    <button onClick={() => setA(a+1)}>A</button><button onClick={() => setB(b+1)}>B</button></div>
}
mount(document.getElementById('root')!, <Switch />)`,
  mixedInputs: `import { mount, useState } from '@crab-dev/aot-dom'
function Mixed() {
  const [first, choose] = useState(true)
  const [a, setA] = useState(1)
  const [b, setB] = useState(2)
  return <div><button title={a+b} onClick={() => choose(first ? false : true)}>{first ? a : b}</button>
    <button title={first ? a : b} onClick={() => setA(a+1)}>{a+b}</button>
    <button onClick={() => setB(b+1)}>B</button></div>
}
mount(document.getElementById('root')!, <Mixed />)`,
  computed: counter.replace('{count}', '{count + 1}') +
    `mount(document.getElementById('root')!, <Counter />)`,
  data: counter.replace('<button ', '<button data-count={count} ') +
    `mount(document.getElementById('root')!, <Counter />)`,
  disabled: counter.replace('<button ', '<button disabled={count >= 10} ') +
    `mount(document.getElementById('root')!, <Counter />)`,
  input: `import { mount, useState } from '@crab-dev/aot-dom'
function Form() {
  const [value, setValue] = useState('')
  return <div><input value={value} onInput={e => setValue(e.currentTarget.value)} /><label>{value}</label></div>
}
mount(document.getElementById('root')!, <Form />)`,
  sites: counter + `mount(document.getElementById('root')!, <main>${'<Counter />'.repeat(32)}</main>)`,
  repeated: counter + `mount(document.getElementById('root')!,
  <main>{Array.from({length: 1000}, (_, i) => <Counter key={i} />)}</main>)`,
  packed: readFileSync(new URL('./js-framework-benchmark/app.tsx', import.meta.url), 'utf8'),
  todo: readFileSync(join(fixture, 'src/index.tsx'), 'utf8'),
}

function footprint(files) {
  let raw = 0
  let gzip = 0
  let brotli = 0
  for (const bytes of files) {
    raw += bytes.length
    gzip += gzipSync(bytes, { level: 9 }).length
    brotli += brotliCompressSync(bytes, { params: { [constants.BROTLI_PARAM_QUALITY]: 11 } }).length
  }
  return { files: files.length, raw, gzip, brotli }
}

// Keep AOT compiler ceilings independent of the shared browser transport.
// The outer report still measures every byte the browser needs at startup.
const registration = readFileSync(join(repo, 'crates/wake_app/src/asset_delivery/register.js'))
function applicationBytes(html, scripts, styles) {
  const core = scripts.map(bytes => bytes.subarray(-registration.length).equals(registration)
    ? bytes.subarray(0, bytes.length - registration.length) : bytes)
  const shell = Buffer.from(html.toString()
    .replace(/<script data-wake-retry="\d+">[\s\S]*?<\/script>\n/, '')
    .replace(/((?:href|src)="\/)assets\/startup\//g, '$1')
    .replace(/\?wake=[a-f0-9]{32}(?=")/g, ''))
  return { js: footprint(core), initial: footprint([shell, ...core, ...styles]) }
}

function build(mode, name, source) {
  if (/\bimport\s*\(/.test(source)) throw new Error('Only eager fixture sources are supported')
  const cwd = join(scratch, mode, name)
  mkdirSync(join(cwd, 'src'), { recursive: true })
  writeFileSync(join(cwd, 'src/entry.tsx'), source)
  writeFileSync(join(cwd, 'package.json'), JSON.stringify({
    private: true, type: 'module', dependencies: { '@crab-dev/aot-dom': version, '@crab-dev/css': version },
  }))
  writeFileSync(join(cwd, 'wake.config.toml'), '[html]\nentry = "src/entry.tsx"\ntemplate = "index.html"\n')
  const root = name === 'packed' ? 'main' : 'root'
  writeFileSync(join(cwd, 'index.html'), `<!doctype html><html><head></head><body><div id="${root}"></div></body></html>`)
  const args = mode === 'explicit' ? ['build', 'src/entry.tsx'] : ['build']
  const result = spawnSync(binary, [...args, '--outdir', 'dist'], {
    cwd, env: { ...process.env, TEMP: cwd, TMP: cwd, TMPDIR: cwd, NO_COLOR: '1' },
  })
  if (result.error) throw result.error
  const log = join(cwd, 'build.log')
  writeFileSync(log, Buffer.concat([result.stdout, result.stderr]))
  if (result.status !== 0) throw new Error(`Wake build failed, see ${log}`)
  const read = path => readFileSync(join(cwd, 'dist', path))
  const html = read('index.html')
  const { entry, chunks, assets } = browserOutput(join(cwd, 'dist'))
  // These programs contain no lazy imports. Wake may put a generated bootstrap
  // in front of the application, so account for *all* emitted JS/CSS once.
  const linked = new Set([...html.toString().matchAll(/<(?:script|link)\b[^>]*?\b(?:src|href)=["']\/?([^"']+)["']/gi)]
    .map(match => match[1].split('?')[0]))
  const css = [...new Set(assets.filter(file => file.endsWith('.css')))]
  if (!chunks.includes(entry) || !linked.has(entry)) {
    throw new Error('Unexpected entry dependencies in ' + cwd)
  }
  const scripts = [...new Set(chunks)].map(read)
  const styles = css.map(read)
  const markers = {
    ...(name === 'templateCards' ? { domTemplate: 'domTemplate', jsxObjects: 'jsxText', enumerate: 'Object.keys(' } : {}),
    diagnostics: 'Repeated AOT DOM task', microtask: 'queueMicrotask', progressive: 'Invalid frameBudgetMs', keyed: 'Duplicate key:', hooks: 'AOT DOM hook called outside',
    events: 'requires a function', properties: 'defaultChecked', cells: 'Symbol("cell")',
    rowProxy: 'ownKeys(', hostTemplate: '.cloneNode(',
    composition: 'compositionstart', snapshotIndex: '.byKey.length', snapshotMoves: '.removedNodes.length',
    memo: 'Circular AOT DOM derivation', measurements: 'failedMeasurements', selection: '.selectedIndex',
  }
  return {
    mode, name, js: footprint(scripts), initial: footprint([html, ...scripts, ...styles]),
    application: applicationBytes(html, scripts, styles),
    markers: Object.keys(markers).filter(key => scripts.some(file => file.includes(markers[key]))),
  }
}

const casesMeasured = ['explicit', 'html'].flatMap(mode =>
  Object.entries(cases).map(([name, source]) => build(mode, name, source)))
const result = { binary, node: process.version, packageVersion: version, scratch, cases: casesMeasured }
writeFileSync(join(scratch, 'sizes.json'), JSON.stringify(result, null, 2) + '\n')
console.log(JSON.stringify(result, null, 2))
checkProduction(casesMeasured)
