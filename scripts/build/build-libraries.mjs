import { stageCore } from './stage-core.mjs'
import { execFileSync } from 'node:child_process'
import { copyFileSync, cpSync, existsSync, mkdtempSync, readFileSync, readdirSync, rmSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join, resolve } from 'node:path'

const root = resolve(import.meta.dirname, '../..')
const packages = ['css', 'aot-dom', 'dependencies', 'wake']
if (existsSync(join(root, 'npm/federation/package.json'))) packages.push('federation')
const embedded = join(root, 'crates/wake_app/assets/federation-runtime.mjs')
const args = process.argv.slice(2)
const check = args.includes('--check')
const requested = args.filter(arg => arg !== '--check')
if (requested.some(name => !packages.includes(name))) throw new Error('Unknown npm library')

// Bootstrap from Rust. The npm CLI and its addon may both be missing or out of date.
const run = (command, args) => execFileSync(command, args, { cwd: root, stdio: 'inherit' })
if (!process.env.WAKE_CLI) run('cargo', ['build', '--locked', '-p', 'wake_cli'])
const binary = process.env.WAKE_CLI
  ? resolve(process.env.WAKE_CLI)
  : resolve(root, process.env.CARGO_TARGET_DIR || 'target', 'debug', process.platform === 'win32' ? 'wake.exe' : 'wake')

function verify(directory, output) {
  const read = file => readFileSync(file, 'utf8').replaceAll('\r\n', '\n')
  const generated = dir => readdirSync(join(dir, 'dist'), { recursive: true })
    .filter(file => file !== 'native.d.ts' && /\.(?:[mc]js|d\.ts)$/.test(file))
  const targets = new Set(generated(output))
  for (const file of generated(directory)) {
    if (!targets.has(file)) {
      throw new Error(`Orphaned package module: ${join(directory, 'dist', file)}`)
    }
  }
  for (const file of targets) {
    const target = join(directory, 'dist', file)
    if (read(join(output, 'dist', file)) !== read(target)) {
      throw new Error(`Outdated ${target}. Run yarn npm:build.`)
    }
  }
}

for (const name of requested.length ? requested : packages) {
  const directory = join(root, 'npm', name)
  const runtime = join(directory, 'dist', 'federation.mjs')
  if (!check) {
    run(binary, ['library', 'build', directory, '--modules'])
    if (name === 'wake') {
      stageCore()
      if (!existsSync(embedded) || !readFileSync(runtime).equals(readFileSync(embedded))) {
        copyFileSync(runtime, embedded)
      }
    }
    continue
  }
  const staging = mkdtempSync(join(tmpdir(), 'wake-library-check-'))
  try {
    cpSync(join(directory, 'src'), join(staging, 'src'), { recursive: true })
    copyFileSync(join(directory, 'wake.library.json'), join(staging, 'wake.library.json'))
    run(binary, ['library', 'build', staging, '--modules'])
    verify(directory, staging)
    if (name === 'wake' && !readFileSync(runtime).equals(readFileSync(embedded))) {
      throw new Error('Embedded Federation runtime is outdated. Run yarn npm:build.')
    }
  } finally {
    rmSync(staging, { recursive: true, force: true })
  }
}
