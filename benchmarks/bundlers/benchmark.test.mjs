import assert from 'node:assert/strict'
import { execFileSync } from 'node:child_process'
import { mkdtempSync, mkdirSync, readFileSync, rmSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { test } from 'node:test'
import { brotliCompressSync, constants, gzipSync } from 'node:zlib'
import { options, parseResources, resourceCommand, schedule, snapshotWake, summarize, verify } from './benchmark.mjs'

const brotliSize = text => brotliCompressSync(text, {
  params: { [constants.BROTLI_PARAM_QUALITY]: 11 },
}).length

test('both suites rotate complete cold/edit pairs and mark warmups', () => {
  const jobs = schedule(options(['--runs', '2']))
  assert.equal(jobs.length, 15)
  assert.deepEqual(jobs.filter(job => job.warmup).map(job => job.tool),
    ['Wake', 'Rspack', 'webpack', 'Next.js + webpack', 'Next.js + Turbopack'])
  const next = schedule(options(['--suite', 'next', '--warmups', '0', '--runs', '2']))
  assert.deepEqual(next.map(job => job.tool), [
    'Next.js + webpack', 'Next.js + Turbopack', 'Next.js + Turbopack', 'Next.js + webpack',
  ])
  assert.equal(options([]).resourceRuns, 3)
  assert.equal(options(['--runs', '1']).resourceRuns, 1)
  assert.equal(options(['--resource-runs', '0']).resourceRuns, 0)
  for (const args of [['--runs', '0'], ['--warmups', '0.5'], ['--suite', 'unknown'], ['--run', '1'], ['--resource-runs', 'a']]) {
    assert.throws(() => options(args))
  }
})

test('medians exclude warmups and compare only the same suite and phase', () => {
  const samples = []
  for (const job of schedule(options(['--runs', '2']))) {
    const base = job.suite === 'bundle' ? 10 : 100
    const ms = job.warmup ? 9999 : base + job.round
    const cold = job.tool === 'Next.js + Turbopack' ? ms * 2 : ms
    const bytes = { raw: 10, gzip: 5, brotli: 4 }
    samples.push({ ...job, cold: { ms: cold, ...bytes }, edit: { ms: ms / 2, ...bytes } })
  }
  const rows = summarize(samples)
  assert.equal(rows.length, 10)
  const get = (tool, phase) => rows.find(row => row.tool === tool && row.phase === phase)
  assert.equal(get('Wake', 'cold').medianMs, 11.5)
  assert.equal(get('Next.js + Turbopack', 'cold').ratio, 2)
  assert.equal(get('Next.js + Turbopack', 'edit').ratio, 1)
  assert.equal(get('Rspack', 'cold').count, 2)
  assert.equal(get('Rspack', 'cold').rawBytes, 10)
  assert.equal(get('Rspack', 'cold').brotliBytes, 4)
  assert.equal(get('Wake', 'cold').peakRssBytes, null)
  assert.throws(() => summarize(samples.filter(s => s.tool !== 'Wake')), /missing samples/)
})

test('resource medians use separate samples and normalize each CPU time by its own wall time', () => {
  const measured = (elapsedMs, userMs, peakRssBytes) => parseResources(
    'build output\n__WAKE_RESOURCES__' + JSON.stringify({
      elapsedMs, userMs, systemMs: 10, peakRssBytes, observations: 4, peakProcesses: 2,
    }) + '\n', 4)
  const jobs = schedule(options(['--suite', 'bundle', '--warmups', '0', '--runs', '1']))
  const timing = { ms: 10, raw: 123, gzip: 75, brotli: 60 }
  const samples = jobs.map(job => ({ ...job, cold: timing, edit: timing }))
  const resources = jobs.flatMap(job => [[100, 190, 80], [400, 390, 100], [150, 40, 20]].map(args => ({
    ...job, cold: measured(...args), edit: measured(50, 15, 99),
  })))
  const rows = summarize(samples, resources)
  const cold = rows.find(row => row.tool === 'Wake' && row.phase === 'cold')
  assert.equal(cold.medianMs, 10)
  assert.equal(cold.count, 1)
  assert.equal(cold.resourceCount, 3)
  assert.equal(cold.peakRssBytes, 80)
  assert.equal(cold.cpuMs, 200)
  assert.equal(cold.avgCores, 1)
  assert.equal(cold.cpuPercent, 25)
  assert.equal(rows.find(row => row.tool === 'Wake' && row.phase === 'edit').cpuPercent, 12.5)
  assert.throws(() => parseResources('missing', 4))
  assert.throws(() => measured(0, 1, 2))
  assert.throws(() => measured(10, 1, 0))
  assert.throws(() => summarize(samples, resources.slice(1)), /resource/)
})

test('the sampler observes a busy child while its parent waits and propagates build failures', () => {
  const worker = `globalThis.data = Buffer.alloc(40 * 1024 * 1024, 1)
    const end = performance.now() + 350
    while (performance.now() < end) Math.sqrt(performance.now())`
  const parent = `require('node:child_process').execFileSync(process.execPath, ['-e', ${JSON.stringify(worker)}])`
  const sample = script => {
    const [command, ...args] = resourceCommand([process.execPath, '-e', script])
    return execFileSync(command, args, { encoding: 'utf8', windowsHide: true, timeout: 15000, stdio: 'pipe' })
  }
  const result = parseResources(sample(parent), 4)
  assert.ok(result.peakProcesses >= 2)
  assert.ok(result.peakRssBytes >= 40 * 1024 * 1024)
  assert.ok(result.cpuMs > 0)
  assert.throws(() => sample('process.exit(7)'), { status: 7 })
})

function temporary(t) {
  const dir = mkdtempSync(join(tmpdir(), 'wake-bundlers-'))
  t.after(() => rmSync(dir, { recursive: true, force: true }))
  return dir
}

test('a concurrent release rebuild cannot replace the measured Wake executable', t => {
  const dir = temporary(t)
  const source = join(dir, 'wake')
  const copy = join(dir, 'snapshot')
  writeFileSync(source, 'version A')
  snapshotWake(source, copy)
  writeFileSync(source, 'version B')
  assert.equal(readFileSync(copy, 'utf8'), 'version A')
  assert.throws(() => snapshotWake(source, copy), { code: 'EEXIST' })
})

test('standalone checks execute the only script and reject stale, extra and mapped output', t => {
  const dir = temporary(t)
  const script = "console.log('northstar=A')"
  writeFileSync(join(dir, 'bundle.js'), script)
  const result = verify('bundle', dir, 'northstar=A\n')
  assert.equal(result.raw, Buffer.byteLength(script))
  assert.equal(result.gzip, gzipSync(script, { level: 9 }).length)
  assert.equal(result.brotli, brotliSize(script))
  assert.match(result.sha256, /^[a-f0-9]{64}$/)
  assert.throws(() => verify('bundle', dir, 'northstar=B\n'), /Northstar/)
  for (const name of ['extra.js', 'bundle.js.map']) {
    writeFileSync(join(dir, name), '')
    assert.throws(() => verify('bundle', dir, 'northstar=A\n'))
    rmSync(join(dir, name))
  }
})

test('Next.js verifies the rendered result and counts only static JS, compressed per file', t => {
  const dir = temporary(t)
  const oracle = 'northstar={"version":"A"}\n'
  mkdirSync(join(dir, 'server/pages'), { recursive: true })
  mkdirSync(join(dir, 'static/chunks'), { recursive: true })
  const page = join(dir, 'server/pages/index.html')
  writeFileSync(page, `<main id="northstar">${encodeURIComponent(oracle)}</main>`)
  writeFileSync(join(dir, 'server/other.js'), 'server')
  writeFileSync(join(dir, 'static/chunks/first.js'), 'a')
  writeFileSync(join(dir, 'static/second.js'), 'bc')
  writeFileSync(join(dir, 'static/style.css'), 'css')
  const result = verify('next', dir, oracle)
  assert.equal(result.raw, 3)
  assert.equal(result.files, 2)
  assert.equal(result.gzip, gzipSync('a', { level: 9 }).length + gzipSync('bc', { level: 9 }).length)
  assert.equal(result.brotli, brotliSize('a') + brotliSize('bc'))
  writeFileSync(join(dir, 'static/second.js'), 'cd')
  assert.notEqual(verify('next', dir, oracle).sha256, result.sha256)
  assert.throws(() => verify('next', dir, oracle.replace('A', 'B')), /Northstar/)
  writeFileSync(page, `<script>"${encodeURIComponent(oracle)}"</script>`)
  assert.throws(() => verify('next', dir, oracle), /Northstar/)
})
