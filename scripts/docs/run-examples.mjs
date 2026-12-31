// Keep the published consumer separate from the monorepo, including Yarn's PnP hooks.
import { spawnSync } from 'node:child_process'
import { cpSync, mkdtempSync, rmSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { delimiter, join } from 'node:path'

const work = mkdtempSync(join(tmpdir(), 'wake-docs-'))
const env = { ...process.env }
// Yarn's script bin shims can point into .zip archives that require the removed PnP hook.
if (env.BERRY_BIN_FOLDER) {
  env.PATH = env.PATH.split(delimiter).filter(dir => dir !== env.BERRY_BIN_FOLDER).join(delimiter)
  delete env.BERRY_BIN_FOLDER
  delete env.npm_execpath
}
for (const key of ['NODE_OPTIONS', 'NODE_PATH', 'WAKE_CLI_PATH', 'WAKE_TEST_HOST_PATH']) delete env[key]
function run(program, args) {
  const result = spawnSync(program, args, { stdio: 'inherit', env })
  if (result.error) throw result.error
  if (result.status !== 0) throw new Error(program + ' failed: ' + (result.signal ?? result.status))
}

try {
  cpSync(new URL('./examples/', import.meta.url), work, { recursive: true })
  run('npm', ['ci', '--loglevel=error', '--prefix', work, '--ignore-scripts', '--no-fund', '--no-audit'])
  const args = process.argv.slice(2)
  const script = args[0] === '--measure' ? 'measure.mjs' : 'check.mjs'
  if (script === 'check.mjs') run(process.execPath, ['--test', join(work, 'guards.test.mjs')])
  run(process.execPath, [join(work, script), ...args])
} finally {
  rmSync(work, { recursive: true, force: true })
}
