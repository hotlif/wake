import assert from 'node:assert/strict'
import test from 'node:test'
import { hostPlatform } from '../shared/native-platforms.mjs'
import {
  buildOptions, heldOutSources, options, pairedSamples, stagePaths, summarize, trainingProfiles,
} from './profile-shared-native.mjs'

test('the host addon gets an isolated, single encoded PGO flag and no publication step', () => {
  const target = 'x86_64-pc-windows-msvc'
  const generate = buildOptions('generate', target, 'C:/my project/work', 10)
  assert.deepEqual(generate.args, [
    'build', '--locked', '--offline', '--release', '-p', 'wake_node',
    '--target', target, '--target-dir', 'C:/my project/work/target', '--jobs', '10',
  ])
  assert.equal(generate.env.CARGO_ENCODED_RUSTFLAGS, '-Cprofile-generate=C:/my project/work/raw')
  assert.equal(generate.env.CARGO_PROFILE_RELEASE_STRIP, 'symbols')
  const optimized = buildOptions('pgo', target, 'C:/my project/work', 10, 'C:/my project/merged.profdata')
  assert.equal(optimized.env.CARGO_ENCODED_RUSTFLAGS, '-Cprofile-use=C:/my project/merged.profdata')
  assert.equal(buildOptions('plain', target, '/tmp').env.CARGO_ENCODED_RUSTFLAGS, '')
  assert.throws(() => buildOptions('pgo', target, '/tmp'), /profile/)
  assert.throws(() => buildOptions('unknown', target, '/tmp'), /unknown/)
})

test('the staged launcher shares its adjacent platform addon with Node', () => {
  for (const [os, arch, suffix, cli] of [
    ['win32', 'x64', 'win32-x64-msvc', 'wake.exe'],
    ['linux', 'x64', 'linux-x64-gnu', 'wake'],
    ['darwin', 'arm64', 'darwin-arm64', 'wake'],
  ]) {
    const paths = stagePaths('pkg', hostPlatform(os, arch))
    assert.equal(paths.cli.replaceAll('\\', '/'), 'pkg/bin/' + cli)
    assert.equal(paths.addon.replaceAll('\\', '/'), 'pkg/wake.' + suffix + '.node')
  }
})

test('reject incomplete profiles, ambiguous arguments and paths outside the experiment', () => {
  assert.deepEqual(trainingProfiles(['cli-12.profraw', 'api-34.profraw', 'unrelated.profraw']),
    ['api-34.profraw', 'cli-12.profraw'])
  assert.throws(() => trainingProfiles(['cli-12.profraw']), /api/)
  assert.throws(() => trainingProfiles(['api-12.profraw']), /cli/)
  assert.throws(() => options(['generate', '--name', '../bad']), /name/)
  assert.throws(() => options(['compare', '--rounds', '3']), /rounds/)
  assert.throws(() => options(['apply']), /launcher/)
  assert.equal(options(['compare']).rounds, 8)
  assert.equal(options(['apply', '--launcher', 'bin']).launcher, 'bin')
  assert.throws(() => options(['compare', '--plain', 'bin']), /Unknown option/)
  assert.throws(() => options(['generate', '--jobs', '0']), /jobs/)
  assert.throws(() => options(['oops']), /generate/)
})

test('summary compares paired medians and counts wins without warmups', () => {
  assert.deepEqual(summarize([
    { plain: 10, pgo: 9 }, { plain: 6, pgo: 3 }, { plain: 20, pgo: 24 }, { plain: 4, pgo: 3 },
  ]), { plain: 8, pgo: 6, changePercent: -25, wins: 3 })
})

test('the untrained TypeScript workload preserves the 301-module audit graph and checksum', () => {
  const { sources, oracle, entry } = heldOutSources()
  assert.equal(oracle, '618000')
  assert.equal(sources.size, 301)
  assert.match(sources.get(entry), /^import \{get0\} from '.\/m0.ts';/)
  assert.match(sources.get(entry), /get299\(2\)\)$/)
  for (let i = 0; i < 300; i++) {
    assert.ok(sources.get('m' + i + '.ts').includes('export function get' + i + '(n:number):number'))
  }
})

test('paired samples warm each build, counterbalance order and reject output drift', () => {
  const seen = []
  const measure = key => {
    seen.push(key)
    return { sha256: 'same', ms: seen.length }
  }
  const result = pairedSamples(2, measure, 'same')
  assert.deepEqual(seen, ['plain', 'pgo', 'plain', 'pgo', 'pgo', 'plain'])
  assert.deepEqual(result.pairs, [{ plain: 3, pgo: 4 }, { pgo: 5, plain: 6 }])
  assert.throws(() => pairedSamples(2, measure, 'different'), /digest/)
  assert.throws(() => pairedSamples(2, key => ({ sha256: key, ms: 1 })), /digest/)
})
