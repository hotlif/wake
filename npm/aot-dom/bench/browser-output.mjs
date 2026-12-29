import { readdirSync, readFileSync } from 'node:fs'
import { join, relative } from 'node:path'

// Benchmark fixtures contain one application entry and no external scripts.
// Retain the query when serving two builds with the same logical entry path.
export function browserOutput(dist) {
  const html = readFileSync(join(dist, 'index.html'), 'utf8')
  const src = html.match(/<script\b[^>]*\bsrc=["']([^"']+)["']/i)?.[1]
  if (!src) throw Error('Missing application script in ' + dist)
  const url = new URL(src, 'http://localhost/')
  const entry = decodeURIComponent(url.pathname.slice(1))
  const assets = readdirSync(dist, { recursive: true, withFileTypes: true })
    .filter(file => file.isFile())
    .map(file => relative(dist, join(file.parentPath, file.name)).replaceAll('\\', '/'))
  const chunks = assets.filter(file => file.endsWith('.js') && file !== 'wake-sw.js')
  if (!chunks.includes(entry)) throw Error('Missing emitted entry ' + entry)
  return { entry, chunks, assets, request: url.pathname + url.search }
}
