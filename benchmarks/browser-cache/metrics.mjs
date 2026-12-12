import assert from 'node:assert/strict'

export const paths = {
  home: { weight: 25, route: 'home', actions: [] },
  reports: { weight: 20, route: 'reports', actions: [] },
  orders: { weight: 25, route: 'orders', actions: [] },
  export: { weight: 15, route: 'orders', actions: ['dialog', 'excel'] },
  components: { weight: 15, route: 'orders', actions: ['pair', 'panel', 'nested'] },
}
export const pairs = ['orders', 'button']
export const strategies = ['control', 'candidate']
export const rounds = 3
export const median = (xs) =>
  xs.every(Number.isFinite) ? [...xs].sort((a, b) => a - b)[Math.floor(xs.length / 2)] : null

// Trace timestamps/durations are microseconds. Union nested intervals on each
// thread, then sum the observed threads. The categories may overlap each other.
function duration(events, pattern) {
  const threads = new Map()
  for (const e of events) {
    if (e.ph !== 'X' || !pattern.test(e.name) || !Number.isFinite(e.dur)) continue
    const key = e.pid + ':' + e.tid
    if (!threads.has(key)) threads.set(key, [])
    threads.get(key).push([e.ts, e.ts + e.dur])
  }
  if (!threads.size) return null
  let us = 0
  for (const spans of threads.values()) {
    let end = -Infinity
    for (const [left, right] of spans.sort((a, b) => a[0] - b[0])) {
      us += Math.max(0, right - Math.max(left, end))
      end = Math.max(right, end)
    }
  }
  return us / 1000
}

export function cpuTimes(events, execution) {
  return {
    parse: duration(events, /^v8[.].*pars(e|ing)/i),
    compile: duration(events, /^v8[.].*compil(e|ation)/i),
    execution,
  }
}
const under = (a, b, scale, extra) =>
  [a, b].every((n) => Number.isFinite(n) && n >= 0) && b <= a * scale + extra
export function assess(a, b, mode) {
  const failed = []
  for (const key of Object.keys(a)) {
    if (key === 'transfer' && mode === 'warm') {
      if (![a[key], b[key]].every((v) => Number.isSafeInteger(v) && v >= 0)) failed.push(key)
      continue
    }
    const [scale, extra] = {
      transfer: [1.15, 8192],
      mapping: [0, 16384],
      requests: [1, 12],
      depth: [1, 3],
      parse: [1.3, 10],
      compile: [1.3, 10],
      execution: [1.3, 10],
    }[key] ?? [1.3, 50]
    if (!under(a[key], b[key], scale, extra)) failed.push(key)
  }
  return failed
}

function samples(records, filter) {
  const group = records.filter((row) => Object.keys(filter).every((key) => row[key] === filter[key]))
  assert.deepEqual(
    group.map((x) => x.round).sort(),
    [0, 1, 2],
    'missing or duplicate samples ' + JSON.stringify(filter),
  )
  return group
}

export function summarize(visits, builds, memory) {
  const failures = [],
    cells = [],
    construction = []
  const weighted = { control: 0, candidate: 0 }
  const byPair = {}
  for (const pair of pairs) {
    byPair[pair] = { control: 0, candidate: 0 }
    for (const [path, spec] of Object.entries(paths)) {
      for (const mode of ['cold', 'warm']) {
        const cell = { pair, path, mode }
        const keys = [
          'transfer',
          'requests',
          'mapping',
          'depth',
          'ready',
          'parse',
          'compile',
          'execution',
          ...spec.actions,
        ]
        for (const strategy of strategies) {
          const group = samples(visits, { pair, path, mode, strategy })
          const row = Object.fromEntries(keys.map((key) => [key, median(group.map((x) => x.metrics[key]))]))
          if (group.some((x) => x.early.length)) failures.push([pair, path, mode, strategy, 'early'])
          cell[strategy] = row
          if (mode === 'warm') {
            assert.ok(
              group.every(({ metrics }) => Number.isSafeInteger(metrics.transfer) && metrics.transfer >= 0),
              'missing or invalid warm transfer ' + JSON.stringify({ pair, path, strategy }),
            )
            const value = (row.transfer * spec.weight) / 100
            byPair[pair][strategy] += value
            weighted[strategy] += value / pairs.length
          }
        }
        cells.push(cell)
        for (const key of assess(cell.control, cell.candidate, mode)) failures.push([pair, path, mode, key])
      }
    }
    for (const phase of ['cold', 'edit', 'restore']) {
      const cell = { pair, phase }
      for (const strategy of strategies) {
        const group = samples(builds, { pair, strategy })
        cell[strategy] = Object.fromEntries(
          ['ms', 'peak', 'recomputed', 'modules', 'cached'].map((key) => [
            key,
            median(group.map((x) => x[phase][key])),
          ]),
        )
      }
      const a = cell.control,
        b = cell.candidate
      for (const [key, scale, extra] of [
        ['ms', 1.3, 20],
        ['peak', 1.2, 16 * 1024 ** 2],
        ['recomputed', 1, 2],
      ]) {
        if (!under(a[key], b[key], scale, extra)) failures.push([pair, phase, key])
      }
      construction.push(cell)
    }
  }
  if (!(weighted.candidate < weighted.control)) failures.push(['weighted'])
  const retention = {}
  for (const strategy of strategies) {
    const series = memory.filter((s) => s.strategy === strategy)
    assert.deepEqual(
      series.map((s) => s.cycles),
      [0, 10, 30],
      'incomplete stress series',
    )
    for (const s of series) {
      if (
        !s.recovered ||
        s.pending !== 0 ||
        s.duplicates !== 0 ||
        s.instances <= 0 ||
        ['instances', 'retained', 'sheets'].some((k) => !Number.isInteger(s[k]) || s[k] !== series[0][k]) ||
        !under(series[0].heap, s.heap, 1.2, 2 * 1024 ** 2)
      )
        failures.push(['retention', strategy, s.cycles])
    }
    retention[strategy] = series
  }
  for (const [i, row] of retention.candidate.entries()) {
    if (!under(retention.control[i].heap, row.heap, 1.25, 2 * 1024 ** 2)) failures.push(['heap', row.cycles])
  }
  return { passed: !failures.length, failures, weighted, byPair, cells, construction, retention }
}
