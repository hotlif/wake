import { execFileSync } from 'node:child_process'

export function summarize(run, jobs) {
  const start = Date.parse(run.run_attempt > 1 ? run.run_started_at : run.created_at)
  const executed = jobs.filter(job => job.conclusion !== 'skipped' && job.completed_at &&
    Date.parse(job.started_at) >= start)
  const last = executed.toSorted((a, b) => Date.parse(b.completed_at) - Date.parse(a.completed_at))[0]
  return {
    id: run.id, workflow: run.name, attempt: run.run_attempt, conclusion: run.conclusion,
    jobs: executed.length,
    elapsedSeconds: (Date.parse(run.updated_at) - start) / 1000,
    runnerSeconds: executed.reduce((sum, job) =>
      sum + (Date.parse(job.completed_at) - Date.parse(job.started_at)) / 1000, 0),
    firstJobDelaySeconds: last ? (Math.min(...executed.map(job => Date.parse(job.started_at))) - start) / 1000 : null,
    lastJob: last?.name ?? null,
  }
}

function measure(id) {
  if (!/^\d+$/.test(id)) throw Error('Expected a numeric GitHub Actions run ID')
  const api = path => JSON.parse(execFileSync('gh', ['api', 'repos/{owner}/{repo}/actions/runs/' + id + path],
    { encoding: 'utf8', maxBuffer: 32 << 20 }))
  const run = api('')
  if (run.status !== 'completed') throw Error('Run is still active: ' + id)
  const jobs = []
  for (let page = 1; ; page++) {
    const batch = api('/attempts/' + run.run_attempt + '/jobs?per_page=100&page=' + page)
    jobs.push(...batch.jobs)
    if (jobs.length >= batch.total_count || !batch.jobs.length) break
  }
  return summarize(run, jobs)
}

if (import.meta.main) {
  const ids = process.argv.slice(2)
  if (!ids.length) throw Error('Usage: node scripts/ci/timings.mjs RUN_ID ...')
  console.log(JSON.stringify(ids.map(measure), null, 2))
}
