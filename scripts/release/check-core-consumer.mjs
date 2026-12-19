import assert from 'node:assert/strict'
import { execFileSync } from 'node:child_process'
import { existsSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join, resolve } from 'node:path'
import { hostPlatform } from '../shared/native-platforms.mjs'
import { recordInstallation } from '../performance/package-footprint.mjs'
import { checkInstalledCli, consumerEnvironment } from './npm-consumer-lint-smoke.mjs'

const suffix = hostPlatform(process.platform, process.arch)?.suffix
assert.ok(suffix)
assert.equal(process.argv[2], suffix)
const { version } = JSON.parse(readFileSync(new URL('../../npm/wake-core/package.json', import.meta.url)))
const cwd = mkdtempSync(join(tmpdir(), 'wake-core-smoke-'))
const env = consumerEnvironment()
const run = (args) => execFileSync(process.execPath, args, { cwd, env, encoding: 'utf8' }).trim()
try {
  const dependencies = {}
  const archives = []
  for (const name of ['wake-core', 'wake-core-' + suffix]) {
    const archive = resolve(process.argv[3] ?? 'artifacts', 'crab-dev-' + name + '-' + version + '.tgz')
    assert.ok(existsSync(archive), archive)
    archives.push(archive)
    dependencies['@crab-dev/' + name] = 'file:' + archive.replaceAll('\\', '/')
  }
  writeFileSync(join(cwd, 'package.json'), JSON.stringify({ private: true, dependencies }))
  const start = performance.now()
  execFileSync(process.platform === 'win32' ? 'npm.cmd' : 'npm',
    ['install', '--ignore-scripts', '--no-audit', '--no-fund', '--fetch-retries=1'],
    { cwd, env, shell: process.platform === 'win32', stdio: 'inherit' })
  recordInstallation(cwd, Object.keys(dependencies), archives, performance.now() - start, 'Wake Core')
  const pkg = 'node_modules/@crab-dev/wake-core'
  for (const path of ['node_modules/@crab-dev/wake', pkg + '/dist/browser', pkg + '-' + suffix + '/test-host']) {
    assert.ok(!existsSync(join(cwd, path)), path)
  }
  writeFileSync(join(cwd, 'entry.js'), 'console.log(6 * 7)')
  assert.equal(run(['-e', "console.log(require('@crab-dev/wake-core').version())"]), version)
  assert.equal(run(['--input-type=module', '-e', "import { version } from '@crab-dev/wake-core'; console.log(version())"]), version)
  const shim = join('node_modules', '.bin', process.platform === 'win32' ? 'wake.cmd' : 'wake')
  assert.ok(existsSync(join(cwd, shim)), 'Missing installed wake CLI')
  const launcher = join(cwd, pkg, 'dist/bin/wake.mjs')
  checkInstalledCli(cwd, '@crab-dev/wake-core-' + suffix, launcher)
  assert.equal(run([launcher, '--version']), version)
  execFileSync(shim, ['bundle', 'entry.js', '--outfile', 'out.js', '--minify'],
    { cwd, env, shell: process.platform === 'win32', stdio: 'inherit' })
  assert.equal(run(['out.js']), '42')
  run(['--input-type=module', '-e', "import assert from 'node:assert/strict'; import { runTests } from '@crab-dev/wake-core'; await assert.rejects(runTests(), { code: 'WAKE_TEST_HOST' })"])
} finally {
  rmSync(cwd, { recursive: true, force: true })
}
