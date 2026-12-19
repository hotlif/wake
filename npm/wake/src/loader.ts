'use strict'

import { existsSync } from 'node:fs'
import * as path from 'node:path'

const buildOnly = require(path.join(__dirname, '..', 'package.json')).name === '@crab-dev/wake-core'

const targets = {
  'win32-x64': '@crab-dev/wake-win32-x64-msvc',
  'linux-x64': '@crab-dev/wake-linux-x64-gnu',
  'linux-arm64': '@crab-dev/wake-linux-arm64-gnu',
  'darwin-x64': '@crab-dev/wake-darwin-x64',
  'darwin-arm64': '@crab-dev/wake-darwin-arm64',
}

function unsupported(message: string, cause?: unknown) {
  const error: Error & { code?: string } = new Error(message, cause ? { cause } : undefined)
  error.name = 'WakeError'
  error.code = 'WAKE_UNSUPPORTED_PLATFORM'
  return error
}

// Keep the exact require() identity and its own enumerable N-API exports.
// An override may point two distributions at the same cached addon.
const nativePaths = new WeakMap<object, string>()

function loadBinding(nativePath: string) {
  const native = require(nativePath)
  nativePaths.set(native, nativePath)
  return native
}

function testHostPath(native: object) {
  if (process.env.WAKE_TEST_HOST_PATH) return process.env.WAKE_TEST_HOST_PATH
  const nativePath = nativePaths.get(native)
  if (buildOnly || !nativePath) {
    const error = new Error('Testing requires @crab-dev/wake or a matching WAKE_TEST_HOST_PATH.')
    throw Object.assign(error, { name: 'WakeError', code: 'WAKE_TEST_HOST' })
  }
  return path.join(path.dirname(nativePath), 'test-host',
    process.platform === 'win32' ? 'wake-test-host.exe' : 'wake-test-host')
}

function platformPackage() {
  const key = `${process.platform}-${process.arch}`
  if (
    process.platform === 'linux' &&
    !(process.report?.getReport?.() as { header?: { glibcVersionRuntime?: string } }).header?.glibcVersionRuntime
  ) {
    throw unsupported(
      `Wake does not provide a native binary for ${process.platform}/${process.arch} with musl. ` +
      'Install on a glibc 2.28 or newer system.',
    )
  }
  const target = targets[key]
  const packageName = buildOnly ? target?.replace('/wake-', '/wake-core-') : target
  if (!packageName) {
    throw unsupported(
      `Wake does not provide a native binary for ${process.platform}/${process.arch}. ` +
      'Supported targets: Windows x64, Linux glibc x64/arm64, and macOS x64/arm64.',
    )
  }

  return packageName
}

// The workspace build stages executables outside the JS tarball. Installed
// packages resolve their own pinned platform dependency, never a PATH lookup.
function cliPaths() {
  const executable = process.platform === 'win32' ? 'wake.exe' : 'wake'
  const host = process.platform === 'win32' ? 'wake-test-host.exe' : 'wake-test-host'
  const local = path.join(__dirname, 'native-cli', executable)
  let cli: string
  let directory = __dirname
  if (process.env.WAKE_CLI_PATH) {
    cli = path.resolve(process.env.WAKE_CLI_PATH)
  } else if (existsSync(local)) {
    cli = local
  } else {
    const name = platformPackage()
    try {
      directory = path.dirname(require.resolve(name + '/package.json'))
    } catch (cause) {
      throw unsupported(`Missing ${name}. Reinstall Wake with optional dependencies enabled.`, cause)
    }
    cli = path.join(directory, 'bin', executable)
  }
  // Windows process creation can fail with ENOENT for deep PnP installations
  // even when the executable exists. Preserve the resolved absolute path.
  return {
    cli: path.toNamespacedPath(cli),
    host: buildOnly ? undefined : path.toNamespacedPath(path.join(directory, 'test-host', host)),
  }
}

function loadNative() {
  if (process.env.WAKE_NATIVE_PATH) {
    return loadBinding(path.resolve(process.env.WAKE_NATIVE_PATH))
  }
  const packageName = platformPackage()
  try {
    const nativePath = require.resolve(packageName)
    return loadBinding(nativePath)
  } catch (cause) {
    throw unsupported(
      `Unable to load ${packageName} for ${process.platform}/${process.arch}. ` +
      `Optional dependencies may have been omitted; ` +
      `reinstall ${buildOnly ? '@crab-dev/wake-core' : '@crab-dev/wake'} without --omit=optional and verify that your platform is supported.`,
      cause,
    )
  }
}

export { cliPaths, loadNative, testHostPath }
