import { createRequire } from 'node:module'
import { readdirSync } from 'node:fs'
import { fileURLToPath } from 'node:url'
const ts = createRequire(new URL('../../../package.json', import.meta.url))('typescript')
const sources = readdirSync(new URL('.', import.meta.url)).filter(name => name.endsWith('.tsx'))
  .map(name => fileURLToPath(new URL(name, import.meta.url)))
const options = {
  strict: true, target: ts.ScriptTarget.ES2022,
  jsx: ts.JsxEmit.Preserve, jsxImportSource: '@crab-dev/aot-dom', types: [], noEmit: true,
}

function check(files, compilerOptions) {
  const program = ts.createProgram(files, compilerOptions)
  const errors = ts.getPreEmitDiagnostics(program)
  if (errors.length) {
    console.error(ts.formatDiagnostics(errors, ts.createCompilerHost(compilerOptions)))
    process.exitCode = 1
  }
}

check(sources, { ...options, module: ts.ModuleKind.NodeNext })

// The browser fixture imports extensionless TS modules and sits outside the npm workspace.
const resolve = path => fileURLToPath(new URL(path, import.meta.url))
const fixtures = resolve('../../../crates/wake_test/tests/aot_dom_conformance/')
check([fixtures + 'semantics.test.tsx', fixtures + 'host.test.tsx', resolve('../bench/orders/app.tsx')], {
  ...options, module: ts.ModuleKind.ESNext, moduleResolution: ts.ModuleResolutionKind.Bundler,
  paths: {
    '@crab-dev/aot-dom': [resolve('../types/index.d.ts')],
    '@crab-dev/aot-dom/*': [resolve('../types/*.d.ts')],
    '@crab-dev/wake/test': [resolve('../../wake/types/test.d.ts')],
    '@crab-dev/wake/test/dom': [resolve('../../wake/types/test-dom.d.ts')],
  },
})
