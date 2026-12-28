import { execFileSync } from 'node:child_process'
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { dirname, resolve } from 'node:path'
import { createRequire } from 'node:module'
import { fileURLToPath } from 'node:url'
import { checkerCompiler } from '../shared/native-typescript.mjs'

const repoRoot = resolve(dirname(fileURLToPath(import.meta.url)), '../..')
const require = createRequire(import.meta.url)
const pnpapi = require('pnpapi')
const compiler = checkerCompiler()
const project = resolve(repoRoot, 'fixtures/typescript-7/tsconfig.json')

function pnpPackageRoot(name) {
  return dirname(pnpapi.resolveToUnqualified(`${name}/package.json`, fileURLToPath(import.meta.url)))
}

const temporary = mkdtempSync(resolve(tmpdir(), 'wake-typescript-7-'))
try {
  const config = JSON.parse(readFileSync(project, 'utf8'))
  config.compilerOptions.paths = {
    '@crab-dev/aot-dom': [resolve(pnpPackageRoot('@crab-dev/aot-dom'), 'types/index.d.ts')],
    '@crab-dev/aot-dom/*': [resolve(pnpPackageRoot('@crab-dev/aot-dom'), 'types/*')],
  }
  config.include = [resolve(repoRoot, 'fixtures/typescript-7/src')]
  const pnpProject = resolve(temporary, 'tsconfig.json')
  writeFileSync(pnpProject, `${JSON.stringify(config, null, 2)}\n`)
  execFileSync(compiler, ['--project', pnpProject, '--pretty', 'false'], {
    stdio: 'inherit',
    cwd: repoRoot,
  })
} finally {
  rmSync(temporary, { recursive: true, force: true })
}
console.log('TypeScript 7.1.2 compatibility fixture passed.')
