// Runs only from the default branch. Treat every artifact field as untrusted.
import { readFileSync, statSync } from 'node:fs'
import { join, resolve } from 'node:path'
import { fileURLToPath } from 'node:url'
import { changePercent, formatMeasurement, PERFORMANCE_SCHEMA } from './performance-report.mjs'
import { keyBenchmarks } from './run-performance.mjs'
import { applicationLabels } from './northstar-app.mjs'
import { npmComparison, npmPlatforms } from './npm-report.mjs'

export const marker = '<!-- wake-performance-v1 -->'
const labels = new Map([
  ['northstar_app/updated_script', applicationLabels.updated_script],
  ['northstar_app/reload', applicationLabels.reload],
  ['northstar_app/pnp349_updated_script', applicationLabels.pnp349_updated_script],
  ['northstar_app/pnp349_reload', applicationLabels.pnp349_reload],
  ['northstar_app/boot', applicationLabels.boot],
  ['northstar/dev_config_map', '开发增量 · Source Map'],
  ['northstar/dev_config', '开发增量 · 无映射'],
  ['northstar/edit_config', '生产增量 · 单文件'],
  ['northstar/edit_16_operations', '生产增量 · 16 文件'],
  ['northstar_app/dev_end_bytes', applicationLabels.dev_end_bytes],
  ...Object.entries(applicationLabels).map(([key, label]) => ['northstar_app/' + key, label]),
])
for (const spec of keyBenchmarks) {
  for (const id of spec.gateIds ?? [spec.filter]) {
    if (!labels.has(id)) labels.set(id, id)
  }
}

function valid(value) {
  return [value?.point, value?.lower, value?.upper].every(n => Number.isFinite(n) && n > 0)
    && value.lower <= value.point && value.point <= value.upper
}

function change(before, after) {
  const percent = changePercent(before.point, after.point)
  const direction = Math.abs(percent) <= 5 ? '基本不变'
    : before.upper >= after.lower && after.upper >= before.lower ? '不确定'
    : percent > 0 ? '退化' : '提升'
  return { direction, text: (percent > 0 ? '+' : '') + percent.toFixed(2) + '%' }
}

export function buildComment(run, reports) {
  const base = run.pull_requests?.[0]?.base?.sha
  const usable = reports.filter(r => r?.schemaVersion === PERFORMANCE_SCHEMA && r.headSha === run.head_sha
    && /^[a-f0-9]{40}$/.test(r.baseSha) && (!base || r.baseSha === base) && Array.isArray(r.benchmarks))
  const rows = new Map()
  const revision = base ?? usable[0]?.baseSha ?? reports.find(r => r?.schemaVersion === 'wake.npm.v1'
    && r.headSha === run.head_sha && typeof r.baseSha === 'string' && /^[a-f0-9]{40}$/.test(r.baseSha))?.baseSha
  for (const report of usable) {
    if (report.baseSha !== revision) continue
    const equivalent = report.outputEquivalence?.status === 'equivalent'
      || (!report.requireOutputEquivalence && !report.outputEquivalence)
    for (const item of report.benchmarks) {
      if (labels.has(item?.id)) rows.set(item.id, { item, enforce: report.enforce === true && equivalent })
    }
  }
  const lines = [marker, '## Wake 性能对比', '',
    '目标分支 `' + (revision?.slice(0, 12) ?? '未知') + '` → 当前提交 `' + run.head_sha.slice(0, 12) + '`']
  const header = ['', '| 指标 | 之前 | 当前 | 变化 | 判断 |', '| --- | ---: | ---: | ---: | --- |']
  const summary = [], details = [], distributions = []
  let missing = 0
  for (const [id, label] of labels) {
    const { item, enforce } = rows.get(id) ?? {}
    const target = summary.length + details.length < 15 ? summary : details
    if (!valid(item?.base) || !valid(item?.head)) {
      missing++
      target.push('| ' + label + ' | — | — | — | 数据缺失 |')
      continue
    }
    const unit = id.endsWith('_bytes') ? 'bytes' : 'ns'
    const format = measurement => formatMeasurement(measurement.point, unit)
    const first = change(item.base, item.head)
    let delta = first.text
    let verdict = enforce ? first.direction : '不可比'
    if (valid(item.retest)) {
      const second = change(valid(item.retestBase) ? item.retestBase : item.base, item.retest)
      delta += '<br>复测 ' + second.text
      if (enforce && first.direction !== second.direction) verdict = '不确定'
    }
    if (enforce && item.status === 'failure') verdict = '退化 · 阻断'
    const display = verdict.startsWith('退化') ? summary : target
    display.push('| ' + [label, format(item.base), format(item.head), delta, verdict].join(' | ') + ' |')
    if (unit === 'ns' && item.base.stats && item.head.stats) {
      const pair = key => [item.base.stats[key], item.head.stats[key]].map(n => {
        if (!Number.isFinite(n) || n < 0) return '—'
        if (key === 'n') return String(n)
        return key === 'cv' ? n.toFixed(1) + '%' : formatMeasurement(n, unit)
      }).join(' → ')
      distributions.push('| ' + [label, ...['n', 'p50', 'p95', 'p99', 'cv'].map(pair)].join(' | ') + ' |')
    }
  }
  lines.push('', '已比较 ' + (labels.size - missing) + ' / ' + labels.size + ' 项，退化项优先展示。', ...header, ...summary,
    '', '<details><summary>阶段、内存、体积与其他基准（' + details.length + ' 项）</summary>', ...header, ...details, '', '</details>')
  if (distributions.length) lines.push('', '<details><summary>样本分布与波动（之前 → 当前）</summary>', '',
    '| 指标 | 样本数 | P50 | P95 | P99 | 变异系数 |', '| --- | ---: | ---: | ---: | ---: | ---: |',
    ...distributions, '', 'P95 至少需要 20 个样本，P99 至少需要 100 个。Criterion 样本为每批的单次平均值。', '', '</details>')
  for (const platform of npmPlatforms) {
    const report = reports.find(r => r?.schemaVersion === 'wake.npm.v1' && r.platform === platform
      && r.headSha === run.head_sha && r.baseSha === revision)
    try {
      const { markdown, summary: npmSummary, failures } = npmComparison(report)
      if (failures) lines.push('', markdown)
      else lines.push('', npmSummary, '', '<details><summary>安装明细、启动与 Northstar 构建</summary>', '', markdown, '', '</details>')
    } catch {
      lines.push('', 'npm · ' + platform + ' 缺少有效报告。')
    }
  }
  lines.push('', '耗时和体积越低越好。±5% 内标为基本不变，超出后区间重叠或复测方向不一致标为不确定。',
    'Criterion 取均值和置信区间，CLI 与刷新取中位数和实测范围。开发服务 RSS 在启动和编辑后分别读取。',
    '性能工作流' + (run.conclusion === 'success' ? '通过' : '未通过，请检查缺失数据、等价性和复测结果') + '。')
  return lines.join('\n')
}

export async function publish(run, reports, api) {
  const { head_repository: repo, head_branch: branch } = run
  if (!repo || !branch || !/^[a-f0-9]{40}$/.test(run.head_sha)) return
  const matches = pr => pr.state === 'open' && pr.head.sha === run.head_sha
    && pr.head.ref === branch && pr.head.repo?.full_name === repo.full_name
  // GitHub can omit pull_requests for runs from forks.
  const candidates = run.pull_requests?.length ? run.pull_requests :
    await api('/pulls?state=open&head=' + encodeURIComponent(repo.full_name.split('/')[0] + ':' + branch))
  for (const candidate of candidates) {
    const number = candidate.number
    if (!Number.isSafeInteger(number)) continue
    const path = '/issues/' + number + '/comments'
    let current
    for (let page = 1; ; page++) {
      const comments = await api(path + '?per_page=100&page=' + page)
      current = comments.find(c => c.user?.login === 'github-actions[bot]' && c.body?.startsWith(marker))
      if (current || comments.length < 100) break
    }
    const pr = await api('/pulls/' + number)
    if (!matches(pr)) continue
    const base = candidate.base?.sha ?? pr.base.sha
    const body = buildComment({ ...run, pull_requests: [{ base: { sha: base } }] }, reports)
      + '\n\n[查看工作流与原始数据](' + run.html_url + ')'
    if (current) await api('/issues/comments/' + current.id, 'PATCH', { body })
    else await api(path, 'POST', { body })
  }
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  const run = JSON.parse(readFileSync(process.env.GITHUB_EVENT_PATH, 'utf8')).workflow_run
  if (run.event === 'pull_request' && run.path === '.github/workflows/performance.yml'
      && ['success', 'failure', 'timed_out'].includes(run.conclusion)) {
    const reports = []
    for (const shard of ['core', 'bundler', ...npmPlatforms]) {
      const file = join(process.argv[2], 'wake-pr-' + run.id + '-' + shard, 'report.json')
      try {
        if (statSync(file).size <= 1024 * 1024) reports.push(JSON.parse(readFileSync(file, 'utf8')))
      } catch { console.log('Missing or invalid report for ' + shard) }
    }
    // An incremental PR can finish successfully without scheduling benchmarks.
    if (!reports.length && run.conclusion === 'success') process.exit(0)
    await publish(run, reports, async (path, method = 'GET', body) => {
      const response = await fetch(process.env.GITHUB_API_URL + '/repos/' + process.env.GITHUB_REPOSITORY + path, {
        method, redirect: 'error',
        headers: {
          Authorization: 'Bearer ' + process.env.GITHUB_TOKEN,
          Accept: 'application/vnd.github+json',
          'Content-Type': 'application/json',
        },
        body: JSON.stringify(body), signal: AbortSignal.timeout(30000),
      })
      if (!response.ok) throw Error('GitHub API returned ' + response.status)
      return response.json()
    })
  }
}
