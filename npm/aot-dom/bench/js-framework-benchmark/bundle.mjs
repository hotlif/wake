import { readdirSync } from 'node:fs'
import { join } from 'node:path'

// The initial measurement order is also the row order in both docs tables.
export const comparisonEntries = {
  'aot-dom': 'AOT DOM', 'react-hooks': 'React', vue: 'Vue 3', 'vue-vapor': 'Vue Vapor Mode',
  'angular-cf-signals-nozone': 'Angular', svelte: 'Svelte', solid: 'Solid',
}

export function frameworkVersion(framework, id) {
  const version = id.match(/-v(\d+\.\d+\.\d+(?:-[a-z0-9]+(?:\.[a-z0-9]+)*)?)-keyed$/i)?.[1]
  if (!version || id !== framework + '-v' + version + '-keyed') {
    throw new Error('Unexpected keyed version for ' + framework + ': ' + id)
  }
  return version
}

// Vite and Angular use content hashes and nested output directories.
// Both the timed run and the separate counter run must hash the same script.
export function productionScript(frameworks, name) {
  const dist = join(frameworks, name, 'dist')
  if (name !== 'vue' && name !== 'angular-cf-signals-nozone') return join(dist, 'main.js')
  const files = readdirSync(dist, { recursive: true }).filter(file => file.endsWith('.js'))
  if (files.length !== 1) throw new Error('Expected one production JS file in ' + dist)
  return join(dist, files[0])
}
