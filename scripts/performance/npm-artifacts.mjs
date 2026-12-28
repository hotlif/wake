import assert from 'node:assert/strict'
import { appendFileSync, readFileSync } from 'node:fs'
import { setTimeout as delay } from 'node:timers/promises'
import { npmPlatforms } from './npm-report.mjs'

export function pickRun(runs, { event, sha, branch, repo, number }) {
  return runs
    .filter(run => run.conclusion !== 'cancelled' && run.event === event && run.head_sha === sha
      && run.head_branch === branch && run.head_repository?.id === repo
      && (!number || !run.pull_requests?.length || run.pull_requests.some(pr => pr.number === number)))
    .sort((a, b) => b.id - a.id)[0]
}

export function validateRevision(metadata, base, head, merge) {
  assert.equal(metadata.headSha, head)
  assert.equal(metadata.baseSha, base)
  assert.match(metadata.revision, /^[0-9a-f]{40}$/)
  if (merge) assert.equal(metadata.revision, merge)
}

async function get(path) {
  const env = process.env
  const url = env.GITHUB_API_URL + '/repos/' + env.GITHUB_REPOSITORY + '/actions/' + path
  for (let i = 0; ; i++) {
    try {
      const response = await fetch(url, {
        headers: { Authorization: 'Bearer ' + env.GITHUB_TOKEN },
        redirect: 'error', signal: AbortSignal.timeout(20000),
      })
      if (!response.ok) throw Error('Cannot read CI run (HTTP ' + response.status + ')')
      return await response.json()
    } catch (error) {
      if (i === 2) throw error
      await delay(5000)
    }
  }
}

export async function artifactRun(ref, event, number, name, request = get, pause = delay) {
  const url = 'workflows/ci.yml/runs?event=' + event + '&head_sha=' + ref.sha
  const required = event === 'pull_request'
  for (let i = 0; ; i++) {
    const { workflow_runs: runs } = await request(url)
    const run = pickRun(runs, { event, sha: ref.sha, repo: ref.repo.id, branch: ref.ref, number })
    if (run) {
      const { artifacts } = await request('runs/' + run.id + '/artifacts?per_page=100')
      if (artifacts.some(item => !item.expired && item.name === name)) return run.id
      if (!required && i >= 3) return
      if (run.status === 'completed') {
        if (!required) return
        throw Error('Missing ' + name + ' in CI run ' + run.id)
      }
    } else if (!required) return
    else if (i >= 10) throw Error('No matching CI run for ' + ref.sha)
    console.log('Waiting for ' + name + ' from CI ' + (run?.id ?? ref.sha))
    await pause(30000)
  }
}

if (import.meta.main) {
  const { pull_request: pr } = JSON.parse(readFileSync(process.env.GITHUB_EVENT_PATH))
  const platform = process.argv[2]
  if (platform === '--wait') {
    await Promise.all(npmPlatforms.map(target =>
      artifactRun(pr.head, 'pull_request', pr.number, 'npm-consumer-' + target)))
    process.exit(0)
  }
  assert.ok(npmPlatforms.includes(platform))
  const name = 'npm-consumer-' + platform
  const head = await artifactRun(pr.head, 'pull_request', pr.number, name)
  const base = await artifactRun(pr.base, 'push', null, name)
  if (!base) console.warn('::warning::Baseline CI archive unavailable for ' + pr.base.sha)
  appendFileSync(process.env.GITHUB_OUTPUT, 'head=' + head + '\nbase=' + (base ?? '') + '\n')
}
