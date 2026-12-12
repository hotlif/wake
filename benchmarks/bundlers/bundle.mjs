// One compiler per process, including compiler.close() and its pending cache writes.
import { readFileSync } from 'node:fs'
import { resolve } from 'node:path'

const tool = process.argv[2]
if (tool !== 'Rspack' && tool !== 'webpack') throw new Error('expected Rspack or webpack')
const rspack = tool === 'Rspack'
const compile = rspack ? (await import('@rspack/core')).rspack : (await import('webpack')).default
const { browserslist } = JSON.parse(readFileSync('package.json', 'utf8'))
const cache = resolve('.cache')
const compiler = compile({
  mode: 'production',
  context: process.cwd(),
  entry: './input/entry.js',
  target: 'browserslist:' + browserslist.join(', '),
  devtool: false,
  // One large asset is required here. Keep all other warnings fatal.
  performance: { hints: false },
  cache: rspack
    ? { type: 'persistent', storage: { type: 'filesystem', directory: cache } }
    : { type: 'filesystem', cacheDirectory: cache },
  output: { path: resolve('dist'), filename: 'bundle.js', iife: true },
  optimization: { minimize: true, splitChunks: false, runtimeChunk: false, sideEffects: true },
})

compiler.run((error, stats) => {
  compiler.close(closeError => {
    if (error || closeError) throw error || closeError
    if (stats.hasErrors() || stats.hasWarnings()) {
      throw new Error(stats.toString('errors-warnings'))
    }
  })
})
