import assert from 'node:assert/strict'
import { execFileSync } from 'node:child_process'
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join, resolve } from 'node:path'
import test from 'node:test'

test('merge diffs preserve renames, special filenames and earlier changes in a PR', t => {
  const cwd = mkdtempSync(join(tmpdir(), 'wake-ci-'))
  t.after(() => rmSync(cwd, { recursive: true, force: true }))
  const git = (...args) => execFileSync('git', args, { cwd, encoding: 'utf8' }).trim()
  git('init', '-q', '-b', 'base')
  git('config', 'user.name', 'CI fixture')
  git('config', 'user.email', 'test@example.invalid')
  const commit = (file, text) => {
    writeFileSync(join(cwd, file), text)
    git('add', '-A')
    git('commit', '-qm', text)
    return git('rev-parse', 'HEAD')
  }
  const base = commit('README.md', 'base')
  git('switch', '-qc', 'topic')
  commit('AGENTS.md', 'first')
  const head = commit('README.md', 'second')
  git('switch', '-q', 'base')
  git('merge', '--no-ff', '-qm', 'merge', 'topic')
  const event = join(cwd, '.git', 'event.json')
  const run = (name, payload, ...args) => {
    writeFileSync(event, JSON.stringify(payload))
    return JSON.parse(execFileSync(process.execPath, [resolve('scripts/ci/plan.mjs'), ...args], {
      cwd, encoding: 'utf8', env: { ...process.env, GITHUB_OUTPUT: '', GITHUB_EVENT_PATH: event, GITHUB_EVENT_NAME: name },
    }))
  }
  const pr = { title: 'docs', base: { sha: base }, head: { sha: head } }
  assert.equal(run('pull_request', { pull_request: pr }).reason, 'Changed paths: 2')
  assert.ok(run('pull_request', { pull_request: { ...pr, title: '[FULL CI]' } }).jobs.includes('full'))
  assert.ok(run('pull_request', { pull_request: { ...pr, head: { sha: base } } }).jobs.includes('full'))
  assert.ok(run('schedule', {}).jobs.includes('full'))
  assert.ok(run('push', { before: base }).jobs.includes('full'))
  assert.deepEqual(run('push', { before: base }, '--scope-push').jobs, ['content'])
  assert.ok(run('merge_group', {}).jobs.includes('full'))
  git('switch', '-qc', 'code')
  const code = commit('Cargo.toml', 'shared build input')
  git('switch', '-q', 'base')
  const previous = git('rev-parse', 'HEAD')
  git('merge', '--no-ff', '-qm', 'merge code', 'code')
  const codePr = { title: 'build', base: { sha: previous }, head: { sha: code } }
  assert.deepEqual(run('pull_request', { pull_request: codePr }).jobs, ['fast', 'js'])
  assert.ok(run('pull_request', { pull_request: { ...codePr, title: '[full ci]' } }).jobs.includes('native'))
  git('mv', 'README.md', 'unexpected file.md')
  git('commit', '-qm', 'rename')
  assert.ok(run('push', {}, '--diff', 'HEAD^', 'HEAD').jobs.includes('full'))
  git('mv', 'unexpected file.md', 'README.md')
  git('commit', '-qm', 'reverse')
  assert.equal(run('push', {}, '--diff', 'HEAD^', 'HEAD').reason, 'Unclassified change')
})

test('native build and consumer receive the same serialized matrix through Actions', t => {
  const cwd = mkdtempSync(join(tmpdir(), 'wake-output-'))
  t.after(() => rmSync(cwd, { recursive: true, force: true }))
  const output = join(cwd, 'outputs')
  const summary = join(cwd, 'summary')
  execFileSync(process.execPath, [resolve('scripts/ci/plan.mjs'), '--paths',
    'scripts/conformance/check-typescript-checker.mjs'], {
    cwd, env: { ...process.env, GITHUB_OUTPUT: output, GITHUB_STEP_SUMMARY: summary },
  })
  const outputs = Object.fromEntries(readFileSync(output, 'utf8').trim().split('\n').map(line => {
    const separator = line.indexOf('=')
    return [line.slice(0, separator), JSON.parse(line.slice(separator + 1))]
  }))
  assert.deepEqual(outputs.native.include.map(row => row.platform), ['linux-x64-gnu'])
  assert.ok(outputs.jobs.includes('native'))
  assert.match(readFileSync(summary, 'utf8'), /Native: linux-x64-gnu/)
})
