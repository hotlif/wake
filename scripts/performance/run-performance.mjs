import { spawnSync } from 'node:child_process'
import {
  appendFileSync,
  copyFileSync,
  existsSync,
  mkdirSync,
  mkdtempSync,
  readFileSync,
  readdirSync,
  rmSync,
  writeFileSync,
} from 'node:fs'
import { dirname, join, resolve } from 'node:path'
import { fileURLToPath } from 'node:url'
import { availableParallelism, cpus, totalmem } from 'node:os'
import { createHash } from 'node:crypto'
import { isDeepStrictEqual } from 'node:util'
import { applicationEntries, measureApplications, sampleEstimate } from './northstar-app.mjs'

import {
  PERFORMANCE_SCHEMA,
  evaluateReport,
  renderMarkdown,
} from './performance-report.mjs'

const root = resolve(import.meta.dirname, '../..')
const CRITERION_BASELINE = 'wake-base'
const PROBE_SCHEMA = 'wake.performance-equivalence.v1'
const PROBE_CASES = ['bundle_2k', 'missing_dependency']
const northstarSpec = {
  package: 'wake_bundler', bench: 'northstar', filter: 'northstar/',
  gateIds: ['northstar/edit_config', 'northstar/edit_16_operations', 'northstar/dev_config', 'northstar/dev_config_map'],
  fixture: ['generate.mjs', 'profile.mjs', 'verify-project.mjs', 'expected/project.json', 'expected/checksum.txt'],
}
export const keyBenchmarks = [
  { package: 'wake_ecma_lexer', bench: 'lexer', filter: 'lexer/tokenize' },
  { package: 'wake_ecma_parser', bench: 'parser', filter: 'parser/parse_module' },
  {
    package: 'wake_lint_core',
    bench: 'lint',
    filter: 'lint/lint_text',
    gateIds: ['lint/lint_text/16384', 'lint/lint_text/131072'],
  },
  { package: 'wake_compiler', bench: 'transpile', filter: 'compiler/transpile_tsx_module' },
  { package: 'wake_dataflow_engine', bench: 'engine', filter: 'shallow_green/request_1000_memoized' },
  { package: 'wake_resolver', bench: 'resolve', filter: 'resolve_os/', gateIds: ['resolve_os/cold', 'resolve_os/warm_cached'] },
  { package: 'wake_bundler', bench: 'bundle', filter: 'bundle_2k/cold' },
  { package: 'wake_bundler', bench: 'bundle', filter: 'bundle_2k/incremental_cached' },
  { package: 'wake_bundler', bench: 'bundle', filter: 'bundle_2k/edit_one' },
  northstarSpec,
]
const fullBenchmarks = [
  { package: 'wake_common', bench: 'interner' },
  { package: 'wake_ecma_lexer', bench: 'lexer' },
  { package: 'wake_ecma_parser', bench: 'parser' },
  { package: 'wake_lint_core', bench: 'lint' },
  { package: 'wake_compiler', bench: 'transpile' },
  { package: 'wake_dataflow_engine', bench: 'engine' },
  { package: 'wake_resolver', bench: 'resolve' },
  { package: 'wake_bundler', bench: 'bundle' },
  northstarSpec,
]

const fixtureRoot = join(root, 'fixtures', '2k-modules')

// Use the head generator for both revisions. The temporary base worktree owns cleanup.
export function prepareNorthstar(parent, files = northstarSpec.fixture) {
  const dir = mkdtempSync(join(parent, 'northstar-'))
  mkdirSync(join(dir, 'expected'))
  for (const file of files) copyFileSync(join(fixtureRoot, file), join(dir, file))
  command(process.execPath, [join(dir, 'verify-project.mjs')])
  return join(dir, 'input')
}

// The first PR also needs a real before measurement. Install only the new
// harness into the disposable checkout, never any implementation from head.
export function bootstrapNorthstar(worktree) {
  const crate = join(worktree, 'crates/wake_bundler')
  const bench = join(crate, 'benches/northstar.rs')
  if (existsSync(bench)) return
  copyFileSync(join(root, 'crates/wake_bundler/benches/northstar.rs'), bench)
  appendFileSync(join(crate, 'Cargo.toml'), '\n[[bench]]\nname = "northstar"\nharness = false\n')
}

export function benchmarkPlan(mode, shard = 'all') {
  if (mode === 'full' && shard === 'all') return { specs: fullBenchmarks, probe: true }
  if (mode !== 'key' || !['all', 'core', 'bundler'].includes(shard)) {
    throw new Error('Only key benchmarks can be split into core and bundler shards')
  }
  const specs = shard === 'all' ? keyBenchmarks : keyBenchmarks.filter(spec =>
    (spec.package === 'wake_bundler') === (shard === 'bundler'))
  return { specs, probe: shard !== 'core' }
}

function gateIdsFor(spec) {
  return spec.gateIds ?? [spec.filter]
}

export function keyRetestSpecsForIds(ids) {
  const remaining = new Set(ids)
  const specs = keyBenchmarks.filter((spec) => gateIdsFor(spec).some((id) => remaining.has(id)))
  for (const spec of specs) {
    for (const id of gateIdsFor(spec)) remaining.delete(id)
  }
  if (remaining.size > 0) {
    throw new Error(`no benchmark command registered for ${[...remaining].join(', ')}`)
  }
  return specs
}

function parseArgs(args) {
  const parsed = {}
  for (let index = 0; index < args.length; index += 2) {
    if (!args[index]?.startsWith('--') || args[index + 1] === undefined) {
      throw new Error(`invalid argument ${args[index] ?? ''}`)
    }
    parsed[args[index].slice(2)] = args[index + 1]
  }
  return parsed
}

function command(program, args, options = {}) {
  console.log(`> ${program} ${args.join(' ')}`)
  const result = spawnSync(program, args, {
    cwd: options.cwd ?? root,
    env: { ...process.env, ...options.env },
    encoding: options.capture ? 'utf8' : undefined,
    stdio: options.capture ? 'pipe' : 'inherit',
    maxBuffer: options.maxBuffer ?? 1024 * 1024,
  })
  if (result.error) throw result.error
  if (result.status !== 0) {
    const detail = options.capture ? `\n${result.stderr || result.stdout}` : ''
    throw new Error(`${program} exited with status ${result.status}${detail}`)
  }
  return options.capture ? result.stdout.trim() : ''
}

// A fresh checkout of the base can have newer mtimes than the head. Never let
// Cargo satisfy the second build or equivalence probe with the first one's files.
export function measurementPlan(baseWorktree, targetDir, outputDir, northstarInput) {
  const run = (name, target) => ({
    targetDir: target,
    northstarInput,
    criterionDir: join(outputDir, 'criterion', name),
    args: ['--save-baseline', CRITERION_BASELINE],
  })
  return {
    base: run('base', join(baseWorktree, 'target')),
    head: run('head', targetDir),
    retest: run('retest', targetDir),
  }
}

function cargoBench(worktree, spec, run) {
  const args = [
    'bench',
    '--locked',
    '--manifest-path', join(worktree, 'Cargo.toml'),
    '-p', spec.package,
    ...(spec.package === 'wake_dataflow_engine' ? ['--features', 'incremental'] : []),
    '--bench', spec.bench,
    '--',
  ]
  if (spec.filter) args.push(spec.filter)
  args.push(...run.args)
  command('cargo', args, {
    env: {
      CARGO_TARGET_DIR: run.targetDir,
      CRITERION_HOME: run.criterionDir,
      ...(spec.fixture && { WAKE_NORTHSTAR_INPUT: run.northstarInput }),
      CARGO_NET_OFFLINE: 'true',
    },
  })
}

export function criterionStats({ times, iters }) {
  if (times.length !== iters.length) throw new Error('incomplete Criterion samples')
  return sampleEstimate(times.map((time, i) => time / iters[i])).stats
}

function readCriterionSnapshot(directory, snapshot) {
  const benchmarks = new Map()
  if (!existsSync(directory)) return benchmarks
  function visit(current) {
    for (const entry of readdirSync(current, { withFileTypes: true })) {
      if (!entry.isDirectory()) continue
      const path = join(current, entry.name)
      if (entry.name === snapshot) {
        const benchmarkPath = join(path, 'benchmark.json')
        const estimatePath = join(path, 'estimates.json')
        if (!existsSync(benchmarkPath) || !existsSync(estimatePath)) continue
        const metadata = JSON.parse(readFileSync(benchmarkPath, 'utf8'))
        const estimate = JSON.parse(readFileSync(estimatePath, 'utf8'))
        estimate.stats = criterionStats(JSON.parse(readFileSync(join(path, 'sample.json'), 'utf8')))
        benchmarks.set(metadata.full_id, estimate)
      } else {
        visit(path)
      }
    }
  }
  visit(directory)
  return benchmarks
}

export function reportEntries(base, head, gatedIds, definitionDigests = new Map()) {
  const ids = [...new Set([...base.keys(), ...head.keys(), ...gatedIds])].sort()
  return ids.map((id) => ({
    id,
    gate: gatedIds.has(id),
    base: base.get(id),
    head: head.get(id),
    ...(definitionDigests.has(id) ? { definitionSha256: definitionDigests.get(id) } : {}),
    ...(!base.has(id) && !head.has(id)
      ? { error: 'no Criterion measurement in either revision' }
      : {}),
  }))
}

function digest(value) {
  return createHash('sha256').update(JSON.stringify(value)).digest('hex')
}

export function compareProbeResults(base, head) {
  if (base?.schemaVersion !== PROBE_SCHEMA || head?.schemaVersion !== PROBE_SCHEMA
      || !Array.isArray(base.cases) || !Array.isArray(head.cases)) {
    return { status: 'unavailable', reason: `probe data must use ${PROBE_SCHEMA}`, cases: [] }
  }
  const baseCases = new Map(base.cases.map((item) => [item.id, item]))
  const headCases = new Map(head.cases.map((item) => [item.id, item]))
  if (baseCases.size !== PROBE_CASES.length || headCases.size !== PROBE_CASES.length
      || base.cases.length !== PROBE_CASES.length || head.cases.length !== PROBE_CASES.length
      || PROBE_CASES.some((id) => !baseCases.has(id) || !headCases.has(id))) {
    return { status: 'unavailable', reason: 'probe cases are missing or duplicated', cases: [] }
  }
  const cases = PROBE_CASES.map((id) => {
    const before = baseCases.get(id)
    const after = headCases.get(id)
    if (!Object.hasOwn(before, 'output') || !Array.isArray(before.diagnostics)
        || !Object.hasOwn(after, 'output') || !Array.isArray(after.diagnostics)) {
      return null
    }
    return {
      id,
      outputEqual: isDeepStrictEqual(before.output, after.output),
      diagnosticsEqual: isDeepStrictEqual(before.diagnostics, after.diagnostics),
      baseOutputSha256: digest(before.output),
      headOutputSha256: digest(after.output),
      baseDiagnosticsSha256: digest(before.diagnostics),
      headDiagnosticsSha256: digest(after.diagnostics),
    }
  })
  if (cases.includes(null)) {
    return { status: 'unavailable', reason: 'probe output or diagnostics are missing', cases: [] }
  }
  return {
    status: cases.every(({ outputEqual, diagnosticsEqual }) => outputEqual && diagnosticsEqual)
      ? 'equivalent' : 'different',
    cases,
  }
}

function runEquivalenceProbe(baseWorktree, plan, outputDir) {
  const relative = join('crates', 'wake_bundler', 'examples', 'performance_equivalence.rs')
  const baseProbe = join(baseWorktree, relative)
  const probeDir = join(outputDir, 'equivalence')
  mkdirSync(dirname(baseProbe), { recursive: true })
  mkdirSync(probeDir, { recursive: true })
  copyFileSync(join(root, relative), baseProbe)
  const run = (worktree, targetDir) => command('cargo', [
    'run', '--quiet', '--release', '--locked', '--offline',
    '--manifest-path', join(worktree, 'Cargo.toml'),
    '-p', 'wake_bundler', '--example', 'performance_equivalence',
  ], {
    capture: true,
    maxBuffer: 32 * 1024 * 1024,
    env: { CARGO_TARGET_DIR: targetDir, CARGO_NET_OFFLINE: 'true', CARGO_INCREMENTAL: '0' },
  })
  try {
    const base = JSON.parse(run(baseWorktree, plan.base.targetDir))
    writeFileSync(join(probeDir, 'base.json'), `${JSON.stringify(base, null, 2)}\n`)
    const head = JSON.parse(run(root, plan.head.targetDir))
    writeFileSync(join(probeDir, 'head.json'), `${JSON.stringify(head, null, 2)}\n`)
    return compareProbeResults(base, head)
  } catch (error) {
    writeFileSync(join(probeDir, 'error.txt'), `${error.stack ?? error.message}\n`)
    return { status: 'unavailable', reason: 'probe compilation, execution, or JSON parsing failed; see equivalence/error.txt', cases: [] }
  }
}

function benchProfile(manifest) {
  const lines = readFileSync(manifest, 'utf8').split(/\r?\n/)
  const start = lines.findIndex((line) => line.trim() === '[profile.bench]')
  if (start === -1) return ''
  let end = start + 1
  while (end < lines.length && !/^\s*\[.+\]\s*$/.test(lines[end])) end += 1
  return lines.slice(start, end).join('\n').trim()
}

export function benchmarkDefinitionSha256(spec) {
  const hash = createHash('sha256')
  hash.update('wake-benchmark-definition-v1\0')
  hash.update(benchProfile(join(root, 'Cargo.toml')))
  hash.update('\0')
  hash.update(readFileSync(join(root, 'Cargo.lock')))
  hash.update('\0')
  hash.update(readFileSync(join(root, 'crates', spec.package, 'benches', `${spec.bench}.rs`)))
  for (const file of spec.fixture ?? []) {
    hash.update('\0' + file + '\0')
    hash.update(readFileSync(join(fixtureRoot, file)))
  }
  return hash.digest('hex')
}

function baselineCompatibility(baseWorktree, specs) {
  const reasons = []
  if (benchProfile(join(baseWorktree, 'Cargo.toml')) !== benchProfile(join(root, 'Cargo.toml'))) {
    reasons.push('the Cargo bench profile changed')
  }
  for (const spec of specs) {
    const relative = join('crates', spec.package, 'benches', `${spec.bench}.rs`)
    const basePath = join(baseWorktree, relative)
    const headPath = join(root, relative)
    if (!existsSync(basePath) || !existsSync(headPath)
      || readFileSync(basePath, 'utf8') !== readFileSync(headPath, 'utf8')) {
      reasons.push(`${relative} changed`)
    }
  }
  return { compatible: reasons.length === 0, reasons: [...new Set(reasons)] }
}

function writeFailure(outputDir, error) {
  mkdirSync(outputDir, { recursive: true })
  writeFileSync(join(outputDir, 'summary.md'), `# Wake performance report\n\nBenchmark infrastructure failed: ${error.message}\n`)
  writeFileSync(join(outputDir, 'error.txt'), `${error.stack ?? error.message}\n`)
}

async function compareApplications(worktree, plan, outputDir, raw) {
  const binaries = [worktree, root].map((dir, index) => {
    const target = index ? plan.head.targetDir : plan.base.targetDir
    command('cargo', ['build', '--locked', '--offline', '--release', '-p', 'wake_cli'], {
      cwd: dir, env: { CARGO_TARGET_DIR: target, CARGO_NET_OFFLINE: 'true' },
    })
    return join(target, 'release', process.platform === 'win32' ? 'wake.exe' : 'wake')
  })
  const count = process.env.WAKE_PERF_LONG === '1' ? 100 : 20
  const definition = createHash('sha256').update(benchmarkDefinitionSha256(northstarSpec)).update(String(count))
  for (const path of ['scripts/performance/northstar-app.mjs', 'benchmarks/bundlers/resources.py', 'fixtures/2k-modules/wake.config.toml']) {
    definition.update(readFileSync(join(root, path)))
  }
  const definitionSha256 = definition.digest('hex')
  const sample = async reverse => {
    const rows = await measureApplications(worktree, plan.head.northstarInput, binaries, reverse, count)
    writeFileSync(join(outputDir, reverse ? 'application-retest.json' : 'application.json'), JSON.stringify(rows))
    return applicationEntries(rows).map(entry => ({ ...entry, definitionSha256 }))
  }
  const entries = await sample(false)
  const candidates = evaluateReport({ ...raw, benchmarks: entries }).benchmarks
    .filter(item => item.gate && item.first?.changePercent >= raw.failureThresholdPercent)
  if (raw.mode === 'pull-request' && candidates.length) {
    const retest = await sample(true)
    for (const { id } of candidates) {
      const item = entries.find(row => row.id === id)
      const repeat = retest.find(row => row.id === id)
      item.retest = repeat.head
      item.retestBase = repeat.base
    }
  }
  raw.benchmarks.push(...entries)
}

export async function runPerformance(args = process.argv.slice(2)) {
  const options = parseArgs(args)
  const mode = options.mode ?? 'key'
  const { specs, probe } = benchmarkPlan(mode, options.shard)

  const headRef = options.head ?? 'HEAD'
  const headSha = command('git', ['rev-parse', headRef], { capture: true })
  const baseRef = options.base ?? `${headSha}^`
  const baseSha = command('git', ['rev-parse', baseRef], { capture: true })
  const outputDir = resolve(options.output ?? join(root, '.wake-performance'))
  const targetDir = resolve(process.env.CARGO_TARGET_DIR ?? join(root, 'target'))
  const tempRoot = resolve(process.env.RUNNER_TEMP ?? join(root, '.tmp'))
  const baseWorktree = join(tempRoot, `wake-performance-base-${process.pid}`)
  const gatedIds = new Set(mode === 'key' ? specs.flatMap(gateIdsFor) : [])

  rmSync(outputDir, { recursive: true, force: true })
  mkdirSync(outputDir, { recursive: true })
  mkdirSync(tempRoot, { recursive: true })

  let worktreeAdded = false
  try {
    command('git', ['worktree', 'add', '--detach', baseWorktree, baseSha])
    worktreeAdded = true
    const northstar = specs.find(spec => spec.bench === 'northstar')
    if (northstar) bootstrapNorthstar(baseWorktree)
    const input = northstar && prepareNorthstar(baseWorktree, northstar.fixture)
    const plan = measurementPlan(baseWorktree, targetDir, outputDir, input)
    command('cargo', ['fetch', '--locked', '--manifest-path', join(baseWorktree, 'Cargo.toml')])
    command('cargo', ['fetch', '--locked', '--manifest-path', join(root, 'Cargo.toml')])

    // A benchmark added in the current revision has no executable base. Keep it
    // in the report as `new` instead of failing the whole comparison before the
    // compatibility check can explain why the result is report-only.
    const baseSpecs = specs.filter((spec) =>
      existsSync(join(baseWorktree, 'crates', spec.package, 'Cargo.toml'))
      && existsSync(join(baseWorktree, 'crates', spec.package, 'benches', `${spec.bench}.rs`)),
    )
    for (const spec of baseSpecs) {
      cargoBench(baseWorktree, spec, plan.base)
    }
    const base = readCriterionSnapshot(plan.base.criterionDir, CRITERION_BASELINE)

    const definitionDigests = new Map()
    for (const spec of specs) {
      const existingIds = new Set(readCriterionSnapshot(plan.head.criterionDir, CRITERION_BASELINE).keys())
      cargoBench(root, spec, plan.head)
      for (const id of readCriterionSnapshot(plan.head.criterionDir, CRITERION_BASELINE).keys()) {
        if (!existingIds.has(id)) definitionDigests.set(id, benchmarkDefinitionSha256(spec))
      }
    }
    const head = readCriterionSnapshot(plan.head.criterionDir, CRITERION_BASELINE)
    const compatibility = baselineCompatibility(baseWorktree, specs)
    const raw = {
      schemaVersion: PERFORMANCE_SCHEMA,
      mode: mode === 'key' ? 'pull-request' : 'trend',
      baseSha,
      headSha,
      warningThresholdPercent: 5,
      failureThresholdPercent: 15,
      enforce: mode === 'key' && compatibility.compatible,
      baselineCompatibility: compatibility,
      environment: {
        rustc: command('rustc', ['-Vv'], { capture: true }),
        runnerOs: process.env.RUNNER_OS ?? process.platform,
        runnerArch: process.env.RUNNER_ARCH ?? process.arch,
        runnerImageVersion: process.env.ImageVersion ?? null,
        cpuModel: cpus()[0]?.model ?? null,
        logicalCpuCount: availableParallelism(),
        totalMemoryBytes: totalmem(),
        node: process.version,
      },
      benchmarks: reportEntries(base, head, gatedIds, definitionDigests),
    }

    const first = evaluateReport(raw)
    const candidates = first.benchmarks.filter((benchmark) =>
      benchmark.gate && benchmark.first?.changePercent >= raw.failureThresholdPercent)
    const candidateIds = new Set(candidates.map(({ id }) => id))
    for (const spec of keyRetestSpecsForIds(candidateIds)) {
      cargoBench(root, spec, plan.retest)
      const retested = readCriterionSnapshot(plan.retest.criterionDir, CRITERION_BASELINE)
      for (const id of gateIdsFor(spec)) {
        if (candidateIds.has(id)) {
          raw.benchmarks.find((benchmark) => benchmark.id === id).retest = retested.get(id)
        }
      }
    }

    if (probe) {
      raw.requireOutputEquivalence = mode === 'key'
      raw.outputEquivalence = runEquivalenceProbe(baseWorktree, plan, outputDir)
    }

    if (northstar) {
      try {
        await compareApplications(baseWorktree, plan, outputDir, raw)
      } catch (error) {
        // Preserve completed Criterion measurements even if the CLI or dev server failed.
        writeFileSync(join(outputDir, 'application-error.txt'), String(error.stack ?? error))
        raw.benchmarks.push({
          id: 'northstar_app', gate: true, error: 'Application measurement failed, see application-error.txt',
        })
      }
    }
    const report = evaluateReport(raw)
    writeFileSync(join(outputDir, 'report.json'), `${JSON.stringify(report, null, 2)}\n`)
    writeFileSync(join(outputDir, 'summary.md'), renderMarkdown(report))
    if (existsSync(join(outputDir, 'application-error.txt'))) return 1
    return report.failed ? 2 : 0
  } catch (error) {
    writeFailure(outputDir, error)
    throw error
  } finally {
    if (worktreeAdded) command('git', ['worktree', 'remove', '--force', baseWorktree])
  }
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  try {
    process.exitCode = await runPerformance()
  } catch (error) {
    console.error(error.stack ?? error.message)
    process.exitCode = 1
  }
}
