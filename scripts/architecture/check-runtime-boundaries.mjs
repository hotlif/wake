import { readFileSync, readdirSync } from 'node:fs'
import { join, resolve, relative, isAbsolute, dirname } from 'node:path'
import { createRequire } from 'node:module'
import assert from 'node:assert/strict'

const root = resolve(import.meta.dirname, '../..')
const ts = createRequire(join(root, 'package.json'))('typescript')
const read = file => readFileSync(file, 'utf8')
for (const name of ['dependencies', 'federation']) {
  const dir = join(root, 'npm', name)
  const pkg = JSON.parse(read(join(dir, 'package.json')))
  const allowed = name === 'federation' ? ['@crab-dev/dependencies'] : []
  assert.deepEqual(Object.keys({ ...pkg.dependencies, ...pkg.optionalDependencies, ...pkg.peerDependencies }), allowed)
  const entries = new Set([pkg.name])
  for (const dep of allowed) {
    const manifest = JSON.parse(read(join(root, 'npm', dep.split('/')[1], 'package.json')))
    assert.equal(pkg.dependencies[dep], manifest.version)
    for (const [subpath, target] of Object.entries(manifest.exports)) {
      assert.ok(target.types && target.import, dep + subpath + ' must declare its type and runtime entry')
      entries.add(subpath === '.' ? dep : dep + subpath.slice(1))
    }
  }
  for (const part of ['src', 'types']) {
    const folder = join(dir, part)
    for (const file of readdirSync(folder, { recursive: true })) {
      if (!file.endsWith('.ts')) continue
      const path = join(folder, file)
      const source = ts.createSourceFile(file, read(path), ts.ScriptTarget.Latest)
      function visit(node) {
        let spec
        if (ts.isImportDeclaration(node) || ts.isExportDeclaration(node)) spec = node.moduleSpecifier
        if (ts.isImportTypeNode(node)) spec = node.argument.literal
        if (ts.isCallExpression(node) && (node.expression.kind === ts.SyntaxKind.ImportKeyword ||
          ts.isIdentifier(node.expression) && node.expression.text === 'require')) spec = node.arguments[0]
        if (spec) {
          assert.ok(ts.isStringLiteral(spec), path + ': computed module import')
          const id = spec.text
          const local = relative(folder, resolve(dirname(path), id))
          assert.ok(entries.has(id) || (id.startsWith('.') && !local.startsWith('..') && !isAbsolute(local)),
            path + ': illegal runtime dependency ' + id)
        }
        ts.forEachChild(node, visit)
      }
      visit(source)
    }
  }
}
console.log('Runtime package boundaries passed')
