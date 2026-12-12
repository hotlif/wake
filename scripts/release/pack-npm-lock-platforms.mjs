import { execFileSync } from 'node:child_process'
import { existsSync, mkdirSync, readFileSync } from 'node:fs'
import { resolve } from 'node:path'
import { PLATFORM_CONTRACTS, platformSuffixes } from '../shared/native-platforms.mjs'

const repositoryRoot = resolve(import.meta.dirname, '../..')
const npmCommand = process.platform === 'win32' ? 'npm.cmd' : 'npm'

function option(name) {
  const index = process.argv.indexOf(`--${name}`)
  if (index === -1 || !process.argv[index + 1] || process.argv[index + 1].startsWith('--')) {
    throw new Error(`--${name} requires a value`)
  }
  return process.argv[index + 1]
}

const artifacts = resolve(option('artifacts'))
const excluded = option('exclude')
if (!platformSuffixes.includes(excluded)) {
  throw new Error(`Unknown host platform ${excluded}`)
}
mkdirSync(artifacts, { recursive: true })

for (const { suffix: platform, directory } of Object.values(PLATFORM_CONTRACTS)) {
  if (platform === excluded) continue
  const packageDirectory = resolve(repositoryRoot, directory)
  const manifest = JSON.parse(readFileSync(resolve(packageDirectory, 'package.json'), 'utf8'))
  const archive = resolve(artifacts, `crab-dev-wake-${platform}-${manifest.version}.tgz`)
  if (existsSync(archive)) throw new Error(`Refusing to overwrite npm archive ${archive}`)
  execFileSync(
    npmCommand,
    ['pack', packageDirectory, '--ignore-scripts', '--pack-destination', artifacts],
    {
      cwd: repositoryRoot,
      stdio: 'inherit',
      shell: process.platform === 'win32',
    },
  )
  if (!existsSync(archive)) throw new Error(`npm pack did not create ${archive}`)
}
