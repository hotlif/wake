import { dirname } from 'node:path'

// The temporary project lives directly under the locked npm installation.
const root = dirname(import.meta.dirname)
export default {
  outputFileTracingRoot: root,
  turbopack: { root },
  // A custom webpack hook otherwise disables Next's build worker.
  experimental: { turbopackFileSystemCacheForBuild: true, webpackBuildWorker: true },
  webpack(config) {
    if (config.cache?.type === 'filesystem') config.cache.compression = 'gzip'
    return config
  },
}
