import { execFileSync } from 'node:child_process'
import { resolve } from 'node:path'

// Each test root owns its discovery scope and wake.config.toml.
const cwd = resolve(import.meta.dirname, '../..')
for (const [root, ...files] of [
  ['npm/wake/test', 'docs-ui.test.mjs', 'docs-controls.test.mjs'],
  ['crates/wake_docs/runtime', 'state.test.mjs'],
  ['crates/wake_docs/runtime/tests'],
  ['docs/site', 'Counter.test.tsx', 'Benchmark.test.tsx', 'Navigation.test.tsx', '--environment', 'dom'],
]) {
  execFileSync(process.execPath, ['npm/wake/test/run.mjs', '--root', root, ...files, '--serial'], {
    cwd, stdio: 'inherit',
  })
}
