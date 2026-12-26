import assert from 'node:assert/strict'
import { resolve } from 'node:path'
import { pathToFileURL } from 'node:url'
const [file, mode] = process.argv.slice(2)
const mod = await import(pathToFileURL(resolve(file)))
const B = globalThis.BABYLON ?? mod
const keys = Object.keys(B)
  .sort()
  .map((k) => [k, typeof B[k]])
const v = new B.Vector3(1, 2, 3)
assert.deepEqual(v.scale(2).asArray(), [2, 4, 6])
assert.deepEqual(
  B.Vector3.TransformCoordinates(v, B.Matrix.Translation(4, 5, 6)).asArray(),
  [5, 7, 9],
)
assert.equal(B.Vector3.Dot(v, v), 14)
if (mode !== 'tree') {
  const engine = new B.NullEngine()
  const scene = new B.Scene(engine)
  const camera = new B.FreeCamera('eye', new B.Vector3(0, 0, -5), scene)
  camera.setTarget(B.Vector3.Zero())
  const box = B.MeshBuilder.CreateBox('box', { size: 2 }, scene)
  scene.render()
  assert.equal(box.getTotalVertices(), 24)
  assert.equal(box.getTotalIndices(), 36)
  assert.equal(scene.getMeshByName('box'), box)
  scene.dispose()
  engine.dispose()
}
console.log(JSON.stringify({ keys, edits: globalThis.__edits ?? {} }))
