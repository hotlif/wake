import { execFileSync } from 'node:child_process'
import { readFileSync, writeFileSync } from 'node:fs'
import { resolve } from 'node:path'
import { pathToFileURL } from 'node:url'

// Changesets owns the public package group. These consumers sit outside it.
export function syncReleaseVersion(root, run) {
  const read = path => readFileSync(resolve(root, path), 'utf8')
  const { version } = JSON.parse(read('npm/wake/package.json'))
  const workspace = JSON.parse(read('package.json'))
  workspace.version = version
  workspace.dependencies['@crab-dev/aot-dom'] = version
  workspace.dependencies['@crab-dev/css'] = version

  function replacePin(path, pattern) {
    const source = read(path)
    if (!pattern.test(source)) throw new Error('Missing Wake version in ' + path)
    return source.replace(pattern, (_, before, after) => before + version + after)
  }
  const cargo = replacePin('Cargo.toml', /(\[workspace\.package\]\s+version = ")[^"]+(")/)
  const dom = replacePin('npm/aot-dom/src/index.ts', /(export const version = ')[^']+(')/)
  writeFileSync(resolve(root, 'package.json'), JSON.stringify(workspace, null, 2) + '\n')
  writeFileSync(resolve(root, 'Cargo.toml'), cargo)
  writeFileSync(resolve(root, 'npm/aot-dom/src/index.ts'), dom)

  run('cargo', ['update', '--workspace'])
  run('yarn', ['install', '--mode=update-lockfile'])
  run('yarn', ['install', '--immutable'])
  run('yarn', ['versions:check'])
  run('yarn', ['lock:check'])
}

if (process.argv[1] && import.meta.url === pathToFileURL(resolve(process.argv[1])).href) {
  const root = resolve(import.meta.dirname, '../..')
  syncReleaseVersion(root, (file, args) => {
    // Yarn supplies a .cmd shim on Windows. The commands above use only fixed arguments.
    const shim = file === 'yarn' && process.platform === 'win32'
    execFileSync(shim ? 'cmd.exe' : file, shim ? ['/d', '/c', 'yarn', ...args] : args, {
      cwd: root, stdio: 'inherit',
    })
  })
}
