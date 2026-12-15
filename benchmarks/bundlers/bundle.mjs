// Import only the selected tool. Process startup and final cache writes are timed.
import { readFileSync } from 'node:fs'
import { createRequire } from 'node:module'
import { resolve } from 'node:path'

const tool = process.argv[2]
const { browserslist } = JSON.parse(readFileSync('package.json', 'utf8'))
const target = browserslist.map(query => query.replace('ios_saf', 'ios').replace(' ', ''))
const entry = './input/entry.js'
const outfile = resolve('dist/bundle.js')
const cache = resolve('.cache')

if (tool === 'esbuild') {
  const { build } = await import('esbuild')
  await build({
    entryPoints: [entry], bundle: true, outfile, platform: 'browser', target,
    format: 'iife', minify: true, sourcemap: false,
  })
} else if (tool === 'Rolldown') {
  const { build } = await import('rolldown')
  await build({
    input: entry, platform: 'browser', transform: { target },
    output: { file: outfile, format: 'iife', codeSplitting: false, minify: true, sourcemap: false },
  })
} else if (tool === 'Vite') {
  const { build } = await import('vite')
  await build({
    configFile: false, logLevel: 'warn',
    build: {
      target, minify: true, sourcemap: false, emptyOutDir: false, reportCompressedSize: false,
      rolldownOptions: {
        input: entry, output: { format: 'iife', entryFileNames: 'bundle.js', codeSplitting: false },
      },
    },
  })
} else if (tool === 'Rollup') {
  const { rollup } = await import('rollup')
  const { transform } = await import('esbuild')
  const bundle = await rollup({ input: entry, plugins: [{
    name: 'minify-with-esbuild',
    async renderChunk(code) {
      return (await transform(code, { target, minify: true, legalComments: 'inline' })).code
    },
  }] })
  try {
    await bundle.write({ file: outfile, format: 'iife', sourcemap: false })
  } finally {
    await bundle.close()
  }
} else if (tool === 'Parcel') {
  const { Parcel } = await import('@parcel/core')
  const parcel = new Parcel({
    entries: resolve(entry), mode: 'production', cacheDir: cache, shouldAutoInstall: false,
    defaultConfig: createRequire(import.meta.url).resolve('@parcel/config-default'),
    defaultTargetOptions: {
      distDir: resolve('dist'), outputFormat: 'global', engines: { browsers: browserslist },
      shouldOptimize: true, sourceMaps: false,
    },
  })
  await parcel.run()
} else if (tool === 'Rsbuild') {
  const { createRsbuild } = await import('@rsbuild/core')
  const rsbuild = await createRsbuild({
    rsbuildConfig: {
      mode: 'production', source: { entry: { bundle: entry } },
      output: {
        overrideBrowserslist: browserslist, minify: true, sourceMap: false,
        cleanDistPath: false, filenameHash: false,
      },
      performance: {
        buildCache: { cacheDirectory: cache }, chunkSplit: { strategy: 'all-in-one' }, printFileSize: false,
      },
      tools: { htmlPlugin: false, rspack: { output: { iife: true } } },
    },
  })
  const build = await rsbuild.build()
  await build.close()
} else if (tool === 'Rspack' || tool === 'webpack') {
  const rspack = tool === 'Rspack'
  const compile = rspack ? (await import('@rspack/core')).rspack : (await import('webpack')).default
  const optimization = { minimize: true, splitChunks: false, runtimeChunk: false, sideEffects: true }
  if (!rspack) {
    const { default: Minimizer } = await import('minimizer-webpack-plugin')
    optimization.minimizer = [new Minimizer({ minify: Minimizer.esbuildMinify, minimizerOptions: { target } })]
  }
  const compiler = compile({
    mode: 'production',
    context: process.cwd(),
    entry,
    target: 'browserslist:' + browserslist.join(', '),
    devtool: false,
    // One large asset is required here. Keep all other warnings fatal.
    performance: { hints: false },
    cache: rspack
      ? { type: 'persistent', storage: { type: 'filesystem', directory: cache } }
      : { type: 'filesystem', cacheDirectory: cache },
    output: { path: resolve('dist'), filename: 'bundle.js', iife: true },
    optimization,
  })
  compiler.run((error, stats) => {
    compiler.close(closeError => {
      if (error || closeError) throw error || closeError
      if (stats.hasErrors() || stats.hasWarnings()) {
        throw new Error(stats.toString('errors-warnings'))
      }
    })
  })
} else {
  throw new Error('unknown bundler: ' + tool)
}
