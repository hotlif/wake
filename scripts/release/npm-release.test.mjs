import assert from 'node:assert/strict'
import { mkdirSync, mkdtempSync, readdirSync, readFileSync, rmSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { parseSyml } from '@yarnpkg/parsers'
import { PLATFORM_CONTRACTS, hostPlatform } from '../shared/native-platforms.mjs'
import { isVersionPullRequest, matchesVerifiedPush, publicationOrder, registryHasArchive } from './npm-release.mjs'
import { test } from 'node:test'

const workspace = new URL('../../', import.meta.url)
const read = path => readFileSync(new URL(path, workspace), 'utf8')

test('release versions synchronize outside the fixed group without editing Yarn configuration', async t => {
  const root = mkdtempSync(join(tmpdir(), 'wake-version-'))
  t.after(() => rmSync(root, { recursive: true, force: true }))
  mkdirSync(join(root, 'npm/wake'), { recursive: true })
  mkdirSync(join(root, 'npm/aot-dom/src'), { recursive: true })
  const version = '1.2.3-test.4'
  const get = name => readFileSync(join(root, name), 'utf8')
  for (const name of ['package.json', 'Cargo.toml', 'npm/aot-dom/src/index.ts', '.yarnrc.yml']) {
    writeFileSync(join(root, name), read(name))
  }
  writeFileSync(join(root, 'npm/wake/package.json'), JSON.stringify({ version }))
  const { syncReleaseVersion } = await import('./sync-release-version.mjs')
  const commands = []
  syncReleaseVersion(root, (file, args) => commands.push([file, ...args]))
  const manifest = JSON.parse(get('package.json'))
  assert.equal(manifest.version, version)
  for (const name of ['@crab-dev/css', '@crab-dev/aot-dom']) assert.equal(manifest.dependencies[name], version)
  assert.ok(get('Cargo.toml').includes('version = "' + version + '"'))
  assert.ok(get('npm/aot-dom/src/index.ts').includes("export const version = '" + version + "'"))
  assert.equal(get('.yarnrc.yml'), read('.yarnrc.yml'))
  assert.deepEqual(commands, [
    ['cargo', 'update', '--workspace'],
    ['yarn', 'install', '--mode=update-lockfile'],
    ['yarn', 'install', '--immutable'],
    ['yarn', 'versions:check'],
    ['yarn', 'lock:check'],
  ])
})

test('CI and release jobs use real workspace scripts', () => {
  const root = JSON.parse(read('package.json')).scripts
  const packages = new Map()
  for (const folder of ['npm', 'editors']) {
    for (const entry of readdirSync(new URL(folder, workspace), { withFileTypes: true })) {
      if (!entry.isDirectory()) continue
      const pkg = JSON.parse(read(folder + '/' + entry.name + '/package.json'))
      packages.set(pkg.name, pkg.scripts)
    }
  }
  for (const file of ['ci.yml', 'release-npm.yml', 'vscode-css.yml']) {
    const workflow = parseSyml(read('.github/workflows/' + file))
    for (const job of Object.values(workflow.jobs)) {
      for (const step of job.steps ?? []) {
        const command = step.run ?? ''
        const task = command.match(/^corepack yarn (?:workspace (\S+) )?([\w:-]+)/)
        if (!task) continue
        const [, name, script] = task
        if (!name && !script.includes(':')) continue
        assert.ok((name ? packages.get(name) : root)?.[script], file + ' missing command ' + command)
      }
    }
  }
})

test('npm release consumes successful canary CI and only uses the tested checkout', () => {
  const workflow = parseSyml(read('.github/workflows/release-npm.yml'))
  assert.deepEqual(workflow.on, {
    workflow_run: { workflows: ['CI'], types: ['completed'], branches: ['canary'] },
    workflow_dispatch: null,
  })
  const plan = workflow.jobs['prepare-release']
  for (const guard of [
    "github.event.workflow_run.event == 'push'",
    "github.event.workflow_run.conclusion == 'success'",
    "github.event.workflow_run.head_branch == 'canary'",
    'github.event.workflow_run.head_repository.full_name == github.repository',
    'github.event.workflow_run.head_sha == github.sha',
  ]) assert.ok(plan.if.includes(guard), guard)
  for (const job of Object.values(workflow.jobs)) {
    for (const step of job.steps.filter(step => step.uses?.startsWith('actions/checkout@'))) {
      assert.match(step.with.ref, /^\$\{\{ github\.event\.workflow_run\.head_sha(?: \|\| github\.sha)? \}\}$/)
    }
  }
  const guard = plan.steps.findIndex(step => step.run === 'node scripts/release/npm-release.mjs head')
  const action = plan.steps.find(step => step.uses === 'changesets/action@v2')
  assert.ok(guard >= 0 && plan.steps.indexOf(action) > guard)
  assert.equal(action.if, "steps.verified.outputs.current == 'true'")
  assert.equal(action.with['pr-base-branch'], 'canary')
  assert.equal(action.with['version-script'], 'corepack yarn changeset:version')
  assert.equal(action.with['publish-script'], 'node scripts/release/npm-release.mjs candidate')
  assert.ok(plan.outputs.build.includes("outputs.has-changesets == 'false' && env.WAKE_RELEASE_CANDIDATE == 'true'"))
  assert.equal(workflow.jobs.verify.if, "needs.prepare-release.outputs.build == 'true'")
  const { publish, tag } = workflow.jobs
  const typechecks = workflow.jobs.verify.steps
    .map(step => step.run)
    .filter(command => command?.startsWith('corepack yarn ') && command.includes('typecheck'))
  assert.deepEqual(typechecks, ['corepack yarn npm:typecheck'])
  assert.equal(publish.if, "github.event_name == 'workflow_run'")
  assert.deepEqual(publish.needs, ['verify', 'audit-tarballs', 'prepublish-smoke'])
  assert.ok(publish.steps.some(step => step.run === 'node scripts/release/npm-release.mjs publish'))
  assert.equal(tag.needs, 'publish')
})

test('Changesets and the publisher cover exactly the public Wake npm packages', () => {
  const packages = readdirSync(new URL('npm/', workspace), { withFileTypes: true })
    .filter(entry => entry.isDirectory())
    .map(entry => JSON.parse(read(`npm/${entry.name}/package.json`)))
  const names = packages.filter(pkg => !pkg.private).map(pkg => pkg.name).sort()
  const config = JSON.parse(read('.changeset/config.json'))
  assert.deepEqual(config.fixed.map(group => group.toSorted()), [names])
  assert.equal(config.baseBranch, 'canary')
  assert.deepEqual(config.privatePackages, { version: false, tag: false })
  const main = JSON.parse(read('npm/wake/package.json'))
  const order = publicationOrder(main)
  assert.deepEqual(order.toSorted(), names)
  assert.deepEqual(order.slice(-4), ['@crab-dev/css', '@crab-dev/aot-dom', '@crab-dev/wake-lint-sdk', main.name])
})

test('native hosts select exactly the optional packages declared by Wake', () => {
  const main = JSON.parse(read('npm/wake/package.json'))
  const names = Object.keys(main.optionalDependencies)
  assert.deepEqual(Object.keys(PLATFORM_CONTRACTS).sort(), names.sort())
  for (const name of names) {
    const contract = PLATFORM_CONTRACTS[name]
    const pkg = JSON.parse(read(`${contract.directory}/package.json`))
    assert.equal(pkg.name, name)
    assert.equal(pkg.main, `./wake.${contract.suffix}.node`)
    assert.equal(hostPlatform(pkg.os[0], pkg.cpu[0]), contract)
  }
  assert.equal(hostPlatform('linux', 'ia32'), undefined)
  assert.equal(hostPlatform('freebsd', 'x64'), undefined)
})

test('AOT DOM is built, audited and installed from the same local release as Wake', () => {
  const main = JSON.parse(read('npm/wake/package.json'))
  const identity = '@crab-dev/aot-dom'
  assert.equal(main.dependencies[identity], main.version)
  assert.ok(publicationOrder(main).indexOf(identity) >= 0)
  for (const path of ['.github/workflows/release-npm.yml', '.github/workflows/ci.yml']) {
    const workflow = read(path)
    assert.match(workflow, /npm pack \.\/npm\/aot-dom --ignore-scripts --pack-destination artifacts/)
  }
  const consumer = read('scripts/release/check-npm-consumer.mjs')
  assert.match(consumer, /'@crab-dev\/aot-dom': fileDependency\(project, archives\.dom\)/)
  assert.match(consumer, /'@crab-dev\/aot-dom', archiveNames\.dom/)
  assert.match(read('.github/workflows/release-npm.yml'), /'@crab-dev\/aot-dom'\)/)
})

test('the Actions context, checkout and trusted CI push must agree', () => {
  const repo = 'owner/wake'
  const ci = { conclusion: 'success', event: 'push', head_branch: 'canary', head_repository: { full_name: repo }, head_sha: 'verified' }
  assert.ok(matchesVerifiedPush(ci, repo, 'verified', 'verified'))
  for (const change of [{ conclusion: 'failure' }, { event: 'pull_request' }, { head_branch: 'other' },
    { head_repository: { full_name: 'fork/wake' } }, { head_sha: 'other' }]) {
    assert.equal(matchesVerifiedPush({ ...ci, ...change }, repo, 'verified', 'verified'), false)
  }
  assert.equal(matchesVerifiedPush(ci, repo, 'other', 'verified'), false)
  assert.equal(matchesVerifiedPush(ci, repo, 'verified', 'other'), false)
})

test('only the merged Changesets PR for the version commit authorizes the release', () => {
  const repo = 'owner/wake'
  const pr = { merged_at: '2026-11-18', merge_commit_sha: 'merge', base: { ref: 'canary', repo: { full_name: repo } },
    head: { ref: 'changeset-release/canary', repo: { full_name: repo } } }
  assert.ok(isVersionPullRequest(pr, repo, 'merge'))
  for (const change of [{ merged_at: null }, { merge_commit_sha: 'old' }, { base: { ref: 'main' } },
    { head: { ...pr.head, ref: 'feature' } }, { head: { ...pr.head, repo: { full_name: 'fork/wake' } } }]) {
    assert.equal(isVersionPullRequest({ ...pr, ...change }, repo, 'merge'), false)
  }
})

test('publication skips only identical registry bytes and fails closed on lookup errors', async (t) => {
  const lookup = t.mock.method(globalThis, 'fetch')
  for (const [status, integrity, expected] of [[404, null, false], [200, 'sha512-same', true], [200, 'sha512-other'], [403], [503]]) {
    lookup.mock.mockImplementation(async () => Response.json({ dist: { integrity } }, { status }))
    const result = registryHasArchive('@crab-dev/wake', '1.0.0', 'sha512-same')
    if (expected === undefined) await assert.rejects(result)
    else assert.equal(await result, expected)
  }
})
