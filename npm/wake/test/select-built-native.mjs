import { accessSync, existsSync } from 'node:fs'
import { fileURLToPath } from 'node:url'

const suffixes = Object.freeze({
  'win32-x64': 'win32-x64-msvc',
  'linux-x64': 'linux-x64-gnu',
  'linux-arm64': 'linux-arm64-gnu',
  'darwin-x64': 'darwin-x64',
  'darwin-arm64': 'darwin-arm64',
})

const suffix = suffixes[`${process.platform}-${process.arch}`]
if (!suffix) {
  throw new Error(
    `Wake's native addon gate does not support ${process.platform}/${process.arch}`,
  )
}

const nativePath = fileURLToPath(new URL(`../dist/wake.${suffix}.node`, import.meta.url))
accessSync(nativePath)

// The workspace optional platform package can contain a previously staged release artifact.
// Addon conformance must exercise the binding produced by the immediately preceding native:build.
process.env.WAKE_NATIVE_PATH = nativePath

// The test host otherwise looks under the workspace's cwd when spawning the Rust CLI.
const cli = process.platform === 'win32' ? 'wake.exe' : 'wake'
const release = fileURLToPath(new URL('../../../target/release/' + cli, import.meta.url))
if (existsSync(release)) process.env.WAKE_CLI_PATH ??= release
