import assert from 'node:assert/strict'
import { createHash } from 'node:crypto'
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { dirname, join } from 'node:path'
import test from 'node:test'
import { buildComment } from './pr-comment.mjs'
import { npmComparison } from './npm-report.mjs'
import { artifactRun, pickRun, validateRevision } from './npm-artifacts.mjs'
import { cachedArchive, measurePair, sample } from './npm-compare.mjs'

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
