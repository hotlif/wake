import test from 'node:test'
import assert from 'node:assert/strict'
import { buildComment, publish, marker } from './pr-comment.mjs'

const head = 'a'.repeat(40), base = 'b'.repeat(40)
const run = { id: 48, head_sha: head, conclusion: 'success', head_repository: { full_name: 'other/wake' },
  head_branch:'feature', pull_requests: [{ number: 5 }] }
const pr = { state:'open', number:5, head:{sha:head, ref:'feature', repo:{full_name:'other/wake'}},base:{sha:base} }
const point = n => ({point:n,lower:n*.99,upper:n*1.01})
const report = { schemaVersion:'wake.performance.v1', baseSha:base, headSha:head, enforce:true,
  benchmarks: [
    {id:'northstar/dev_config_map',base:point(80000000),head:point(40000000)},
    {id:'northstar_app/cli_bytes',base:point(1024),head:point(2048),unit:'bytes'},
    {id:'bundle_2k/cold',base:point(100),head:{point:110,lower:90,upper:150}},
    {id:'other|\n@everyone',base:point(123),head:point(321)},
  ] }

test('comparison shows units, direction and uncertainty with no untrusted text', () => {
  const body = buildComment(run,[report])
  assert.match(body,/80\.00 ms.*40\.00 ms.*-50\.00%.*提升/)
  assert.match(body,/1.00 KiB.*2.00 KiB.*退化/)
  assert.match(body,/不确定/)
  assert.doesNotMatch(body,/@everyone/)
  assert.match(buildComment(run,[]),/缺失/)
  assert.doesNotMatch(buildComment(run,[{...report,headSha:base}]),/80.00 ms/)
  assert.match(buildComment(run,[{...report,outputEquivalence:{status:'different'}}]),/不可比/)
  assert.match(buildComment(run,[{...report,enforce:false}]),/不可比/)
  const retested = {...report.benchmarks[0],retestBase:point(30000000),retest:point(40000000)}
  assert.match(buildComment(run,[{...report,benchmarks:[retested]}]),/复测 \+33\.33%.*不确定/)
})

test('fresh reports create once and update only the bot marker, even for forks', async () => {
  const writes = []
  const comments = [{ id:7, user:{login:'reviewer'},body:marker }]
  const api=async (path,method,body)=>{
    if(method){ writes.push([path,method,body]); return }
    if(path.startsWith('/pulls?')) return [pr]
    if(path==='/pulls/5') return pr
    if(path.includes('/comments?')) return comments
    throw Error(path)
  }
  await publish(run, [report], api)
  assert.equal(writes[0][1],'POST')
  comments.push({id:8,user:{login:'github-actions[bot]'},body:writes[0][2].body})
  await publish({...run,pull_requests:[]}, [report], api)
  assert.deepEqual(writes[1].slice(0,2),['/issues/comments/8','PATCH'])
  await publish({...run,head_sha:base}, [report], api)
  assert.equal(writes.length,2)
})

test('a second page marker is updated only for the exact head, repository and base', async () => {
  let current = pr
  const writes = []
  const api = async (path, method, body) => {
    if (method) {
      writes.push({ path, method, body: body.body })
      return
    }
    if (path.endsWith('page=1')) return Array(100).fill({ user: { login: 'author' } })
    if (path.endsWith('page=2')) return [{ id: 17, user: { login: 'github-actions[bot]' }, body: marker }]
    if (path === '/pulls/5') return current
    throw Error(path)
  }
  await publish(run, [{ ...report, baseSha: 'c'.repeat(40) }], api)
  assert.equal(writes[0].method, 'PATCH')
  assert.equal(writes[0].path, '/issues/comments/17')
  assert.doesNotMatch(writes[0].body, /80\.00 ms/)
  current = { ...pr, state: 'closed' }
  await publish(run, [report], api)
  current = { ...pr, head: { ...pr.head, repo: { full_name: 'another/wake' } } }
  await publish(run, [report], api)
  assert.equal(writes.length, 1)
})

test('a five percent change is within the tolerance, confirmed regressions are labelled', () => {
  const benchmarks = [
    { id: 'northstar_app/reload', base: point(100), head: point(105) },
    { id: 'northstar_app/cached', base: point(100), head: point(120), retest: point(119), status: 'failure' },
  ]
  const body = buildComment(run, [{ ...report, benchmarks }])
  assert.match(body, /\+5\.00%.*基本不变/)
  assert.match(body, /\+20\.00%.*复测 \+19\.00%.*退化 · 阻断/)
})
