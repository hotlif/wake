import { readFileSync } from 'node:fs'
import { resolve } from 'node:path'
import { platformDirectories } from '../shared/native-platforms.mjs'
import { readTestRuntimeSources } from '../shared/test-runtime-sources.mjs'
import { parseSyml } from '@yarnpkg/parsers'

const root = resolve(import.meta.dirname, '../..')
const cargo = readFileSync(resolve(root, 'Cargo.toml'), 'utf8')
const cargoVersion = cargo.match(/^version = "([^"]+)"$/m)?.[1]
if (!cargoVersion) throw new Error('Unable to read workspace Cargo version')

const publishedDirectories = [
  'npm/aot-dom',
  'npm/css',
  'npm/wake',
  'npm/wake-lint-sdk',
  'npm/wake-polyfill',
  'npm/dependencies',
  'npm/federation',
  ...platformDirectories,
  'npm/wake-core',
  ...platformDirectories.map(dir => dir.replace('/wake-', '/wake-core-')),
]
const manifests = new Map()
const manifestDirectories = new Map()
const dependencyFields = [
  'dependencies',
  'devDependencies',
  'peerDependencies',
  'optionalDependencies',
]
const retiredCssPackages = ['@linaria/core', '@wyw-in-js/core', '@wake/css']

for (const directory of ['.', ...publishedDirectories]) {
  const manifest = JSON.parse(
    readFileSync(resolve(root, directory, 'package.json'), 'utf8'),
  )
  manifests.set(manifest.name, manifest)
  manifestDirectories.set(manifest.name, directory)
  if (manifest.version !== cargoVersion) {
    throw new Error(
      `${manifest.name}@${manifest.version} does not match Cargo ${cargoVersion}`,
    )
  }
  for (const field of dependencyFields) {
    for (const retired of retiredCssPackages) {
      if (Object.hasOwn(manifest[field] ?? {}, retired)) {
        throw new Error(
          `${manifest.name} must use @crab-dev/css exclusively; remove ${field}.${retired}`,
        )
      }
    }
  }
}

const lock = parseSyml(readFileSync(resolve(root, 'yarn.lock'), 'utf8'))
for (const locked of Object.values(lock)) {
  if (/^(?:@linaria\/|@wyw-in-js\/)/.test(locked?.resolution ?? '')) {
    throw new Error(
      `yarn.lock contains retired CSS implementation ${locked.resolution}`,
    )
  }
}

const testRuntimeSources = readTestRuntimeSources(root)
if (!/^deno_core\s*=\s*\{[^\n]*version\s*=\s*"=0\.414\.0"[^\n]*\}/m.test(cargo)) {
  throw new Error('deno_core must be an exact crates.io workspace dependency at 0.414.0')
}
if (/^deno_core\s*=\s*\{[^\n]*(?:path|git)\s*=/m.test(cargo) || /^\[patch\.crates-io\]/m.test(cargo)) {
  throw new Error('test runtime crates cannot use path/git dependencies or crates.io patches')
}
const test262 = JSON.parse(
  readFileSync(resolve(root, 'engineering/manifests/test262-es2024.json'), 'utf8'),
)
if (
  test262.schemaVersion !== 1 ||
  test262.contract !== 'ADR-0020' ||
  test262.suite !== 'test262' ||
  test262.target !== 'ES2024' ||
  test262.license !== 'BSD-3-Clause' ||
  !/^[0-9a-f]{40}$/.test(test262.commit) ||
  !/^[0-9a-f]{64}$/.test(test262.sha256) ||
  !test262.archiveUrl.includes(test262.commit) ||
  !Number.isSafeInteger(test262.expectedFiles) ||
  !Number.isSafeInteger(test262.expectedVariants) ||
  test262.expectedFiles <= 0 ||
  test262.expectedVariants < test262.expectedFiles ||
  !Array.isArray(test262.selectedRoots) ||
  test262.selectedRoots.length === 0 ||
  new Set(test262.selectedRoots).size !== test262.selectedRoots.length ||
  !Array.isArray(test262.excludedTests)
) {
  throw new Error('engineering/manifests/test262-es2024.json is not an immutable ADR-0020 manifest')
}
if (
  new Set(test262.excludedTests).size !== test262.excludedTests.length ||
  Object.keys(test262.exclusionReasons ?? {}).length !== test262.excludedTests.length ||
  test262.excludedTests.some((test) =>
    typeof test262.exclusionReasons[test] !== 'string' ||
    test262.exclusionReasons[test].trim() === ''
  )
) {
  throw new Error('every Test262 exclusion must be unique and carry an explicit reason')
}

const mainManifest = manifests.get('@crab-dev/wake')
const cssManifest = manifests.get('@crab-dev/css')
const workspaceManifest = manifests.get('wake-workspace')
// Version bumps run before any generated modules exist. npm:build:check verifies the emitted JS.
const domSource = readFileSync(resolve(root, 'npm/aot-dom/src/index.ts'), 'utf8')
if (/^export const version = '([^']+)'/m.exec(domSource)?.[1] !== cargoVersion) {
  throw new Error('@crab-dev/aot-dom source version must equal ' + cargoVersion)
}
for (const manifest of [workspaceManifest, mainManifest]) {
  if (manifest.dependencies?.['@crab-dev/aot-dom'] !== cargoVersion) {
    throw new Error(manifest.name + ' must pin @crab-dev/aot-dom to ' + cargoVersion)
  }
  const cssVersion = manifest.dependencies?.[cssManifest.name]
  if (cssVersion !== cargoVersion) {
    throw new Error(
      `${manifest.name} must pin ${cssManifest.name} to ${cargoVersion}; found ${cssVersion ?? 'missing'}`,
    )
  }
}
const platformNames = platformDirectories.map(dir => dir.replace('npm/', '@crab-dev/')).sort()
function checkPlatforms(owner, expected) {
  const names = Object.keys(owner.optionalDependencies ?? {}).sort()
  if (JSON.stringify(names) !== JSON.stringify(expected)) {
    throw new Error(owner.name + ' must declare the complete platform matrix')
  }
  for (const name of names) {
    if (owner.optionalDependencies[name] !== cargoVersion) throw new Error(name + ' must pin ' + cargoVersion)
  }
}
const corePlatforms = platformNames.map(name => name.replace('/wake-', '/wake-core-'))
checkPlatforms(mainManifest, platformNames)
checkPlatforms(manifests.get('@crab-dev/wake-core'), corePlatforms)
const localOptionalNames = Object.keys(workspaceManifest.optionalDependencies ?? {}).sort()
if (localOptionalNames.length !== 0) {
  throw new Error(
    `${workspaceManifest.name} must not keep a file: optional dependency bridge`,
  )
}
for (const platformName of [...platformNames, ...corePlatforms]) {
  const workspaceResolution = Object.values(lock).find((entry) => (
    entry?.resolution === `${platformName}@workspace:${manifestDirectories.get(platformName)}`
  ))
  if (!workspaceResolution || workspaceResolution.linkType !== 'soft') {
    throw new Error(
      `yarn.lock must resolve ${platformName} from workspace:${manifestDirectories.get(platformName)}`,
    )
  }
}

console.log(`Published package versions are aligned at ${cargoVersion}`)
