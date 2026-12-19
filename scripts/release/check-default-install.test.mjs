import assert from 'node:assert/strict'
import { execFileSync } from 'node:child_process'
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { test } from 'node:test'
import { hostPlatform } from '../shared/native-platforms.mjs'
import { installDistribution, withLocalRegistry } from './check-default-install.mjs'

const name = '@crab-dev/wake-core'
const version = '0.0.1'
const platform = name + '-' + hostPlatform().suffix

function fixture(t, optionalDependencies) {
  const root = mkdtempSync(join(tmpdir(), 'wake default test-'))
  t.after(() => rmSync(root, { recursive: true, force: true }))
  const cwd = join(root, 'consumer')
  mkdirSync(cwd)
  mkdirSync(join(root, 'package'))
  const other = name + (process.platform === 'win32' ? '-darwin-arm64' : '-win32-x64-msvc')
  for (const manifest of [
    { name, optionalDependencies: optionalDependencies ?? { [platform]: version, [other]: version } },
    { name: platform, os: [process.platform], cpu: [process.arch] },
    { name: other, os: [process.platform === 'win32' ? 'darwin' : 'win32'] },
    { name: '@crab-dev/wake' },
  ]) {
    writeFileSync(join(root, 'package/package.json'), JSON.stringify({
      ...manifest, version, scripts: { install: 'node -e "process.exit(1)"' },
    }))
    const filename = manifest.name.slice(1).replace('/', '-') + '-' + version + '.tgz'
    execFileSync('tar', ['-czf', filename, 'package/package.json'], { cwd: root })
  }
  return { artifacts: root, name, version, cwd }
}

test('the local registry reads host manifests from absolute archive paths with spaces', async t => {
  const options = fixture(t)
  await withLocalRegistry(options, async registry => {
    const response = await fetch(registry + platform)
    assert.equal(response.status, 200)
    const manifest = (await response.json()).versions[version]
    assert.equal(manifest.name, platform)
    assert.deepEqual(manifest.cpu, [process.arch])
  })
})

test('default npm install resolves just the host from the entry optional dependencies', async t => {
  const options = fixture(t)
  const { packages, archives } = await installDistribution(options)
  assert.deepEqual(packages.slice().sort(), [name, platform])
  assert.equal(archives.length, 2)
  const manifest = JSON.parse(readFileSync(join(options.cwd, 'package.json'), 'utf8'))
  assert.deepEqual(manifest.dependencies, { [name]: version })
  const lock = JSON.parse(readFileSync(join(options.cwd, 'package-lock.json'), 'utf8'))
  assert.match(lock.packages['node_modules/' + platform].resolved, /^http:\/\/127\.0\.0\.1:/)
})

test('a missing optional dependency cannot be masked by a local platform tarball', async t => {
  await assert.rejects(installDistribution(fixture(t, {})), /platform|installed packages/i)
})

test('core cannot silently install the full distribution as an optional dependency', async t => {
  const options = fixture(t, { [platform]: version, '@crab-dev/wake': version })
  await assert.rejects(installDistribution(options), /installed packages/i)
})
