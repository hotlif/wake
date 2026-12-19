import assert from 'node:assert/strict'
import { launcherMaxBytes } from '../shared/native-platforms.mjs'
import { sampleEstimate } from './northstar-app.mjs'
import { formatMeasurement } from './performance-report.mjs'

export const npmPlatforms = ['win32-x64-msvc', 'linux-x64-gnu']
const labels = { packed: '下载', installed: '安装', cli: '启动器', napi: '引擎', host: '测试宿主',
  wasm: 'WASM', cliMs: 'CLI 冷启动', apiMs: 'Node API 加载' }
const northstar = {
  buildMs: 'build · 无持久缓存', fillMs: 'build · 缓存首次填充', restoreMs: 'build · 热恢复',
  restoreEditMs: 'build · 修改后恢复', editMs: 'Node · 单文件编辑', sameMs: 'Node · 同内容写回',
  rescanMs: 'Node · 空列表重扫', readMs: 'Node · 首次读取', readyMs: 'Node · 编辑至读完新脚本',
}

// This also runs in the trusted comment workflow. Recompute every verdict and
// render only bounded numbers, known labels and validated commit hashes.
function values(side, key, core, candidate) {
  if (key.endsWith('Ms')) {
    const rounds = side[key]
    assert.ok(Array.isArray(rounds) && rounds.length === 2)
    return rounds.map(samples => {
      assert.ok(Array.isArray(samples) && samples.length === 7)
      assert.ok(samples.every(n => Number.isFinite(n) && n > 0 && n < 60000))
      return sampleEstimate(samples).median
    })
  }
  const n = side.bytes[key]
  assert.ok(Number.isSafeInteger(n) && n >= 0)
  if (core && ['host', 'wasm'].includes(key)) assert.equal(n, 0)
  else if (candidate || key !== 'cli') assert.ok(n > 0, 'Missing npm component ' + key)
  return [n]
}

function overBudget(key, before, after) {
  if (key === 'cli') return after[0] > launcherMaxBytes
  if (!before) return false
  if (['packed', 'installed'].includes(key)) return after[0] > before[0] * 1.05 + 128 * 1024
  if (after.length === 1) return false
  const allowance = key === 'cliMs' ? 10 : 5
  return after.every((n, i) => n > before[i] * 1.25 && n - before[i] > allowance)
}

export function npmComparison(report) {
  assert.equal(report.schemaVersion, 'wake.npm.v1')
  assert.ok(npmPlatforms.includes(report.platform))
  for (const sha of [report.revision, report.baseSha, report.headSha]) assert.match(sha, /^[a-f0-9]{40}$/)
  const hasBase = report.core.base !== undefined
  assert.equal(report.full.base !== undefined, hasBase)
  const lines = ['### npm · ' + report.platform, '',
    '目标提交 ' + report.baseSha.slice(0, 12) + ' → CI 合并提交 ' + report.revision.slice(0, 12) +
    (hasBase ? '' : '（基线不可用，仅验证当前产物）'), '',
    '| 发行版 | 指标 | 之前 | 当前 | 变化 | 判断 |', '| --- | --- | ---: | ---: | ---: | --- |']
  let failures = 0
  const summary = []
  for (const [kind, title] of [['core', 'Core'], ['full', '完整']]) {
    const totals = []
    const profile = report[kind]
    const measured = kind === 'core' && (profile.head.northstar !== undefined || profile.base?.northstar !== undefined)
    for (const [key, label] of Object.entries(measured ? { ...labels, ...northstar } : labels)) {
      const build = Object.hasOwn(northstar, key)
      const source = side => build ? side.northstar : side
      const before = hasBase && values(source(profile.base), key, kind === 'core', false)
      const after = values(source(profile.head), key, kind === 'core', true)
      const display = ns => ns.map(n => key.endsWith('Ms') ? n.toFixed(2) + ' ms' : formatMeasurement(n, 'bytes')).join(' / ')
      let change = '—', verdict = hasBase ? '基本不变' : '仅当前'
      if (before && before[0] > 0) {
        const deltas = after.map((n, i) => 100 * (n - before[i]) / before[i])
        change = deltas.map(d => (d > 0 ? '+' : '') + d.toFixed(2) + '%').join(' / ')
        if (deltas.every(d => d > 5)) verdict = '退化'
        else if (deltas.every(d => d < -5)) verdict = '提升'
        else if (deltas.some(d => Math.abs(d) > 5)) verdict = '不确定'
      } else if (before && after[0]) verdict = '新增'
      if (!build && overBudget(key, before, after)) {
        verdict = '超出预算 · 阻断'
        failures++
      }
      if (key === 'packed' || key === 'installed') {
        totals.push(label + ' ' + (before ? display(before) + ' → ' : '') + display(after)
          + (before ? '（' + change + '）' : ''))
      }
      if (key === 'editMs' || key === 'readyMs') {
        summary.push('- Northstar ' + label + ' ' + (before ? display(before) + ' → ' : '')
          + display(after) + '（' + change + '，' + verdict + '）')
      }
      lines.push('| ' + [title, label, before ? display(before) : '—', display(after), change, verdict].join(' | ') + ' |')
    }
    summary.push('- ' + title + ' ' + totals.join('，'))
  }
  lines.push('', 'CI 非 LTO 构建。体积统计默认安装闭包，分项为安装字节。下载和安装各允许增加 5% 加 128 KiB，启动器上限 1 MiB。',
    '耗时为两轮各 7 次的中位数。启动均用新进程，两轮均增长超过 25% 且分别超过绝对阈值时阻断，CLI 阈值 10 ms，API 阈值 5 ms。')
  if (report.core.head.northstar) lines.push('Northstar 使用 Core 的生产构建和常驻 Node 上下文，新增耗时仅供诊断。首次读取紧接单文件编辑，总耗时逐次测量。')
  const headline = '**npm · ' + report.platform + '** · 合并提交 ' + report.revision.slice(0, 12)
    + (hasBase ? '' : '（基线不可用）')
  return { markdown: lines.join('\n'), summary: [headline, '', ...summary].join('\n'), failures }
}
