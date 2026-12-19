import assert from 'node:assert/strict'
import { execFile, execFileSync } from 'node:child_process'
import { once } from 'node:events'
import { createReadStream, existsSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs'
import { createServer } from 'node:http'
import { tmpdir } from 'node:os'
import { basename, join, resolve } from 'node:path'
import { pathToFileURL } from 'node:url'
import { promisify } from 'node:util'
import { hostPlatform } from '../shared/native-platforms.mjs'
import { consumerEnvironment } from './npm-consumer-lint-smoke.mjs'

const distributions = ['@crab-dev/wake', '@crab-dev/wake-core']
const companions = name => name === '@crab-dev/wake' ? ['@crab-dev/aot-dom', '@crab-dev/css'] : []
const archiveFor = (dir, name, version) => resolve(dir, name.slice(1).replace('/', '-') + '-' + version + '.tgz')
const readJson = file => JSON.parse(readFileSync(file, 'utf8'))

// Windows npm shims are batch files. Keep their command lines fixed, with all
// temporary paths and the registry address supplied via cwd and env.
function npmCommand(tool, ...args) {
  return process.platform === 'win32' ? ['cmd.exe', ['/d', '/c', tool + '.cmd', ...args]] : [tool, args]
}

// Serve the packed manifests, not the source tree. npm must select its own optional
// dependencies using the actual os/cpu constraints shipped in each tarball.
export async function withLocalRegistry({ artifacts, name, version }, callback) {
  assert.ok(distributions.includes(name))
  assert.match(version, /^[\w.+-]+$/)
  const manifests = new Map()
  const archives = new Map()
  // Follow the actual dependency graph. Serving only the expected packages would
  // silently turn an unwanted optional dependency into a harmless 404.
  const pending = new Set([name])
  for (const pkg of pending) {
    const archive = archiveFor(artifacts, pkg, version)
    if (!existsSync(archive)) continue
    // Keep Windows drive letters out of GNU tar's remote archive syntax.
    const manifest = JSON.parse(execFileSync('tar', ['-xOf', basename(archive), 'package/package.json'],
      { cwd: artifacts, encoding: 'utf8' }))
    assert.equal(manifest.name, pkg)
    assert.equal(manifest.version, version)
    const dependencies = { ...manifest.dependencies, ...manifest.optionalDependencies, ...manifest.peerDependencies }
    for (const dependency of Object.keys(dependencies)) {
      if (/^@crab-dev\/[a-z0-9-]+$/.test(dependency)) pending.add(dependency)
    }
    const path = '/' + basename(archive)
    archives.set(path, archive)
    manifests.set('/' + pkg, { manifest, path })
  }
  const server = createServer((request, response) => {
    const path = request.url.replace(/%2f/gi, '/')
    if (archives.has(path)) {
      createReadStream(archives.get(path)).on('error', error => response.destroy(error)).pipe(response)
    } else if (manifests.has(path)) {
      const { manifest, path: archivePath } = manifests.get(path)
      const dist = { tarball: registry + archivePath.slice(1) }
      response.setHeader('Content-Type', 'application/json')
      response.end(JSON.stringify({
        name: manifest.name, 'dist-tags': { latest: version },
        versions: { [version]: { ...manifest, dist } },
      }))
    } else {
      response.writeHead(404).end()
    }
  })
  await once(server.listen(0, '127.0.0.1'), 'listening')
  const registry = 'http://127.0.0.1:' + server.address().port + '/'
  try {
    return await callback(registry)
  } finally {
    server.close()
  }
}

export async function installDistribution({ artifacts, name, version, cwd }) {
  const platform = name + '-' + hostPlatform().suffix
  const packages = [name, platform, ...companions(name)]
  const archives = packages.map(pkg => archiveFor(artifacts, pkg, version))
  const env = consumerEnvironment()
  // Ignore inherited registries, proxies, omitted optionals and registry caches.
  for (const key of Object.keys(env)) {
    if (/^npm_config_|^(?:https?|all)_proxy$/i.test(key)) delete env[key]
  }
  env.npm_config_cache = join(cwd, '.npm-cache')
  env.npm_config_userconfig = join(cwd, 'empty-user.npmrc')
  env.npm_config_globalconfig = join(cwd, 'empty-global.npmrc')
  writeFileSync(join(cwd, 'package.json'), JSON.stringify({ private: true, dependencies: { [name]: version } }))

  return withLocalRegistry({ artifacts, name, version }, async registry => {
    env.npm_config_registry = registry
    const start = performance.now()
    const command = npmCommand('npm', 'install', '--ignore-scripts', '--no-audit', '--no-fund',
      '--no-update-notifier', '--fetch-retries=0')
    await promisify(execFile)(...command, { cwd, env })
    const elapsedMs = performance.now() - start

    // The lock can contain optional packages for other platforms. Only count the
    // installed files, and reject a second installation nested under another package.
    const lock = readJson(join(cwd, 'package-lock.json')).packages
    const installed = Object.keys(lock).filter(path => path && existsSync(join(cwd, path, 'package.json')))
    assert.deepEqual(installed.sort(), packages.map(pkg => 'node_modules/' + pkg).sort(),
      'Unexpected installed packages, expected host platform ' + platform)
    for (const [index, pkg] of packages.entries()) {
      const record = lock['node_modules/' + pkg]
      assert.equal(record.version, version)
      assert.equal(record.resolved, registry + basename(archives[index]))
    }
    return { packages, archives, elapsedMs }
  })
}

async function checkDefaultInstall(suffix, artifacts = 'artifacts', budget) {
  assert.equal(suffix, hostPlatform().suffix)
  assert.ok(budget === undefined || budget === '--release-budget')
  const { version } = readJson(new URL('../../npm/wake/package.json', import.meta.url))
  for (const name of distributions) {
    const cwd = mkdtempSync(join(tmpdir(), 'wake-default-'))
    try {
      const { packages, archives, elapsedMs } = await installDistribution({ artifacts, name, version, cwd })
      const options = { cwd, env: consumerEnvironment(), encoding: 'utf8' }
      const shim = npmCommand(join('node_modules', '.bin', 'wake'), '--version')
      assert.equal(execFileSync(...shim, options).trim(), version)
      assert.equal(execFileSync(process.execPath, ['-e', `console.log(require('${name}').version())`], options).trim(), version)
      if (budget) {
        const { assertReleaseBudget, recordInstallation } = await import('../performance/package-footprint.mjs')
        const bytes = recordInstallation(cwd, packages, archives, elapsedMs, name)
        assertReleaseBudget(suffix, name, bytes)
      }
      console.log(`Verified default npm install of ${name}@${version} on ${suffix}`)
    } finally {
      rmSync(cwd, { recursive: true, force: true })
    }
  }
}

if (process.argv[1] && import.meta.url === pathToFileURL(resolve(process.argv[1])).href) {
  await checkDefaultInstall(...process.argv.slice(2))
}
