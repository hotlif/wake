import { createRequire } from 'node:module'
import { readdirSync } from 'node:fs'
import { fileURLToPath } from 'node:url'
const ts = createRequire(new URL('../../../package.json', import.meta.url))('typescript')
const sources = readdirSync(new URL('.', import.meta.url)).filter(name => name.endsWith('.tsx'))
  .map(name => fileURLToPath(new URL(name, import.meta.url)))
const program = ts.createProgram(sources, {
  strict: true, target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.NodeNext,
  jsx: ts.JsxEmit.Preserve, jsxImportSource: '@crab-dev/aot-dom', types: [], noEmit: true,
})
const errors = ts.getPreEmitDiagnostics(program)
if (errors.length) {
  console.error(ts.formatDiagnostics(errors, ts.createCompilerHost(program.getCompilerOptions())))
  process.exitCode = 1
}
