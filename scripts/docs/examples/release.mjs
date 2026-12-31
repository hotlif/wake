import assert from 'node:assert/strict'
import { existsSync } from 'node:fs'
import { join } from 'node:path'
import { project, read, write, run, wake, work, cli, expectExit, executablePath } from './fixtures.mjs'
import { sample, snippets, files } from './blocks.mjs'
import { commands } from './contracts.mjs'

function wakeArgs(line) {
  assert.deepEqual(line.slice(0, 2), ['npx', 'wake'])
  assert(line.every(arg => typeof arg === 'string'))
  return line.slice(2)
}

function reportCommand(dir, source) {
  const lines = commands(source)
  assert.equal(lines.length, 2)
  const [prepare, report] = lines
  assert.deepEqual(prepare, ['node', '-e', "require('node:fs').mkdirSync('reports', { recursive: true })"])
  run(dir, process.execPath, ...prepare.slice(1))
  return wakeArgs(report)
}

export function testApi() {
  const dir = project('test-api')
  files(dir, 'testing/first-test', 'testing/ci', 'reference/node-api/test')
  const [serial, junit] = snippets('testing/ci', 'bash')
  const node22 = join(work, 'node_modules/node-linux-' + process.arch, 'bin/node')
  assert.equal(run(dir, node22, '--version').trim(), 'v22.14.0')
  const source = sample('testing/first-test', 'src/add.test.ts')
  const wrong = source.replace('toBe(5)', 'toBe(6)')
  assert.notEqual(wrong, source)
  assert(!existsSync(join(dir, 'reports')))
  for (const failing of [true, false]) {
    const status = failing ? 1 : 0
    write(dir, 'src/add.test.ts', failing ? wrong : source)
    expectExit(status, dir, cli, ...wakeArgs(commands(serial)[0]))
    expectExit(status, dir, cli, ...reportCommand(dir, junit))
    const xml = read(join(dir, 'reports/tests.xml'))
    assert.match(xml, new RegExp('<testsuites tests="2" failures="' + status + '"'))
    assert.match(xml, /两个数字相加/)
    for (const node of new Set([node22, process.execPath])) {
      const once = expectExit(status, dir, node, 'tools/test.mjs')
      if (failing) assert.match(once, /两个数字相加/)
      const events = expectExit(status, dir, node, 'tools/test-context.mjs')
      assert.equal(events.split('两个数字相加').length, 2, events)
      assert(events.includes('两个数字相加 ' + (failing ? 'failed' : 'passed')), events)
    }
  }
  wake(dir, ...wakeArgs(commands(snippets('testing/snapshots', 'bash')[0])[0]))
  assert.match(read(join(dir, 'coverage/coverage.txt')), /src\/add\.ts/)
  write(dir, 'wake.config.toml', snippets('reference/configuration/test', 'toml')[0])
  wake(dir, ...wakeArgs(commands(snippets('testing/first-test', 'bash')[0])[0]))
  const multi = project('projects')
  write(multi, 'wake.config.toml', sample('testing/configuration', '添加到根 wake.config.toml'))
  files(join(multi, 'packages/client'), 'testing/first-test')
  wake(multi, 'test', '--project', 'client')
  console.log('Node 22.14 and host Node, two test API workflows, CLI and JUnit failure → recovery OK')
}

export function docsReports(dir) {
  const [baseline, report] = snippets('reference/cli/docs', 'bash')
  assert(!existsSync(join(dir, 'reports')))
  wake(dir, ...wakeArgs(commands(baseline)[0]), '--browser-path', executablePath)
  wake(dir, ...reportCommand(dir, report), '--browser-path', executablePath)
  const result = JSON.parse(read(join(dir, 'reports/demos.json')))
  assert.equal(result.success, true)
  assert.equal(result.counts.tests.passed, 4)
  for (const theme of ['light', 'dark']) {
    for (const size of ['1280x720', '390x844']) {
      assert(result.suites.some(s => s.name.endsWith(theme + ' · ' + size) && s.status === 'passed'))
    }
  }
}

export function library() {
  const dir = project('library')
  files(dir, 'app/library')
  write(dir, 'lint.mjs', snippets('reference/node-api/lint', 'ts')[0])
  run(dir, process.execPath, 'lint.mjs')
  wake(dir, ...wakeArgs(commands(snippets('app/library', 'bash')[0])[0]))
  const manifest = JSON.parse(sample('app/library', 'package.json 发布字段'))
  const name = 'wake-example-greeting'
  write(dir, 'package.json', JSON.stringify({ name, version: '1.0.0', ...manifest }))
  const pack = ['pack', '--ignore-scripts', '--offline', '--silent']
  run(dir, 'npm', ...pack, '--dry-run')
  const archive = join(dir, run(dir, 'npm', ...pack).trim())
  const consumer = project('consumer')
  run(consumer, 'npm', 'install', '--offline', '--ignore-scripts', '--no-audit', '--no-fund', archive)
  for (const [file, load] of [['esm.mjs', `import { greet } from "${name}"`], ['common.cjs', `const { greet } = require("${name}")`]]) {
    write(consumer, file, load + '\nconsole.log(greet({ name: "Wake" }))')
    assert.equal(run(consumer, process.execPath, file).trim(), 'Hello, Wake')
  }
  write(consumer, 'usage.ts', `import { greet } from "${name}"
    const message: string = greet({name: "Wake"})
    // @ts-expect-error The published parameter must reject numbers, even if compilation succeeds.
    greet({ name: 42 })`)
  run(consumer, process.execPath, join(work, 'node_modules/typescript/bin/tsc'),
    '--strict', '--noEmit', '--module', 'nodenext', '--target', 'es2022', '--skipLibCheck', 'false', 'usage.ts')
  console.log('Offline npm tarball installation, exports, ESM/CJS and published declarations OK')
}

export function modules() {
  const page = 'reference/cli/library'
  const dir = project('modules')
  files(dir, page)
  const [build, use] = commands(snippets(page, 'bash')[0])
  wake(dir, ...wakeArgs(build))
  assert.deepEqual(use.slice(0, 3), ['node', '--input-type=module', '-e'])
  assert.equal(run(dir, process.execPath, ...use.slice(1)).trim(), 'Hello, Wake')
  write(dir, 'wake.library.json', sample(page, 'wake.library.json 多入口配置'))
  assert.match(expectExit(2, dir, cli, ...wakeArgs(build)), /unknown library module/)
  for (const name of ['index', 'shared', 'util']) write(dir, 'src/' + name + '.ts', snippets(page, 'ts')[0])
  wake(dir, ...wakeArgs(build))
  for (const file of ['index.mjs', 'index.cjs', 'shared.cjs', 'util.cjs', 'util.mjs', 'util.d.ts']) {
    assert(existsSync(join(dir, 'dist', file)), file)
  }
  assert.equal(run(dir, process.execPath, '-e', 'console.log(require("./dist/util.cjs").value())').trim(), '1')
  console.log('Minimal and multi-format library modules, missing source diagnostic OK')
}

export function buildApi() {
  const dir = project('build-api')
  files(dir, 'start/how-it-works')
  const component = join(dir, 'components/rc-button')
  files(component, 'app/library')
  write(component, 'package.json', '{"name":"rc-button","private":true}')
  write(component, 'token.toml', '[build]\noutput="./src/token.ts"\nprefix="demo"\n[token]\ncolor="red"')
  write(component, 'src/button.tsx', `export default function Button(props: ButtonProps) { return null }
interface ButtonProps { label: string }`)
  write(dir, 'src/extension.ts', 'console.log("extension")')
  const [imports, ...examples] = snippets('reference/node-api/build', 'ts', 7)
  const outputs = ['dist/index.html', 'dist/extension.cjs', 'components/rc-button/esm/index.mjs',
    'components/rc-button/src/token.ts', 'components/rc-button/public/docgen.json']
  assert.equal(examples.length, outputs.length + 1) // last block only defines DiagnosticLocation
  for (const [index, output] of outputs.entries()) {
    write(dir, 'example.mjs', imports + examples[index])
    run(dir, process.execPath, 'example.mjs')
    assert(existsSync(join(dir, output)), output)
  }
  assert.match(read(join(component, 'src/token.ts')), /--demo-color/)
  assert.match(read(join(component, 'public/docgen.json')), /"label"/)
  assert.equal(run(dir, process.execPath, 'dist/extension.cjs').trim(), 'extension')
  const [bundle] = commands(snippets('reference/cli/bundle', 'sh')[0])
  assert.equal(bundle[0], 'wake')
  wake(dir, ...bundle.slice(1))
  assert.equal(run(dir, process.execPath, 'dist/extension.cjs').trim(), 'extension')
  console.log('Build, bundle, component library, token output and generated props OK')
}

export function lint() {
  const dir = project('lint')
  write(dir, 'src/example.tsx', 'export const value = 42\n')
  write(dir, 'wake.config.toml', snippets('reference/configuration/lint', 'toml')[0])
  wake(dir, 'fmt', 'src')
  for (const source of snippets('reference/cli/lint', 'bash')) {
    for (const args of commands(source)) {
      if (args[0] === 'npx') args.shift()
      assert.equal(args.shift(), 'wake')
      assert(['lint', 'fmt', 'check'].includes(args[0]))
      wake(dir, ...args)
    }
  }
  write(dir, 'src/example.js', snippets('reference/configuration/lint', 'js')[0])
  wake(dir, 'lint', 'src')
  console.log('CLI lint, stdin, formatting, rule options and config OK')
}
