import assert from 'node:assert/strict'
import { mkdirSync, mkdtempSync, readdirSync, readFileSync, rmSync, statSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { parseSyml } from '@yarnpkg/parsers'
import { PLATFORM_CONTRACTS, assertLauncherSize, hostPlatform } from '../shared/native-platforms.mjs'
import { addonMetadata, stageAddon } from '../build/stage-core.mjs'
import { archiveName, isVersionPullRequest, matchesVerifiedPush, publicationOrder, registryHasArchive, waitForArchive } from './npm-release.mjs'
import { test } from 'node:test'
import { plan } from '../ci/plan.mjs'

const workspace = new URL('../../', import.meta.url)
const read = path => readFileSync(new URL(path, workspace), 'utf8')

test('local and CI stable toolchains match the Cargo workspace', () => {
  const version = read('rust-toolchain.toml').match(/^channel = "([\d.]+)"$/m)[1]
  assert.equal(read('Cargo.toml').match(/^rust-version = "([\d.]+)"$/m)[1], version)
  for (const name of readdirSync(new URL('.github/workflows/', workspace))) {
    if (!/\.ya?ml$/.test(name)) continue
    const workflow = read('.github/workflows/' + name)
    for (const [, channel] of workflow.matchAll(/dtolnay\/rust-toolchain@([^\s]+)/g)) {
      if (channel === 'nightly' && workflow.includes('cargo +nightly miri test')) continue
      assert.equal(channel, version, name)
    }
  }
})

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

const workflow = name => parseSyml(read('.github/workflows/' + name + '.yml'))

test('only superseded PR runs are cancelled and performance pushes target canary only', () => {
  for (const name of ['ci', 'vscode-css', 'performance']) {
    const { concurrency } = workflow(name)
    assert.equal(concurrency.group, name + '-${{ github.event.pull_request.number || github.run_id }}')
    assert.equal(concurrency['cancel-in-progress'], "${{ github.event_name == 'pull_request' }}")
  }
  const performance = workflow('performance')
  assert.deepEqual(Object.keys(performance.on).sort(), ['pull_request', 'push', 'schedule', 'workflow_dispatch'])
  assert.deepEqual(performance.on.push, { branches: ['canary'] })
  assert.deepEqual(Object.keys(workflow('performance-scale').on).sort(), ['schedule', 'workflow_dispatch'])
  const comment = workflow('performance-comment')
  assert.deepEqual(comment.on.workflow_run, { workflows: ['Performance'], types: ['completed'] })
  assert.equal(comment.permissions['pull-requests'], 'write')
  assert.equal(performance.permissions.contents, 'read')
  assert.equal(performance.permissions['pull-requests'], undefined)
  const editor = workflow('vscode-css')
  for (const trigger of [editor.on.pull_request, editor.on.push]) {
    assert.ok(trigger.paths.includes('crates/wake_css/**'))
    assert.ok(!trigger.paths.includes('crates/wake_node/**'))
  }
  for (const name of ['package-native', 'package-linux']) {
    assert.equal(editor.jobs[name].if, "github.ref_type == 'tag' || github.event_name == 'workflow_dispatch'")
  }
  assert.deepEqual(editor.jobs['github-release'].needs, ['verify', 'extension-host', 'package-native', 'package-linux'])
})

test('Actions run one stable Node line and retain browser evidence on every release platform', () => {
  for (const file of ['ci', 'performance', 'performance-scale', 'performance-comment', 'vscode-css', 'release-npm', 'release-browser-diagnostics']) {
    for (const job of Object.values(workflow(file).jobs)) {
      assert.equal(job.strategy?.matrix?.node, undefined)
      for (const step of job.steps ?? []) {
        if (step.uses?.startsWith('actions/setup-node@')) {
          assert.equal(step.with['node-version'], '26', file)
          assert.equal(step.with['check-latest'], 'true', file)
        }
        assert.doesNotMatch(step.if ?? '', /matrix\.node/)
      }
    }
  }
  const release = workflow('release-npm')
  for (const name of ['prepublish-smoke', 'smoke']) {
    const job = release.jobs[name]
    assert.deepEqual(job.strategy.matrix.platform.toSorted(), Object.values(PLATFORM_CONTRACTS).map(p => p.suffix).sort())
    assert.equal(job.steps.find(step => step.run?.includes('--stable-readiness blocked')).if, undefined)
    assert.equal(job.steps.find(step => step.with?.name?.startsWith('browser-evidence-')).if, 'always()')
  }
})

test('daily canary and ordinary PRs need only Intel CDP, with full macOS on schedule, opt-in and release', () => {
  const { on, jobs } = workflow('ci')
  assert.deepEqual(on.push.branches, ['canary'])
  assert.ok(on.schedule.some(entry => entry.cron))
  const smoke = jobs['macos-smoke']
  const fullCI = "github.event_name == 'schedule' || github.event_name == 'workflow_dispatch' || contains(github.event.pull_request.title, '[full ci]')"
  assert.equal(smoke.if, "contains(fromJSON(needs.plan.outputs.jobs), 'browser') && (github.event_name == 'push' || (github.event_name == 'pull_request' && !contains(github.event.pull_request.title, '[full ci]')))")
  assert.equal(smoke['runs-on'], 'macos-15-intel')
  assert.equal(smoke.needs, 'plan')
  const commands = smoke.steps.map(step => step.run).join('\n')
  assert.match(commands, /--example system_browser_identity/)
  assert.match(commands, /--target darwin-x64 --identity/)
  assert.match(commands, /cargo test --locked --offline -p wake_test_browser --lib -- --ignored/)
  assert.doesNotMatch(commands, /yarn|prepare-rusty-v8|wake_test |wait-for-ci-builds|wake_browser /)
  assert.ok(!smoke.steps.some(step => step.uses?.startsWith('actions/download-artifact@')))
  const browser = jobs['browser-conformance']
  assert.deepEqual(browser.strategy.matrix.include.map(row => row.target),
    ['win32-x64-msvc', 'linux-x64-gnu'])
  const full = jobs['macos-browser']
  assert.equal(full.if, `inputs.release_macos || ${fullCI}`)
  assert.deepEqual(full.strategy.matrix.include.map(row => row.target).sort(), ['darwin-arm64', 'darwin-x64'])
  assert.equal(smoke.env.WAKE_SYSTEM_BROWSER_PATH,
    full.strategy.matrix.include.find(row => row.target === 'darwin-x64').browser_path)
  assert.deepEqual(full.steps, browser.steps)
  assert.deepEqual(full.permissions, browser.permissions)
  assert.deepEqual(full.env, browser.env)
  assert.equal(jobs['lint-product'].strategy.matrix.os,
    `\${{ fromJSON(inputs.release_macos && '["macos-15"]' || (${fullCI}) && '["ubuntu-latest","windows-latest","macos-15"]' || '["ubuntu-latest","windows-latest"]') }}`)
})

test('release checks both Mac browsers and lint against verified artifacts without rerunning other CI jobs', () => {
  const { on, jobs } = workflow('ci')
  assert.deepEqual(on.workflow_call.inputs.release_macos, { type: 'boolean', required: 'true' })
  const release = workflow('release-npm').jobs
  assert.deepEqual(release['macos-validation'], {
    needs: 'verify',
    permissions: { contents: 'read', actions: 'read' },
    uses: './.github/workflows/ci.yml',
    with: { release_macos: 'true' },
  })
  const artifacts = release.verify.steps.filter(step => step.uses?.startsWith('actions/upload-artifact@'))
    .map(step => step.with.name)
  for (const [name, job] of Object.entries(jobs)) {
    if (name === 'macos-smoke') continue
    if (!['macos-browser', 'lint-product'].includes(name)) {
      if (!job.needs) assert.equal(job.if, '${{ !inputs.release_macos }}', name)
      continue
    }
    assert.equal(job.needs, name === 'lint-product' ? 'plan' : undefined)
    if (name === 'lint-product') assert.match(job.if, /!cancelled\(\) && \(inputs.release_macos \|\|/)
    const checkout = job.steps.find(step => step.uses?.startsWith('actions/checkout@'))
    assert.equal(checkout.with?.ref, undefined) // caller SHA, pinned by prepare-release
    const wait = job.steps.find(step => step.run?.startsWith('node scripts/build/wait-for-ci-builds.mjs'))
    assert.match(wait.if, /!inputs\.release_macos/)
    const downloads = (job.steps ?? []).filter(step => step.uses?.startsWith('actions/download-artifact@'))
    for (const step of downloads) {
      assert.ok(artifacts.includes(step.with.name))
      assert.equal(step.with['run-id'], undefined)
      assert.doesNotMatch(step.if ?? '', /release_macos/)
    }
  }
})

test('CI builds each native package and the portable WASM once and compiles only benchmark targets', () => {
  const { jobs } = workflow('ci')
  const owners = command => Object.entries(jobs).flatMap(([name, job]) =>
    (job.steps ?? []).filter(step => step.run === command).map(() => name))
  assert.deepEqual(owners('corepack yarn native:build --ci'), ['npm-package-artifacts'])
  assert.deepEqual(owners('node scripts/build/build-browser.mjs'), ['browser-compiler'])
  assert.deepEqual(owners('cargo fetch --locked --target x86_64-unknown-linux-gnu --target wasm32-unknown-unknown'), ['browser-compiler'])
  assert.deepEqual(owners('corepack yarn browser:build'), [])
  for (const name of ['npm-package-artifacts', 'browser-conformance']) {
    const { needs, permissions, steps } = jobs[name]
    assert.equal(needs, 'plan')
    assert.deepEqual(permissions, { actions: 'read', contents: 'read' })
    const gate = steps.findIndex(step => step.run === 'node scripts/build/wait-for-ci-builds.mjs')
    const setup = steps.findIndex(step => step.run?.startsWith(name === 'browser-conformance'
      ? 'cargo test --locked --offline -p wake_test_browser' : 'corepack yarn native:build --ci'))
    assert.ok(setup >= 0 && gate > setup)
    assert.equal(steps[gate].env.GITHUB_TOKEN, '${{ github.token }}')
    assert.ok(Number(steps[gate]['timeout-minutes']) > 0)
    for (const artifact of ['wake-js-libraries', 'browser-compiler']) {
      const download = steps.findIndex(step => step.with?.name === artifact)
      assert.ok(download > gate)
      assert.equal(steps[gate].if, name === 'browser-conformance'
        ? "${{ !inputs.release_macos }}" : steps[download].if)
      assert.equal(steps[download].with['run-id'], undefined)
    }
    assert.ok(jobs[name].steps.some(step => step.uses?.startsWith('actions/download-artifact@')
      && step.with.name === 'browser-compiler' && step.with.path === 'npm/wake/dist/browser'))
  }
  assert.equal(jobs['browser-stable-readiness'], undefined)
  const browserSteps = jobs['browser-conformance'].steps
  for (const name of ['browser-stable-readiness-ci', 'browser-evidence-ci-linux-arm64-gnu']) {
    assert.equal(browserSteps.find(step => step.with?.name === name).if, "matrix.target == 'linux-x64-gnu'")
  }
  const worker = jobs['browser-conformance'].steps.find(step => step.name === 'Worker WASM and local preview conformance')
  assert.equal(worker.run, 'cargo test --locked --offline -p wake_browser --test browser -- --ignored --nocapture --test-threads=1')
  const packages = jobs['npm-package-artifacts']
  assert.equal(packages.env.CARGO_PROFILE_RELEASE_LTO, 'false')
  assert.equal(packages.env.CARGO_PROFILE_RELEASE_OPT_LEVEL, 's')
  assert.equal(packages.env.CARGO_PROFILE_RELEASE_CODEGEN_UNITS, '1')
  assert.doesNotMatch(read('.github/workflows/release-npm.yml'), /CARGO_PROFILE_RELEASE_(LTO|OPT_LEVEL|CODEGEN_UNITS)|native:build --ci/)
  assert.deepEqual(plan([]).native.include.map(row => row.platform).sort(), ['linux-x64-gnu', 'win32-x64-msvc'])
  for (const command of ['corepack yarn workspace @crab-dev/wake test', 'corepack yarn pnp:components:check']) {
    assert.equal(packages.steps.find(step => step.run === command).if, "matrix.platform == 'win32-x64-msvc'")
  }
  assert.deepEqual(owners("cargo bench --workspace --bench '*' --locked --offline --no-run"), ['bench-smoke'])
  assert.equal(jobs['bench-smoke'].needs, 'plan')
  assert.ok(!jobs['bench-smoke'].steps.some(step => /corepack|prepare-rusty-v8/.test(step.run)))
})

test('Rust tests and native lint prepare independently and consume only verified JS', () => {
  const { jobs } = workflow('ci')
  for (const name of ['test', 'lint-product']) {
    const { needs, permissions, steps } = jobs[name]
    assert.equal(needs, 'plan')
    assert.deepEqual(permissions, { actions: 'read', contents: 'read' })
    const fetch = steps.findIndex(step => step.run?.startsWith('cargo fetch --locked'))
    const gate = steps.findIndex(step => step.run === 'node scripts/build/wait-for-ci-builds.mjs --js-only')
    const download = steps.findIndex(step => step.with?.name === 'wake-js-libraries')
    const test = steps.findIndex(step => step.run?.startsWith('cargo test '))
    assert.ok(fetch >= 0 && gate > fetch && download > gate && test > download, name)
    assert.equal(steps[gate].env.GITHUB_TOKEN, '${{ github.token }}')
    assert.equal(steps[gate]['timeout-minutes'], '15')
    assert.equal(steps[download].with['run-id'], undefined)
    assert.equal(steps[download].with.path, 'npm')
  }
})

test('native and browser consumers require both successful producers from this run attempt', async () => {
  const { buildsReady, jobsUrl } = await import('../build/wait-for-ci-builds.mjs')
  assert.equal(jobsUrl({
    GITHUB_API_URL: 'https://api.github.com', GITHUB_REPOSITORY: 'owner/repo',
    GITHUB_RUN_ID: '987', GITHUB_RUN_ATTEMPT: '3',
  }), 'https://api.github.com/repos/owner/repo/actions/runs/987/attempts/3/jobs?per_page=100')
  const { jobs } = workflow('ci')
  const js = { name: jobs['yarn-pnp'].name, status: 'completed', conclusion: 'success' }
  const wasm = { ...js, name: jobs['browser-compiler'].name }
  assert.equal(buildsReady([js, wasm]), true)
  assert.equal(buildsReady([js]), false)
  assert.equal(buildsReady([js], ['--js-only']), true)
  assert.equal(buildsReady([wasm], ['--js-only']), false)
  assert.throws(() => buildsReady([js], ['--typo']), /usage/i)
  assert.equal(buildsReady([js, { ...wasm, status: 'in_progress', conclusion: null }]), false)
  for (const conclusion of ['failure', 'skipped', 'cancelled', 'timed_out']) {
    assert.throws(() => buildsReady([{ ...js, conclusion }], ['--js-only']), /Yarn PnP provenance/)
    assert.throws(() => buildsReady([{ ...js, conclusion }]), /Yarn PnP provenance/)
    assert.throws(() => buildsReady([js, { ...wasm, conclusion }]), /Browser compiler/)
  }
})

test('Windows isolates V8 tests with the static MSVC runtime and covers the workspace', () => {
  const { jobs } = workflow('ci')
  assert.equal(jobs.test.strategy.matrix, '${{ fromJSON(needs.plan.outputs.tests) }}')
  const { include } = plan([]).tests
  const v8 = ['wake_ecma_vm', 'wake_js_runtime', 'wake_test', 'wake_test_host']
  const v8Packages = v8.map(pkg => '-p ' + pkg).join(' ')
  const windows = include.filter(row => row.os === 'windows-latest')
  assert.deepEqual(windows.map(row => row.packages).sort(), [
    '--workspace ' + v8.map(pkg => '--exclude ' + pkg).join(' '),
    v8Packages,
  ])
  assert.deepEqual(include.filter(row => row.v8 === true).map(row => row.packages), [v8Packages])
  assert.deepEqual(include.filter(row => row.os === 'ubuntu-latest').map(row => row.packages), ['--workspace'])
  const ordinary = jobs.test.steps.find(step => step.run === 'cargo test ${{ matrix.packages }} --locked --offline')
  assert.equal(ordinary.if, '!matrix.v8')
  assert.equal(ordinary.env.CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_RUSTFLAGS, undefined)
  const isolated = jobs.test.steps.find(step => step.run === 'cargo test ${{ matrix.packages }} --target ${{ matrix.target }} --locked --offline')
  assert.equal(isolated.if, 'matrix.v8')
  assert.equal(isolated.env.CARGO_NET_OFFLINE, 'true')
  assert.equal(isolated.env.CARGO_PROFILE_TEST_DEBUG, '0')
  assert.equal(isolated.env.CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_RUSTFLAGS, '-Ctarget-feature=+crt-static -Dlinker-messages')
})

test('browser conformance targets the MSVC runtime only for Windows V8 tests', () => {
  const { jobs } = workflow('ci')
  const browser = jobs['browser-conformance']
  for (const job of [browser, jobs['macos-browser']]) {
    for (const row of job.strategy.matrix.include) {
      assert.equal(row.v8_target ?? '', row.os === 'windows-latest' ? '--target x86_64-pc-windows-msvc' : '')
    }
  }
  const v8 = browser.steps.filter(step => step.run?.includes('-p wake_test ${{ matrix.v8_target }}'))
  assert.equal(v8.length, 4)
  for (const step of v8) {
    assert.equal(step.env.CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_RUSTFLAGS, '-Ctarget-feature=+crt-static -Dlinker-messages')
  }
})

test('both npm comparisons follow the PR shards without a polling or aggregation job', () => {
  const { benchmark, npm, gate } = workflow('performance').jobs
  assert.match(benchmark.strategy.matrix.shard, /'pull_request' && '\["core","bundler"\]' \|\| '\["all"\]'/)
  assert.ok(benchmark.steps.some(step => step.run?.includes('--shard "${{ matrix.shard }}"')))
  assert.deepEqual(npm.strategy.matrix.include.map(row => row.platform).sort(), ['linux-x64-gnu', 'win32-x64-msvc'])
  assert.equal(gate, undefined)
  assert.equal(workflow('performance').jobs['npm-ready'], undefined)
  assert.equal(npm.needs, 'benchmark')
  assert.equal(npm.if, "github.event_name == 'pull_request'")
  assert.ok(npm.steps.some(step => step.run?.includes('npm-artifacts.mjs')))
  assert.match(benchmark.steps.find(step => step.run?.includes('scripts/performance/*.test.mjs')).if, /schedule/)
})

const rustCache = job => job.steps.find(step => step.uses?.startsWith('Swatinem/rust-cache@'))?.with
const canaryOnly = "${{ github.ref == 'refs/heads/canary' }}"

test('PRs restore Rust dependencies without filling the repository with merge-ref caches', () => {
  for (const file of ['ci', 'performance']) {
    for (const [name, job] of Object.entries(workflow(file).jobs)) {
      for (const step of (job.steps ?? []).filter(step => step.uses?.startsWith('Swatinem/rust-cache@'))) {
        const save = step.with?.['save-if']
        assert.ok(save === canaryOnly || save === 'false', `${file}/${name}`)
      }
    }
  }
})

test('compatible Rust jobs restore the same key with one canary writer', () => {
  const { jobs, env } = workflow('ci')
  const editor = workflow('vscode-css').jobs
  const host = rustCache(jobs.architecture)
  assert.ok(host['shared-key'])
  assert.equal(host['save-if'], canaryOnly)
  for (const name of ['css', 'test262-es2024']) {
    assert.deepEqual(rustCache(jobs[name]), { ...host, 'save-if': 'false' }, name)
  }
  const yarn = rustCache(jobs['yarn-pnp'])
  assert.equal(yarn['save-if'], canaryOnly)
  assert.ok(yarn.key)
  assert.equal(rustCache(jobs.docs), undefined)
  assert.ok(jobs['yarn-pnp'].steps.some(step => step.with?.name === 'docs-cli' && step.uses.startsWith('actions/upload-artifact@')))
  assert.ok(jobs.docs.steps.some(step => step.with?.name === 'docs-cli' && step.uses.startsWith('actions/download-artifact@')))
  assert.ok(jobs.docs.steps.some(step => step.run?.includes('docs-cli/wake" docs build .')))
  assert.deepEqual(rustCache(jobs.test), {
    key: "${{ matrix.v8 && 'wake-test' || 'workspace' }}",
    'save-if': canaryOnly,
  })
  assert.equal(rustCache(jobs['macos-browser']).key, 'browser-${{ matrix.target }}')
  assert.deepEqual(rustCache(jobs['macos-smoke']), {
    'shared-key': 'browser-darwin-x64-macos-browser', 'save-if': 'false',
  })
  assert.deepEqual(rustCache(jobs['bench-smoke']), { 'save-if': canaryOnly })
  for (const name of ['verify', 'extension-host']) {
    assert.equal(editor[name].env?.RUST_BACKTRACE, env.RUST_BACKTRACE, name)
    assert.deepEqual(rustCache(editor[name]), { 'shared-key': 'bench-smoke', 'save-if': 'false' }, name)
  }
  assert.deepEqual(rustCache(workflow('performance').jobs.benchmark), {
    key: 'performance-all', 'save-if': canaryOnly,
  })
})

test('CSS library checks use the CLI built with the test host', () => {
  const { steps } = workflow('ci').jobs.css
  const build = steps.findIndex(step => step.run === 'cargo build -p wake_test_host -p wake_cli --locked --offline')
  const check = steps.findIndex(step => step.run === 'corepack yarn npm:build:check')
  assert.ok(build >= 0 && check > build)
  assert.equal(steps[check].env?.WAKE_CLI, './target/debug/wake')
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
    for (const step of (job.steps ?? []).filter(step => step.uses?.startsWith('actions/checkout@'))) {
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
    .flatMap(step => step.run?.split('\n') ?? [])
    .filter(command => command?.startsWith('corepack yarn ') && command.includes('typecheck'))
  assert.deepEqual(typechecks, [
    'corepack yarn workspace @crab-dev/dependencies typecheck',
    'corepack yarn workspace @crab-dev/federation typecheck',
    'corepack yarn npm:typecheck',
  ])
  assert.equal(publish.if, "github.event_name == 'workflow_run'")
  assert.deepEqual(publish.needs, ['verify', 'audit-tarballs', 'prepublish-smoke', 'macos-validation'])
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
  assert.equal(archiveName('@crab-dev/wake-polyfill', '1.2.3'), 'crab-dev-wake-polyfill-1.2.3.tgz')
  assert.equal(archiveName(main.name, '1.2.3'), 'crab-dev-wake-1.2.3.tgz')
  assert.deepEqual(order.slice(-6), ['@crab-dev/dependencies', '@crab-dev/css', '@crab-dev/aot-dom', '@crab-dev/wake-lint-sdk', main.name, '@crab-dev/federation'])
})

test('the build-only entry installs only version-matched addons, never the browser or test runtime', () => {
  const core = JSON.parse(read('npm/wake-core/package.json'))
  const main = JSON.parse(read('npm/wake/package.json'))
  const order = publicationOrder(main)
  assert.equal(core.version, main.version)
  assert.ok(!core.dependencies?.[main.name])
  assert.deepEqual(Object.keys(core.optionalDependencies).sort(),
    Object.values(PLATFORM_CONTRACTS).map(c => '@crab-dev/wake-core-' + c.suffix).sort())
  for (const { suffix, directory } of Object.values(PLATFORM_CONTRACTS)) {
    const platform = JSON.parse(read(directory + '/package.json'))
    const addon = JSON.parse(read('npm/wake-core-' + suffix + '/package.json'))
    assert.equal(core.optionalDependencies[addon.name], main.version)
    assert.equal(addon.main, platform.main)
    for (const field of ['os', 'cpu', 'libc']) assert.deepEqual(addon[field], platform[field])
    assert.ok(!addon.files.some(file => /test-host|wasm/.test(file)))
    assert.ok(order.indexOf(addon.name) < order.indexOf(core.name))
  }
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

test('every target ships an executable CLI beside its addon with independently verifiable metadata', () => {
  for (const contract of Object.values(PLATFORM_CONTRACTS)) {
    const { suffix, directory, hostPath } = contract
    const cli = suffix.startsWith('win32-') ? 'bin/wake.exe' : 'bin/wake'
    const full = JSON.parse(read(directory + '/package.json'))
    const core = JSON.parse(read('npm/wake-core-' + suffix + '/package.json'))
    assert.equal(contract.cliPath, cli)
    for (const pkg of [full, core]) {
      assert.deepEqual(pkg.files.filter(file => file.startsWith('bin/')), [cli])
      assert.equal(pkg.files.includes(hostPath), pkg === full)
    }
    const addon = Buffer.from('binding')
    const { manifest, sbom } = addonMetadata(contract, core, addon, Buffer.from('CLI'))
    const changed = addonMetadata(contract, core, addon, Buffer.from('new CLI'))
    assert.equal(manifest.cli.file, cli)
    assert.equal(manifest.cli.bytes, 3)
    assert.notEqual(manifest.cli.sha256, changed.manifest.cli.sha256)
    assert.equal(manifest.addon.sha256, changed.manifest.addon.sha256)
    assert.notEqual(sbom.documentNamespace, changed.sbom.documentNamespace)
    assert.deepEqual(sbom.files.map(file => file.fileName), [full.main, './' + cli])
    assert.deepEqual(sbom.files.map(file => file.SPDXID), sbom.documentDescribes)
    assert.equal(sbom.files[1].checksums.find(item => item.algorithm === 'SHA256').checksumValue, manifest.cli.sha256)
  }
})

test('release builds and stages the host from its own platform profile', () => {
  const { jobs } = workflow('release-npm')
  for (const name of ['build-native', 'build-linux']) {
    const native = name === 'build-native'
    const commands = jobs[name].steps.map(step => step.run).filter(Boolean)
    const host = native ? 'node scripts/build/build-test-host.mjs --target ${{ matrix.target }}'
      : 'cargo build -p wake_test_host --release --locked --offline --target ${{ matrix.target }}'
    assert.equal(jobs[name].steps.find(step => step.run === host)?.env?.CARGO_NET_OFFLINE, 'true')
    for (const row of jobs[name].strategy.matrix.include) {
      const windows = row.target === 'x86_64-pc-windows-msvc'
      assert.equal(row.host_binary, windows ? 'wake-test-host.exe' : 'wake-test-host')
      if (native) assert.equal(row.host_profile, windows ? 'test-host' : 'release')
    }
    assert.ok(commands.some(cmd => cmd.includes('cargo build -p wake_launcher --profile distribution --locked --offline --target')))
    assert.ok(commands.some(cmd => cmd.includes('build-native.mjs --addon-only --profile distribution --target')))
    assert.ok(!commands.some(cmd => cmd.includes('WAKE_CLI_PATH')))
    const stage = commands.findIndex(cmd => cmd.includes('stage-test-host.mjs'))
    assert.ok(commands.indexOf(host) < stage)
    assert.match(commands[stage], /--profile distribution/)
    assert.ok(commands[stage].includes(native
      ? '--host target/${{ matrix.target }}/${{ matrix.host_profile }}/${{ matrix.host_binary }}'
      : '--host target/${{ matrix.target }}/release/${{ matrix.host_binary }}'))
    assert.ok(commands.slice(stage + 1).some(cmd => /npm\/.*\/bin\/wake --version/.test(cmd)))
    if (name === 'build-linux') {
      assert.ok(commands.some(cmd => /readelf --version-info .*\/distribution\/wake-launcher /.test(cmd)))
      assert.ok(commands.some(cmd => /readelf --dyn-syms .*wake_cli_main_v1/.test(cmd)))
    } else {
      assert.ok(commands.slice(stage + 1).some(cmd => /bin\/wake\.exe --version/.test(cmd)))
    }
  }
})

test('PR and release exercise both default installations without redirecting the native launcher', () => {
  const ci = workflow('ci').jobs
  const producer = ci['npm-package-artifacts'].steps.map(step => step.run ?? '').join('\n')
  assert.doesNotMatch(producer, /WAKE_CLI_PATH/)
  const pack = ci['npm-package-artifacts'].steps.find(step => step.run === 'corepack yarn npm:pack:check')
  assert.equal(pack.env.WAKE_PACK_ARTIFACTS, 'consumer')
  assert.ok(pack.env.WAKE_PACK_TARGETS.includes('npm/wake-core,npm/wake-core-${{ matrix.platform }}'))
  assert.doesNotMatch(producer, /npm pack /)
  for (const name of ['npm-package-artifacts', 'npm-consumer']) {
    assert.equal(ci[name].strategy.matrix, '${{ fromJSON(needs.plan.outputs.native) }}')
  }
  assert.match(producer, /artifacts\/revision\.json/)
  const smoke = ci['npm-consumer'].steps.find(step => step.run?.includes('check-default-install.mjs'))
  assert.ok(smoke)
  assert.doesNotMatch(smoke.run, /--release-budget/)
  const release = workflow('release-npm').jobs['prepublish-smoke']
  assert.ok(release.steps.some(step => /check-default-install\.mjs .*--release-budget/.test(step.run)))
})

test('the complete and build-only platforms reject an empty or oversized native launcher', () => {
  assertLauncherSize(1024 * 1024)
  for (const size of [undefined, 0, -1, 1024 * 1024 + 1]) {
    assert.throws(() => assertLauncherSize(size), /launcher/i)
  }
})

test('core staging reuses the full native files, keeps Unix permissions, and omits the host', t => {
  const root = mkdtempSync(join(tmpdir(), 'wake-core-staging-'))
  t.after(() => rmSync(root, { recursive: true, force: true }))
  for (const contract of Object.values(PLATFORM_CONTRACTS)) {
    const { suffix, cliPath, hostPath, directory } = contract
    const core = 'npm/wake-core-' + suffix
    const pkg = JSON.parse(read(core + '/package.json'))
    const source = join(root, directory)
    const dest = join(root, core)
    mkdirSync(join(source, 'bin'), { recursive: true })
    mkdirSync(join(source, 'test-host'))
    mkdirSync(dest)
    writeFileSync(join(dest, 'package.json'), JSON.stringify(pkg))
    writeFileSync(join(source, pkg.main), 'binding')
    writeFileSync(join(source, cliPath), 'cli')
    writeFileSync(join(source, hostPath), 'host')
    stageAddon(suffix, root)
    assert.equal(readFileSync(join(dest, cliPath), 'utf8'), 'cli')
    assert.equal(readFileSync(join(dest, pkg.main), 'utf8'), 'binding')
    assert.ok(!readdirSync(dest).includes('test-host'))
    if (process.platform !== 'win32' && !cliPath.endsWith('.exe')) {
      assert.equal(statSync(join(dest, cliPath)).mode & 0o111, 0o111)
    }
  }
})

test('AOT DOM is built, audited and installed from the same local release as Wake', () => {
  const main = JSON.parse(read('npm/wake/package.json'))
  const identity = '@crab-dev/aot-dom'
  assert.equal(main.dependencies[identity], main.version)
  assert.ok(publicationOrder(main).indexOf(identity) >= 0)
  assert.match(read('.github/workflows/ci.yml'), /WAKE_PACK_TARGETS: npm\/css,npm\/wake,npm\/aot-dom/)
  const release = workflow('release-npm').jobs
  for (const name of ['pack-root', 'build-native', 'build-linux']) {
    const steps = release[name].steps
    const pack = steps.find(step => step.run === 'corepack yarn npm:pack:check')
    assert.equal(pack.env.WAKE_PACK_ARTIFACTS, 'all')
    assert.equal(pack.env.WAKE_PACK_TARGETS, name === 'pack-root'
      ? 'npm/css,npm/wake,npm/aot-dom,npm/wake-polyfill,npm/wake-lint-sdk,npm/dependencies,npm/federation,npm/wake-core'
      : 'npm/${{ matrix.package_dir }},npm/wake-core-${{ matrix.suffix }}')
    assert.ok(!steps.some(step => step.run?.startsWith('npm pack ')))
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

test('publication waits for exact platform bytes before dependent packages', async t => {
  const lookup = t.mock.method(globalThis, 'fetch')
  const delays = []
  const wait = () => waitForArchive('@crab-dev/wake-core-darwin-arm64', '1.0.0', 'sha512-ok',
    async ms => { delays.push(ms) })
  let calls = 0
  lookup.mock.mockImplementation(async () => ++calls < 3
    ? new Response(null, { status: 404 })
    : Response.json({ dist: { integrity: 'sha512-ok' } }))
  await wait()
  assert.equal(calls, 3)
  assert.equal(delays.length, 2)
  lookup.mock.mockImplementation(async () => Response.json({ dist: { integrity: 'sha512-wrong' } }))
  await assert.rejects(wait(), /differ from the audited tarball/)
  assert.equal(delays.length, 2)
  lookup.mock.mockImplementation(async () => new Response(null, { status: 404 }))
  await assert.rejects(wait(), /not visible/)
})

test('post-publish verification tolerates a delayed registry update without reusing a cached 404', async t => {
  let elapsed = 0
  const urls = new Set()
  t.mock.method(globalThis, 'fetch', async url => {
    const stale = urls.has(url)
    urls.add(url)
    if (stale || elapsed < 90000) return new Response(null, { status: 404 })
    return Response.json({ dist: { integrity: 'sha512-ok' } })
  })
  await waitForArchive('@crab-dev/wake-darwin-arm64', '0.6.0', 'sha512-ok', async ms => { elapsed += ms })
  assert.ok(elapsed >= 90000 && elapsed <= 180000)
})

test('incremental PRs select the same scope in CI, syntax and performance', () => {
  for (const file of ['ci', 'syntax-conformance', 'performance']) {
    assert.equal(workflow(file).jobs.plan.uses, './.github/workflows/ci-plan.yml')
  }
  const { jobs } = workflow('ci')
  assert.equal(jobs.plan.if, '${{ !inputs.release_macos }}')
  for (const [name, job] of Object.entries(jobs)) {
    if (['plan', 'macos-browser', 'npm-consumer'].includes(name)) continue
    assert.match(job.if, /needs.plan.outputs.jobs/, name)
    assert.ok([job.needs].flat().includes('plan'), name)
  }
})

test('VS Code runs standalone release checks unless main CI covers them', () => {
  const steps = workflow('vscode-css').jobs.verify.steps
  const selection = steps.find(step => step.id === 'scope')
  assert.match(selection.if, /pull_request/)
  assert.match(selection.if, /refs\/heads\/canary/)
  for (const task of ['release:check', 'architecture:check']) {
    const check = steps.find(step => step.run === 'corepack yarn ' + task)
    assert.match(check.if, /!contains.*steps.scope.outputs.jobs.*architecture/)
  }
})

test('ARM64 validation shares one lane per run while native builds remain independent', () => {
  const { jobs } = workflow('ci')
  const lane = jobs['macos-browser'].concurrency
  assert.equal(jobs['lint-product'].concurrency.group, lane.group.replace('browser-', 'lint-'))
  assert.match(lane.group, /matrix.os == 'macos-15'/)
  assert.match(lane.group, /github.run_id/)
  assert.match(lane.group, /browser-/)
  assert.equal(lane['cancel-in-progress'], 'false')
  assert.equal(workflow('release-npm').jobs['build-native'].concurrency, undefined)
})

test('release retry has no publishing permissions and only handles trusted canary runs', () => {
  const retry = workflow('release-macos-retry')
  assert.deepEqual(retry.on.workflow_run, {
    workflows: ['Release npm packages'], branches: ['canary'], types: ['completed'],
  })
  assert.deepEqual(retry.permissions, { actions: 'write', checks: 'read', contents: 'read' })
  assert.match(retry.jobs.retry.if, /head_repository.full_name == github.repository/)
  assert.match(retry.jobs.retry.if, /run_attempt < 3/)
  assert.ok(retry.jobs.retry.steps.some(s => s.run === 'node scripts/release/retry-macos.mjs'))
})

test('retry only confirmed capacity failures on the latest unpublished automatic release', async () => {
  const { retryDelay } = await import('./retry-macos.mjs')
  const run = { id: 91, path: '.github/workflows/release-npm.yml', head_repository: { full_name: 'hotlif/wake' },
    head_branch: 'canary', head_sha: 'abc', event: 'workflow_run', status: 'completed', conclusion: 'cancelled', run_attempt: 1 }
  const job = { id: 12, labels: ['macos-15'], name: 'prepublish-smoke (darwin-arm64)', runner_id: 0, conclusion: 'cancelled' }
  const annotations = [
    { annotation_level: 'failure', message: 'The job was not acquired by Runner of type hosted even after multiple attempts' },
    { annotation_level: 'notice', message: 'Due to capacity constraints, jobs targeting macOS arm64 runners may experience longer queue times.' },
  ]
  const delay = (overrides = {}, jobs = [job], notes = annotations) =>
    retryDelay({ ...run, ...overrides }, 'hotlif/wake', 'abc', jobs, () => notes)
  assert.equal(delay({}, [job, { name: 'publish', conclusion: 'skipped' }]), 120)
  assert.equal(delay({ run_attempt: 2, conclusion: 'failure' }), 300)
  for (const overrides of [{ run_attempt: 3 }, { head_sha: 'old' }, { event: 'workflow_dispatch' },
    { status: 'queued' }, { conclusion: 'success' }, { head_repository: { full_name: 'fork/wake' } },
    { head_branch: 'other' }, { path: '.github/workflows/ci.yml' }]) assert.equal(delay(overrides), 0)
  assert.equal(delay({}, []), 0)
  for (const extra of [{ labels: ['macos-15-intel'] }, { runner_id: 33 }, { name: 'publish', conclusion: 'success' },
    { name: 'verify', conclusion: 'failure', labels: ['ubuntu-latest'] }]) {
    assert.equal(delay({}, [job, { ...job, ...extra }]), 0)
  }
  for (const notes of [[], annotations.slice(0, 1), annotations.slice(1),
    [...annotations, { annotation_level: 'failure', message: 'The run was canceled by @hotlif.' }]]) {
    assert.equal(delay({}, [job], notes), 0)
  }
})
