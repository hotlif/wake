import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import { test } from 'node:test'
import { parseCargoLock } from './cargo-lock.mjs'
import { validateRuntimeCrates } from './test-runtime-sources.mjs'

const read = (path) => readFileSync(new URL('../../' + path, import.meta.url), 'utf8')
const { rustCrates } = JSON.parse(read('engineering/manifests/test-runtime-sources.json'))
const { packages } = parseCargoLock(read('Cargo.lock'))
const locked = packages.find(({ name, version }) => name === rustCrates[0].name && version === rustCrates[0].version)
const others = packages.filter((entry) => entry !== locked)

test('runtime crate selection uses the declared version even when another version comes first', () => {
  const otherVersion = { ...locked, version: '0.0.0' }
  validateRuntimeCrates(rustCrates, [otherVersion, ...packages])
  assert.throws(() => validateRuntimeCrates(rustCrates, [otherVersion, ...others]), /Cargo.lock/)
})

test('reject missing and duplicate runtime crates in the manifest or lock', () => {
  assert.throws(() => validateRuntimeCrates(rustCrates.slice(1), packages), /Missing/)
  assert.throws(() => validateRuntimeCrates([...rustCrates, rustCrates[0]], packages), /duplicate/)
  assert.throws(() => validateRuntimeCrates(rustCrates, [...packages, locked]), /Cargo.lock/)
})

test('reject untrusted sources and mismatched or malformed checksums', () => {
  for (const change of [{ source: 'path+file:///tmp' }, { checksum: '0'.repeat(64) }]) {
    assert.throws(() => validateRuntimeCrates(rustCrates, [...others, { ...locked, ...change }]), /Cargo.lock/)
  }
  const malformed = { checksum: 'invalid' }
  assert.throws(() => validateRuntimeCrates(
    [{ ...rustCrates[0], ...malformed }, ...rustCrates.slice(1)],
    [{ ...locked, ...malformed }, ...others],
  ), /checksum/)
})
