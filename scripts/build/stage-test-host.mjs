import {
  chmodSync,
  copyFileSync,
  mkdirSync,
  readFileSync,
  statSync,
  writeFileSync,
} from 'node:fs'
import { basename, dirname, resolve } from 'node:path'

import { PLATFORM_CONTRACTS, assertLauncherSize, hostPlatform, nativeProfile, windowsHostTarget } from '../shared/native-platforms.mjs'
import {
  NATIVE_MANIFEST_FILE,
  NATIVE_SBOM_FILE,
  THIRD_PARTY_LICENSE_FILE,
  artifactRecord,
  createNativeManifest,
  createNativeSbom,
  createThirdPartyLicenses,
  platformContract,
  readEngineProvenance,
  reproducibleTimestamp,
  verifyRustyV8Archive,
} from '../shared/native-package-contract.mjs'

const root = resolve(import.meta.dirname, '../..')

function parseArguments(values) {
  const supported = new Set([
    'binding',
    'host',
    'launcher',
    'package-dir',
    'profile',
    'suffix',
    'target',
    'v8-archive',
  ])
  const parsed = new Map()
  for (let index = 0; index < values.length; index += 1) {
    const argument = values[index]
    if (!argument.startsWith('--')) {
      throw new Error(`Unexpected positional argument ${argument}`)
    }
    const [rawName, inlineValue] = argument.slice(2).split('=', 2)
    if (!supported.has(rawName)) {
      throw new Error(`Unknown option --${rawName}`)
    }
    const value = inlineValue ?? values[++index]
    if (!value || value.startsWith('--')) {
      throw new Error(`--${rawName} requires a value`)
    }
    if (parsed.has(rawName)) {
      throw new Error(`--${rawName} may only be provided once`)
    }
    parsed.set(rawName, value)
  }
  return parsed
}

function currentContract() {
  const suffix = `${process.platform}-${process.arch}`
  const contract = hostPlatform()
  if (!contract) {
    throw new Error(`Wake does not publish a native package for ${suffix}`)
  }
  return contract
}

function copyArtifact(source, destination, executable) {
  mkdirSync(dirname(destination), { recursive: true })
  if (resolve(source) !== resolve(destination)) copyFileSync(source, destination)
  if (executable && process.platform !== 'win32') chmodSync(destination, 0o755)
}

const argumentsMap = parseArguments(process.argv.slice(2))
const packageDirectory = resolve(
  root,
  argumentsMap.get('package-dir') ?? 'npm/wake',
)
const packageManifest = JSON.parse(
  readFileSync(resolve(packageDirectory, 'package.json'), 'utf8'),
)
const isPlatformPackage = Object.hasOwn(
  PLATFORM_CONTRACTS,
  packageManifest.name,
)
const contract = isPlatformPackage
  ? platformContract(packageManifest.name)
  : currentContract()
const target = argumentsMap.get('target') ?? contract.target
const suffix = argumentsMap.get('suffix') ?? contract.suffix
if (target !== contract.target) {
  throw new Error(
    `${packageManifest.name} requires target ${contract.target}; received ${target}`,
  )
}
if (suffix !== contract.suffix) {
  throw new Error(
    `${packageManifest.name} requires suffix ${contract.suffix}; received ${suffix}`,
  )
}

if (isPlatformPackage) {
  const rustyV8Archive = argumentsMap.get('v8-archive')
    ?? process.env.RUSTY_V8_ARCHIVE
  if (!rustyV8Archive) {
    throw new Error(
      'Platform staging requires a checksum-verified Rusty V8 archive via --v8-archive or RUSTY_V8_ARCHIVE',
    )
  }
  verifyRustyV8Archive(resolve(root, rustyV8Archive), contract)
}

const profile = nativeProfile(argumentsMap.get('profile'))
const targetDir = resolve(root, process.env.CARGO_TARGET_DIR ?? 'target')
const output = resolve(targetDir, argumentsMap.has('target') ? target : '', profile)
// The MSVC host always has an explicit target, even in local native:build.
const hostOutput = target === windowsHostTarget ? resolve(targetDir, target, 'test-host') : output
const hostSource = resolve(root, argumentsMap.get('host') ?? resolve(hostOutput, basename(contract.hostPath)))
const cliName = basename(contract.cliPath)
const launcherName = cliName.endsWith('.exe') ? 'wake-launcher.exe' : 'wake-launcher'
const cliSource = resolve(root, argumentsMap.get('launcher') ?? resolve(output, launcherName))
assertLauncherSize(statSync(cliSource).size)
const bindingRelativePath = `wake.${suffix}.node`
const engineDirectory = resolve(packageDirectory, isPlatformPackage ? '.' : 'dist')
const bindingDestination = resolve(engineDirectory, bindingRelativePath)
const bindingSource = resolve(root, argumentsMap.get('binding') ?? (
  isPlatformPackage ? `npm/wake/dist/${bindingRelativePath}` : bindingDestination
))
if (!statSync(bindingSource).isFile()) throw new Error(`Missing shared engine at ${bindingSource}`)
const hostDestination = resolve(engineDirectory, contract.hostPath)
const cliDestination = resolve(engineDirectory, isPlatformPackage ? contract.cliPath : `native-cli/${cliName}`)

copyArtifact(bindingSource, bindingDestination, false)
copyArtifact(hostSource, hostDestination, true)
copyArtifact(cliSource, cliDestination, true)

if (isPlatformPackage) {
  const engine = readEngineProvenance(root, contract)
  const artifacts = [
    artifactRecord('node-binding', bindingRelativePath, bindingDestination),
    artifactRecord('cli', contract.cliPath, cliDestination),
    artifactRecord('test-host', contract.hostPath, hostDestination),
  ]
  const nativeManifest = createNativeManifest({
    packageManifest,
    contract,
    artifacts,
    engine,
  })
  const sbom = createNativeSbom(nativeManifest, reproducibleTimestamp())
  writeFileSync(
    resolve(packageDirectory, NATIVE_MANIFEST_FILE),
    `${JSON.stringify(nativeManifest, null, 2)}\n`,
  )
  writeFileSync(
    resolve(packageDirectory, NATIVE_SBOM_FILE),
    `${JSON.stringify(sbom, null, 2)}\n`,
  )
  writeFileSync(
    resolve(packageDirectory, THIRD_PARTY_LICENSE_FILE),
    createThirdPartyLicenses(root, engine),
  )
  console.log(
    `Staged ${packageManifest.name} ${nativeManifest.build.id} at ${packageDirectory}`,
  )
} else {
  console.log(`Staged Wake launcher at ${cliDestination}, engine at ${bindingDestination} and test host at ${hostDestination}`)
}
