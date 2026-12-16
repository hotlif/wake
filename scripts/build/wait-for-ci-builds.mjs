import { setTimeout as delay } from 'node:timers/promises'

// Scope status to the same attempt as actions/download-artifact. GitHub includes
// inherited successes when only failed jobs and their dependents are rerun.
export function jobsUrl(env) {
  return `${env.GITHUB_API_URL}/repos/${env.GITHUB_REPOSITORY}/actions/runs/${env.GITHUB_RUN_ID}/attempts/${env.GITHUB_RUN_ATTEMPT}/jobs?per_page=100`
}

export function buildsReady(jobs) {
  let ready = true
  for (const name of ['Yarn PnP provenance', 'Browser compiler / wasm32']) {
    const job = jobs.find(job => job.name === name)
    if (job?.status !== 'completed') ready = false
    else if (job.conclusion !== 'success') throw new Error(`${name} ended with ${job.conclusion}`)
  }
  return ready
}

// The workflow bounds the wait. Only retry transient API errors, never a failed producer.
if (import.meta.main) {
  const url = jobsUrl(process.env)
  let failures = 0
  for (;;) {
    let response
    try {
      response = await fetch(url, {
        headers: { Authorization: `Bearer ${process.env.GITHUB_TOKEN}` },
        redirect: 'error',
        signal: AbortSignal.timeout(15_000),
      })
      if (response.status >= 500) throw new Error(`GitHub returned ${response.status}`)
    } catch (error) {
      if (++failures >= 3) throw error
      console.warn(error.message)
      await delay(5000)
      continue
    }
    if (!response.ok) throw new Error(`Cannot read CI jobs (HTTP ${response.status})`)
    failures = 0
    const { jobs, total_count } = await response.json()
    if (total_count > jobs.length) throw new Error('CI jobs exceed one page')
    if (buildsReady(jobs)) break
    console.log('Waiting for JS and WASM producers')
    await delay(10_000)
  }
}
