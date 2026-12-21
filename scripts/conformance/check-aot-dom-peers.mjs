// Only compare Node ESM consumers that share a component tree. A separately
// mounted application may legitimately install its own copy of the runtime.
import { spawnSync } from 'node:child_process'
import { resolve } from 'node:path'
import { pathToFileURL } from 'node:url'

const name = '@crab-dev/aot-dom'

// Node resolves an ESM evaluation from its working directory. Avoid require
// conditions and avoid evaluating package code while inspecting the graph.
const probe = `
  import { readFileSync, statSync } from 'node:fs'
  const targets = process.argv.slice(1).map(specifier => {
    let url
    try {
      url = import.meta.resolve(specifier)
      const file = new URL(url)
      // resolve() can succeed even if an exported file is missing.
      if (!statSync(file).isFile()) throw Error('Expected a file')
      if (!specifier.endsWith('/package.json')) return { url }
      const { name, version } = JSON.parse(readFileSync(file, 'utf8'))
      if (name !== process.argv[1] || typeof version !== 'string' || !version) {
        throw Error('Invalid package name or version')
      }
      return { url, version }
    } catch (error) {
      return { url, error: error.message }
    }
  })
  process.stdout.write(JSON.stringify(targets))
`

export function checkAotDomPeers(directories, env = process.env, { scheduler = false } = {}) {
  if (directories.length < 2) throw Error('Usage: node scripts/conformance/check-aot-dom-peers.mjs [--scheduler] <app-dir> <lib-dir> [<lib-dir> ...]')
  const entries = [name, name + '/jsx-runtime', name + '/jsx-dev-runtime']
  if (scheduler) entries.push(name + '/scheduler')
  entries.push(name + '/package.json')
  let host, failed = false
  const lines = []
  for (const dir of directories) {
    const cwd = resolve(dir)
    const run = spawnSync(process.execPath, ['--input-type=module', '--eval', probe, ...entries], {
      cwd, env, encoding: 'utf8', windowsHide: true,
    })
    if (run.status !== 0) {
      lines.push('Cannot inspect ' + cwd + '\n' + (run.error?.message ?? run.stderr))
      failed = true
      continue
    }
    const targets = JSON.parse(run.stdout)
    host ??= targets
    lines.push(cwd + ' (' + name + '@' + (targets.at(-1).version ?? 'unknown') + ')')
    for (const [index, target] of targets.entries()) {
      if (target.error || target.url !== host[index].url) failed = true
      lines.push('  ' + entries[index] + ' -> ' + (target.url ?? 'unresolved') + (target.error ? ' ' + target.error : ''))
    }
  }
  if (failed) throw Error([
    'AOT DOM peers must resolve to the same Node ESM entries.',
    ...lines,
    'Install @crab-dev/aot-dom in the app, declare it in library peerDependencies and keep it and all used subpaths external.',
  ].join('\n'))
  return lines.join('\n')
}

if (process.argv[1] && pathToFileURL(process.argv[1]).href === import.meta.url) {
  const scheduler = process.argv[2] === '--scheduler'
  try { console.log(checkAotDomPeers(process.argv.slice(scheduler ? 3 : 2), process.env, { scheduler })) }
  catch (error) { console.error(error.message); process.exitCode = 1 }
}
