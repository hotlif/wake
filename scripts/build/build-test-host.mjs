import { execFileSync } from 'node:child_process'
import { resolve } from 'node:path'
import { pathToFileURL } from 'node:url'
import { parseArgs } from 'node:util'
import { PLATFORM_CONTRACTS, windowsHostTarget } from '../shared/native-platforms.mjs'

const root = resolve(import.meta.dirname, '../..')

export function assertStaticCrt(dependents) {
  // Match DLL names only. The rest of dumpbin's output is localized.
  const imports = dependents.split(/\r?\n/).map(line => line.trim()).filter(line => /^\S+\.dll$/i.test(line))
  if (!imports.length) throw new Error('No DLL imports found in dumpbin /dependents output')
  const runtime = imports.filter(name => /^(?:vcruntime|msvc[pr]|concrt|ucrtbase|api-ms-win-crt-)/i.test(name))
  if (runtime.length) throw new Error('Unexpected dynamic CRT imports in wake-test-host.exe: ' + runtime.join(', '))
}

export function verifyWindowsHost(host) {
  const dumpbin = process.env.VCToolsInstallDir
    ? resolve(process.env.VCToolsInstallDir, 'bin/Hostx64/x64/dumpbin.exe')
    : execFileSync(resolve(process.env['ProgramFiles(x86)'], 'Microsoft Visual Studio/Installer/vswhere.exe'), [
        '-utf8', '-latest', '-prerelease', '-products', '*', '-requires', 'Microsoft.VisualStudio.Component.VC.Tools.x86.x64',
        '-find', 'VC/Tools/MSVC/**/bin/Hostx64/x64/dumpbin.exe',
      ], { encoding: 'utf8' }).trim().split(/\r?\n/)[0]
  if (!dumpbin) throw new Error('Visual Studio MSVC x64 dumpbin.exe is required to verify the test host')
  assertStaticCrt(execFileSync(dumpbin, ['/nologo', '/dependents', host], { encoding: 'utf8' }))
}

// The pinned MSVC V8 archive uses /MT. Apply the same CRT to the entire target
// graph, never to host build scripts, the npm engine or a caller's environment.
export function testHostBuild(target, env = process.env) {
  if (!Object.values(PLATFORM_CONTRACTS).some(contract => contract.target === target)) {
    throw new Error('Expected --target <published Rust target>')
  }
  const windows = target === windowsHostTarget
  const args = [
    'build', '-p', 'wake_test_host', ...(windows ? ['--profile', 'test-host'] : ['--release']),
    '--target', target, '--locked', '--offline',
  ]
  if (!windows) return { args, env }

  // Cargo chooses one flags source, with encoded flags taking precedence.
  const field = env.CARGO_ENCODED_RUSTFLAGS !== undefined ? 'CARGO_ENCODED_RUSTFLAGS'
    : env.RUSTFLAGS !== undefined ? 'RUSTFLAGS' : 'CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_RUSTFLAGS'
  const separator = field === 'CARGO_ENCODED_RUSTFLAGS' ? '\x1f' : ' '
  const flags = [env[field] ?? env.CARGO_BUILD_RUSTFLAGS, '-Ctarget-feature=+crt-static', '-Dlinker-messages'].filter(Boolean)
  return { args, env: { ...env, [field]: flags.join(separator) } }
}

if (process.argv[1] && import.meta.url === pathToFileURL(resolve(process.argv[1])).href) {
  const { values } = parseArgs({ options: { target: { type: 'string' } } })
  const { args, env } = testHostBuild(values.target)
  execFileSync('cargo', args, { cwd: root, stdio: 'inherit', env })
  if (values.target === windowsHostTarget) {
    verifyWindowsHost(resolve(root, env.CARGO_TARGET_DIR ?? 'target', values.target, 'test-host/wake-test-host.exe'))
  }
}
