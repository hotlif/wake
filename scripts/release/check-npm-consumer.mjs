import { execFileSync } from 'node:child_process'
import {
  existsSync,
  mkdirSync,
  mkdtempSync,
  readFileSync,
  readdirSync,
  realpathSync,
  statSync,
  writeFileSync,
} from 'node:fs'
import { tmpdir } from 'node:os'
import { dirname, join, relative, resolve } from 'node:path'

import { hostPlatform, platformSuffixes } from '../shared/native-platforms.mjs'
import { recordInstallation } from '../performance/package-footprint.mjs'
import { checkInstalledCli, checkInstalledTestHost, consumerEnvironment, runInstalledLintSmoke } from './npm-consumer-lint-smoke.mjs'

const repositoryRoot = resolve(import.meta.dirname, '../..')
const npmCommand = process.platform === 'win32' ? 'npm.cmd' : 'npm'
const childEnvironment = consumerEnvironment()

function parseArguments(values) {
  const supported = new Set(['artifacts', 'platform', 'project', 'version'])
  const parsed = new Map()
  for (let index = 0; index < values.length; index += 1) {
    const argument = values[index]
    if (!argument.startsWith('--')) throw new Error(`Unexpected argument ${argument}`)
    const [name, inlineValue] = argument.slice(2).split('=', 2)
    if (!supported.has(name)) throw new Error(`Unknown option --${name}`)
    const value = inlineValue ?? values[++index]
    if (!value || value.startsWith('--')) throw new Error(`--${name} requires a value`)
    if (parsed.has(name)) throw new Error(`--${name} may only be provided once`)
    parsed.set(name, value)
  }
  return parsed
}

function run(command, arguments_, cwd) {
  execFileSync(command, arguments_, {
    cwd,
    env: childEnvironment,
    stdio: 'inherit',
    shell: process.platform === 'win32' && command.toLowerCase().endsWith('.cmd'),
  })
}

function repositoryRelative(path) {
  return relative(repositoryRoot, path).replaceAll('\\', '/')
}

function isInsideRepository(path) {
  const value = repositoryRelative(path)
  return value === '' || (!value.startsWith('../') && value !== '..')
}

function assertNoPnpAncestor(start) {
  let current = resolve(start)
  for (;;) {
    const loader = join(current, '.pnp.cjs')
    if (existsSync(loader)) {
      throw new Error(`npm consumer project must not be nested below Yarn PnP loader ${loader}`)
    }
    const parent = dirname(current)
    if (parent === current) return
    current = parent
  }
}

function fileDependency(project, archive) {
  let path = relative(project, archive).replaceAll('\\', '/')
  if (!path.startsWith('.')) path = `./${path}`
  return `file:${path}`
}

function readJson(path) {
  return JSON.parse(readFileSync(path, 'utf8'))
}

function assertArchiveSource(value, archiveName, label) {
  if (typeof value !== 'string'
    || !value.startsWith('file:')
    || !value.replaceAll('\\', '/').endsWith(archiveName)) {
    throw new Error(`${label} must resolve from this build's ${archiveName}; found ${value}`)
  }
}

function collectFiles(directory, output = []) {
  for (const entry of readdirSync(directory, { withFileTypes: true })) {
    const path = join(directory, entry.name)
    if (entry.isDirectory()) collectFiles(path, output)
    else output.push(path)
  }
  return output
}

const argumentsMap = parseArguments(process.argv.slice(2))
const artifacts = resolve(
  argumentsMap.get('artifacts')
    ?? process.env.WAKE_NPM_ARTIFACTS
    ?? join(repositoryRoot, 'artifacts'),
)
const expectedPlatform = hostPlatform()?.suffix
const platform = argumentsMap.get('platform') ?? process.env.WAKE_NPM_PLATFORM ?? expectedPlatform
if (!expectedPlatform) {
  throw new Error(`Wake has no npm consumer target for ${process.platform}-${process.arch}`)
}
if (platform !== expectedPlatform) {
  throw new Error(`npm consumer on ${process.platform}-${process.arch} requires ${expectedPlatform}; received ${platform}`)
}

const rootManifest = readJson(join(repositoryRoot, 'npm/wake/package.json'))
const workspaceManifest = readJson(join(repositoryRoot, 'package.json'))
const version = argumentsMap.get('version')
  ?? process.env.WAKE_NPM_VERSION
  ?? rootManifest.version
if (version !== rootManifest.version) {
  throw new Error(`npm consumer version ${version} does not match source manifest ${rootManifest.version}`)
}

const configuredProject = argumentsMap.get('project') ?? process.env.WAKE_NPM_PROJECT
const project = configuredProject
  ? resolve(configuredProject)
  : mkdtempSync(join(tmpdir(), 'wake-npm-consumer-'))
if (isInsideRepository(project)) {
  throw new Error(`npm consumer project must live outside the source repository: ${project}`)
}
if (configuredProject) {
  if (existsSync(project)) throw new Error(`npm consumer project already exists: ${project}`)
  mkdirSync(project, { recursive: false })
}
assertNoPnpAncestor(project)

const archiveNames = {
  wake: `crab-dev-wake-${version}.tgz`,
  dom: `crab-dev-aot-dom-${version}.tgz`,
  css: `crab-dev-css-${version}.tgz`,
  platform: `crab-dev-wake-${platform}-${version}.tgz`,
}
const archives = Object.fromEntries(
  Object.entries(archiveNames).map(([name, archive]) => {
    const path = join(artifacts, archive)
    if (!existsSync(path) || !statSync(path).isFile()) {
      throw new Error(`Missing npm consumer archive ${path}`)
    }
    return [name, path]
  }),
)
const platformPackage = `@crab-dev/wake-${platform}`
const optionalPlatformArchives = new Map(
  platformSuffixes
    .filter((candidate) => candidate !== platform)
    .map((candidate) => {
      const name = `@crab-dev/wake-${candidate}`
      const archiveName = `crab-dev-wake-${candidate}-${version}.tgz`
      const archive = join(artifacts, archiveName)
      if (!existsSync(archive) || !statSync(archive).isFile()) {
        throw new Error(`Missing npm lock metadata archive ${archive}`)
      }
      return [name, { archive, archiveName }]
    }),
)
const dependencies = {
  '@crab-dev/css': fileDependency(project, archives.css),
  '@crab-dev/wake': fileDependency(project, archives.wake),
  [platformPackage]: fileDependency(project, archives.platform),
  '@crab-dev/aot-dom': fileDependency(project, archives.dom),
}
const optionalDependencies = Object.fromEntries(
  [...optionalPlatformArchives].map(([name, value]) => [name, fileDependency(project, value.archive)]),
)
const devDependencies = Object.fromEntries(
  ['@types/node', 'typescript'].map((name) => {
    const value = workspaceManifest.devDependencies?.[name]
    if (typeof value !== 'string' || value.length === 0) {
      throw new Error(`The workspace must pin ${name} for the external npm typecheck`)
    }
    return [name, value]
  }),
)

// npm ci --omit=optional also omits TypeScript 7's native compiler.
// Require only the host binary for the consumer's typecheck.
devDependencies[`@typescript/typescript-${process.platform}-${process.arch}`] = devDependencies.typescript

mkdirSync(join(project, 'packages/app/src'), { recursive: true })
mkdirSync(join(project, 'packages/shared'), { recursive: true })
writeFileSync(join(project, 'package.json'), `${JSON.stringify({
  name: 'wake-npm-consumer',
  private: true,
  version: '0.0.0',
  type: 'module',
  workspaces: ['packages/*'],
  scripts: {
    typecheck: 'tsc --project tsconfig.json',
    'wake-build': 'wake build',
  },
  dependencies,
  devDependencies,
  optionalDependencies,
}, null, 2)}\n`)
writeFileSync(join(project, 'packages/app/package.json'), `${JSON.stringify({
  name: 'wake-npm-consumer-app',
  private: true,
  version: '1.0.0',
  dependencies: { 'wake-npm-consumer-shared': '1.0.0' },
}, null, 2)}\n`)
writeFileSync(join(project, 'packages/shared/package.json'), `${JSON.stringify({
  name: 'wake-npm-consumer-shared',
  private: true,
  version: '1.0.0',
  type: 'module',
  exports: './index.js',
}, null, 2)}\n`)
writeFileSync(
  join(project, 'packages/shared/index.js'),
  "export const value = 'WAKE_NPM_WORKSPACE_CLASSIC'\n",
)
writeFileSync(
  join(project, 'packages/app/src/index.tsx'),
  "import { value } from 'wake-npm-consumer-shared'; import { mount } from '@crab-dev/aot-dom'; mount(document.body, <p>{value}</p>); export { value };\n",
)
writeFileSync(
  join(project, 'wake.config.toml'),
  '[html]\nentry = "packages/app/src/index.tsx"\n',
)
writeFileSync(
  join(project, 'smoke.test.mjs'),
  "import { test, expect } from '@crab-dev/wake/test'; test('npm consumer host', () => expect(42).toBe(42));\n",
)
writeFileSync(join(project, 'consumer.ts'), `import { build, type BuildOptions, type FederationOptions } from '@crab-dev/wake'
import { defineDocsUI, type HeaderProps } from '@crab-dev/wake/docs'
import { mount, type Child } from '@crab-dev/aot-dom'
const mountView = (view: Child) => mount(document.body, view)
void mountView
const docsUI = defineDocsUI({ Header: (_props: HeaderProps) => null })
void docsUI
import {
  FEDERATION_RUNTIME_ABI,
  createFederationRuntime,
  type FederationDevUpdate,
} from '@crab-dev/wake/federation'
import {
  createTrustedContainerBridge,
  type IsolatedBridgeController,
} from '@crab-dev/wake/federation/dom'

const federation: FederationOptions = {
  enabled: true,
  name: 'consumer',
  remotes: {
    catalog: { manifestUrl: 'https://catalog.example.test/wake-federation.json' },
  },
}
const options: BuildOptions = { cache: true, federation }
void build(options)

const abi: 'wake.federation.v1' = FEDERATION_RUNTIME_ABI
const runtime = createFederationRuntime({ mode: 'development' })
const update: FederationDevUpdate = {
  schemaVersion: 'wake.federation.dev-update.v1',
  remote: 'catalog',
  oldBuildId: null,
  newBuildId: 'build-2',
  changedExposes: ['./Button'],
  generation: 2,
  action: 'isolated-remount',
}
runtime.applyDevUpdate(update)
const bridge: Promise<IsolatedBridgeController> = createTrustedContainerBridge(
  runtime,
  'catalog/Button',
)
void abi
void bridge
`)
writeFileSync(join(project, 'tsconfig.json'), `${JSON.stringify({
  compilerOptions: {
    strict: true,
    noEmit: true,
    module: 'NodeNext',
    moduleResolution: 'NodeNext',
    target: 'ES2024',
    lib: ['ES2024', 'DOM'],
    types: ['node'],
    skipLibCheck: false,
  },
  include: ['consumer.ts'],
}, null, 2)}\n`)

const installArguments = ['--ignore-scripts', '--no-audit', '--no-fund']
const ciArguments = [...installArguments, '--omit=optional']
run(npmCommand, ['install', '--package-lock-only', ...installArguments], project)
if (!existsSync(join(project, 'package-lock.json'))) {
  throw new Error('npm install --package-lock-only did not create package-lock.json')
}
if (existsSync(join(project, 'node_modules'))) {
  throw new Error('package-lock-only unexpectedly created node_modules before npm ci')
}
const installStart = performance.now()
run(npmCommand, ['ci', ...ciArguments], project)
const installElapsed = performance.now() - installStart

if (existsSync(join(project, '.pnp.cjs'))) {
  throw new Error('npm consumer unexpectedly generated .pnp.cjs')
}
if (!existsSync(join(project, 'node_modules'))) {
  throw new Error('npm ci did not create a physical node_modules tree')
}

const projectManifest = readJson(join(project, 'package.json'))
const packageLock = readJson(join(project, 'package-lock.json'))
const lockedRoot = packageLock.packages?.['']
if (!lockedRoot || packageLock.lockfileVersion < 3) {
  throw new Error('npm consumer requires a modern package-lock with a root package record')
}
const expectedPackages = new Map([
  ['@crab-dev/wake', archiveNames.wake],
  ['@crab-dev/css', archiveNames.css],
  ['@crab-dev/aot-dom', archiveNames.dom],
  [platformPackage, archiveNames.platform],
])
for (const [name, archiveName] of expectedPackages) {
  assertArchiveSource(projectManifest.dependencies?.[name], archiveName, `package.json ${name}`)
  assertArchiveSource(lockedRoot.dependencies?.[name], archiveName, `package-lock.json ${name}`)
  const installed = readJson(join(project, 'node_modules', name, 'package.json'))
  if (installed.name !== name || installed.version !== version) {
    throw new Error(`${name} installed as ${installed.name}@${installed.version}; expected ${name}@${version}`)
  }
}
for (const [name, { archiveName }] of optionalPlatformArchives) {
  assertArchiveSource(
    projectManifest.optionalDependencies?.[name],
    archiveName,
    `package.json optional ${name}`,
  )
  assertArchiveSource(
    lockedRoot.optionalDependencies?.[name],
    archiveName,
    `package-lock.json optional ${name}`,
  )
  const locked = packageLock.packages?.[`node_modules/${name}`]
  if (!locked || locked.version !== version || locked.optional !== true) {
    throw new Error(`${name} must be locked as optional ${version}; found ${JSON.stringify(locked)}`)
  }
  assertArchiveSource(locked.resolved, archiveName, `package-lock.json resolved ${name}`)
  if (existsSync(join(project, 'node_modules', name))) {
    throw new Error(`npm ci --omit=optional unexpectedly installed non-host package ${name}`)
  }
}

checkInstalledTestHost(project, platformPackage)
recordInstallation(project, [...expectedPackages.keys()], Object.values(archives), installElapsed, 'Wake consumer')

const workspaceLink = realpathSync(join(project, 'node_modules/wake-npm-consumer-shared'))
const workspaceSource = realpathSync(join(project, 'packages/shared'))
const normalizeCase = (value) => process.platform === 'win32' ? value.toLowerCase() : value
if (normalizeCase(workspaceLink) !== normalizeCase(workspaceSource)) {
  throw new Error(`npm workspace link points to ${workspaceLink}; expected ${workspaceSource}`)
}

const wakeCli = join(project, 'node_modules', '@crab-dev', 'wake', 'dist', 'bin', 'wake.mjs')
if (!existsSync(wakeCli)) throw new Error(`Missing installed Wake CLI ${wakeCli}`)
run(process.execPath, [wakeCli, '--version'], project)
checkInstalledCli(project, platformPackage, wakeCli)
runInstalledLintSmoke(project, wakeCli)
run(process.execPath, ['-e', [
  "const wake=require('@crab-dev/wake')",
  "const css=require('@crab-dev/css')",
  `const native=require('${platformPackage}')`,
  `if(wake.version()!=='${version}'||native.version()!=='${version}'||css.cx('wake',{npm:true})!=='wake npm')process.exit(1)`,
].join(';')], project)
run(process.execPath, ['--input-type=module', '-e', [
  "import {version} from '@crab-dev/wake'",
  "import {mount} from '@crab-dev/aot-dom'",
  "import {jsx} from '@crab-dev/aot-dom/jsx-runtime'",
  "import {jsxDEV} from '@crab-dev/aot-dom/jsx-dev-runtime'",
  "import {mountStatic,jsxStatic} from '@crab-dev/aot-dom/static'",
  "if(![mount,jsx,jsxDEV,mountStatic,jsxStatic].every(fn=>typeof fn==='function'))process.exit(1)",
  "import {cx} from '@crab-dev/css'",
  `if(version()!=='${version}'||cx('wake',{esm:true})!=='wake esm')process.exit(1)`,
].join(';')], project)
run(process.execPath, ['--input-type=module', '-e', [
  "import {FEDERATION_RUNTIME_ABI,createFederationRuntime} from '@crab-dev/wake/federation'",
  "import {createTrustedContainerBridge,createHostRenderedLazyFactory} from '@crab-dev/wake/federation/dom'",
  "const runtime=createFederationRuntime({global:{},transport:{fetchManifest(){},loadScript(){}}})",
  "const lazy=createHostRenderedLazyFactory(async()=>({default:'federated'}))",
  "const loaded=await lazy()",
  "if(FEDERATION_RUNTIME_ABI!=='wake.federation.v1'||runtime.runtimeAbi!==FEDERATION_RUNTIME_ABI||loaded.default!=='federated'||typeof createTrustedContainerBridge!=='function')process.exit(1)",
].join(';')], project)
run(npmCommand, ['run', 'typecheck'], project)
run(npmCommand, ['run', 'wake-build'], project)

const builtFiles = collectFiles(join(project, 'dist'))
const builtJavaScript = builtFiles
  .filter((path) => /\.[cm]?js$/.test(path))
  .map((path) => readFileSync(path, 'utf8'))
  .join('\n')
if (!builtJavaScript.includes('WAKE_NPM_WORKSPACE_CLASSIC')) {
  throw new Error('Wake build did not resolve the npm workspace link through node_modules')
}

run(process.execPath, ['--input-type=module', '-e', [
  "import {build} from '@crab-dev/wake'",
  "const result=await build({cwd:process.cwd()})",
  "if(!result.success)throw new Error(JSON.stringify(result))",
].join(';')], project)
run(process.execPath, [wakeCli, 'test', 'smoke.test.mjs', '--serial'], project)

console.log(`npm consumer verified ${platform} at ${project}`)
