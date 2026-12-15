import assert from 'node:assert/strict'
import { comparisonEntries } from './bundle.mjs'
import { blocks } from './interleave.mjs'

export function* scaleSchedule() {
  const names = Object.keys(comparisonEntries)
  let round = 0
  for (const { order } of blocks(names, 2 * names.length, 1)) {
    round++
    for (const framework of order) {
      for (const size of round % 2 ? [1000, 10000] : [10000, 1000]) {
        yield { round, framework, size }
      }
    }
  }
}

export const scaleActions = [
  ['create', '01_run1k'], ['replace', '02_replace1k'], ['update', '03_update10th1k_x16'],
  ['swap', '05_swap1k'], ['clear', '09_clear1k_x8'],
]

export function scaleTables(trials) {
  assert.deepEqual(trials.map(({ round, framework, size }) => ({ round, framework, size })), [...scaleSchedule()])
  for (const trial of trials) {
    assert.deepEqual(trial.samples.map(s => s.name), scaleActions.map(([name]) => name))
    assert.ok(trial.samples.every(s => Number.isFinite(s.total) && s.total > 0))
  }
  return [1000, 10000].map(size => {
    const rows = Object.entries(comparisonEntries).map(([framework, name]) => {
      const group = trials.filter(t => t.size === size && t.framework === framework)
      const medians = scaleActions.map((_, index) => {
        const values = group.map(t => Number(t.samples[index].total.toFixed(1))).sort((a, b) => a - b)
        const mid = values.length / 2
        return (values[mid - 1] + values[mid]) / 2
      })
      return { name, medians }
    })
    const best = scaleActions.map((_, i) => Math.min(...rows.map(r => r.medians[i])))
    return [
      '### ' + size.toLocaleString('en-US') + ' 行连续操作',
      '',
      '| 框架 | 创建 | 全部替换 | 局部更新 | 交换两行 | 清空 |',
      '| --- | ---: | ---: | ---: | ---: | ---: |',
      ...rows.map(({ name, medians }) => {
        const cells = medians.map((ms, i) => ms === best[i] ? '**' + ms.toFixed(2) + '**' : ms.toFixed(2))
        return '| ' + [name, ...cells].join(' | ') + ' |'
      }),
    ].join('\n')
  }).join('\n\n')
}

// Executed in the browser during warmup. Keep native node references only
// until the next action has verified identity, never during the timed cycle.
export function checkRows(rows, operation, size, offset, previous) {
  const count = operation === 'clear' ? 0 : size
  if (rows.length !== count) throw new Error(operation + ': unexpected row count ' + rows.length)
  const old = operation === 'replace' && new Set(previous.nodes)
  const nodes = Array.from(rows)
  const labels = []
  for (const [i, row] of nodes.entries()) {
    const index = operation === 'swap' && (i === 1 || i === 998) ? 999 - i : i
    const label = row.cells[1].textContent
    if (row.cells[0].textContent !== String(offset + index + 1) || !label || old && old.has(row)) {
      throw new Error(operation + ': unexpected row at ' + i)
    }
    if (operation === 'update' || operation === 'swap') {
      const suffix = operation === 'update' && index % 10 === 0 ? ' !!!' : ''
      if (previous.nodes[index] !== row || previous.labels[index] + suffix !== label) {
        throw new Error(operation + ': unexpected node or label at ' + i)
      }
    }
    labels.push(label)
  }
  return { nodes, labels }
}
