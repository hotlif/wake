import assert from 'node:assert/strict'
import { execFileSync } from 'node:child_process'
import { createHash } from 'node:crypto'
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { dirname, join } from 'node:path'
import test from 'node:test'
import { buildComment } from './pr-comment.mjs'
import { npmComparison } from './npm-report.mjs'
import { artifactRun, pickRun, validateRevision } from './npm-artifacts.mjs'
import { hostPlatform } from '../shared/native-platforms.mjs'
import { cachedArchive, measurePair, restoreCore, sample } from './npm-compare.mjs'

const baseSha = 'a'.repeat(40), headSha = 'b'.repeat(40), revision = 'c'.repeat(40)
const samples = (a, b = a) => [Array(7).fill(a), Array(7).fill(b)]
const MiB = 1024 * 1024
function report() {
  function profile(core, legacy) {
    return {
      bytes: { packed: 12 * MiB, installed: 38 * MiB, cli: legacy ? 0 : 100 * 1024,
        napi: 34 * MiB, host: core ? 0 : MiB, wasm: core ? 0 : MiB },
      cliMs: samples(40), apiMs: samples(15),
    }
  }
  return { schemaVersion: 'wake.npm.v1', platform: 'win32-x64-msvc', revision, baseSha, headSha,
    core: { base: profile(true, true), head: profile(true, false) },
    full: { base: profile(false, true), head: profile(false, false) } }
}

test('PR reports zero-byte legacy CLI, absolute costs, timing and confirmed regressions separately', () => {
  const r = report()
  r.core.head.bytes.packed += MiB
  r.full.head.bytes.installed += MiB
  r.core.head.cliMs = samples(66, 39)
  r.full.head.apiMs = samples(25, 26)
  const { markdown, failures } = npmComparison(r)
  assert.equal(failures, 2)
  assert.match(markdown, /启动器.*0\.00 KiB.*100\.00 KiB.*新增/)
  assert.match(markdown, /下载.*12\.00 MiB.*13\.00 MiB.*阻断/)
  assert.match(markdown, /CLI 冷启动.*不确定/)
  assert.match(markdown, /API 加载.*阻断/)
  assert.doesNotMatch(markdown, /NaN|Infinity/)
  for (const key of ['host', 'wasm', 'napi', 'cli']) {
    const invalid = report()
    invalid.full.head.bytes[key] = 0
    assert.throws(() => npmComparison(invalid))
  }
})

test('no base produces explicit head-only measurements, no invented zero or percentage', () => {
  const r = report()
  delete r.core.base
  delete r.full.base
  const result = npmComparison(r)
  assert.equal(result.failures, 0)
  assert.match(result.markdown, /基线不可用/)
  assert.match(result.markdown, /下载.*—.*12\.00 MiB/)
  r.core.head.bytes.cli = MiB + 1
  assert.equal(npmComparison(r).failures, 1)
})

test('PR shows both Northstar rounds, including first consumption, without gating timing noise', () => {
  const r = report()
  const keys = ['buildMs', 'fillMs', 'restoreMs', 'restoreEditMs', 'editMs', 'sameMs', 'rescanMs', 'readMs', 'readyMs']
  for (const side of ['base', 'head']) {
    r.core[side].northstar = Object.fromEntries(keys.map(k => [k, samples(100)]))
  }
  r.core.head.northstar.editMs = samples(60, 62)
  r.core.head.northstar.readyMs = samples(180, 170)
  const { markdown, failures } = npmComparison(r)
  assert.equal(failures, 0)
  assert.match(markdown, /单文件编辑.*60\.00 ms.*提升/)
  assert.match(markdown, /读完新脚本.*180\.00 ms.*退化/)
  assert.match(markdown, /首次填充/)
  assert.match(markdown, /同内容/)
  assert.match(markdown, /空列表/)
  assert.match(buildComment({ head_sha: headSha }, [r]), /Northstar.*60\.00 ms/)
  delete r.core.base
  delete r.full.base
  assert.match(npmComparison(r).markdown, /首次读取.*—.*100\.00 ms/)
  r.core.head.northstar.readMs[1][2] = '@evil'
  assert.throws(() => npmComparison(r))
  assert.doesNotMatch(buildComment({ head_sha: headSha }, [r]), /@evil/)
})

test('time budgets require both relative and absolute regressions on both rounds', () => {
  const r = report()
  r.core.head.cliMs = samples(50)
  r.core.head.apiMs = samples(20)
  r.full.head.cliMs = samples(51, 50)
  r.full.head.apiMs = samples(19, 24)
  assert.equal(npmComparison(r).failures, 0)
  r.core.head.cliMs = samples(50.1)
  r.core.head.apiMs = samples(20.1)
  assert.equal(npmComparison(r).failures, 2)
})

test('trusted PR renderer accepts only known platforms and matching, validated numeric samples', () => {
  const run = { head_sha: headSha, pull_requests: [{ base: { sha: baseSha } }] }
  const r = report()
  const text = buildComment(run, [r])
  assert.match(text, /合并提交.*cccccccccccc/)
  assert.match(text, /Core 下载 12\.00 MiB → 12\.00 MiB.*安装 38\.00 MiB → 38\.00 MiB/)
  for (const change of [{ headSha: revision }, { baseSha: revision }, { revision: '@evil' },
    { platform: '@evil' }, { full: {} }]) {
    assert.doesNotMatch(buildComment(run, [{ ...r, ...change }]), /@evil|cccccccccccc/)
  }
  r.core.head.apiMs[0][0] = '@evil'
  assert.doesNotMatch(buildComment(run, [r]), /@evil|cccccccccccc/)
})

test('select the right CI run for the PR, repository and revision, including a fork', () => {
  const options = { event: 'pull_request', sha: headSha, repo: 123, number: 3, branch: 'feature' }
  const run = { id: 47, event: 'pull_request', head_sha: headSha, head_repository: { id: 123 },
    head_branch: 'feature', pull_requests: [] }
  assert.equal(pickRun([{ ...run, head_repository: { id: 9 } }, { ...run, head_sha: revision },
    { ...run, pull_requests: [{ number: 4 }] }, run], options)?.id, 47)
  assert.doesNotThrow(() => validateRevision({ baseSha, headSha, revision }, baseSha, headSha))
  assert.throws(() => validateRevision({ baseSha: revision, headSha, revision }, baseSha, headSha))
  assert.throws(() => validateRevision({ baseSha, headSha: revision, revision }, baseSha, headSha))
  assert.throws(() => validateRevision({ baseSha, headSha, revision }, baseSha, headSha, headSha))
})

test('duplicate CI runs for one head use the newest non-cancelled run in either API order', () => {
  const options = { event: 'pull_request', sha: headSha, repo: 123, number: 38, branch: 'feature' }
  const run = { event: options.event, head_sha: headSha, head_repository: { id: 123 },
    head_branch: options.branch, pull_requests: [{ number: 38 }] }
  const cancelled = { ...run, id: 49, conclusion: 'cancelled' }
  const current = { ...run, id: 48, status: 'in_progress' }
  const old = { ...run, id: 47, conclusion: 'success' }
  assert.equal(pickRun([cancelled, current, old], options), current)
  assert.equal(pickRun([old, current, cancelled], options), current)
  assert.equal(pickRun([cancelled], options), undefined)
})

test('CI selection waits for the exact platform, never blocks on a missing base, requires the head', async () => {
  const ref = { sha: headSha, repo: { id: 7 }, ref: 'feature' }
  const name = 'npm-consumer-win32-x64-msvc'
  const run = { id: 14, head_repository: ref.repo, head_branch: ref.ref, head_sha: ref.sha, status: 'in_progress' }
  let waits = 0
  const pause = async () => { assert.ok(++waits <= 4) }
  const get = async path => {
    if (path.startsWith('workflows/ci.yml/runs?')) {
      assert.ok(path.endsWith('head_sha=' + ref.sha))
      return { workflow_runs: [{ ...run, event: path.includes('event=push') ? 'push' : 'pull_request' }] }
    }
    assert.match(path, /^runs\/14\/artifacts/)
    return { artifacts: [{ name: 'npm-consumer-linux-x64-gnu' }, { name, expired: waits === 0 }] }
  }
  assert.equal(await artifactRun(ref, 'pull_request', 8, name, get, pause), 14)
  assert.equal(waits, 1)
  assert.equal(await artifactRun(ref, 'push', null, 'absent', get, pause), undefined)
  run.status = 'completed'
  await assert.rejects(artifactRun(ref, 'pull_request', 8, 'absent', get, pause), /Missing/)
})

test('restoreCore extracts legacy JS and addon archives into a separate checkout with spaces', t => {
  const root = mkdtempSync(join(tmpdir(), 'wake core restore-'))
  t.after(() => rmSync(root, { recursive: true, force: true }))
  const source = join(root, 'base checkout')
  const artifacts = join(root, 'CI archives')
  const version = '0.0.1'
  const { suffix } = hostPlatform()
  const addon = 'wake.' + suffix + '.node'
  const files = [['wake', 'dist/entry.js', 'legacy JS'], ['wake-' + suffix, addon, 'legacy addon']]
  for (const [pkg, entry, content] of files) {
    const file = join(artifacts, 'package', entry)
    mkdirSync(dirname(file), { recursive: true })
    writeFileSync(file, content)
    execFileSync('tar', ['-czf', 'crab-dev-' + pkg + '-' + version + '.tgz', 'package/' + entry.split('/')[0]],
      { cwd: artifacts })
    mkdirSync(join(source, 'npm', pkg), { recursive: true })
    const core = pkg.replace('wake', 'wake-core')
    mkdirSync(join(source, 'npm', core))
    writeFileSync(join(source, 'npm', core, 'package.json'), JSON.stringify({ name: '@crab-dev/' + core, version }))
  }
  mkdirSync(join(source, 'scripts/build'), { recursive: true })
  writeFileSync(join(source, 'scripts/build/stage-core.mjs'), `
    import { cpSync } from 'node:fs'
    const suffix = process.argv[2]
    const path = suffix ? '-' + suffix + '/wake.' + suffix + '.node' : '/dist'
    cpSync('npm/wake' + path, 'npm/wake-core' + path, { recursive: true })
  `)
  restoreCore(artifacts, source, version)
  for (const [pkg, entry, content] of files) {
    const filename = 'crab-dev-' + pkg.replace('wake', 'wake-core') + '-' + version + '.tgz'
    assert.equal(execFileSync('tar', ['-xOf', filename, 'package/' + entry], { cwd: artifacts, encoding: 'utf8' }), content)
  }
})

test('legacy external tarballs are rehashed and cannot silently become estimates', t => {
  const cache = mkdtempSync(join(tmpdir(), 'wake-cache-'))
  t.after(() => rmSync(cache, { recursive: true, force: true }))
  const bytes = Buffer.from('real archive body')
  const hash = createHash('sha512').update(bytes).digest()
  const hex = hash.toString('hex')
  const path = join(cache, '_cacache', 'content-v2', 'sha512', hex.slice(0, 2), hex.slice(2, 4), hex.slice(4))
  const integrity = 'sha512-' + hash.toString('base64')
  mkdirSync(dirname(path), { recursive: true })
  writeFileSync(path, bytes)
  assert.equal(cachedArchive(cache, integrity), path)
  writeFileSync(path, 'bad')
  assert.throws(() => cachedArchive(cache, integrity))
  assert.throws(() => cachedArchive(cache, undefined))
})

test('measure both orders, skip warmup and keep every sample', () => {
  const calls = []
  const [a, b] = measurePair(['a', 'b'], key => {
    calls.push(key)
    return { cliMs: calls.length, apiMs: calls.length + 2 }
  })
  assert.equal(calls.length, 30)
  assert.deepEqual(calls.slice(2, 6), ['a', 'b', 'b', 'a'])
  assert.deepEqual(calls.slice(16, 20), ['b', 'a', 'a', 'b'])
  assert.equal(a.cliMs[0][0], 3)
  assert.equal(b.apiMs[1].length, 7)
})

test('fresh CLI and Node processes must both return their own installed version', t => {
  const cwd = mkdtempSync(join(tmpdir(), 'wake-startup-'))
  t.after(() => rmSync(cwd, { recursive: true, force: true }))
  const options = { cwd, name: '@crab-dev/wake', version: '1.2.3' }
  const pkg = join(cwd, 'node_modules', options.name)
  const cli = join(pkg, 'dist/bin/wake.mjs')
  mkdirSync(dirname(cli), { recursive: true })
  writeFileSync(cli, "console.log(process.argv[2] === '--version' ? '1.2.3' : 'invalid')")
  writeFileSync(join(pkg, 'index.js'), "exports.version = () => '1.2.3'")
  const result = sample(options)
  assert.ok(result.cliMs > 0 && result.apiMs > 0)
  writeFileSync(join(pkg, 'index.js'), "exports.version = () => 'wrong'")
  assert.throws(() => sample(options), /wrong/)
  writeFileSync(cli, "console.log('other revision')")
  assert.throws(() => sample(options), /other revision/)
})
