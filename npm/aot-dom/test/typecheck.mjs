import { createRequire } from 'node:module'
import { readdirSync } from 'node:fs'
import { fileURLToPath } from 'node:url'
import { checkProject } from '../../../scripts/shared/typecheck.mjs'
const { ModuleKind, ModuleResolutionKind, JsxEmit } = createRequire(new URL('../../../package.json', import.meta.url))('typescript/sync')
const { ScriptTarget } = createRequire(new URL('../../../package.json', import.meta.url))('typescript/ast')
const sources = readdirSync(new URL('.', import.meta.url)).filter(name => name.endsWith('.tsx'))
  .map(name => fileURLToPath(new URL(name, import.meta.url)))
const options = {
  strict: true, target: ScriptTarget.ES2022,
  jsx: JsxEmit.Preserve, jsxImportSource: '@crab-dev/aot-dom', types: [], noEmit: true,
}

function check(fileNames, options) {
  checkProject({fileNames, options})
}

check(sources, { ...options, module: ModuleKind.NodeNext })

// The browser fixture imports extensionless TS modules and sits outside the npm workspace.
const resolve = path => fileURLToPath(new URL(path, import.meta.url))
const fixtures = resolve('../../../crates/wake_test/tests/aot_dom_conformance/')
check([fixtures + 'semantics.test.tsx', fixtures + 'host.test.tsx', resolve('../bench/orders/app.tsx')], {
  ...options, module: ModuleKind.ESNext, moduleResolution: ModuleResolutionKind.Bundler,
  paths: {
    '@crab-dev/aot-dom': [resolve('../types/index.d.ts')],
    '@crab-dev/aot-dom/*': [resolve('../types/*.d.ts')],
    '@crab-dev/wake/test': [resolve('../../wake/types/test.d.ts')],
    '@crab-dev/wake/test/browser': [resolve('../../wake/types/test-browser.d.ts')],
  },
})
