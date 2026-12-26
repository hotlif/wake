import { renameSync } from 'node:fs'
import { resolve } from 'node:path'
import { createInterface } from 'node:readline'
const [tool, mode] = process.argv.slice(2)
const minify = mode === 'min'
const input = resolve('entry.js')
const output = resolve('bundle.js')
const commands = createInterface({ input: process.stdin })
if (tool === 'vite') {
  const { build } = await import('vite')
  const config = {
    configFile: false,
    logLevel: 'error',
    publicDir: false,
    build: {
      target: 'esnext',
      minify,
      emptyOutDir: false,
      reportCompressedSize: false,
      outDir: resolve('dist'),
      copyPublicDir: false,
      rolldownOptions: {
        input,
        output: { format: 'iife', entryFileNames: 'bundle.js', codeSplitting: false },
      },
    },
  }
  if (mode === 'watch') {
    // Coalesce bursts so END describes the batch, not a partially edited graph.
    config.build.watch = { buildDelay: 100 }
    const watcher = await build(config)
    watcher.on('event', (event) => {
      if (event.code === 'ERROR') throw event.error
      if (event.code === 'END') {
        renameSync('dist/bundle.js', output)
        console.log('{}')
      }
    })
    commands.on('close', () => watcher.close())
  } else {
    await build(config)
    renameSync('dist/bundle.js', output)
    console.log('{}')
  }
} else {
  const factory =
    tool === 'webpack' ? (await import('webpack')).default : (await import('@rspack/core')).rspack
  const compiler = factory({
    mode: 'production',
    devtool: false,
    entry: input,
    target: ['web', 'es2022'],
    cache: mode === 'watch',
    performance: false,
    output: { path: process.cwd(), filename: 'bundle.js', compareBeforeEmit: false },
    optimization: { minimize: minify, splitChunks: false },
    plugins: [new factory.optimize.LimitChunkCountPlugin({ maxChunks: 1 })],
  })
  for await (const line of commands) {
    const changed = JSON.parse(line).map((p) => resolve(p))
    compiler.modifiedFiles = new Set(changed)
    for (const file of changed) compiler.inputFileSystem.purge?.(file)
    const stats = await new Promise((ok, fail) =>
      compiler.run((err, s) => (err ? fail(err) : ok(s))),
    )
    if (stats.hasErrors()) throw Error(stats.toString({ all: false, errors: true }))
    console.log('{}')
  }
  await new Promise((ok, fail) => compiler.close((err) => (err ? fail(err) : ok())))
}
