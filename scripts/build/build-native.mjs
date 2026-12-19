import { execFileSync } from 'node:child_process'
import { lstat, open } from 'node:fs/promises'
import { createRequire } from 'node:module'
import { dirname, resolve } from 'node:path'
import { pathToFileURL } from 'node:url'
import { parseArgs } from 'node:util'
import { PLATFORM_CONTRACTS, hostPlatform, nativeProfile, windowsHostTarget } from '../shared/native-platforms.mjs'

const root = resolve(import.meta.dirname, '../..')
const require = createRequire(import.meta.url)

// NAPI compares these identities when publishing and retiring its filesystem locks.
export function checkFileIdentity(path, handle) {
  if (path.dev !== handle.dev || path.ino !== handle.ino) {
    throw new Error(
      'Node ' + process.version + ' reports inconsistent file identity for a path and its open handle. ' +
      'NAPI cannot safely update its build locks. Retry the build with Node 24.',
    )
  }
}

export function buildNative(args, run, platform = hostPlatform()) {
  const { values } = parseArgs({
    args,
    options: {
      ci: { type: 'boolean' }, 'addon-only': { type: 'boolean' },
      target: { type: 'string' }, profile: { type: 'string' },
    },
  })
  const { ci, 'addon-only': addonOnly } = values
  const profile = nativeProfile(values.profile)
  const profileArgs = profile === 'release' ? ['--release'] : ['--profile', profile]
  if (ci && (addonOnly || values.target !== undefined)) {
    throw new Error('--ci builds all binaries for the current host')
  }
  const target = ci ? platform?.target : values.target
  if (ci && !target) throw new Error('Unsupported CI host')
  if (!ci && (addonOnly || target !== undefined)) {
    if (!addonOnly || !Object.values(PLATFORM_CONTRACTS).some(p => p.target === target)) {
      throw new Error('Expected --addon-only --target <published Rust target>, --ci or no arguments')
    }
  }

  // Use the CLI from the root PnP workspace. Only its process needs the file sync shim.
  const manifest = require.resolve('@napi-rs/cli/package.json')
  const napi = resolve(dirname(manifest), require(manifest).bin.napi)
  const locked = ['--locked', '--offline']
  const separateHost = platform?.target === windowsHostTarget
  const hostArgs = separateHost ? [] : ['-p', 'wake_test_host']
  if (!addonOnly && separateHost) {
    run(process.execPath, ['scripts/build/build-test-host.mjs', '--target', platform.target])
  }
  if (!target) {
    run('cargo', ['build', ...hostArgs, '-p', 'wake_launcher', ...profileArgs, ...locked])
  }
  run(process.execPath, [
    '--import', './scripts/build/napi-pnp.mjs', napi, 'build', '--platform', ...profileArgs, '--strip',
    '--cwd', 'crates/wake_node', '--output-dir', '../../npm/wake/dist',
    '--package-json-path', '../../npm/wake/package.json', '--no-js', '--dts', 'native.d.ts',
    ...(target ? ['--target', target] : []),
    '--',
    // The published distribution already optimizes the entire engine with fat LTO.
    ...(profile === 'release' ? ['--config', resolve(root, 'scripts/build/npm-shell.toml')] : []),
    ...(ci ? ['-p', 'wake_node', '-p', 'wake_launcher', ...hostArgs] : []), ...locked,
  ])
  if (!addonOnly) {
    run(process.execPath, [
      'scripts/build/stage-test-host.mjs', ...(ci ? ['--target', target] : []),
      ...(profile === 'release' ? [] : profileArgs),
    ])
  }
}

if (process.argv[1] && import.meta.url === pathToFileURL(resolve(process.argv[1])).href) {
  if (process.platform === 'win32') {
    const file = resolve(root, 'npm/wake/package.json')
    const handle = await open(file, 'r')
    try {
      checkFileIdentity(await lstat(file, { bigint: true }), await handle.stat({ bigint: true }))
    } finally {
      await handle.close()
    }
  }
  buildNative(process.argv.slice(2), (file, args) => execFileSync(file, args, { cwd: root, stdio: 'inherit' }))
}
