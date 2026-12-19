// Opt-in host-only experiment. Requires matching rustup llvm-tools, the built Node API,
// and a release wake-launcher. All generated inputs and binaries stay in .tmp/shared-pgo.
// 1. node scripts/build/profile-shared-native.mjs generate --jobs 10
// 2. node scripts/build/profile-shared-native.mjs apply --launcher <exe> [--plain <addon>] [--jobs 10]
// 3. node scripts/build/profile-shared-native.mjs compare --rounds 8
// Use the same --name <id> for all steps. Only pass --plain for an equivalent stripped
// release build of wake_node from the same source and target. No release inputs are replaced.
// Both the staged CLI and Node API must emit profile data. Each timed sample is a new
// process. Check execution and output digests outside the timer and report trained
// Northstar separately from the TypeScript graph never used for instrumentation.

import assert from 'node:assert/strict'
import { execFileSync } from 'node:child_process'
import { createHash } from 'node:crypto'
import {
  chmodSync, copyFileSync, existsSync, mkdirSync, mkdtempSync, readFileSync,
  readdirSync, statSync, writeFileSync,
} from 'node:fs'
import { cpus } from 'node:os'
import { dirname, join, resolve } from 'node:path'
import { pathToFileURL } from 'node:url'
import { parseArgs } from 'node:util'
import { gzipSync } from 'node:zlib'
import { hostPlatform } from '../shared/native-platforms.mjs'

const root = resolve(import.meta.dirname, '../..')
const read = file => readFileSync(file, 'utf8')
const save = (file, value) => writeFileSync(file, JSON.stringify(value, null, 2) + '\n')
const sha256 = file => createHash('sha256').update(readFileSync(file)).digest('hex')
const run = (file, args, opts = {}) => execFileSync(file, args, {
  cwd: root, encoding: 'utf8', windowsHide: true, ...opts,
})

export function options([phase, ...args]) {
  assert.ok(['generate', 'apply', 'compare'].includes(phase), 'Specify generate, apply or compare')
  const string = { type: 'string' }
  const { values } = parseArgs({ args, options: {
    name: string,
    ...(phase === 'apply' ? { launcher: string, plain: string } : {}),
    ...(phase === 'compare' ? { rounds: string } : { jobs: string }),
  } })
  const { name = 'default', launcher, plain, jobs } = values
  const rounds = Number(values.rounds ?? 8)
  assert.match(name, /^[a-z0-9][a-z0-9_-]*$/i, 'Expected a safe --name')
  assert.ok(Number.isSafeInteger(rounds) && rounds >= 2 && rounds % 2 === 0, 'Expected positive even --rounds')
  if (jobs !== undefined) assert.match(jobs, /^[1-9]\d*$/, 'Expected positive --jobs')
  if (phase === 'apply') assert.ok(launcher, 'Missing --launcher for apply')
  return { phase, work: join(root, '.tmp/shared-pgo', name), launcher, plain, jobs, rounds }
}

export function buildOptions(kind, target, work, jobs, profile) {
  assert.ok(['plain', 'generate', 'pgo'].includes(kind), 'unknown build kind')
  if (kind === 'pgo') assert.ok(profile, 'Missing merged profile')
  const base = work.replaceAll('\\', '/')
  const args = [
    'build', '--locked', '--offline', '--release', '-p', 'wake_node',
    '--target', target, '--target-dir', base + '/target',
  ]
  if (jobs) args.push('--jobs', String(jobs))
  const flags = kind === 'generate' ? '-Cprofile-generate=' + base + '/raw'
    : kind === 'pgo' ? '-Cprofile-use=' + profile.replaceAll('\\', '/') : ''
  return { args, env: { CARGO_ENCODED_RUSTFLAGS: flags, CARGO_PROFILE_RELEASE_STRIP: 'symbols' } }
}

export function stagePaths(dir, platform) {
  return { cli: join(dir, platform.cliPath), addon: join(dir, 'wake.' + platform.suffix + '.node') }
}

export function trainingProfiles(files) {
  return ['api', 'cli'].flatMap(source => {
    const matches = files.filter(file => file.startsWith(source + '-') && file.endsWith('.profraw'))
    assert.ok(matches.length, 'Missing ' + source + ' instrumented profiles')
    return matches.sort()
  })
}

export function summarize(pairs) {
  const median = key => {
    const sorted = pairs.map(pair => pair[key]).sort((a, b) => a - b)
    const i = sorted.length / 2
    return (sorted[i - 1] + sorted[i]) / 2
  }
  const plain = median('plain')
  const pgo = median('pgo')
  return { plain, pgo, changePercent: 100 * (pgo - plain) / plain, wins: pairs.filter(p => p.pgo < p.plain).length }
}

function tools() {
  const platform = hostPlatform()
  const rustc = run('rustc', ['-vV'])
  assert.ok(platform && rustc.split(/\r?\n/).includes('host: ' + platform.target), 'Run on a supported native Rust host')
  const executable = process.platform === 'win32' ? 'llvm-profdata.exe' : 'llvm-profdata'
  const llvm = join(run('rustc', ['--print', 'sysroot']).trim(), 'lib/rustlib', platform.target, 'bin', executable)
  assert.ok(existsSync(llvm), 'Install llvm-tools-preview for this Rust toolchain')
  return { platform, llvm, rustc, llvmVersion: run(llvm, ['--version']).trim() }
}

function build(kind, target, config, profile) {
  const { args, env } = buildOptions(kind, target, config.work, config.jobs, profile)
  console.log('cargo', ...args, env)
  run('cargo', args, { env: { ...process.env, ...env }, stdio: 'inherit' })
  const lib = { win32: 'wake_node.dll', darwin: 'libwake_node.dylib', linux: 'libwake_node.so' }[process.platform]
  return join(config.work, 'target', target, 'release', lib)
}

function stage(work, role, platform, launcher, library) {
  const paths = stagePaths(join(work, role), platform)
  mkdirSync(dirname(paths.cli), { recursive: true })
  copyFileSync(launcher, paths.cli)
  if (process.platform !== 'win32') chmodSync(paths.cli, 0o755)
  copyFileSync(library, paths.addon)
  return paths
}

function northstar(work) {
  const source = join(root, 'fixtures/2k-modules')
  const cwd = mkdtempSync(join(work, 'north-'))
  mkdirSync(join(cwd, 'expected'))
  for (const file of ['generate.mjs', 'profile.mjs', 'wake.config.toml', 'expected/checksum.txt', 'expected/project.json']) {
    copyFileSync(join(source, file), join(cwd, file))
  }
  writeFileSync(join(cwd, 'package.json'), '{"private":true}')
  run(process.execPath, ['generate.mjs'], { cwd })
  const pkg = join(cwd, 'input/package.json')
  save(pkg, { ...JSON.parse(read(pkg)), sideEffects: ['entry.js'] })
  return { cwd, entry: 'input/entry.js', oracle: read(join(cwd, 'expected/checksum.txt')).trim() }
}

// Separate, dependency-free 301-module TS workload. Its oracle is calculated here,
// without using either implementation under test. Only generated after training.
export function heldOutSources() {
  const sources = new Map()
  const imports = []
  const calls = []
  let total = 0
  for (let i = 0; i < 300; i++) {
    const rows = Array.from({ length: 36 }, (_, k) => ({ x: k + i, s: 'item' + k }))
    const name = 'get' + i
    sources.set('m' + i + '.ts',
      'type Item={x:number;s:string};const items:Item[]=' + JSON.stringify(rows) +
      ';export function ' + name + '(n:number):number {return items.filter(r=>r.x%3===n).reduce((v,r)=>v+r.x+r.s.length,0)}')
    imports.push(`import {${name}} from './m${i}.ts'`)
    calls.push(name + '(' + (i % 3) + ')')
    for (const row of rows) if (row.x % 3 === i % 3) total += row.x + row.s.length
  }
  sources.set('main.ts', imports.join(';\n') + ';console.log(' + calls.join('+') + ')')
  return { sources, entry: 'main.ts', oracle: String(total) }
}

function heldOutTypescript(work) {
  const cwd = mkdtempSync(join(work, 'ts-'))
  writeFileSync(join(cwd, 'package.json'), '{"private":true}')
  copyFileSync(join(root, 'fixtures/2k-modules/wake.config.toml'), join(cwd, 'wake.config.toml'))
  const { sources, entry, oracle } = heldOutSources()
  for (const [name, code] of sources) writeFileSync(join(cwd, name), code)
  return { cwd, entry, oracle }
}

const program = `
  import { bundle } from './npm/wake/dist/index.mjs'
  import { writeFileSync } from 'node:fs'
  const [cwd, entry, out] = process.argv.slice(1)
  const result = await bundle({ cwd, entry, minify: true, format: 'iife', platform: 'browser', cache: false })
  writeFileSync(out, result.code)
`

function sample(paths, project, endpoint, raw) {
  const { cwd, entry, oracle } = project
  const out = join(mkdtempSync(join(cwd, 'output-')), 'bundle.cjs')
  const env = { ...process.env }
  for (const key of ['WAKE_NATIVE_PATH', 'WAKE_CLI_PATH', 'WAKE_LAUNCHER_PID', 'WAKE_PROGRESS', 'WAKE_TIMING', 'LLVM_PROFILE_FILE']) {
    delete env[key]
  }
  if (raw) env.LLVM_PROFILE_FILE = join(raw, endpoint + '-%m-%p.profraw').replaceAll('\\', '/')
  const api = endpoint === 'api'
  if (api) env.WAKE_NATIVE_PATH = paths.addon
  const args = api ? ['--input-type=module', '-e', program, cwd, entry, out] : [
    'bundle', entry, '--outfile', out, '--platform', 'browser', '--format', 'iife', '--config', 'wake.config.toml', '--minify',
  ]
  const start = performance.now()
  run(api ? process.execPath : paths.cli, args, { cwd: api ? root : cwd, env, timeout: 120000 })
  const ms = performance.now() - start
  assert.equal(run(process.execPath, [out], { cwd }).trim(), oracle)
  return { ms, sha256: sha256(out) }
}

function footprint(file) {
  return {
    bytes: statSync(file).size,
    gzipBytes: gzipSync(readFileSync(file), { level: 9 }).length,
    sha256: sha256(file),
  }
}

function apply(config, toolchain, instrumented) {
  const { work, launcher, plain } = config
  const { llvm, platform } = toolchain
  const engine = stage(work, 'train', platform, launcher, instrumented)
  const raw = mkdtempSync(join(work, 'raw/training-'))
  const project = northstar(work)
  const expected = {}
  for (const endpoint of ['cli', 'api']) {
    expected[endpoint] = sample(engine, project, endpoint, raw).sha256
  }
  const inputs = trainingProfiles(readdirSync(raw)).map(file => join(raw, file))
  const profile = join(raw, 'merged.profdata')
  run(llvm, ['merge', '-o', profile, ...inputs])
  const summary = run(llvm, ['show', profile])
  console.log(summary)
  const baseline = stage(work, 'plain', platform, launcher, plain ?? build('plain', platform.target, config))
  const pgo = stage(work, 'pgo', platform, launcher, build('pgo', platform.target, config, profile))
  const results = {
    ...toolchain, node: process.version, launcher: sha256(engine.cli), instrumented: sha256(instrumented),
    profile: { path: profile, sha256: sha256(profile), summary, inputs },
    expected, plain: footprint(baseline.addon), pgo: footprint(pgo.addon),
  }
  save(join(work, 'profile.json'), results)
  console.log({ plain: results.plain, pgo: results.pgo })
}

export function pairedSamples(rounds, measure, expected) {
  const pairs = []
  const order = ['plain', 'pgo']
  for (let i = -1; i < rounds; i++) {
    const pair = {}
    for (const variant of i % 2 === 1 ? order.toReversed() : order) {
      const result = measure(variant)
      expected ??= result.sha256
      assert.equal(result.sha256, expected, 'Unexpected bundle digest for ' + variant)
      pair[variant] = result.ms
    }
    if (i >= 0) pairs.push(pair)
  }
  return { sha256: expected, pairs, ...summarize(pairs) }
}

function compare({ work, rounds }, { platform }, instrumented) {
  const training = JSON.parse(read(join(work, 'profile.json')))
  assert.equal(training.instrumented, sha256(instrumented), 'Rerun apply for this instrumented build')
  const variants = {}
  for (const variant of ['plain', 'pgo']) {
    const paths = stagePaths(join(work, variant), platform)
    assert.equal(sha256(paths.cli), training.launcher)
    assert.equal(sha256(paths.addon), training[variant].sha256)
    variants[variant] = paths
  }

  const results = {
    ...training, node: process.version, cpu: cpus()[0]?.model, rounds, warmups: 1,
    unit: 'ms', timing: 'fresh process through exit, including output write', cases: {},
  }
  for (const [workload, project] of [['northstar', northstar(work)], ['heldOutTs', heldOutTypescript(work)]]) {
    for (const endpoint of ['cli', 'api']) {
      const name = workload + '-' + endpoint
      const expected = workload === 'northstar' ? training.expected[endpoint] : undefined
      const result = pairedSamples(rounds, variant => sample(variants[variant], project, endpoint), expected)
      results.cases[name] = result
      console.log(name, result)
    }
  }
  save(join(work, 'comparison.json'), results)
}

function main(config) {
  const { phase, work } = config
  const toolchain = tools()
  const { target } = toolchain.platform
  const instrumented = join(work, 'instrumented.node')
  const metadata = join(work, 'instrumented.json')
  if (phase === 'generate') {
    mkdirSync(join(work, 'raw'), { recursive: true })
    copyFileSync(build('generate', target, config), instrumented)
    save(metadata, { ...toolchain, sha256: sha256(instrumented) })
    console.log('Generated', instrumented)
    return
  }
  assert.deepEqual(JSON.parse(read(metadata)), { ...toolchain, sha256: sha256(instrumented) },
    'Run generate with the current host toolchain before compare')
  if (phase === 'apply') apply(config, toolchain, instrumented)
  else compare(config, toolchain, instrumented)
}

if (process.argv[1] && import.meta.url === pathToFileURL(resolve(process.argv[1])).href) {
  main(options(process.argv.slice(2)))
}
