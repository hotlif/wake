import { execFileSync } from 'node:child_process'
import { resolve } from 'node:path'

// Each test root owns its discovery scope and wake.config.toml.
const cwd = resolve(import.meta.dirname, '../..')
for (const [root, ...files] of [
  ['npm/wake/test', 'docs-ui.test.mjs'],
  ['npm/wake/test', 'docs-controls.test.mjs', '--environment', 'browser'],
  ['crates/wake_docs/runtime', 'dev-loader.test.mjs', 'state.test.mjs'],
  ['crates/wake_docs/runtime/tests'],
  ['docs/site', 'Counter.test.tsx', 'Benchmark.test.tsx', 'Navigation.test.tsx', '--environment', 'browser'],
]) {
  if (process.env.CHROME_BIN) {
    files.push('--browser-path', process.env.CHROME_BIN)
  }
  execFileSync(process.execPath, ['npm/wake/dist/bin/wake.mjs', 'test', '--root', root, ...files, '--serial'], {
    cwd, stdio: 'inherit',
  })
}
