import { readFileSync } from 'node:fs'
import { resolve } from 'node:path'
import { parseCargoLock } from './cargo-lock.mjs'

export function readTestRuntimeSources(root) {
  const path = resolve(root, 'engineering/manifests/test-runtime-sources.json')
  const manifest = JSON.parse(readFileSync(path, 'utf8'))
  if (manifest.schemaVersion !== 2 || manifest.contract !== 'ADR-0020') {
    throw new Error(`${path} must use schema v2 and ADR-0020`)
  }
  const { packages } = parseCargoLock(readFileSync(resolve(root, 'Cargo.lock'), 'utf8'))
  validateRuntimeCrates(manifest.rustCrates, packages)
  return manifest
}

export function validateRuntimeCrates(rustCrates, packages) {
  const requiredRustCrates = new Set(['deno_core', 'deno_v8', 'v8'])
  for (const source of rustCrates ?? []) {
    if (!requiredRustCrates.delete(source.name)) {
      throw new Error(`Unexpected or duplicate test runtime crate ${source.name}`)
    }
    if (
      source.registry !== 'https://crates.io' ||
      !/^\d+\.\d+\.\d+(?:[-+][0-9A-Za-z.-]+)?$/.test(source.version) ||
      !/^[0-9a-f]{64}$/.test(source.checksum) ||
      source.license !== 'MIT'
    ) {
      throw new Error(`${source.name} must pin a crates.io version, checksum, and MIT license`)
    }
    const matches = packages.filter(({ name, version }) => name === source.name && version === source.version)
    if (
      matches.length !== 1 ||
      matches[0].source !== 'registry+https://github.com/rust-lang/crates.io-index' ||
      matches[0].checksum !== source.checksum
    ) {
      throw new Error(`${source.name} Cargo.lock registry provenance does not match its manifest`)
    }
  }
  if (requiredRustCrates.size) {
    throw new Error(`Missing test runtime crates: ${[...requiredRustCrates].join(', ')}`)
  }
}
