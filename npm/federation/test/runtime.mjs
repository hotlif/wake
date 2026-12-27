import { join } from 'node:path'

export const importMap = `<script type="importmap">${JSON.stringify({ imports: {
  '@crab-dev/dependencies/runtime': '/runtime/dependency-center.mjs',
} })}</script>`

export function runtimeFile(name) {
  const shared = name === 'dependency-center.mjs' || name === 'range.mjs'
  return join(import.meta.dirname, shared ? '../../dependencies/dist' : '../dist', name)
}
