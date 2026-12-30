// Run after building npm/aot-dom, wake_cli and wake_test_host.
import assert from 'node:assert/strict'
import { execFileSync, spawn } from 'node:child_process'
import { createHash } from 'node:crypto'
import { cpSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join, resolve } from 'node:path'
import { checkTrace } from './aot-dom-diff/contract.mjs'

const cli = resolve(process.env.WAKE_CLI ?? 'target/debug/wake')
const output = resolve('target/aot-dom-diff')
const source = readFileSync(new URL('./aot-dom-diff/scenario.tsx', import.meta.url), 'utf8')
const updates = [
  { sync: true, values: ['b'] },
  { sync: false, values: ['skipped', 'c'] },
  { sync: true, values: ['c'] },
]
const releases = {
  '0.4.3': 'w50Pimfw9aeQ+Iy3mLAr1Ic9ixf9wKTSI7MZK4IR0g14pLl4WiwCIvEBMU6EoKzofHspI2LKEBM3JuJuWD4YEw==',
  '0.6.0': 'JHBGPfF/1Y2swd9oQS079iVhrHiSPNYhbvH9HeobkcLSphe2oEtUqqEFifL4Qb+DCywsiGjr7XWE/+W1WJZeTw==',
}
const report = { updates, traces: {}, failures: {} }
mkdirSync(output, { recursive: true })
function save() {
  writeFileSync(join(output, 'report.json'), JSON.stringify(report, null, 2) + '\n')
}

// Use a clean project outside the workspace so PnP cannot substitute the
// current runtime for a historical release. Check bytes before extraction.
function install(cwd, version) {
  const pkg = join(cwd, 'node_modules/@crab-dev/aot-dom')
  mkdirSync(pkg, { recursive: true })
  if (!version) {
    for (const name of ['dist', 'package.json']) {
      cpSync(join('npm/aot-dom', name), join(pkg, name), { recursive: true })
    }
    return
  }
  const tarball = 'aot-dom-' + version + '.tgz'
  const url = 'https://registry.npmjs.org/@crab-dev/aot-dom/-/' + tarball
  const options = { cwd, timeout: 60000, encoding: 'utf8' }
  const file = execFileSync('npm', ['pack', url, '--ignore-scripts', '--silent', '--prefer-offline'], options).trim()
  const hash = createHash('sha512').update(readFileSync(join(cwd, file))).digest('base64')
  assert.equal(hash, releases[version], 'unexpected package for ' + version)
  execFileSync('tar', ['-xzf', file, '-C', pkg, '--strip-components=1'], options)
  assert.equal(JSON.parse(readFileSync(join(pkg, 'package.json'))).version, version)
}

// A timer inside the suite cannot interrupt a blocked DOM thread. On Linux
// kill the whole process group, including the isolated Wake test host.
function runSuite(cwd) {
  return new Promise((resolve, reject) => {
    const grouped = process.platform !== 'win32'
    const args = ['test', '--environment', 'browser', '--serial', '--update-snapshots']
    if (process.env.WAKE_SYSTEM_BROWSER_PATH) args.push('--browser-path', process.env.WAKE_SYSTEM_BROWSER_PATH)
    const child = spawn(cli, args, {
      cwd, detached: grouped, stdio: ['ignore', 'pipe', 'pipe'],
    })
    let log = ''
    for (const stream of [child.stdout, child.stderr]) {
      stream.setEncoding('utf8')
      stream.on('data', chunk => { log = (log + chunk).slice(-8192) })
    }
    const timer = setTimeout(() => {
      if (grouped) process.kill(-child.pid, 'SIGKILL')
      else child.kill('SIGKILL')
      reject(new Error('AOT DOM replay exceeded 20 seconds\n' + log))
    }, 20000)
    child.on('error', error => { clearTimeout(timer); reject(error) })
    child.on('close', code => {
      clearTimeout(timer)
      if (code === 0) resolve()
      else reject(new Error('Wake test exited with ' + code + '\n' + log))
    })
  })
}

async function collect(mode) {
  const cwd = mkdtempSync(join(tmpdir(), 'wake-aot-diff-'))
  try {
    const write = (name, data) => writeFileSync(join(cwd, name), data)
    write('package.json', '{"private":true,"type":"module"}')
    write('wake.config.toml', '[aot_dom]\nenabled = true\n')
    install(cwd, Object.hasOwn(releases, mode) ? mode : undefined)
    let entry = 'scenario.tsx'
    if (mode === 'development' || mode === 'production') {
      write(entry, source)
      if (mode === 'production') {
        entry = 'minified.mjs'
        execFileSync(cli, ['bundle', 'scenario.tsx', '--platform', 'browser', '--format', 'esm',
          '--minify', '--outfile', entry], { cwd, timeout: 30000 })
      }
    } else {
      entry = 'manual.mjs'
      const substitutions = [
        ['<span {...attrs} />', "jsx('span', mergeProps(attrs))"],
        ["<span {...{id: 'row', title: 'covered'}} title={label} />",
          "jsx('span', mergeProps({id: 'row', title: 'covered'}, {title: label}))"],
        [`<button id="old" {...{'id': 'save', 'data-kind': 'covered'}} data-kind="save"
        {...{'aria-label': 'Save', title: 'covered'}} title={label} onClick={() => set('clicked')} />`,
          `jsx('button', mergeProps({id: 'old'}, {'id': 'save', 'data-kind': 'covered'}, {'data-kind': 'save'},
            {'aria-label': 'Save', title: 'covered'}, {title: label, onClick: () => set('clicked')}))`],
      ]
      let manual = source
      for (const [host, runtime] of substitutions) {
        assert.ok(manual.includes(host), 'missing differential host ' + host)
        manual = manual.replace(host, runtime)
      }
      write(entry, "import { mergeProps } from '@crab-dev/aot-dom'\n" + manual)
    }
    // Snapshots only transport the trace out of the test realm. They never
    // update the expected result, which is checked in the parent process.
    write('replay.test.mjs', `
      import { test, expect } from '@crab-dev/wake/test'
      import { replay, replayDefaults } from './${entry}'
      test('trace', async () => {
        const updates = ${JSON.stringify(updates)}
        const defaults = replayDefaults()
        const layered = replayDefaults(true)
        const bind = await replay('bind', updates, false)
        const getter = await replay('getter', updates, ${mode === 'missing-write'})
        expect(JSON.stringify({ bind, getter, defaults, layered })).toMatchSnapshot()
      })
    `)
    await runSuite(cwd)
    const snapshot = readFileSync(join(cwd, '__snapshots__/replay.test.mjs.snap'), 'utf8')
    const line = snapshot.match(/^exports\["trace 1"\] = (.*);$/m)
    assert.ok(line, 'missing Wake trace snapshot')
    // Decode the export literal, then the quoted Wake string and its JSON payload.
    const snapshotValue = JSON.parse(line[1])
    const payload = JSON.parse(snapshotValue)
    return JSON.parse(payload)
  } finally { rmSync(cwd, { recursive: true, force: true }) }
}

for (const mode of ['manual', 'development', 'production', ...Object.keys(releases), 'missing-write']) {
  console.log('Replaying AOT DOM', mode)
  report.running = mode
  save()
  try {
    const trace = await collect(mode)
    report.traces[mode] = trace
    if (mode === 'missing-write') {
      // The last DOM is correct despite the omitted intermediate write.
      assert.equal(trace.getter.steps[1].dom, '<span title="a"></span>')
      assert.equal(trace.getter.steps.at(-1).dom, '<span title="c"></span>')
      assert.throws(() => checkTrace('manual', trace), assert.AssertionError)
    } else {
      checkTrace(mode, trace)
      if (mode === '0.6.0') assert.throws(() => checkTrace('manual', trace), assert.AssertionError)
    }
  } catch (error) {
    report.failures[mode] = error.message
  }
}
delete report.running
save()
for (const [mode, failure] of Object.entries(report.failures)) {
  console.error('AOT DOM differential check failed for ' + mode, failure)
  process.exitCode = 1
}
console.log('AOT DOM differential report: ' + join(output, 'report.json'))
