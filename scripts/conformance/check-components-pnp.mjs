import assert from 'node:assert/strict'
import { spawnSync } from 'node:child_process'
import { existsSync } from 'node:fs'
import { cp, mkdir, mkdtemp, readFile, readdir, rm, writeFile } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import { basename, join, resolve } from 'node:path'
import { PLATFORM_CONTRACTS, hostPlatform, platformDirectories } from '../shared/native-platforms.mjs'
import { assertComponentsRuntime } from './components-runtime-smoke.mjs'

const root = resolve(import.meta.dirname, '../..')
const fixture = resolve(root, 'fixtures/aot-dom-components-yarn-pnp')
const domPackageName = '@crab-dev/aot-dom'
const cssPackageName = '@crab-dev/css'
const packageDirectories = [
  'npm/css',
  'npm/aot-dom',
  'npm/wake',
  ...platformDirectories,
]
const platformPackageNames = Object.keys(PLATFORM_CONTRACTS)
const componentPrefixes = ['workbench-shell', 'workbench-embedded', 'workbench-sidebar']

function run(command, args, options = {}) {
  const result = spawnSync(command, args, {
    cwd: options.cwd ?? root,
    env: options.env ?? process.env,
    encoding: 'utf8',
    shell: options.shell ?? false,
    stdio: options.capture ? 'pipe' : 'inherit',
  })
  if (result.error) throw result.error
  if (result.status !== 0) {
    const detail = [result.stdout, result.stderr].filter(Boolean).join('\n').trim()
    throw new Error(
      `${command} ${args.join(' ')} exited with ${result.status}${detail ? `\n${detail}` : ''}`,
    )
  }
  return result
}

function runNpm(args, options = {}) {
  return run(process.platform === 'win32' ? 'npm.cmd' : 'npm', args, {
    ...options,
    shell: process.platform === 'win32',
  })
}

function runCorepack(args, options = {}) {
  return run(process.platform === 'win32' ? 'corepack.cmd' : 'corepack', args, {
    ...options,
    shell: process.platform === 'win32',
  })
}

function nativeSuffix() {
  const contract = hostPlatform()
  if (contract) return contract.suffix
  throw new Error(`Unsupported PnP gate platform: ${process.platform}/${process.arch}`)
}

function escapeRegExp(value) {
  return value.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')
}

const fixtureManifest = JSON.parse(await readFile(join(fixture, 'package.json'), 'utf8'))
const corepackVersion = runCorepack(['--version'], { capture: true }).stdout.trim()
assert.equal(corepackVersion, '0.37.0', 'The PnP gate must run with Corepack 0.37.0')
assert.equal(fixtureManifest.packageManager, 'yarn@4.19.0')
assert.deepEqual(
  Object.keys(fixtureManifest.dependencies).sort(),
  [domPackageName, '@crab-dev/wake'],
  'The committed PnP fixture must declare only Wake and AOT DOM',
)

const nativePath = resolve(
  process.env.WAKE_NATIVE_PATH || join(root, 'npm/wake/dist', `wake.${nativeSuffix()}.node`),
)
assert.ok(
  existsSync(nativePath),
  `Build the native module first or set WAKE_NATIVE_PATH (missing ${nativePath})`,
)

const temporaryProject = await mkdtemp(join(tmpdir(), 'wake-components-pnp-'))
let completed = false
try {
  await cp(fixture, temporaryProject, { recursive: true })
  const packsDirectory = join(temporaryProject, '.wake-packs')
  await mkdir(packsDirectory, { recursive: true })

  const packed = new Map()
  for (const directory of packageDirectories) {
    const result = runNpm([
      'pack',
      resolve(root, directory),
      '--ignore-scripts',
      '--pack-destination',
      packsDirectory,
      '--json',
    ], { capture: true })
    const [metadata] = JSON.parse(result.stdout)
    assert.ok(metadata?.filename, `npm pack did not report an archive for ${directory}`)
    packed.set(metadata.name, metadata)
  }

  assert.deepEqual(
    [...packed.keys()].sort(),
    [cssPackageName, domPackageName, '@crab-dev/wake', ...platformPackageNames].sort(),
    'The PnP gate must pack CSS, AOT DOM, Wake, and all platform packages',
  )
  const cssPack = packed.get(cssPackageName)
  const domPack = packed.get(domPackageName)
  const mainPack = packed.get('@crab-dev/wake')
  assert.ok(
    ['dist/index.cjs', 'dist/index.mjs', 'dist/index.d.ts'].every((file) =>
      cssPack.files.some((entry) => entry.path === file),
    ),
    'The CSS tarball must include ESM, CommonJS, and declarations',
  )
  assert.equal(
    cssPack.files.some((file) => file.path.endsWith('.node')),
    false,
    'The CSS package must not contain a native module',
  )
  assert.ok(
    mainPack.files.some((file) => file.path === 'dist/internal/components-runtime.mjs'),
    'Wake tarball must include the Components runtime module',
  )
  assert.ok(
    mainPack.files.some((file) => file.path === 'types/internal/components-runtime.d.ts'),
    'Wake tarball must include the Components runtime declarations',
  )
  assert.equal(
    mainPack.files.some((file) => file.path.endsWith('.node')),
    false,
    'Wake main tarball must not contain a native module',
  )

  const internalRuntime = await readFile(
    resolve(root, 'npm/wake/dist/internal/components-runtime.mjs'),
    'utf8',
  )
  assert.doesNotMatch(
    internalRuntime,
    /["'][^"'\r\n]+\.css(?:\?[^"'\r\n]*)?["']/,
    'The Components runtime must not import CSS explicitly',
  )

  const projectManifestPath = join(temporaryProject, 'package.json')
  const projectManifest = JSON.parse(await readFile(projectManifestPath, 'utf8'))
  const localReference = (metadata) => `file:./.wake-packs/${basename(metadata.filename)}`
  projectManifest.dependencies['@crab-dev/wake'] = localReference(mainPack)
  projectManifest.dependencies[domPackageName] = localReference(domPack)
  projectManifest.resolutions = Object.fromEntries([
    [domPackageName, localReference(domPack)],
    ['@crab-dev/wake', localReference(mainPack)],
    [cssPackageName, localReference(cssPack)],
    ...platformPackageNames.map((name) => [name, localReference(packed.get(name))]),
  ])
  await writeFile(projectManifestPath, `${JSON.stringify(projectManifest, null, 2)}\n`)

  const environment = { ...process.env, WAKE_NATIVE_PATH: nativePath }
  const yarnVersion = runCorepack(['yarn', '--version'], {
    cwd: temporaryProject,
    env: environment,
    capture: true,
  }).stdout.trim()
  assert.equal(yarnVersion, '4.19.0', 'The PnP gate must run with Yarn 4.19.0')
  // This is a freshly materialized fixture whose local tarball checksums vary per build, so its
  // first install must create a temporary lockfile even when GitHub Actions defaults to immutable.
  runCorepack(['yarn', 'install', '--no-immutable'], {
    cwd: temporaryProject,
    env: environment,
  })
  assert.ok(existsSync(join(temporaryProject, '.pnp.cjs')), 'Yarn must use Plug\'n\'Play')
  runCorepack(['yarn', 'run', 'components:build'], {
    cwd: temporaryProject,
    env: environment,
  })

  const outputDirectory = join(temporaryProject, 'dist')
  const outputFiles = await readdir(outputDirectory)
  const manifest = JSON.parse(await readFile(join(outputDirectory, 'manifest.json'), 'utf8'))
  const entryFile = manifest.entry
  assert.match(
    entryFile,
    /^entry\.[0-9a-f]{8}\.js$/,
    'Components build must emit a content-hashed JavaScript entry',
  )
  assert.ok(outputFiles.includes(entryFile), 'Components build must emit its manifest entry')
  await assertComponentsRuntime(join(outputDirectory, entryFile))
  const cssFile = outputFiles.find((file) => /^styles\.[0-9a-f]{8}\.css$/.test(file))
  assert.ok(cssFile, 'Components build must emit a hashed CSS asset')
  const html = await readFile(join(outputDirectory, 'index.html'), 'utf8')
  assert.match(
    html,
    new RegExp(`src=["'][^"']*${escapeRegExp(entryFile)}["']`),
    'index.html must load the emitted JavaScript entry',
  )
  assert.match(
    html,
    new RegExp(`href=["'][^"']*${escapeRegExp(cssFile)}["']`),
    'index.html must link the emitted hashed CSS asset',
  )
  const css = await readFile(join(outputDirectory, cssFile), 'utf8')
  for (const prefix of componentPrefixes) {
    assert.match(css, new RegExp(escapeRegExp(prefix)), `Components CSS must include ${prefix}`)
  }

  runCorepack(['yarn', 'run', 'docs:build'], {
    cwd: temporaryProject,
    env: environment,
  })
  const aggregateDirectory = join(temporaryProject, 'aggregate-dist')
  const aggregateManifest = JSON.parse(
    await readFile(join(aggregateDirectory, 'manifest.json'), 'utf8'),
  )
  assert.deepEqual(
    aggregateManifest.workspaces,
    [{
      name: 'rc-pnp',
      basePath: '/components/rc-pnp/workbench/',
      manifest: 'components/rc-pnp/workbench/manifest.json',
    }],
    'The PnP gate must publish a deterministic aggregate workspace manifest',
  )
  const workspaceDirectory = join(aggregateDirectory, 'components/rc-pnp/workbench')
  const workspaceManifest = JSON.parse(
    await readFile(join(workspaceDirectory, 'manifest.json'), 'utf8'),
  )
  assert.ok(
    (await readdir(workspaceDirectory)).includes(workspaceManifest.entry),
    'The aggregate PnP workspace must emit its isolated entry chunk',
  )
  const workspaceEntryPath = join(workspaceDirectory, workspaceManifest.entry)
  await assertComponentsRuntime(workspaceEntryPath)
  const workspaceEntry = await readFile(workspaceEntryPath, 'utf8')
  assert.match(
    workspaceEntry,
    /(?:["']presentation["']|presentation)\s*:\s*["']embedded["']/,
    'The published aggregate workspace must retain embedded presentation mode',
  )

  completed = true
  console.log(JSON.stringify({
    corepack: corepackVersion,
    yarn: yarnVersion,
    packages: [...packed.values()].map((metadata) => metadata.filename).sort(),
    css: cssFile,
    cssBytes: Buffer.byteLength(css),
    componentPrefixes: componentPrefixes.length,
    aggregateWorkspaces: aggregateManifest.workspaces.length,
  }, null, 2))
} finally {
  if (process.env.WAKE_PNP_KEEP_TEMP === '1') {
    console.error(`PnP fixture retained at ${temporaryProject}`)
  } else {
    if (!completed) {
      console.error(
        `PnP fixture failed at ${temporaryProject}; set WAKE_PNP_KEEP_TEMP=1 to retain future failures`,
      )
    }
    await rm(temporaryProject, { recursive: true, force: true })
  }
}
