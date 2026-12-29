import { execFileSync } from 'node:child_process'
import { readdirSync, readFileSync, statSync } from 'node:fs'
import { resolve } from 'node:path'
import { gzipSync } from 'node:zlib'
import assert from 'node:assert/strict'
import { addonMetadata, coreModules } from '../build/stage-core.mjs'
import { assertLauncherSize, platformDirectories } from '../shared/native-platforms.mjs'

import {
  MEBIBYTE,
  PLATFORM_PACKED_LIMIT,
  PLATFORM_PACKED_WARNING,
  PLATFORM_UNPACKED_LIMIT,
  expectedPlatformFiles,
  platformContract,
} from '../shared/native-package-contract.mjs'
import { verifyNativePackage } from './verify-native-package.mjs'
import { verifyBrowserArtifact } from '../build/verify-browser-artifact.mjs'

const root = resolve(import.meta.dirname, '../..')
const wakePackageDir = 'npm/wake'
const domPackageDir = 'npm/aot-dom'
const cssPackageDir = 'npm/css'
const sdkPackageDir = 'npm/wake-lint-sdk'
const allPackageDirs = [
  cssPackageDir,
  domPackageDir,
  wakePackageDir,
  sdkPackageDir,
  'npm/wake-polyfill',
  'npm/dependencies',
  'npm/federation',
  ...platformDirectories,
  'npm/wake-core',
  ...platformDirectories.map(dir => dir.replace('/wake-', '/wake-core-')),
]
const packageDirs = process.env.WAKE_PACK_TARGETS
  ? process.env.WAKE_PACK_TARGETS.split(',').map((value) => value.trim())
  : allPackageDirs
const rootManifest = JSON.parse(
  readFileSync(resolve(root, wakePackageDir, 'package.json'), 'utf8'),
)

function collectPackageTargets(value, targets) {
  if (typeof value === 'string') {
    if (value.startsWith('./')) targets.add(value.slice(2))
    return
  }
  if (Array.isArray(value)) {
    for (const entry of value) collectPackageTargets(entry, targets)
    return
  }
  if (value && typeof value === 'object') {
    for (const entry of Object.values(value)) collectPackageTargets(entry, targets)
  }
}

function publicPackageFiles(manifest) {
  const targets = new Set()
  for (const value of [manifest.main, manifest.module, manifest.types, manifest.exports]) {
    collectPackageTargets(value, targets)
  }
  collectPackageTargets(manifest.bin, targets)
  return [...targets].sort()
}

const manifests = packageDirs.map((directory) => {
  const path = resolve(root, directory, 'package.json')
  return {
    directory,
    value: JSON.parse(readFileSync(path, 'utf8')),
  }
})

const version = rootManifest.version
for (const { directory, value } of manifests) {
  if (value.version !== version) {
    throw new Error(`${directory} version ${value.version} does not match ${version}`)
  }
  if (value.license !== 'MIT') {
    throw new Error(`${directory} must use the MIT license`)
  }
}

for (const [name, dependencyVersion] of Object.entries(
  rootManifest.optionalDependencies,
)) {
  if (dependencyVersion !== version) {
    throw new Error(`${name} must be pinned to ${version}`)
  }
}

// `npm pack` is intentionally a publication-consumer compatibility check. When this script is
// launched by Yarn, npm_execpath points at Yarn and must not be reused as though it were npm.
const artifactMode = process.env.WAKE_PACK_ARTIFACTS
assert.ok(!artifactMode || ['consumer', 'all'].includes(artifactMode), 'Unknown WAKE_PACK_ARTIFACTS mode')
const npmCommand = process.platform === 'win32' ? 'npm.cmd' : 'npm'

for (const { directory, value: packageManifest } of manifests) {
  const isWake = directory === wakePackageDir
  const isDom = directory === domPackageDir
  const isCss = directory === cssPackageDir
  const isPolyfill = directory === 'npm/wake-polyfill'
  const isSdk = directory === sdkPackageDir
  const core = directory === 'npm/wake-core'
  const addon = directory.startsWith('npm/wake-core-')
  const sandbox = directory === 'npm/federation'
  const isJavaScript = directory === 'npm/dependencies' || sandbox || isWake || isCss || isPolyfill || isSdk || isDom || core
  const nativeVerification = isJavaScript || addon
    ? undefined
    : verifyNativePackage(resolve(root, directory))
  // Release jobs archive every target. CI installs just the runtime and host packages.
  const consumer = isWake || isDom || isCss || core || addon || nativeVerification !== undefined
  const publishArtifact = artifactMode === 'all' || (artifactMode === 'consumer' && consumer)
  const destination = publishArtifact ? ['--pack-destination', '../../artifacts'] : ['--dry-run']
  const output = execFileSync(
    npmCommand,
    ['pack', ...destination, '--ignore-scripts', '--json'],
    {
      cwd: resolve(root, directory),
      encoding: 'utf8',
      shell: process.platform === 'win32',
    },
  )
  const [pack] = JSON.parse(output)
  if (publishArtifact) {
    const archive = resolve(root, 'artifacts', pack.filename)
    assert.equal(statSync(archive).size, pack.size, 'Packed archive size mismatch: ' + directory)
  }
  const files = pack.files.map((file) => file.path)
  const nativeFiles = files.filter((file) => file.endsWith('.node'))
  if (isJavaScript && (nativeFiles.length !== 0 || files.some(file => /(?:^|\/)wake(?:\.exe)?$/.test(file)))) {
    throw new Error(`${directory} must not contain native binaries`)
  }
  if (isWake || core) {
    assert.deepEqual(files.filter(file => file.startsWith('dist/bin/')), ['dist/bin/wake.mjs'])
    assert.ok(!files.some(file => file.startsWith('dist/test-host/') || file.startsWith('dist/native-cli/')))
  }
  if (isWake) {
    verifyBrowserArtifact(resolve(root, directory, 'dist/browser/wake_browser.wasm'))
    for (const subpath of [
      '.',
      './experimental',
      './docs',
      './federation',
      './federation/dom',
      './browser',
      './browser/worker',
      './browser/service-worker',
      './browser/service-worker-handler',
      './browser/wasm',
      './test',
      './test/browser',
      './internal/components-runtime',
      './package.json',
    ]) {
      if (!Object.hasOwn(packageManifest.exports, subpath)) {
        throw new Error(`The main package is missing the public export ${subpath}`)
      }
    }
    for (const required of publicPackageFiles(packageManifest)) {
      if (!files.includes(required)) {
        throw new Error(`The main package tarball is missing public target ${required}`)
      }
    }
  }
  if (directory === 'npm/dependencies') {
    for (const file of [...publicPackageFiles(packageManifest), 'generate-types.mjs', 'dist/range.mjs']) assert.ok(files.includes(file), file)
  }
  if (sandbox) {
    assert.ok(files.includes('dist/bridge-values.mjs'))
    assert.equal(packageManifest.peerDependencies?.[rootManifest.name], undefined)
    assert.equal(packageManifest.dependencies['@crab-dev/dependencies'], rootManifest.version)
    for (const file of publicPackageFiles(packageManifest)) assert.ok(files.includes(file), file)
    for (const name of ['component-loader', 'component-contract', 'frame']) {
      assert.ok(files.includes('dist/federation-' + name + '.mjs'))
    }
  }
  if (isDom) {
    for (const subpath of ['.', './jsx-runtime', './jsx-dev-runtime']) {
      if (!packageManifest.exports?.[subpath]?.types || !packageManifest.exports[subpath].default) {
        throw new Error(`AOT DOM requires runtime and declaration exports for ${subpath}`)
      }
    }
    for (const target of publicPackageFiles(packageManifest)) {
      if (!files.includes(target)) throw new Error(`AOT DOM tarball is missing ${target}`)
    }
  }
  if (isCss) {
    const expected = [
      'LICENSE',
      'README.md',
      'dist/index.cjs',
      'dist/index.d.ts',
      'dist/index.mjs',
      'package.json',
    ]
    if (JSON.stringify(files.slice().sort()) !== JSON.stringify(expected)) {
      throw new Error(`${directory} must contain exactly: ${expected.join(', ')}`)
    }
  }
  if (isPolyfill) {
    const modules = readdirSync(resolve(root, directory, 'modules')).map(file => 'modules/' + file)
    assert.ok(modules.length > 0)
    assert.deepEqual(files.toSorted(), ['LICENSE', 'README.md', 'package.json', ...modules].toSorted())
  }
  if (isSdk) {
    const expected = [
      'LICENSE',
      'README.md',
      'index.d.ts',
      'index.mjs',
      'package.json',
    ]
    if (JSON.stringify(files.slice().sort()) !== JSON.stringify(expected)) {
      throw new Error(`${directory} must contain exactly: ${expected.join(', ')}`)
    }
  }
  if (!isJavaScript && nativeFiles.length !== 1) {
    throw new Error(`${directory} must contain exactly one Node binding`)
  }
  if (!isJavaScript) {
    const { cliPath } = platformContract(packageManifest.name.replace('/wake-core-', '/wake-'))
    const cli = pack.files.find(file => file.path === cliPath)
    assertLauncherSize(cli?.size)
    if (!cliPath.endsWith('.exe') && (cli.mode & 0o111) !== 0o111) {
      throw new Error(`${directory} must include an executable ${cliPath}`)
    }
  }
  if (core) {
    const required = [...publicPackageFiles(packageManifest), ...coreModules.map(f => 'dist/' + f), 'dist/federation.d.ts']
    for (const file of required) assert.ok(files.includes(file), 'Missing ' + file)
    assert.ok(!files.some(file => file.endsWith('.wasm') || file.includes('test-host/')))
    assert.ok(pack.size <= 256 * 1024, 'Core JavaScript exceeded 256 KiB')
  }
  if (addon) {
    const contract = platformContract(packageManifest.name.replace('/wake-core-', '/wake-'))
    const file = 'wake.' + contract.suffix + '.node'
    assert.deepEqual(files.slice().sort(), ['LICENSE', 'README.md', 'native-manifest.json', 'package.json', 'sbom.spdx.json', file, contract.cliPath].sort())
    const bytes = readFileSync(resolve(root, directory, file))
    const cli = readFileSync(resolve(root, directory, contract.cliPath))
    assert.ok(bytes.equals(readFileSync(resolve(root, contract.directory, file))), 'Core must reuse the audited addon')
    assert.ok(cli.equals(readFileSync(resolve(root, contract.directory, contract.cliPath))), 'Core must reuse the audited CLI')
    const { manifest, sbom } = addonMetadata(contract, packageManifest, bytes, cli)
    for (const [name, expected] of [['native-manifest.json', manifest], ['sbom.spdx.json', sbom]]) {
      assert.deepEqual(JSON.parse(readFileSync(resolve(root, directory, name), 'utf8')), expected)
    }
    assert.ok(gzipSync(bytes, { level: 9 }).length <= 20 * MEBIBYTE, 'Core addon exceeded 20 MiB gzip')
    assert.ok(pack.size <= 32 * MEBIBYTE, 'Core platform package exceeded 32 MiB')
  }
  if (!isJavaScript && !addon) {
    const contract = platformContract(packageManifest.name)
    const expected = expectedPlatformFiles(packageManifest, contract)
    const actual = files.slice().sort()
    if (JSON.stringify(actual) !== JSON.stringify(expected)) {
      throw new Error(`${directory} must contain exactly: ${expected.join(', ')}`)
    }
    if (!files.includes(contract.hostPath)) {
      throw new Error(`${directory} is missing ${contract.hostPath}`)
    }
    const host = pack.files.find((file) => file.path === contract.hostPath)
    if (!contract.hostPath.endsWith('.exe') && (host.mode & 0o111) === 0) {
      throw new Error(`${directory} test host must be executable`)
    }
  }
  const limit = isCss || isPolyfill || isSdk || isDom
    ? 128 * 1024
    : isWake
      ? 4 * 1024 * 1024
      : PLATFORM_PACKED_LIMIT
  if (pack.size > limit) {
    throw new Error(`${directory} packed size ${pack.size} exceeds ${limit}`)
  }
  if (!isJavaScript && !addon) {
    if (!Number.isSafeInteger(pack.unpackedSize) || pack.unpackedSize < 0) {
      throw new Error(`${directory} did not report a valid unpacked size`)
    }
    const measuredUnpackedSize = pack.files.reduce(
      (total, file) => total + file.size,
      0,
    )
    if (pack.unpackedSize !== measuredUnpackedSize) {
      throw new Error(
        `${directory} unpacked size ${pack.unpackedSize} does not match ${measuredUnpackedSize}`,
      )
    }
    if (pack.unpackedSize > PLATFORM_UNPACKED_LIMIT) {
      throw new Error(
        `${directory} unpacked size ${pack.unpackedSize} exceeds ${PLATFORM_UNPACKED_LIMIT}`,
      )
    }
    if (pack.size > PLATFORM_PACKED_WARNING) {
      console.warn(
        `WARNING: ${directory} packed size ${pack.size} exceeds the ${PLATFORM_PACKED_WARNING} warning threshold`,
      )
    }
  }
  for (const required of ['LICENSE', 'README.md']) {
    if (!files.includes(required)) {
      throw new Error(`${directory} is missing ${required}`)
    }
  }
  if (files.some((file) => file.startsWith('target/') || file.endsWith('.rs'))) {
    throw new Error(`${directory} contains Rust build or source files`)
  }
  const unpacked = isJavaScript ? '' : `, ${pack.unpackedSize} bytes unpacked`
  const build = nativeVerification ? `, ${nativeVerification.buildId}` : ''
  console.log(
    `${directory}: ${pack.size} bytes packed${unpacked}, ${files.length} files${build}`,
  )
}
