import assert from 'node:assert/strict'
import { join } from 'node:path'
import { parse, stringify } from 'smol-toml'
import { files, sample, sections, snippets, testFiles } from './blocks.mjs'
import { executablePath, project, read, run, wake, write } from './fixtures.mjs'

const starter = 'start/create-aot-dom-app'
const usesBrowser = entry => entry.code.includes('@crab-dev/wake/test/browser')

// Supply the input and async save that the two browser API excerpts assume.
function loginExample() {
  const [imports, ...actions] = snippets('reference/test-api', 'tsx')[0].split('\n\n')
  assert(actions.length, 'Expected the Login example after the browser API imports')
  const code = `${snippets('reference/test-api', 'ts')[0]}
${imports}
function Login() { return <input /> }

test("登录并等待保存", async () => {
  ${actions.join('\n\n')}
  expect(document.querySelector("input")!.value).toBe("root")
  const output = container.appendChild(document.createElement("output"))
  setTimeout(() => { output.textContent = "已保存" }, 0)
  ${snippets('testing/dom', 'tsx')[0]}
})`
  return { name: 'login.browser.test.tsx', where: 'reference/test-api + testing/dom', code }
}

function runExamples(dir, cases, ...options) {
  assert(cases.length > 0)
  // Identically named tutorials must not overwrite each other's source or tests.
  const paths = cases.map(({ page, name, code }, i) => {
    const folder = 'src/example' + i + '/'
    const path = folder + name.split('/').at(-1)
    write(dir, path, code)
    if (page === 'testing/mocks') {
      for (const file of ['profile.ts', 'profile-api.ts']) write(dir, folder + file, sample(page, 'src/' + file))
    }
    if (page === 'testing/first-test') write(dir, folder + 'add.ts', sample(page, 'src/add.ts'))
    if (/Counter(?:\.browser)?\.test\.tsx$/.test(name)) {
      const source = page === 'start/tour' || page === 'app/aot-dom-intro' ? page : 'app/project-structure'
      write(dir, folder + 'Counter.tsx', sample(source, name.replace(/(?:\.browser)?\.test\./, '.')))
    }
    if (page === 'testing/snapshots') wake(dir, 'test', path, '--serial', '--update-snapshots')
    return path
  })
  wake(dir, 'test', ...options, '--serial', '--browser-path', executablePath,
    '--reporter', 'json', '--output', 'results.json')
  const result = JSON.parse(read(join(dir, 'results.json')))
  assert(result.success)
  assert.equal(result.counts.suites.total, cases.length)
  for (const [i, entry] of cases.entries()) {
    const suite = result.suites.find(s => s.path === paths[i])
    assert.equal(suite?.status, 'passed', entry.where)
    const browser = usesBrowser(entry)
    assert.equal(suite.environment.kind, browser ? 'browser' : 'v8', entry.where)
    if (browser) assert(suite.environment.browser.version, entry.where)
  }
  console.log(result.counts)
}

export function tests() {
  const base = sample(starter, 'wake.config.toml')
  const config = sample('testing/configuration', 'wake.config.toml')
  const pipeline = project('pipeline')
  files(pipeline, starter, 'testing/first-test', 'integration/node-api', 'integration/build-pipeline')
  // Validate each pinned browser configuration with a V8 test without downloading Chrome.
  for (const variant of [config, ...sections('testing/environments', 'wake.config.toml', 3)]) {
    write(pipeline, 'wake.config.toml', base + variant)
    wake(pipeline, 'test', 'src/add.test.ts', '--serial')
  }

  // --browser-path and a pinned test.browser version are mutually exclusive.
  const auto = project('tests')
  const discovery = parse(config)
  delete discovery.test.browser
  write(auto, 'wake.config.toml', base + stringify(discovery))
  const cases = testFiles()
  const explicit = entry => usesBrowser(entry) && !entry.name.includes('.browser.')
  runExamples(auto, [...cases.filter(entry => !explicit(entry)), loginExample()])

  const browser = project('browser-tests')
  write(browser, 'wake.config.toml', base)
  runExamples(browser, cases.filter(explicit), '--environment', 'browser')

  write(pipeline, 'wake.config.toml', base + sample('testing/ci', 'wake.config.toml'))
  for (const name of ['build', 'verify', 'rebuild']) run(pipeline, process.execPath, 'tools/' + name + '.mjs')
  console.log('Node API: build, verify, rebuild OK')
}
