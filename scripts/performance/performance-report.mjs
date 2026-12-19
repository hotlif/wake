import { readFileSync, writeFileSync } from 'node:fs'
import { resolve } from 'node:path'
import { fileURLToPath } from 'node:url'

export const PERFORMANCE_SCHEMA = 'wake.performance.v1'

function finiteNumber(value, description) {
  if (typeof value !== 'number' || !Number.isFinite(value) || value <= 0) {
    throw new Error(`${description} must be a positive finite number`)
  }
  return value
}

export function normalizeEstimate(raw, description = 'estimate') {
  // Criterion also includes a median estimate object next to its mean.
  if (typeof raw?.median === 'number') {
    const point = finiteNumber(raw.median, description + ' median')
    const lower = finiteNumber(raw.min, description + ' minimum')
    const upper = finiteNumber(raw.max, description + ' maximum')
    if (lower > point || point > upper) throw new Error(description + ' range must contain its median')
    return { point, lower, upper, ...(raw.stats && { stats: raw.stats }) }
  }
  const mean = raw?.mean
  const interval = mean?.confidence_interval
  const point = finiteNumber(mean?.point_estimate, `${description}.mean.point_estimate`)
  const lower = finiteNumber(interval?.lower_bound, `${description}.mean.confidence_interval.lower_bound`)
  const upper = finiteNumber(interval?.upper_bound, `${description}.mean.confidence_interval.upper_bound`)
  if (lower > point || point > upper) {
    throw new Error(`${description} confidence interval must contain its point estimate`)
  }
  return { point, lower, upper, confidenceLevel: interval.confidence_level ?? 0.95, ...(raw.stats && { stats: raw.stats }) }
}

export function changePercent(before, after) {
  // Subtract before dividing so 100 -> 115 triggers the inclusive 15% retest.
  return (after - before) * 100 / before
}

function comparison(base, head) {
  return {
    changePercent: changePercent(base.point, head.point),
    lowerPercent: changePercent(base.upper, head.lower),
    upperPercent: changePercent(base.lower, head.upper),
  }
}

export function evaluateBenchmark(benchmark, thresholds = {}) {
  const warningPercent = thresholds.warningPercent ?? 5
  const failurePercent = thresholds.failurePercent ?? 15
  if (benchmark.error) return { ...benchmark, status: 'invalid', reason: benchmark.error }
  if (!benchmark.base) return { ...benchmark, status: 'new', reason: 'not present in the base revision' }
  if (!benchmark.head) return { ...benchmark, status: 'missing', reason: 'not present in the head revision' }

  let base
  let head
  let retest
  let retestBase
  try {
    base = normalizeEstimate(benchmark.base, `${benchmark.id} base`)
    head = normalizeEstimate(benchmark.head, `${benchmark.id} head`)
    retest = benchmark.retest
      ? normalizeEstimate(benchmark.retest, `${benchmark.id} retest`)
      : undefined
    retestBase = benchmark.retestBase ? normalizeEstimate(benchmark.retestBase) : base
  } catch (error) {
    return { ...benchmark, status: 'invalid', reason: error.message }
  }

  const first = comparison(base, head)
  const second = retest ? comparison(retestBase, retest) : undefined
  const confirmedRegression = benchmark.gate !== false
    && first.changePercent >= failurePercent
    && first.lowerPercent > warningPercent
    && second?.changePercent >= failurePercent
    && second.lowerPercent > warningPercent

  let status = 'stable'
  if (confirmedRegression) status = 'failure'
  else if (first.changePercent > warningPercent) status = 'warning'
  else if (first.changePercent < -warningPercent) status = 'improvement'

  return { ...benchmark, base, head, retest, retestBase: retest && retestBase, first, second, status }
}

export function evaluateReport(report) {
  if (report?.schemaVersion !== PERFORMANCE_SCHEMA || !Array.isArray(report.benchmarks)) {
    throw new Error(`performance report must use ${PERFORMANCE_SCHEMA} and contain benchmarks`)
  }
  const thresholds = {
    warningPercent: report.warningThresholdPercent ?? 5,
    failurePercent: report.failureThresholdPercent ?? 15,
  }
  const benchmarks = report.benchmarks.map((benchmark) => evaluateBenchmark(benchmark, thresholds))
  const blockingDataError = report.enforce === true && benchmarks.some((benchmark) =>
    benchmark.gate === true && ['new', 'missing', 'invalid'].includes(benchmark.status))
  const blockingEquivalenceError = report.requireOutputEquivalence === true
    && report.outputEquivalence?.status !== 'equivalent'
  return {
    ...report,
    ...thresholds,
    benchmarks,
    blockingDataError,
    blockingEquivalenceError,
    failed: blockingEquivalenceError || (report.enforce === true && (
      blockingDataError || benchmarks.some(({ status }) => status === 'failure')
    )),
  }
}

export function formatMeasurement(nanoseconds, unit) {
  if (unit === 'bytes') return nanoseconds >= 1048576
    ? (nanoseconds / 1048576).toFixed(2) + ' MiB'
    : (nanoseconds / 1024).toFixed(2) + ' KiB'
  if (nanoseconds < 1_000) return `${nanoseconds.toFixed(1)} ns`
  if (nanoseconds < 1_000_000) return `${(nanoseconds / 1_000).toFixed(2)} us`
  if (nanoseconds < 1_000_000_000) return `${(nanoseconds / 1_000_000).toFixed(2)} ms`
  return `${(nanoseconds / 1_000_000_000).toFixed(2)} s`
}

function formatPercent(value) {
  return `${value >= 0 ? '+' : ''}${value.toFixed(1)}%`
}

const STATUS = {
  stable: 'OK',
  improvement: 'Improved',
  warning: 'Warning',
  failure: 'Failed',
  new: 'New',
  missing: 'Missing',
  invalid: 'Invalid',
}

export function renderMarkdown(report) {
  const lines = [
    '# Wake performance report',
    '',
    `Mode: **${report.mode}** · Base: \`${report.baseSha.slice(0, 12)}\` · Head: \`${report.headSha.slice(0, 12)}\``,
    '',
    `Thresholds: warning above ${report.warningPercent}% · confirmed failure at or above ${report.failurePercent}%`,
    '',
  ]
  if (report.baselineCompatibility?.compatible === false) {
    lines.push(
      `Baseline compatibility: **incompatible** (${report.baselineCompatibility.reasons.join('; ')}). Results are report-only.`,
      '',
    )
  }
  if (report.outputEquivalence) {
    lines.push(
      `Output and diagnostic equivalence: **${report.outputEquivalence.status}**${report.outputEquivalence.reason ? ` (${report.outputEquivalence.reason.replaceAll('|', '\\|').replaceAll(/[\r\n]/g, ' ')})` : ''}.`,
      '',
    )
    if (report.outputEquivalence.cases?.length) {
      lines.push('| Probe | Output | Diagnostics |', '| --- | --- | --- |')
      for (const item of report.outputEquivalence.cases) {
        lines.push(`| \`${item.id.replaceAll('|', '\\|')}\` | ${item.outputEqual ? 'same' : 'different'} | ${item.diagnosticsEqual ? 'same' : 'different'} |`)
      }
      lines.push('')
    }
  }
  lines.push(
    'Criterion uses means and conservative 95% bounds. Application measurements use medians and observed min–max bounds.',
    '',
    '| Benchmark | Base | Head | Change (range) | Result |',
    '| --- | ---: | ---: | ---: | --- |',
  )
  for (const benchmark of report.benchmarks) {
    if (!benchmark.first) {
      lines.push(`| \`${benchmark.id}\` | - | - | - | ${STATUS[benchmark.status]}: ${benchmark.reason} |`)
      continue
    }
    const range = `${formatPercent(benchmark.first.changePercent)} (${formatPercent(benchmark.first.lowerPercent)} to ${formatPercent(benchmark.first.upperPercent)})`
    const retest = benchmark.second
      ? `<br>Retest ${formatPercent(benchmark.second.changePercent)} (${formatPercent(benchmark.second.lowerPercent)} to ${formatPercent(benchmark.second.upperPercent)})`
      : ''
    const format = value => formatMeasurement(value.point, benchmark.unit)
    lines.push(`| \`${benchmark.id}\` | ${format(benchmark.base)} | ${format(benchmark.head)} | ${range}${retest} | ${STATUS[benchmark.status]} |`)
  }
  const distributions = report.benchmarks.filter(row => row.unit !== 'bytes' && row.base?.stats && row.head?.stats)
  if (distributions.length) {
    lines.push('', '<details><summary>Samples, percentiles and variability (base → head)</summary>', '',
      '| Benchmark | Samples | P50 | P95 | P99 | CV |', '| --- | ---: | ---: | ---: | ---: | ---: |')
    for (const { id, base, head } of distributions) {
      const pair = key => [base, head].map(({ stats }) => {
        const value = stats[key]
        if (!Number.isFinite(value)) return '—'
        if (key === 'n') return String(value)
        return key === 'cv' ? value.toFixed(1) + '%' : formatMeasurement(value)
      }).join(' → ')
      lines.push('| ' + [id, ...['n', 'p50', 'p95', 'p99', 'cv'].map(pair)].join(' | ') + ' |')
    }
    lines.push('', 'Criterion samples are batch averages. P95 requires 20 samples and P99 requires 100.', '', '</details>')
  }
  lines.push('', report.blockingEquivalenceError
    ? 'Output and diagnostic equivalence is missing or different: this pull request is blocked.'
    : report.blockingDataError
      ? 'Required benchmark data is missing or invalid: this pull request is blocked.'
    : report.failed
      ? 'Confirmed performance regression: this pull request is blocked.'
      : 'No confirmed blocking performance regression.')
  return `${lines.join('\n')}\n`
}

function parseArgs(args) {
  const parsed = {}
  for (let index = 0; index < args.length; index += 2) {
    const key = args[index]
    const value = args[index + 1]
    if (!key?.startsWith('--') || value === undefined) throw new Error(`invalid argument ${key ?? ''}`)
    parsed[key.slice(2)] = value
  }
  return parsed
}

export function runReportCli(args = process.argv.slice(2)) {
  const options = parseArgs(args)
  if (!options.input || !options.markdown || !options.output) {
    throw new Error('usage: performance-report.mjs --input input.json --markdown summary.md --output report.json')
  }
  const input = JSON.parse(readFileSync(resolve(options.input), 'utf8'))
  const report = evaluateReport(input)
  writeFileSync(resolve(options.output), `${JSON.stringify(report, null, 2)}\n`)
  writeFileSync(resolve(options.markdown), renderMarkdown(report))
  return report.failed ? 2 : 0
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  try {
    process.exitCode = runReportCli()
  } catch (error) {
    console.error(error.stack ?? error.message)
    process.exitCode = 1
  }
}
