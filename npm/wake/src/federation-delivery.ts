import { createHash } from 'node:crypto'
import { readFile, realpath } from 'node:fs/promises'
import { isAbsolute, join, relative, sep } from 'node:path'
import { promisify } from 'node:util'
import { brotliCompress, constants, gzip } from 'node:zlib'
import { __manifestAssetRecords } from './federation.js'
import type { FederationDeliveryFile } from '../types/federation-delivery.js'
import type { FederationAsset, FederationManifestWire } from '../types/federation.js'

const compressGzip = promisify(gzip)
const compressBrotli = promisify(brotliCompress)
const integrity = (bytes: Uint8Array) => 'sha384-' + createHash('sha384').update(bytes).digest('base64')

async function representations(identity: Uint8Array, mime: string): Promise<FederationDeliveryFile> {
  const [gzip, br] = await Promise.all([
    compressGzip(identity, { level: 6 }),
    compressBrotli(identity, { params: { [constants.BROTLI_PARAM_QUALITY]: 5 } }),
  ])
  return {
    mime, identity,
    ...(gzip.length < identity.length ? { gzip } : {}),
    ...(br.length < identity.length ? { br } : {}),
  }
}

async function readOutput(root: string, path: string) {
  const file = await realpath(join(root, path))
  const rel = relative(root, file)
  if (isAbsolute(rel) || rel === '..' || rel.startsWith('..' + sep)) {
    throw new Error('Federation path escapes build output: ' + path)
  }
  return readFile(file)
}

// Work on a completed build, never mutate the active generation. The caller
// controls deployment and publishes the lock only after the assets are live.
export async function prepareFederationDelivery(outputDir: string): Promise<ReadonlyMap<string, FederationDeliveryFile>> {
  const root = await realpath(outputDir)
  const bytes = await readOutput(root, 'wake-federation.json')
  const manifestText = new TextDecoder('utf-8', { fatal: true }).decode(bytes)
  const manifest: FederationManifestWire = JSON.parse(manifestText)
  if (manifest.schemaVersion !== 'wake.federation.manifest.v1' || manifest.runtimeAbi !== 'wake.federation.v1' ||
      manifest.development || !manifest.remoteEntry || !manifest.buildId) {
    throw new Error('Expected a Wake production v1 manifest')
  }
  const hasExposes = Object.keys(manifest.exposes).length !== 0
  if (hasExposes && manifest.types?.buildId !== manifest.buildId) throw new Error('Missing or mismatched types')
  const assets: FederationAsset[] = __manifestAssetRecords(manifest).map(record => record.asset)
  const lock = {
    buildId: manifest.buildId, hasExposes, manifestText, manifestIntegrity: integrity(bytes),
    typesIntegrity: manifest.types?.integrity,
    allowedAssets: Object.fromEntries(assets.map(a => [a.url, a.integrity])),
  }
  const files = new Map<string, FederationDeliveryFile>()
  files.set('/wake-federation.json', await representations(bytes, 'application/json'))
  // Bound outstanding reads and compression jobs even for very large registries.
  for (let i = 0; i < assets.length; i += 8) {
    const batch = await Promise.all(assets.slice(i, i + 8).map(async asset => {
      const path = asset.url.slice(2)
      if (!asset.url.startsWith('./') || /[\\:%?#\0]/.test(path) ||
          path.split('/').some(part => !part || part === '..' || part === '.') ||
          path === 'lock.json' || path === 'wake-federation.json') {
        throw new Error('Invalid Federation asset path: ' + asset.url)
      }
      const body = await readOutput(root, path)
      if (body.length !== asset.size || integrity(body) !== asset.integrity) {
        throw new Error('Federation asset integrity mismatch: ' + asset.url)
      }
      return ['/' + path, await representations(body, asset.mime)] as const
    }))
    for (const [path, file] of batch) files.set(path, file)
  }
  files.set('/lock.json', await representations(Buffer.from(JSON.stringify(lock)), 'application/json'))
  return files
}

export function selectFederationResponse(file: FederationDeliveryFile, acceptEncoding = '') {
  const weights = new Map<string, number>()
  for (const item of acceptEncoding.toLowerCase().split(',')) {
    const [coding, ...params] = item.trim().split(/\s*;\s*/)
    if (!coding) continue
    const q = /^q=(0(?:\.\d{0,3})?|1(?:\.0{0,3})?)$/.exec(params.join(';'))
    weights.set(coding, !params.length ? 1 : q ? Number(q[1]) : 0)
  }
  const wildcard = weights.get('*')
  let selected: 'br' | 'gzip' | 'identity' | undefined
  let best = 0
  for (const encoding of ['br', 'gzip', 'identity'] as const) {
    const fallback = encoding === 'identity' ? 0 : wildcard
    const weight = weights.get(encoding) ?? fallback ?? 0
    if (file[encoding] && weight > best) {
      selected = encoding
      best = weight
    }
  }
  if (!selected && !weights.has('identity') && wildcard !== 0) selected = 'identity'
  if (!selected) return undefined
  const body = file[selected]
  return {
    body,
    headers: {
      'Content-Type': file.mime,
      'Content-Length': String(body.byteLength),
      'Vary': 'Accept-Encoding',
      ...(selected === 'identity' ? {} : { 'Content-Encoding': selected }),
    },
  }
}
