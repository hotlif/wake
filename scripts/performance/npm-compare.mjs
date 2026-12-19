import assert from 'node:assert/strict'
import { execFile, execFileSync } from 'node:child_process'
import { createHash } from 'node:crypto'
import { closeSync, copyFileSync, existsSync, mkdirSync, mkdtempSync, openSync, readdirSync, readFileSync, rmSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { basename, join, resolve } from 'node:path'
import { promisify } from 'node:util'
import { installDistribution, withLocalRegistry } from '../release/check-default-install.mjs'
import { consumerEnvironment } from '../release/npm-consumer-lint-smoke.mjs'
import { hostPlatform } from '../shared/native-platforms.mjs'
import { validateRevision } from './npm-artifacts.mjs'
import { npmComparison } from './npm-report.mjs'
import { packageFootprint } from './package-footprint.mjs'
import { measureConsumers } from './northstar-consumer.mjs'
import { prepareNorthstar } from './run-performance.mjs'

const suffix = hostPlatform()?.suffix
const windows = process.platform === 'win32'
const npm = windows ? 'npm.cmd' : 'npm'
const read = file => JSON.parse(readFileSync(file, 'utf8'))
const archive = (dir, name, version) => join(dir, 'crab-dev-' + name + '-' + version + '.tgz')

function distribution(artifacts) {
  const archives = readdirSync(artifacts).filter(name => /^crab-dev-wake-\d.*\.tgz$/.test(name))
  assert.equal(archives.length, 1, 'Expected exactly one Wake tarball')
  return { artifacts, version: archives[0].slice('crab-dev-wake-'.length, -4) }
}

// Old CI retained only the full build. Run that revision's own Core packaging
// against its shipped JS and addon, without rebuilding or copying head files.
export function restoreCore(dir, source, version) {
  if (existsSync(archive(dir, 'wake-core', version))) return
  const options = { cwd: source, env: consumerEnvironment(), encoding: 'utf8' }
  for (const [pkg, entry] of [['wake', 'dist'], ['wake-' + suffix, 'wake.' + suffix + '.node']]) {
    // GNU tar treats Windows drive letters as remote hosts. Pass the archive
    // as stdin so the checkout and artifacts may even be on different drives.
    const fd = openSync(archive(dir, pkg, version), 'r')
    try {
      execFileSync('tar', ['-xzf', '-', '--strip-components=1', 'package/' + entry],
        { ...options, cwd: join(source, 'npm', pkg), stdio: [fd, 'pipe', 'pipe'] })
    } finally {
      closeSync(fd)
    }
  }
  for (const args of [[], [suffix]]) {
    execFileSync(process.execPath, ['scripts/build/stage-core.mjs', ...args], options)
    const pkg = args.length ? 'wake-core-' + suffix : 'wake-core'
    const cwd = join(source, 'npm', pkg)
    const file = execFileSync(npm, ['pack', '--ignore-scripts', '--silent'],
      { ...options, cwd, shell: windows }).trim()
    assert.equal(file, basename(archive(dir, pkg, version)))
    copyFileSync(join(cwd, file), join(dir, file))
  }
}

// npm stores the exact downloaded tarball by integrity. Rehash it before
// counting, so an unsupported cache layout always fails instead of estimating.
export function cachedArchive(cache, integrity) {
  const [, algorithm, digest] = /^(sha512|sha256|sha1)-([A-Za-z0-9+/=]+)$/.exec(integrity) ?? []
  assert.ok(algorithm, 'Missing npm tarball integrity')
  const hex = Buffer.from(digest, 'base64').toString('hex')
  const path = join(cache, '_cacache', 'content-v2', algorithm, hex.slice(0, 2), hex.slice(2, 4), hex.slice(4))
  assert.equal(createHash(algorithm).update(readFileSync(path)).digest('hex'), hex)
  return path
}

// Only the old JS CLI has external dependencies. Keep Wake packages scoped
// to this CI run while npm resolves and installs the real third-party closure.
async function legacyInstall(options) {
  const { name, version, cwd, artifacts } = options
  return withLocalRegistry(options, async registry => {
    const cache = join(cwd, '.npm-cache')
    const env = consumerEnvironment()
    for (const key of Object.keys(env)) if (/^npm_config_/i.test(key)) delete env[key]
    env.npm_config_cache = cache
    env.npm_config_userconfig = join(cwd, 'empty-user.npmrc')
    env.npm_config_globalconfig = join(cwd, 'empty-global.npmrc')
    writeFileSync(join(cwd, '.npmrc'), '@crab-dev:registry=' + registry + '\n')
    writeFileSync(join(cwd, 'package.json'), JSON.stringify({ private: true, dependencies: { [name]: version } }))
    await promisify(execFile)(npm, ['install', '--ignore-scripts', '--no-audit', '--no-fund',
      '--no-update-notifier', '--fetch-retries=1'], { cwd, env, shell: windows })
    const packages = [], archives = []
    for (const [path, item] of Object.entries(read(join(cwd, 'package-lock.json')).packages)) {
      if (!path || !existsSync(join(cwd, path, 'package.json'))) continue
      assert.ok(path.startsWith('node_modules/') && !path.includes('..') && !item.link)
      packages.push(path.slice('node_modules/'.length))
      const ownName = path.slice(path.lastIndexOf('node_modules/') + 'node_modules/'.length)
      if (ownName.startsWith('@crab-dev/')) {
        assert.ok(item.resolved.startsWith(registry))
        archives.push(join(artifacts, basename(item.resolved)))
      } else {
        archives.push(cachedArchive(cache, item.integrity))
      }
    }
    assert.ok(packages.includes(name) && packages.includes(name + '-' + suffix))
    return { packages, archives }
  })
}

async function install(options, legacy) {
  const { cwd, name } = options
  mkdirSync(cwd)
  const { packages, archives } = await (legacy ? legacyInstall : installDistribution)(options)
  const directories = packages.map(pkg => join(cwd, 'node_modules', pkg))
  const bytes = packageFootprint(directories, archives)
  const files = [...new Set(archives)].map(path => {
    const pkg = read(join(directories[archives.indexOf(path)], 'package.json'))
    const tarball = readFileSync(path)
    return { name: pkg.name, version: pkg.version, packed: tarball.length,
      sha256: createHash('sha256').update(tarball).digest('hex') }
  })
  return { name, cwd, packages, bytes, files, version: options.version }
}

export function sample({ cwd, name, version }) {
  const options = { cwd, env: consumerEnvironment(), encoding: 'utf8', timeout: 30_000, windowsHide: true }
  const entry = join('node_modules', name, 'dist/bin/wake.mjs')
  const start = performance.now()
  const stdout = execFileSync(process.execPath, [entry, '--version'], options)
  const cliMs = performance.now() - start
  assert.equal(stdout.trim(), version)
  const result = execFileSync(process.execPath, ['-e',
    'const t = performance.now(); const version = require(process.argv[1]).version();' +
    'console.log(JSON.stringify({version, apiMs: performance.now() - t}))', name], options)
  const api = JSON.parse(result)
  assert.equal(api.version, version)
  return { cliMs, apiMs: api.apiMs }
}

export function measurePair(inputs, measure = sample) {
  const output = inputs.map(() => ({ cliMs: [[], []], apiMs: [[], []] }))
  for (const input of inputs) measure(input)
  for (let i = 0; i < 14; i++) {
    const order = inputs.map((_, index) => index)
    if (i % 2) order.reverse()
    for (const index of order) {
      const { cliMs, apiMs } = measure(inputs[index])
      output[index].cliMs[Math.floor(i / 7)].push(cliMs)
      output[index].apiMs[Math.floor(i / 7)].push(apiMs)
    }
  }
  return output
}

export async function compare({ baseSha, headSha, revision, base, head, baseRun, headRun }) {
  const report = { schemaVersion: 'wake.npm.v1', platform: suffix, baseSha, headSha, revision,
    baseRun, headRun, node: process.version, npm: execFileSync(npm, ['--version'], { shell: windows, encoding: 'utf8' }).trim() }
  const root = mkdtempSync(join(tmpdir(), 'wake-compare-'))
  try {
    const sides = base ? ['base', 'head'] : ['head']
    for (const kind of ['core', 'full']) {
      const name = kind === 'core' ? '@crab-dev/wake-core' : '@crab-dev/wake'
      const inputs = []
      for (const side of sides) {
        const { version, artifacts, legacy } = side === 'base' ? base : head
        inputs.push(await install({ artifacts, name, version, cwd: join(root, side + '-' + kind) }, legacy))
      }
      const timings = measurePair(inputs)
      if (kind === 'core') {
        const builds = await measureConsumers(root, prepareNorthstar(root), inputs)
        for (const [i, samples] of builds.entries()) timings[i].northstar = samples
      }
      report[kind] = Object.fromEntries(inputs.map(({ cwd, ...details }, i) =>
        [sides[i], { ...details, ...timings[i] }]))
    }
    return report
  } finally {
    rmSync(root, { recursive: true, force: true })
  }
}

if (import.meta.main) {
  const [output, baseSha, headSha, baseRun, headRun] = process.argv.slice(2)
  const head = distribution(resolve(output, 'head'))
  const metadata = read(join(head.artifacts, 'revision.json'))
  validateRevision(metadata, baseSha, headSha, process.env.GITHUB_SHA)
  let base
  if (baseRun) {
    const source = resolve(output, 'source')
    base = distribution(resolve(output, 'base'))
    assert.equal(read(join(source, 'npm/wake/package.json')).version, base.version)
    const platform = read(join(source, 'npm/wake-' + suffix, 'package.json'))
    base.legacy = !platform.files.some(path => path.startsWith('bin/wake'))
    if (base.legacy) restoreCore(base.artifacts, source, base.version)
    else assert.equal(read(join(base.artifacts, 'revision.json')).revision, baseSha)
  }
  const report = await compare({ baseSha, headSha, revision: metadata.revision, base, head, baseRun, headRun })
  const { markdown, failures } = npmComparison(report)
  writeFileSync(join(output, 'report.json'), JSON.stringify(report, null, 2))
  writeFileSync(join(output, 'summary.md'), markdown + '\n')
  console.log(markdown)
  if (failures) process.exitCode = 1
}
