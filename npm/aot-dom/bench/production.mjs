import { spawnSync } from 'node:child_process'
import { mkdirSync, mkdtempSync, readFileSync, writeFileSync } from 'node:fs'
import { join, resolve } from 'node:path'
import { fileURLToPath } from 'node:url'
import { brotliCompressSync, constants, gzipSync } from 'node:zlib'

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
  labeled: counter.replace('<button ', '<button className="primary" aria-label="Increment" ') +
    `mount(document.getElementById('root')!, <Counter />)`,
  counter: counter + `mount(document.getElementById('root')!, <Counter />)`,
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
  const { entry, chunks, assets } = JSON.parse(read('manifest.json'))
  // These programs contain no lazy imports. Wake may put a generated bootstrap
  // in front of the application, so account for *all* emitted JS/CSS once.
  const linked = new Set([...html.toString().matchAll(/<(?:script|link)\b[^>]*?\b(?:src|href)=["']\/?([^"']+)["']/gi)]
    .map(match => match[1]))
  const css = assets.filter(file => file.endsWith('.css'))
  if (!chunks.includes(entry) || !linked.has(entry)) {
    throw new Error('Unexpected entry dependencies in ' + cwd)
  }
  const scripts = chunks.map(read)
  const markers = {
    scheduler: 'queueMicrotask', keyed: 'Duplicate key:', hooks: 'AOT DOM hook called outside',
    events: 'requires a function', properties: 'defaultChecked', cells: 'Symbol("cell")',
    rowProxy: 'ownKeys(', hostTemplate: '.cloneNode(',
    composition: 'compositionstart', snapshotIndex: '.byKey.values(', snapshotMoves: '.removedNodes.length',
    memo: 'Circular AOT DOM derivation',
  }
  return {
    mode, name, js: footprint(scripts), initial: footprint([html, ...scripts, ...css.map(read)]),
    markers: Object.keys(markers).filter(key => scripts.some(file => file.includes(markers[key]))),
  }
}

const casesMeasured = ['explicit', 'html'].flatMap(mode =>
  Object.entries(cases).map(([name, source]) => build(mode, name, source)))
const result = { binary, node: process.version, packageVersion: version, scratch, cases: casesMeasured }
writeFileSync(join(scratch, 'sizes.json'), JSON.stringify(result, null, 2) + '\n')
console.log(JSON.stringify(result, null, 2))
for (const { mode, name, markers, js } of casesMeasured) {
  if (mode === 'html' && js.files !== 1) {
    throw new Error(`Unexpected startup split in ${name}: ${js.files} JS files`)
  }
  if (markers.includes('memo') !== (name === 'todo')) {
    throw new Error(`Unexpected memo dependencies in ${mode} ${name}: ${markers.join(', ')}`)
  }
  if (['counter', 'sites', 'labeled'].includes(name) &&
      (markers.includes('cells') || markers.includes('hooks') || !markers.includes('scheduler'))) {
    throw new Error(`Unexpected direct text dependencies in ${mode} ${name}: ${markers.join(', ')}`)
  }
  if (['static', 'decorated'].includes(name) && markers.length) {
    throw new Error(`Unnecessary helpers in ${mode} ${name} build: ${markers.join(', ')}`)
  }
  if (['counter', 'sites', 'labeled', 'packed', 'repeated'].includes(name) && markers.includes('rowProxy')) {
    throw new Error(`Row proxy retained in ${mode} ${name}`)
  }
  if (['packed', 'repeated'].includes(name) && (markers.includes('properties') || markers.includes('composition'))) {
    throw new Error(`Form property writer retained in ${mode} ${name}`)
  }
  if (name === 'todo' && (!markers.includes('properties') || !markers.includes('composition'))) {
    throw new Error(`Missing form property writer in ${mode} ${name}`)
  }
  if (['snapshotIndex', 'snapshotMoves'].some(marker => markers.includes(marker) !== (name === 'packed'))) {
    throw new Error('Unexpected keyed snapshot index in ' + mode + ' ' + name)
  }
  if (markers.includes('hostTemplate') !== (name === 'packed')) {
    throw new Error(`Unexpected template dependencies in ${mode} ${name}: ${markers.join(', ')}`)
  }
}
