import { readdirSync, readFileSync } from 'node:fs'
import { withParser } from '../shared/typescript-ast.mjs'
import { join } from 'node:path'
import { pathToFileURL } from 'node:url'

// Benchmark data and prose legitimately mention React. Check executable
// imports and the element tags retained by bundled React runtimes instead.
export function hasReactRuntime(code) {
  if (!code.includes('react')) return false
  return withParser((ts, parse) => {
  const literal = node => ts.isStringLiteral(node) || ts.isNoSubstitutionTemplateLiteral(node)
  const isReact = node => node && literal(node) && /^react(?:-dom)?(?:\/|$)/.test(node.text)
  function visit(node) {
    if ((ts.isImportDeclaration(node) || ts.isExportDeclaration(node)) && isReact(node.moduleSpecifier)) return true
    if (ts.isCallExpression(node)) {
      const callee = node.expression
      const arg = node.arguments[0]
      if ((callee.kind === ts.SyntaxKind.ImportKeyword || ts.isIdentifier(callee) && callee.text === 'require')
          && isReact(arg)) return true
      if (ts.isPropertyAccessExpression(callee) && callee.name.text === 'for'
          && ts.isIdentifier(callee.expression) && callee.expression.text === 'Symbol'
          && arg && literal(arg) && /^react\.(?:transitional\.element|element|portal)$/.test(arg.text)) return true
    }
    return node.forEachChild(visit)
  }
  return parse('chunk.js', code, visit) === true
  })
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  const dir = process.argv[2]
  const scripts = readdirSync(dir, { recursive: true }).filter(file => /\.[cm]?js$/.test(file))
  if (!scripts.length) throw new Error('No Wake Docs JavaScript found')
  for (const file of scripts) {
    if (hasReactRuntime(readFileSync(join(dir, file), 'utf8'))) {
      throw new Error('Wake Docs must use AOT DOM. React runtime found in ' + file)
    }
  }
  console.log('Checked ' + scripts.length + ' Wake Docs scripts for React runtime dependencies.')
}
