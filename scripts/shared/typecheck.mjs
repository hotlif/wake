import { createRequire } from 'node:module'
import { resolve } from 'node:path'
import { pathToFileURL } from 'node:url'
import { checkerCompiler } from './native-typescript.mjs'

const require = createRequire(import.meta.url)
const { API, formatDiagnostics } = require('typescript/sync')
const { serverFS } = require('typescript/fs')

// The native process cannot see Yarn's virtual node_modules or zip archives.
// Forward those reads to Node while keeping regular project and lib I/O native.
function pnpFileSystem() {
  require('@yarnpkg/pnpify').patchFs()
  const fs = require('node:fs')
  const virtual = fn => path => {
    if (!path.includes('/node_modules/') && !path.endsWith('/node_modules') && !path.includes('.zip/')) return serverFS.useOS
    return fn(path)
  }
  return {
    directoryExists: virtual(path => fs.statSync(path, {throwIfNoEntry:false})?.isDirectory() ?? false),
    fileExists: virtual(path => fs.statSync(path, {throwIfNoEntry:false})?.isFile() ?? false),
    readFile: virtual(path => fs.existsSync(path) ? fs.readFileSync(path, 'utf8') : undefined),
    getAccessibleEntries: virtual(path => {
      const entries = fs.existsSync(path) ? fs.readdirSync(path, {withFileTypes:true}) : []
      return {
        files: entries.filter(e => e.isFile()).map(e => e.name),
        directories: entries.filter(e => e.isDirectory()).map(e => e.name),
        symlinks: entries.filter(e => e.isSymbolicLink()).map(e => e.name),
      }
    }),
    realpath: virtual(path => fs.existsSync(path) ? fs.realpathSync(path) : path),
    stat: serverFS.fakeStat,
    writeFile: serverFS.useOS,
    removeFile: serverFS.error,
  }
}

export function checkProject(config, {emit=false, showConfig=false} = {}) {
  const tsserverPath = checkerCompiler()
  const api = new API({tsserverPath, fs: pnpFileSystem()})
  try {
    const parsed = typeof config === "string" ? api.parseConfigFile(resolve(config)) : config
    function verify(errors) {
      if (errors.length) throw new Error(formatDiagnostics(errors, api))
    }
    verify(parsed.errors ?? [])
    if (showConfig) return parsed.options
    const program = api.createProgram(parsed.fileNames, parsed.options)
    verify([...program.getConfigFileParsingDiagnostics(), ...program.getProgramDiagnostics(),
      ...program.getGlobalDiagnostics(), ...program.getSyntacticDiagnostics(), ...program.getSemanticDiagnostics()])
    if (emit) verify(program.emit().diagnostics)
  } finally {
    api.close()
  }
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  for (const config of process.argv.slice(2)) checkProject(config)
}
