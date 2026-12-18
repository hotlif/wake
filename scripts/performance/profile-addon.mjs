// Opt-in native addon experiment. Keep all instrumented artifacts outside the publish tree.
import { execFileSync } from 'node:child_process'
import { copyFileSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, statSync, writeFileSync } from 'node:fs'
import { join, resolve } from 'node:path'
import { gzipSync } from 'node:zlib'
import { createHash } from 'node:crypto'
import assert from 'node:assert/strict'

const root = resolve(import.meta.dirname, '../..')
const run = (cmd, args, options = {}) => execFileSync(cmd, args, { cwd: root, encoding: 'utf8', ...options })
const rustc = run('rustc', ['-vV'])
const host = rustc.match(/^host: (.+)$/m)[1].trim()
const lib = { win32: 'wake_node.dll', darwin: 'libwake_node.dylib', linux: 'libwake_node.so' }[process.platform]
const llvm = join(run('rustc', ['--print', 'sysroot']).trim(), 'lib', 'rustlib', host, 'bin', 'llvm-profdata')
const folder = join(root, '.tmp')
mkdirSync(folder, { recursive: true })
const work = mkdtempSync(join(folder, 'profile-addon-'))
console.log(work)
const raw = join(work, 'raw')
mkdirSync(raw)
const target = join(work, 'target')
const profile = join(work, 'merged.profdata')
const source = join(root, 'fixtures/2k-modules')
for (const file of ['generate.mjs', 'profile.mjs', 'wake.config.toml']) copyFileSync(join(source, file), join(work, file))
mkdirSync(join(work, 'expected'))
for (const file of ['project.json', 'checksum.txt']) copyFileSync(join(source, 'expected', file), join(work, 'expected', file))
run(process.execPath, [join(work, 'generate.mjs')], { cwd: work })
writeFileSync(join(work, 'package.json'), '{"private":true}')
const entry = join(work, 'input/entry.js')
const expected = readFileSync(join(source, 'expected/checksum.txt'), 'utf8').trim()
const results = {}
for (const [kind, flag] of [['generate', '-Cprofile-generate=' + raw], ['plain', ''], ['pgo', '-Cprofile-use=' + profile]]) {
  run('cargo', ['build', '-p', 'wake_node', '--release', '--locked', '--offline', '--target', host, '--target-dir', target], {
    env: { ...process.env, CARGO_ENCODED_RUSTFLAGS: flag.replaceAll('\\', '/') }, stdio: 'inherit',
  })
  const addon = join(work, kind + '.node')
  copyFileSync(join(target, host, 'release', lib), addon)
  const program = `
    import { bundle } from './npm/wake/dist/index.mjs'
    import { writeFileSync } from 'node:fs'
    const [cwd,entry] = process.argv.slice(1)
    for (const minify of [false,true]) {
      const result = await bundle({cwd,entry,minify,format:'iife',platform:'browser',cache:false})
      writeFileSync(cwd + '/' + minify + '.cjs',result.code)
    }`
  run(process.execPath, ['--input-type=module', '-e', program, work, entry], {
    env: { ...process.env, WAKE_NATIVE_PATH: addon, LLVM_PROFILE_FILE: join(raw, '%m-%p.profraw') },
  })
  const hashes = [false, true].map(minify => {
    const out = join(work, minify + '.cjs')
    assert.equal(run(process.execPath, [out], { cwd: work }).trim(), expected)
    return createHash('sha256').update(readFileSync(out)).digest('hex')
  })
  if (kind === 'generate') {
    assert.ok(readdirSync(raw).some(file => file.endsWith('.profraw')))
    run(llvm, ['merge', '-o', profile, raw], { stdio: 'inherit' })
  } else {
    results[kind] = { bytes: statSync(addon).size, gzip: gzipSync(readFileSync(addon), { level: 9 }).length, hashes }
    console.log(kind, results[kind])
  }
}
assert.deepEqual(results.pgo.hashes, results.plain.hashes)
writeFileSync(join(work, 'comparison.json'), JSON.stringify({ rustc, ...results }, null, 2))
