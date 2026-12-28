import { execFileSync } from 'node:child_process'
import { readFileSync } from 'node:fs'
import { setTimeout as delay } from 'node:timers/promises'

const delays = [120, 300]

export function retryDelay(run, repository, head, jobs, annotations) {
  if (run.path !== '.github/workflows/release-npm.yml' || run.head_repository?.full_name !== repository ||
      run.head_sha !== head || run.head_branch !== 'canary' || run.event !== 'workflow_run' ||
      run.status !== 'completed' || !['cancelled', 'failure'].includes(run.conclusion) ||
      !delays[run.run_attempt - 1]) return 0

  // Do not repeat or resume publication, including after a partial upload.
  if (jobs.some(job => job.name === 'publish' && job.conclusion !== 'skipped')) return 0
  const failed = jobs.filter(job => !['skipped', 'success'].includes(job.conclusion))
  if (!failed.length) return 0
  for (const job of failed) {
    if (!['cancelled', 'failure'].includes(job.conclusion) || job.runner_id !== 0 ||
        !job.labels.includes('macos-15')) return 0
    const notes = annotations(job.id)
    const errors = notes.filter(note => note.annotation_level === 'failure')
    if (errors.length !== 1 || !errors[0].message.includes('job was not acquired by Runner of type hosted') ||
        !notes.some(note => /capacity constraints.*macOS arm64 runners/i.test(note.message))) return 0
  }
  return delays[run.run_attempt - 1]
}

if (import.meta.main) {
  const { GITHUB_EVENT_PATH, GITHUB_REPOSITORY: repo } = process.env
  const { workflow_run: event } = JSON.parse(readFileSync(GITHUB_EVENT_PATH, 'utf8'))
  const api = (path, ...args) => execFileSync('gh', ['api', 'repos/' + repo + path, ...args],
    { encoding: 'utf8', maxBuffer: 16 << 20 })
  const pages = path => JSON.parse(api(path, '--paginate', '--slurp'))
  const path = '/actions/runs/' + event.id
  function check() {
    const current = JSON.parse(api(path))
    if (current.run_attempt !== event.run_attempt || current.head_sha !== event.head_sha) return 0
    const head = JSON.parse(api('/git/ref/heads/canary')).object.sha
    const jobs = pages(path + '/jobs?filter=latest&per_page=100').flatMap(page => page.jobs)
    return retryDelay(current, repo, head, jobs,
      id => pages('/check-runs/' + id + '/annotations?per_page=100').flat())
  }

  const seconds = check()
  if (seconds) {
    console.log('ARM64 runner allocation failed. Rechecking in %d seconds.', seconds)
    await delay(seconds * 1000)
    if (check()) {
      api(path + '/rerun-failed-jobs', '--method', 'POST')
      console.log('Requested a retry for unsuccessful jobs in run %d.', event.id)
    }
  }
}
