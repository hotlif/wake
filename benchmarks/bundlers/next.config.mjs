import { dirname } from 'node:path'

// The temporary project lives directly under the locked npm installation.
const root = dirname(import.meta.dirname)
export default {
  outputFileTracingRoot: root,
  turbopack: { root },
  experimental: { turbopackFileSystemCacheForBuild: true },
}
