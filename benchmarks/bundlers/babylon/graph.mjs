import fs from 'node:fs'
import { posix as path } from 'node:path'
import vm from 'node:vm'
import assert from 'node:assert/strict'
const graph = new Map()
const references = new Map()
let bytes = 0
function visit(file) {
  if (graph.has(file)) return
  const source = fs.readFileSync(file)
  bytes += source.length
  const deps = new vm.SourceTextModule(source.toString()).dependencySpecifiers
  graph.set(file, deps)
  for (const specifier of deps) {
    assert(specifier.startsWith('.'))
    const target = path.join(path.dirname(file), specifier)
    references.set(target, (references.get(target) ?? 0) + 1)
    visit(target)
  }
}
visit('src/index.js')
assert.equal(graph.size, 1901)
assert.equal(bytes, 14436330)
const leaf = [...graph]
  .filter(([f, deps]) => !deps.length && fs.statSync(f).size > 1500 && references.get(f) === 1)
  .map(([f]) => f)
  .sort()
const [core, count] = [...references].sort((a, b) => b[1] - a[1])[0]
const batch = [...graph.keys()]
  .filter((f) => fs.statSync(f).size > 1500 && f !== leaf[0] && f !== core && f !== 'src/index.js')
  .sort()
  .slice(0, 100)
assert(leaf.length)
console.log(
  JSON.stringify({ modules: graph.size, bytes, leaf: [leaf[0]], core: [core], count, batch }),
)
