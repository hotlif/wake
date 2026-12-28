import { plan } from '../ci/plan.mjs'
import { existsSync, readFileSync, readdirSync } from 'node:fs'
import { resolve } from 'node:path'

import { PLATFORM_CONTRACTS, launcherMaxBytes } from '../shared/native-platforms.mjs'
import { expectedPlatformFiles } from '../shared/native-package-contract.mjs'
import { readSystemBrowserConformanceManifest } from '../conformance/check-system-browser-conformance.mjs'

const root = resolve(import.meta.dirname, '../..')
const npmRoot = resolve(root, 'npm')
const workflowPath = resolve(root, '.github/workflows/release-npm.yml')
const workflow = readFileSync(workflowPath, 'utf8').replaceAll('\r\n', '\n')
const ciWorkflow = readFileSync(resolve(root, '.github/workflows/ci.yml'), 'utf8').replaceAll('\r\n', '\n')
const npmConsumerScript = readFileSync(
  resolve(root, 'scripts/release/check-npm-consumer.mjs'),
  'utf8',
)
const npmPackScript = readFileSync(resolve(root, 'scripts/release/check-npm-packs.mjs'), 'utf8')
const browserManifest = readSystemBrowserConformanceManifest()
const vscodeWorkflow = readFileSync(
  resolve(root, '.github/workflows/vscode-css.yml'),
  'utf8',
)

const releaseJobs = [...workflow.matchAll(/^  ([a-zA-Z0-9_-]+):\r?$/gm)]
const ciJobs = [...ciWorkflow.matchAll(/^  ([a-zA-Z0-9_-]+):\r?$/gm)]
const vscodeJobs = [...vscodeWorkflow.matchAll(/^  ([a-zA-Z0-9_-]+):\r?$/gm)]
function releaseJob(name) {
  const matches = releaseJobs.filter((match) => match[1] === name)
  if (matches.length !== 1) {
    throw new Error(`release-npm.yml must define exactly one ${name} job; found ${matches.length}`)
  }
  const match = matches[0]
  const index = releaseJobs.indexOf(match)
  const end = releaseJobs[index + 1]?.index ?? workflow.length
  return { index: match.index, source: workflow.slice(match.index, end) }
}

function ciJob(name) {
  const matches = ciJobs.filter((match) => match[1] === name)
  if (matches.length !== 1) {
    throw new Error(`ci.yml must define exactly one ${name} job; found ${matches.length}`)
  }
  const match = matches[0]
  const index = ciJobs.indexOf(match)
  const end = ciJobs[index + 1]?.index ?? ciWorkflow.length
  return { index: match.index, source: ciWorkflow.slice(match.index, end) }
}

function vscodeJob(name) {
  const matches = vscodeJobs.filter((match) => match[1] === name)
  if (matches.length !== 1) {
    throw new Error(`vscode-css.yml must define exactly one ${name} job; found ${matches.length}`)
  }
  const match = matches[0]
  const index = vscodeJobs.indexOf(match)
  const end = vscodeJobs[index + 1]?.index ?? vscodeWorkflow.length
  return { index: match.index, source: vscodeWorkflow.slice(match.index, end) }
}

function requireOrderedVscodeJobMarkers(name, source, markers) {
  let previous = -1
  for (const marker of markers) {
    const index = source.indexOf(marker)
    if (index <= previous) {
      throw new Error(`vscode-css.yml ${name} job must order ${marker} after its preceding gate`)
    }
    previous = index
  }
}

function requireJobMarkers(name, source, markers) {
  for (const marker of markers) {
    if (!source.includes(marker)) {
      throw new Error(`release-npm.yml ${name} job is missing contract marker ${marker}`)
    }
  }
}

function requireOrderedJobMarkers(name, source, markers) {
  let previous = -1
  for (const marker of markers) {
    const index = source.indexOf(marker)
    if (index <= previous) {
      throw new Error(`release-npm.yml ${name} job must order ${marker} after its preceding gate`)
    }
    previous = index
  }
}

function requireUnconditionalShellStep(name, source, stepName) {
  const pattern = new RegExp(
    `- name: ${escapeRegExp(stepName)}\\r?\\n\\s+shell:`,
  )
  if (!pattern.test(source)) {
    throw new Error(`${name} must run ${stepName} unconditionally for every matrix cell`)
  }
}

function escapeRegExp(value) {
  return value.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')
}

function requireBrowserMatrix(name, source, { targetKey, runnerKey, rustTargetKey }) {
  for (const [target, targetPolicy] of Object.entries(browserManifest.targets)) {
    const policy = targetPolicy.experimental
    if (targetKey === 'target' && policy.mode === 'unavailable') {
      requireJobMarkers(name, source, [
        '--target ' + target + ' --unavailable true',
        'name: browser-evidence-ci-' + target,
      ])
      continue
    }
    const lines = [
      `- ${targetKey}: ${target}`,
      `${runnerKey}: ${targetPolicy.runner}`,
    ]
    if (rustTargetKey) lines.push(`${rustTargetKey}: ${targetPolicy.rustTarget}`)
    lines.push(`browser_evidence: ${policy.mode}`)
    if (policy.mode.startsWith('reviewed-major-')) {
      lines.push(`browser_majors: '${policy.majors.join(',')}'`)
    } else if (policy.mode !== 'unavailable') {
      lines.push(`browser_major: ${policy.major}`)
    }
    if (target === 'darwin-x64') {
      lines.push("browser_path: '/Applications/Google Chrome for Testing.app/Contents/MacOS/Google Chrome for Testing'")
    }
    const row = lines
      .map((line, index) => index === 0
        ? escapeRegExp(line)
        : `\\s+${escapeRegExp(line)}`)
      .join('\\r?\\n')
    if (!new RegExp(row).test(source)) {
      throw new Error(`${name} is missing the manifest-backed ${target} browser evidence row`)
    }
  }
}

const packages = readdirSync(npmRoot, { withFileTypes: true })
  .filter((entry) => entry.isDirectory())
  .map((entry) => {
    const manifestPath = resolve(npmRoot, entry.name, 'package.json')
    if (!existsSync(manifestPath)) return undefined
    const manifest = JSON.parse(readFileSync(manifestPath, 'utf8'))
    return { directory: `npm/${entry.name}`, directoryName: entry.name, manifest }
  })
  .filter((entry) => entry && entry.manifest.private !== true)
  .sort((left, right) => left.manifest.name.localeCompare(right.manifest.name))

if (packages.length === 0) {
  throw new Error('No publishable npm packages were discovered under npm/*')
}
for (const required of [
  'node scripts/build/stage-test-host.mjs',
  'node scripts/build/prepare-rusty-v8.mjs',
  'package/test-host/wake-test-host',
  'package/bin/wake',
  'wake_cli_main_v1',
  'test "$launcher_size" -le ' + launcherMaxBytes,
  '33554432',
  'package/native-manifest.json',
  'package/sbom.spdx.json',
  'package/THIRD_PARTY_LICENSES.txt',
  'node scripts/release/verify-native-package.mjs',
  'node scripts/conformance/check-system-browser-conformance.test.mjs',
  'check-system-browser-conformance.mjs',
  '67108864',
  '58720256',
  '201326592',
  'AOT DOM browser and screenshot smoke',
  'visual.browser.test.mjs',
  "toMatchScreenshot('published-ready')",
]) {
  if (!workflow.includes(required)) {
    throw new Error(`release-npm.yml is missing release contract marker ${required}`)
  }
}

const verifyJob = releaseJob('verify')
const buildNativeJob = releaseJob('build-native')
const buildLinuxJob = releaseJob('build-linux')
const auditTarballsJob = releaseJob('audit-tarballs')
const prepublishSmokeJob = releaseJob('prepublish-smoke')
const publishJob = releaseJob('publish')
const registrySmokeJob = releaseJob('smoke')
const ciYarnPnpJob = ciJob('yarn-pnp')
const ciNpmPackageArtifactsJob = ciJob('npm-package-artifacts')
const ciNpmConsumerJob = ciJob('npm-consumer')
const ciBrowserJob = ciJob('browser-conformance').source
const ciMacBrowserJob = ciJob('macos-browser').source
const packRootJob = releaseJob('pack-root')
requireJobMarkers('audit-tarballs', auditTarballsJob.source, [
  '4194304', 'dist/browser/wake_browser.wasm', 'dist/browser-wasm.mjs', 'verifyBrowserArtifact',
])
requireJobMarkers('verify', verifyJob.source, [
  'runs-on: ubuntu-24.04', 'WAKE_BROWSER_PACKAGE_DIR', 'WAKE_BROWSER_WASM_PATH',
  '--example system_browser_identity', '--target linux-x64-gnu', '-p wake_browser --test browser -- --ignored',
])
requireOrderedJobMarkers('verify', verifyJob.source, [
  'wasm32-unknown-unknown', 'corepack yarn browser:build', 'corepack yarn npm:pack:check',
  '--example system_browser_identity',
  'node -r ./.pnp.cjs scripts/conformance/check-aot-dom-consumer.mjs',
  'name: browser-compiler',
])
requireOrderedJobMarkers('pack-root', packRootJob.source, [
  'name: browser-compiler', 'path: npm/wake/dist/browser', 'corepack yarn npm:pack:check', 'WAKE_PACK_ARTIFACTS: all',
])
requireOrderedJobMarkers('ci browser-compiler', ciJob('browser-compiler').source, [
  'targets: wasm32-unknown-unknown',
  'cargo fetch --locked --target x86_64-unknown-linux-gnu --target wasm32-unknown-unknown',
  'node scripts/build/build-browser.mjs',
  'actions/upload-artifact@v7',
  'name: browser-compiler',
  'path: npm/wake/dist/browser/wake_browser.wasm',
  'if-no-files-found: error',
])
requireOrderedJobMarkers('ci browser-conformance', ciBrowserJob, [
  'cargo test --locked --offline -p wake_test_browser --lib',
  'node scripts/build/wait-for-ci-builds.mjs',
  'name: wake-js-libraries',
  'name: browser-compiler',
  'path: npm/wake/dist/browser',
  '-p wake_browser --test browser -- --ignored',
  'WAKE_BROWSER_WASM_PATH: ${{ github.workspace }}/npm/wake/dist/browser/wake_browser.wasm',
  'cargo build --locked --offline -p wake_test_host -p wake_cli',
  'node -r ./.pnp.cjs scripts/conformance/check-aot-dom-consumer.mjs',
])
if (!(ciNpmPackageArtifactsJob.index < ciNpmConsumerJob.index
  && ciNpmConsumerJob.index < ciJob('architecture').index)) {
  throw new Error('ci.yml must place npm-consumer after npm-package-artifacts and before architecture')
}
if (verifyJob.index >= buildNativeJob.index) {
  throw new Error('release-npm.yml must place verify before build-native')
}
if (!(auditTarballsJob.index < prepublishSmokeJob.index
  && prepublishSmokeJob.index < publishJob.index)) {
  throw new Error('local tarball smoke must run after audit-tarballs and before publish')
}
let yarnPnpMarkerIndex = -1
for (const marker of [
  'actions/checkout@v7',
  'actions/setup-node@v7',
  'node-version: 26',
  'npm install --global corepack@0.37.0',
  'corepack yarn install --immutable --check-cache',
  'corepack yarn lock:check',
  'corepack yarn versions:check',
  'corepack yarn npm:build\n',
  'node --test npm/aot-dom/bench/production-budget.test.mjs scripts/conformance/check-aot-dom-peers.test.mjs',
  'node npm/aot-dom/bench/production.mjs ./target/debug/wake',
  'name: wake-js-libraries',
  'corepack yarn pnp:conformance:check',
]) {
  const index = ciYarnPnpJob.source.indexOf(marker)
  if (index <= yarnPnpMarkerIndex) {
    throw new Error(`ci.yml yarn-pnp job must order ${marker} after its preceding gate`)
  }
  yarnPnpMarkerIndex = index
}
if (ciYarnPnpJob.source.includes('npm ci')) {
  throw new Error('ci.yml yarn-pnp job must not use npm for source installation')
}
let npmArtifactMarkerIndex = -1
for (const marker of [
  'matrix: ${{ fromJSON(needs.plan.outputs.native) }}',
  'corepack yarn install --immutable --check-cache',
  'cargo fetch --locked',
  'node scripts/build/prepare-rusty-v8.mjs --target ${{ matrix.target }}',
  'corepack yarn native:build',
  'git diff --exit-code -- Cargo.lock',
  'node scripts/build/stage-test-host.mjs --package-dir npm/${{ matrix.package_dir }}',
  'node scripts/build/stage-core.mjs ${{ matrix.platform }}',
  'node scripts/build/wait-for-ci-builds.mjs',
  'name: wake-js-libraries',
  'name: browser-compiler',
  'path: npm/wake/dist/browser',
  'corepack yarn npm:pack:check',
  'WAKE_PACK_ARTIFACTS: consumer',
  'WAKE_PACK_TARGETS: npm/css,npm/wake,npm/aot-dom,npm/wake-polyfill,npm/dependencies,npm/federation,npm/${{ matrix.package_dir }},npm/wake-core,npm/wake-core-${{ matrix.platform }}',
  'corepack yarn workspace @crab-dev/wake test\n',
  'node --test npm/css/test/realm.node.mjs',
  'corepack yarn workspace @crab-dev/wake typecheck',
  'corepack yarn workspace @crab-dev/aot-dom test',
  'corepack yarn workspace @crab-dev/aot-dom typecheck',
  'node scripts/performance/check-startup.mjs',
  'corepack yarn pnp:components:check',
  'node scripts/release/pack-npm-lock-platforms.mjs --artifacts artifacts --exclude ${{ matrix.platform }}',
  'artifacts/revision.json',
  'name: npm-consumer-${{ matrix.platform }}',
]) {
  const index = ciNpmPackageArtifactsJob.source.indexOf(marker)
  if (index <= npmArtifactMarkerIndex) {
    throw new Error(`ci.yml npm-package-artifacts must order ${marker} after its preceding gate`)
  }
  npmArtifactMarkerIndex = index
}
if (ciNpmPackageArtifactsJob.source.includes('cargo fetch --locked --target')) {
  throw new Error('ci.yml npm-package-artifacts must fetch the complete graph before offline napi metadata')
}

for (const marker of [
  'needs: [plan, npm-package-artifacts]',
  'matrix: ${{ fromJSON(needs.plan.outputs.native) }}',
  'node-version: 26',
  'name: npm-consumer-${{ matrix.platform }}',
  'Clean npm ci consumer outside the PnP source tree',
  'node scripts/release/check-default-install.mjs ${{ matrix.platform }}',
  'node scripts/release/check-core-consumer.mjs ${{ matrix.platform }}',
  'node scripts/release/check-npm-consumer.mjs',
  'WAKE_NPM_PROJECT: ${{ runner.temp }}/wake-npm-consumer',
]) {
  if (!ciNpmConsumerJob.source.includes(marker)) {
    throw new Error(`ci.yml npm-consumer is missing contract marker ${marker}`)
  }
}
const nativePlatforms = plan([]).native.include
for (const [os, platform, target] of [
  ['windows-latest', 'win32-x64-msvc', 'x86_64-pc-windows-msvc'],
  ['ubuntu-latest', 'linux-x64-gnu', 'x86_64-unknown-linux-gnu'],
]) {
  if (!nativePlatforms.some(row => row.os === os && row.platform === platform &&
    row.target === target && row.package_dir === 'wake-' + platform)) {
    throw new Error('Missing CI package and consumer platform ' + platform)
  }
}
for (const forbidden of ['corepack', 'yarn install', 'cargo ', 'npm pack', 'WAKE_NATIVE_PATH', 'WAKE_CLI_PATH']) {
  if (ciNpmConsumerJob.source.includes(forbidden)) {
    throw new Error(`ci.yml npm-consumer must not use source/build fallback ${forbidden}`)
  }
}
for (const marker of [
  "['install', '--package-lock-only'",
  "['ci', ...ciArguments]",
  "['run', 'typecheck']",
  'optionalPlatformArchives',
  'assertNoPnpAncestor(project)',
  "join(project, 'node_modules')",
  'WAKE_NPM_WORKSPACE_CLASSIC',
  'node_modules/wake-npm-consumer-shared',
  "'@crab-dev/wake/federation'",
  "'@crab-dev/wake/federation/dom'",
  "join(project, 'consumer.ts')",
  "'@crab-dev/aot-dom': fileDependency(project, archives.dom)",
  "'@crab-dev/aot-dom', archiveNames.dom",
  "join(project, 'tsconfig.json')",
  'skipLibCheck: false',
  "join(project, 'node_modules', '@crab-dev', 'wake', 'dist', 'bin', 'wake.mjs')",
  "[wakeCli, '--version']",
  "[wakeCli, 'test'",
]) {
  if (!npmConsumerScript.includes(marker)) {
    throw new Error(`check-npm-consumer.mjs is missing contract marker ${marker}`)
  }
}
const wakeManifest = packages.find(pkg => pkg.manifest.name === '@crab-dev/wake')?.manifest
if (
  wakeManifest?.scripts?.['test:federation']
  !== 'node --test test/federation.test.mjs test/federation-dom.test.mjs'
) {
  throw new Error('@crab-dev/wake test:federation must own the source-tree Federation runtime gate')
}
const sandbox = packages.find(pkg => pkg.manifest.name === '@crab-dev/federation')?.manifest
if (sandbox) {
  for (const gate of ['test', 'typecheck', 'test:browser']) {
    if (!sandbox.scripts?.[gate] || !workflow.includes(`corepack yarn workspace ${sandbox.name} ${gate}\n`)) {
      throw new Error(`Missing sandbox release gate ${gate}`)
    }
  }
  for (const field of ['dependencies', 'optionalDependencies', 'peerDependencies']) {
    if (wakeManifest[field]?.[sandbox.name]) throw new Error('Wake must not require the sandbox runtime')
  }
}
for (const marker of [
  'publicPackageFiles(packageManifest)',
  "'./federation'",
  "'./federation/dom'",
  'The main package tarball is missing public target',
]) {
  if (!npmPackScript.includes(marker)) {
    throw new Error(`check-npm-packs.mjs is missing public tarball contract marker ${marker}`)
  }
}
for (const name of [
  'architecture',
  'clippy',
  'test262-es2024',
  'typescript-7',
  'docs',
  'css',
]) {
  if (!ciJob(name).source.includes('needs: [plan, yarn-pnp]')) {
    throw new Error(`ci.yml ${name} job must depend on yarn-pnp before source installation`)
  }
}
for (const job of ['npm-package-artifacts', 'architecture', 'clippy', 'test', 'lint-product', 'browser-conformance', 'docs', 'css']) {
  if (!ciJob(job).source.includes('name: wake-js-libraries')) {
    throw new Error(`ci.yml ${job} must restore the built npm libraries`)
  }
}
for (const job of ['build-native', 'pack-root']) {
  requireJobMarkers(job, releaseJob(job).source, ['name: wake-js-libraries', 'path: npm'])
}
requireOrderedJobMarkers('verify', verifyJob.source, [
  'actions/setup-node@v7',
  'npm install --global corepack@0.37.0',
  'corepack yarn install --immutable --check-cache',
  'corepack yarn lock:check',
  'corepack yarn npm:build\n',
  'node --test npm/aot-dom/bench/production-budget.test.mjs scripts/conformance/check-aot-dom-peers.test.mjs',
  'node npm/aot-dom/bench/production.mjs ./target/debug/wake',
  'name: wake-js-libraries',
  'corepack yarn pnp:conformance:check',
  'corepack yarn release:check',
  'corepack yarn workspace @crab-dev/wake test:federation',
  'corepack yarn npm:typecheck\n',
  'corepack yarn npm:pack:check',
])
requireOrderedJobMarkers('audit-tarballs', auditTarballsJob.source, [
  'actions/setup-node@v7',
  'node-version: 26',
  'corepack yarn install --immutable --check-cache',
  'node scripts/release/verify-native-package.mjs',
])
requireJobMarkers('verify', verifyJob.source, [
  'cargo fetch --locked',
  'node scripts/build/prepare-rusty-v8.mjs --target x86_64-unknown-linux-gnu',
  'cargo test --workspace --locked --offline',
  'cargo clippy --workspace --all-targets --locked --offline -- -D warnings',
  'cargo build -p wake_test_host -p wake_cli --locked --offline',
  './target/debug/wake test npm/css/test/runtime.test.mjs --serial',
  './target/debug/wake test npm/aot-dom/test/*.test.mjs --environment dom --serial',
  'node --test npm/css/test/realm.node.mjs',
  'WAKE_PACK_TARGETS: npm/css,npm/wake,npm/aot-dom',
])
requireJobMarkers('audit-tarballs', auditTarballsJob.source, [
  'dist/bin/wake.mjs',
  'dist/index.cjs dist/index.mjs types/index.d.ts',
  'dist/federation.mjs types/federation.d.ts',
  'dist/federation-dom.mjs types/federation-dom.d.ts',
  'dist/test-dom.cjs dist/test-dom.mjs types/test-dom.d.ts',
  'dist/internal/components-runtime.mjs types/internal/components-runtime.d.ts',
])
if (/workspace @crab-dev\/css test|corepack yarn npm:test\b/.test(verifyJob.source)) {
  throw new Error('release verify must use the freshly built Wake CLI and host for CSS tests')
}
const nativeHostBuild = 'node scripts/build/build-test-host.mjs --target ${{ matrix.target }}'
const linuxHostBuild = 'cargo build -p wake_test_host --release --locked --offline --target ${{ matrix.target }}'
for (const [name, job, lockMarkers] of [
  ['build-native', buildNativeJob, [
    'git diff --exit-code -- Cargo.lock',
  ]],
  ['build-linux', buildLinuxJob, [
    'cp Cargo.lock "$RUNNER_TEMP/Cargo.lock.before"',
    'cmp Cargo.lock "$RUNNER_TEMP/Cargo.lock.before"',
  ]],
]) {
  requireOrderedJobMarkers(name, job.source, [
    'cargo fetch --locked',
    'node scripts/build/prepare-rusty-v8.mjs --target ${{ matrix.target }}',
    ...lockMarkers.slice(0, -1),
    name === 'build-native' ? nativeHostBuild : linuxHostBuild,
    'cargo build -p wake_launcher --profile distribution --locked --offline --target ${{ matrix.target }}',
    'corepack yarn node scripts/build/build-native.mjs --addon-only --profile distribution --target ${{ matrix.target }}',
    lockMarkers.at(-1),
    'node scripts/build/stage-test-host.mjs',
    name === 'build-native'
      ? '--host target/${{ matrix.target }}/${{ matrix.host_profile }}/${{ matrix.host_binary }}'
      : '--host target/${{ matrix.target }}/release/${{ matrix.host_binary }}',
    'npm/${{ matrix.package_dir }}/bin/wake --version',
  ])
  if (job.source.includes('cargo fetch --locked --target')) {
    throw new Error(`${name} must fetch the complete locked graph before offline napi metadata`)
  }
}
requireJobMarkers('prepublish-smoke', prepublishSmokeJob.source, [
  'needs: [verify, audit-tarballs]',
  'platform: [win32-x64-msvc, linux-x64-gnu, linux-arm64-gnu, darwin-x64, darwin-arm64]',
  'runner: windows-latest',
  'runner: ubuntu-24.04',
  'runner: ubuntu-24.04-arm',
  'runner: macos-15-intel',
  'runner: macos-15',
  'pattern: npm-*',
  'actions/checkout@v7',
  'node-version: 26',
  "Clean install this build's local tarballs",
  'WAKE_NPM_ARTIFACTS: ${{ github.workspace }}/artifacts',
  'Select external npm consumer project',
  'WAKE_NPM_PROJECT=%s\\n',
  '$RUNNER_TEMP/wake-npm-consumer',
  'node scripts/release/check-default-install.mjs ${{ matrix.platform }} artifacts --release-budget',
  'node scripts/release/check-core-consumer.mjs ${{ matrix.platform }}',
  'node scripts/release/check-npm-consumer.mjs',
  'Wake Test CLI, runTests and TestContext smoke',
  'cd "$WAKE_NPM_PROJECT"',
  'node node_modules/@crab-dev/wake/dist/bin/wake.mjs test smoke.test.mjs --serial',
  'runTests(options)',
  'createTestContext(options)',
  'context.startWatch()',
  'await watchComplete',
  'TestContext watch smoke failed',
  "event.watching ? 'watchRunStart' : 'runStart'",
  'watchLifecycleValid',
  'context.stopWatch()',
  'await context.close()',
  'Select a system Chrome, Edge or Chromium',
  "if: matrix.browser_evidence != 'unavailable'",
  "if: matrix.browser_evidence == 'unavailable'",
  'ubuntu-24.04-arm',
  'WAKE_RELEASE_BROWSER_PATH',
  'Reviewed system browser is unavailable at $WAKE_RELEASE_BROWSER_PATH',
  'AOT DOM browser and screenshot smoke from local tarballs',
  "toMatchScreenshot('local-ready')",
  '--browser-path "$WAKE_RELEASE_BROWSER_PATH"',
  '--reporter json',
  '--output browser-result.json',
  '--target "${{ matrix.platform }}"',
  '--result browser-result.json',
  '--unavailable true',
  '--stable-readiness blocked',
  'browser-evidence-prepublish-${{ matrix.platform }}',
  '${{ runner.temp }}/wake-browser-evidence.json',
  '${{ runner.temp }}/wake-browser-stable-readiness.json',
])
if (prepublishSmokeJob.source.includes('continue-on-error')) {
  throw new Error('prepublish local tarball smoke must never continue on error')
}
if (prepublishSmokeJob.source.includes('npm publish') || prepublishSmokeJob.source.includes('npm-release.mjs publish')) {
  throw new Error('prepublish local tarball smoke must not mutate the npm registry')
}
for (const forbidden of ['--package-lock=false', 'mkdir local-smoke', 'cd local-smoke']) {
  if (prepublishSmokeJob.source.includes(forbidden)) {
    throw new Error(`prepublish-smoke must use the shared external npm consumer project, not ${forbidden}`)
  }
}
requireUnconditionalShellStep(
  'prepublish-smoke',
  prepublishSmokeJob.source,
  'Wake Test CLI, runTests and TestContext smoke',
)
requireBrowserMatrix('ci.yml full browser matrix', ciBrowserJob + ciMacBrowserJob, {
  targetKey: 'target',
  runnerKey: 'os',
  rustTargetKey: 'rust_target',
})
requireBrowserMatrix('release-npm.yml prepublish-smoke', prepublishSmokeJob.source, {
  targetKey: 'platform',
  runnerKey: 'runner',
})
requireBrowserMatrix('release-npm.yml smoke', registrySmokeJob.source, {
  targetKey: 'platform',
  runnerKey: 'runner',
})
requireJobMarkers('ci browser-conformance', ciBrowserJob, [
  "if: matrix.target == 'linux-x64-gnu'",
  'node scripts/conformance/check-system-browser-conformance.test.mjs',
  'cargo test --locked --offline -p wake_test_browser --lib -- --ignored --nocapture --test-threads=1',
  'cargo test --locked --offline -p wake_test ${{ matrix.v8_target }} --lib -- --ignored --nocapture --test-threads=1',
  '--identity "$identity" > "$RUNNER_TEMP/wake-browser-evidence.json"',
  'browser-evidence-ci-${{ matrix.target }}',
])
if (ciBrowserJob.includes('continue-on-error')) {
  throw new Error('CI browser evidence must never continue on error')
}
for (const marker of [
  'name: browser-evidence-ci-linux-arm64-gnu',
  '--stable-readiness blocked > "$RUNNER_TEMP/wake-browser-stable-readiness.json"',
  'browser-stable-readiness-ci',
]) {
  if (!ciWorkflow.includes(marker)) {
    throw new Error(`ci.yml is missing the explicit blocked stable-browser marker ${marker}`)
  }
}
requireJobMarkers('macos-validation', releaseJob('macos-validation').source, [
  'needs: verify',
  'uses: ./.github/workflows/ci.yml',
  'release_macos: true',
])
requireJobMarkers('publish', publishJob.source, [
  'needs: [verify, audit-tarballs, prepublish-smoke, macos-validation]',
  "if: github.event_name == 'workflow_run'",
  'environment: npm-release',
  'node scripts/release/npm-release.mjs publish',
  'NODE_AUTH_TOKEN: ${{ secrets.NPM_TOKEN }}',
])
requireJobMarkers('smoke', registrySmokeJob.source, [
  'needs: publish',
  'node-version: 26',
  'platform: [win32-x64-msvc, linux-x64-gnu, linux-arm64-gnu, darwin-x64, darwin-arm64]',
  'registry-url: https://registry.npmjs.org',
  'Clean registry install without build tools',
  "if: matrix.browser_evidence != 'unavailable'",
  "if: matrix.browser_evidence == 'unavailable'",
  '--browser-path "$WAKE_RELEASE_BROWSER_PATH"',
  '--output browser-result.json',
  '--result browser-result.json',
  '--unavailable true',
  '--stable-readiness blocked',
  'browser-evidence-postpublish-${{ matrix.platform }}',
])
if (registrySmokeJob.source.includes('continue-on-error')) {
  throw new Error('postpublish registry smoke must never continue on error')
}
requireUnconditionalShellStep(
  'smoke',
  registrySmokeJob.source,
  'Clean registry install without build tools',
)
for (const source of [workflow, ciWorkflow]) {
  if (/playwright|puppeteer|chrome-for-testing|setup-chrome|browser-actions/i.test(source)) {
    throw new Error('browser evidence workflows must not install a third-party browser')
  }
}
if (workflow.includes('test-host/node')) {
  throw new Error('release-npm.yml must use the canonical wake-test-host name')
}
for (const [marker, expectedCount] of [
  [nativeHostBuild, 1],
  [linuxHostBuild, 1],
  ['host_profile: test-host', 1],
  ['host_profile: release', 2],
  ['cargo build -p wake_launcher --profile distribution --locked --offline --target ${{ matrix.target }}', 2],
  ['corepack yarn node scripts/build/build-native.mjs --addon-only --profile distribution --target ${{ matrix.target }}', 2],
  ['git diff --exit-code -- Cargo.lock', 1],
  ['cp Cargo.lock "$RUNNER_TEMP/Cargo.lock.before"', 1],
  ['cmp Cargo.lock "$RUNNER_TEMP/Cargo.lock.before"', 1],
  ['archive_details="$(tar -tvzf "$archive")"', 1],
  ['<<<"$archive_details"', 4],
  ['CARGO_NET_OFFLINE: "true"', 8],
]) {
  const count = workflow.split(marker).length - 1
  if (count !== expectedCount) {
    throw new Error(
      `release-npm.yml must contain ${expectedCount} copies of ${marker}; found ${count}`,
    )
  }
}
if (workflow.includes('tar -tvzf "$archive" |')) {
  throw new Error('release tarball audit must consume the complete archive listing before matching')
}

const missing = []
for (const { directory, directoryName, manifest } of packages) {
  if (typeof manifest.name !== 'string' || typeof manifest.version !== 'string') {
    throw new Error(`${directory}/package.json must declare name and version`)
  }
  if (manifest.publishConfig?.access !== 'public') {
    throw new Error(`${manifest.name} must set publishConfig.access to public`)
  }
  if (manifest.publishConfig?.provenance !== true) {
    throw new Error(`${manifest.name} must enable publishConfig.provenance`)
  }
  if (manifest.repository?.type !== 'git'
    || manifest.repository?.url !== 'git+https://github.com/hotlif/wake.git') {
    throw new Error(`${manifest.name} must declare the Wake Git repository for npm provenance`)
  }

  const directoryCovered = (directory.startsWith('npm/wake-core-') && workflow.includes('npm/wake-core-${{ matrix.suffix }}'))
    || workflow.includes(directory)
    || workflow.includes(`package_dir: ${directoryName}`)
  const nameCovered = workflow.includes(`'${manifest.name}'`)
    || workflow.includes(`"${manifest.name}"`)
  if (!directoryCovered || !nameCovered) {
    missing.push(
      `${manifest.name} (${directory}; build=${directoryCovered}; audit=${nameCovered})`,
    )
  }
}

if (missing.length > 0) {
  throw new Error(`npm packages missing automatic release coverage:\n${missing.join('\n')}`)
}

for (const { directory, manifest } of packages) {
  const contract = PLATFORM_CONTRACTS[manifest.name]
  if (!contract) continue
  if (directory !== contract.directory) {
    throw new Error(`${manifest.name} must be published from ${contract.directory}`)
  }
  const expectedFiles = expectedPlatformFiles(manifest, contract)
    .filter((path) => path !== 'package.json')
    .sort()
  const actualFiles = (manifest.files ?? []).slice().sort()
  if (JSON.stringify(actualFiles) !== JSON.stringify(expectedFiles)) {
    throw new Error(
      `${directory} must stage only the canonical CLI, binding, test host, provenance and license files`,
    )
  }
  for (const field of ['dependencies', 'devDependencies', 'optionalDependencies', 'scripts']) {
    if (Object.keys(manifest[field] ?? {}).length !== 0) {
      throw new Error(`${manifest.name} must not declare ${field}`)
    }
  }
}

const wakeLoader = readFileSync(resolve(root, 'npm/wake/dist/loader.cjs'), 'utf8')
if (
  !/(['"])wake-test-host\.exe\1/.test(wakeLoader)
  || !/(['"])wake-test-host\1/.test(wakeLoader)
) {
  throw new Error('npm loader must resolve the canonical wake-test-host basename')
}
if (wakeLoader.includes("'node.exe' : 'node'")) {
  throw new Error('npm loader must not use the retired node test-host basename')
}

const extensionManifest = JSON.parse(
  readFileSync(resolve(root, 'editors/vscode-css/package.json'), 'utf8'),
)
if (extensionManifest.private !== true) {
  throw new Error(
    'editors/vscode-css is distributed as a GitHub VSIX and must be private for npm',
  )
}

const vscodeVerifyJob = vscodeJob('verify')
const vscodeVerifyMarkers = [
  'npm install --global corepack@0.37.0',
  'corepack yarn install --immutable --check-cache',
  'corepack yarn lock:check',
  'cargo fetch --locked',
  'node scripts/build/prepare-rusty-v8.mjs --target x86_64-unknown-linux-gnu',
  'cargo build --release -p wake_test_host -p wake_cli --locked --offline',
  'corepack yarn npm:build',
  'corepack yarn release:check',
  'corepack yarn workspace crab-css check',
  'WAKE_BIN: ${{ github.workspace }}/target/release/wake',
]
requireOrderedVscodeJobMarkers('verify', vscodeVerifyJob.source, vscodeVerifyMarkers)
for (const marker of [
  'CARGO_NET_OFFLINE: "true"',
]) {
  if (!vscodeVerifyJob.source.includes(marker)) {
    throw new Error(`vscode-css.yml verify job is missing contract marker ${marker}`)
  }
}
for (const marker of ["'yarn.lock'", "'.yarnrc.yml'"]) {
  if (!vscodeWorkflow.includes(marker)) {
    throw new Error(`vscode-css.yml must run when ${marker} changes`)
  }
}
if (!vscodeWorkflow.includes("'scripts/conformance/check-yarn-lock.mjs'")) {
  throw new Error('vscode-css.yml must run when the Yarn lock preflight changes')
}
for (const forbidden of ['native:build', 'build-native.mjs', 'napi build', 'stage-test-host']) {
  if (vscodeVerifyJob.source.includes(forbidden)) {
    throw new Error(`vscode-css.yml verify job must not stage the retired Node test path: ${forbidden}`)
  }
}
if (vscodeVerifyJob.source.includes('cargo fetch --locked --target')) {
  throw new Error('vscode-css.yml verify job must fetch the complete lock graph for architecture:check')
}

const vscodeBuildJobs = [
  {
    name: 'extension-host',
    job: vscodeJob('extension-host'),
    fetch: 'cargo fetch --locked --target x86_64-unknown-linux-gnu',
    build: 'cargo build --release -p wake_css_lsp -p wake_cli --locked --offline',
  },
  {
    name: 'package-native',
    job: vscodeJob('package-native'),
    fetch: 'cargo fetch --locked --target ${{ matrix.rust_target }}',
    build: 'cargo build --release -p wake_css_lsp -p wake_cli --target ${{ matrix.rust_target }} --locked --offline',
  },
  {
    name: 'package-linux',
    job: vscodeJob('package-linux'),
    fetch: 'cargo fetch --locked --target ${{ matrix.rust_target }}',
    build: 'cargo build --release -p wake_css_lsp -p wake_cli --target ${{ matrix.rust_target }} --locked --offline',
  },
]
for (const { name, job, fetch, build } of vscodeBuildJobs) {
  requireOrderedVscodeJobMarkers(name, job.source, [
    'corepack yarn install --immutable --check-cache',
    fetch,
    build,
    'CARGO_NET_OFFLINE: "true"',
  ])
  const cargoBuildLines = job.source
    .split(/\r?\n/)
    .filter((line) => line.includes('- run: cargo build'))
  if (cargoBuildLines.length !== 1 || !cargoBuildLines[0].includes('--locked --offline')) {
    throw new Error(`vscode-css.yml ${name} must contain one locked/offline Cargo build`)
  }
  if (job.source.includes('prepare-rusty-v8.mjs')) {
    throw new Error(`vscode-css.yml ${name} must not prepare V8 for CLI-only packaging`)
  }
}

const extensionBuild = readFileSync(
  resolve(root, 'editors/vscode-css/scripts/build.mjs'),
  'utf8',
)
const extensionTestLauncher = readFileSync(
  resolve(root, 'editors/vscode-css/scripts/run-wake-tests.mjs'),
  'utf8',
)
const extensionWakeBinary = readFileSync(
  resolve(root, 'editors/vscode-css/scripts/wake-binary.mjs'),
  'utf8',
)
if (
  extensionManifest.scripts?.check
  !== 'yarn compile && node scripts/run-wake-tests.mjs test/manifest.test.mjs'
) {
  throw new Error('Crab CSS package check must use the first-party Wake test launcher')
}
for (const marker of ['process.env.WAKE_BIN', 'isAbsolute(wakeBinary)', 'statSync(wakeBinary)']) {
  if (!extensionWakeBinary.includes(marker)) {
    throw new Error(`Crab CSS WAKE_BIN resolver is missing contract marker ${marker}`)
  }
}
if (!extensionBuild.includes('spawnSync(wakeBinary, args')) {
  throw new Error('Crab CSS editor build must consume only the explicit WAKE_BIN executable')
}
if (!extensionTestLauncher.includes("spawnSync(wakeBinary, ['test', ...testFiles, '--serial']")) {
  throw new Error('Crab CSS editor tests must execute the explicit Wake CLI in serial mode')
}
for (const [name, source] of [
  ['package check', extensionManifest.scripts?.check ?? ''],
  ['editor build', extensionBuild],
  ['editor test launcher', extensionTestLauncher],
  ['WAKE_BIN resolver', extensionWakeBinary],
]) {
  for (const forbidden of [
    'npm/wake/dist/bin/wake.mjs',
    'node_modules',
    'releaseBinary',
    "'cargo'",
    'http://',
    'https://',
  ]) {
    if (source.includes(forbidden)) {
      throw new Error(`Crab CSS ${name} must not retain a fallback path: ${forbidden}`)
    }
  }
}

const vscodeTargets = [
  'win32-x64',
  'linux-x64',
  'linux-arm64',
  'darwin-x64',
  'darwin-arm64',
]
for (const target of vscodeTargets) {
  if (!vscodeWorkflow.includes(`vsce_target: ${target}`)) {
    throw new Error(`VS Code automatic release is missing target ${target}`)
  }
}
for (const required of [
  "- 'vscode-css-v*'",
  'github-release:',
  'contents: write',
  'Check out release source for provenance',
  'actions/attest-build-provenance@v4',
  'gh release',
  'needs.verify.outputs.version',
  'export WAKE_BIN="$PWD/${{ matrix.wake_binary }}"',
  '--binary "$PWD/${{ matrix.binary }}"',
  '--out "$PWD/artifacts"',
]) {
  if (!vscodeWorkflow.includes(required)) {
    throw new Error(`vscode-css.yml is missing release contract marker ${required}`)
  }
}
for (const forbidden of [
  'vsce publish',
  'VSCE_PAT',
  'vscode-marketplace-release',
  '--azure-credential',
  '--oidc',
]) {
  if (vscodeWorkflow.includes(forbidden)) {
    throw new Error(`vscode-css.yml must not publish to a marketplace: ${forbidden}`)
  }
}
const packageScript = readFileSync(
  resolve(root, 'editors/vscode-css/scripts/package-vsix.mjs'),
  'utf8',
)
if (!packageScript.includes('extensionManifest.version')) {
  throw new Error('VSIX archive names must use the extension manifest version')
}
if (!packageScript.includes("'--no-dependencies'")) {
  throw new Error('Bundled VSIX packaging must disable dependency collection under Yarn PnP')
}
console.log(
  `npm automatic release coverage: ${packages.length}/${packages.length} (${packages.map(({ manifest }) => manifest.name).join(', ')})`,
)
console.log(
  `GitHub VSIX automatic release coverage: ${vscodeTargets.length}/${vscodeTargets.length} (${vscodeTargets.join(', ')})`,
)
