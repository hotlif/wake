// Reuse the exact JavaScript and native build shipped in the full distribution.
// Explicit allowlists prevent a previous test-host or WASM build entering core.
import { createHash } from 'node:crypto'
import { chmodSync, copyFileSync, mkdirSync, readFileSync, writeFileSync } from 'node:fs'
import { dirname, join, resolve } from 'node:path'
import { pathToFileURL } from 'node:url'
import { PLATFORM_CONTRACTS } from '../shared/native-platforms.mjs'

const root = resolve(import.meta.dirname, '../..')
const read = file => JSON.parse(readFileSync(file, 'utf8'))
const write = (file, value) => writeFileSync(file, JSON.stringify(value, null, 2) + '\n')
export const coreModules = [
  'bin/wake.mjs',
  'index.cjs', 'index.mjs', 'experimental.cjs', 'experimental.mjs',
  'loader.cjs', 'errors.cjs', 'test-context-internal.cjs',
]

export function stageCore() {
  const source = join(root, 'npm/wake')
  const dest = join(root, 'npm/wake-core/dist')
  mkdirSync(join(dest, 'bin'), { recursive: true })
  for (const file of coreModules) copyFileSync(join(source, 'dist', file), join(dest, file))
  const types = readFileSync(join(source, 'types/index.d.ts'), 'utf8')
  const reference = "from '@crab-dev/wake/federation'"
  if (!types.includes(reference)) throw new Error('Missing Wake federation type import')
  writeFileSync(join(dest, 'index.d.ts'), types.replace(reference, "from './federation.js'"))
  copyFileSync(join(source, 'types/federation.d.ts'), join(dest, 'federation.d.ts'))
}

export function addonMetadata(contract, pkg, addon, cli) {
  const binaries = [
    { id: 'SPDXRef-Addon', file: 'wake.' + contract.suffix + '.node', bytes: addon },
    { id: 'SPDXRef-CLI', file: contract.cliPath, bytes: cli },
  ]
  const records = binaries.map(({ file, bytes }) => ({
    file, bytes: bytes.length, sha256: createHash('sha256').update(bytes).digest('hex'),
  }))
  const manifest = {
    schemaVersion: 1, name: pkg.name, version: pkg.version, target: contract.target,
    addon: records[0], cli: records[1],
  }
  const hash = createHash('sha256').update(JSON.stringify(manifest)).digest('hex')
  const sbom = {
    spdxVersion: 'SPDX-2.3', dataLicense: 'CC0-1.0', SPDXID: 'SPDXRef-DOCUMENT',
    name: pkg.name + '@' + pkg.version,
    documentNamespace: 'https://github.com/hotlif/wake/spdx/' + pkg.version + '/' + hash,
    creationInfo: { creators: ['Tool: wake-core-pack'], created: new Date(Number(process.env.SOURCE_DATE_EPOCH ?? 0) * 1000).toISOString().replace('.000Z', 'Z') },
    documentDescribes: binaries.map(binary => binary.id),
    files: binaries.map(({ file, id, bytes }, index) => ({
      fileName: './' + file, SPDXID: id, fileTypes: ['BINARY'],
      checksums: [
        { algorithm: 'SHA1', checksumValue: createHash('sha1').update(bytes).digest('hex') },
        { algorithm: 'SHA256', checksumValue: records[index].sha256 },
      ],
      licenseConcluded: 'NOASSERTION', copyrightText: 'NOASSERTION',
    })),
  }
  return { manifest, sbom }
}

export function stageAddon(suffix, workspace = root) {
  const contract = PLATFORM_CONTRACTS['@crab-dev/wake-' + suffix]
  if (!contract) throw new Error('Unknown native target ' + suffix)
  const file = 'wake.' + suffix + '.node'
  const from = join(workspace, contract.directory, file)
  const destination = join(workspace, 'npm/wake-core-' + suffix, file)
  const pkg = read(join(dirname(destination), 'package.json'))
  const cli = join(workspace, contract.directory, contract.cliPath)
  const cliDestination = join(dirname(destination), contract.cliPath)
  const { manifest, sbom } = addonMetadata(contract, pkg, readFileSync(from), readFileSync(cli))
  copyFileSync(from, destination)
  mkdirSync(dirname(cliDestination), { recursive: true })
  copyFileSync(cli, cliDestination)
  if (!contract.cliPath.endsWith('.exe')) chmodSync(cliDestination, 0o755)
  write(join(dirname(destination), 'native-manifest.json'), manifest)
  write(join(dirname(destination), 'sbom.spdx.json'), sbom)
}

if (process.argv[1] && import.meta.url === pathToFileURL(resolve(process.argv[1])).href) {
  if (process.argv[2]) stageAddon(process.argv[2])
  else stageCore()
}
