import { execFileSync } from 'node:child_process'
import { createRequire } from 'node:module'
import { join } from 'node:path'
import { fileURLToPath } from 'node:url'

// Resolve the platform binary from its compiler issuer. Lint's private AST
// protocol and the diagnostic reference compiler deliberately differ.
export function nativeTypeScript(alias) {
  const pnp = createRequire(import.meta.url)('../../.pnp.cjs')
  const compiler = pnp.resolveToUnqualified(alias, fileURLToPath(import.meta.url))
  const platform = pnp.resolveToUnqualified(
    `@typescript/typescript-${process.platform}-${process.arch}`,
    join(compiler, 'package.json'),
  )
  return join(platform, 'lib', process.platform === 'win32' ? 'tsc.exe' : 'tsc')
}

export function checkerCompiler() {
  const binary = process.env.WAKE_MATRIX_TSC || nativeTypeScript('@typescript/native')
  const actual = execFileSync(binary, ['--version'], { encoding: 'utf8' }).trim()
  if (actual !== 'Version 7.1.2') throw new Error(`Expected TypeScript 7.1.2, got ${actual}`)
  return binary
}
