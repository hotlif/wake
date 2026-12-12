import assert from 'node:assert/strict'
import { setTimeout as sleep } from 'node:timers/promises'
import { classify, compare, serialDepth } from './report.mjs'
import { cpuTimes, paths } from './metrics.mjs'

const actions = { dialog: 'open', excel: 'confirm', pair: 'pair', panel: 'panel', nested: 'nested' }
const css = "k=>getComputedStyle(document.body).getPropertyValue('--'+k).trim()"
export async function navigate(tab, host, spec, order) {
  await tab.call('Page.navigate', { url: host.origin + host.route })
  for (let i = 0; !tab.log.some((m) => m.method === 'Page.loadEventFired'); i++) {
    if (i > 1000) throw new Error('navigation timeout')
    await sleep(5)
  }
  const state = await tab.evaluate(`(async()=>{
    for(let i=0;i<500&&!window.readyAt&&!window.startError;i++)await new Promise(r=>setTimeout(r,10));
    const css=${css};
    return {ready:window.readyAt,error:window.startError,route:document.querySelector('main')?.dataset.page,
      title:document.querySelector('h1')?.innerText,styles:[css('boot'),css('${spec.route}')]}
  })()`)
  if (!state.ready)
    throw new Error(
      'startup failed ' +
        JSON.stringify([
          state,
          host.sent,
          tab.log.filter((m) => m.method === 'Runtime.exceptionThrown').slice(-1),
        ]),
    )
  assert.equal(state.route, spec.route)
  assert.equal(state.styles[0], 'ready')
  if (spec.route !== 'home') assert.equal(state.styles[1], 'ready')
  if (spec.route === 'orders') assert.equal(state.title, 'Orders revision-' + order)
  return state.ready
}

export async function click(tab, action, button) {
  const state = await tab.evaluate(`(async()=>{
    const css=${css}, target=document.getElementById('${actions[action]}')
    if(!target?.offsetHeight)throw Error('not interactive: ${action}')
    const start=performance.now()
    target.click()
    await window.task
    const box=document.querySelector('section')
    const text=box.innerText, result=box.dataset.result, elapsed=performance.now()-start
    return {elapsed,text,result,dialog:css('dialog'),details:css('details'),effects}
  })()`)
  if (action === 'dialog') {
    assert.ok(state.text.includes('Button revision-' + button + ' SpinHooks'), state.text)
    assert.equal(state.dialog, 'ready')
  } else if (action === 'excel') {
    assert.equal(state.result, 'XLSX')
    assert.equal(state.effects.excel, 1)
  } else if (action === 'pair') {
    assert.equal(state.text, 'selectVirtual0.0.3|treeVirtual0.0.2')
    assert.equal(state.effects.virtual, 1)
  } else if (action === 'panel') {
    assert.equal(state.text, 'item0,item1,item2,item3,item4,item5')
  } else {
    assert.equal(state.text, 'Details')
    assert.equal(state.details, 'ready')
  }
  return state.elapsed
}

// Retain the actual URL, including the HTML path. Reconcile every server GET
// with a renderer request. A cached script may also have a preload event.
function network(tab, host) {
  const ids = new Map()
  for (const { method, params: p, step } of tab.log) {
    if (method === 'Network.requestWillBeSent' && p.request.url.startsWith(host.origin + '/')) {
      const url = p.request.url.slice(host.origin.length)
      if (url !== '/favicon.ico') ids.set(p.requestId, { url, start: p.timestamp, step })
    }
    const r = ids.get(p.requestId)
    if (!r) continue
    if (method === 'Network.requestServedFromCache') r.servedFromCache = true
    if (method === 'Network.responseReceived') {
      const { fromServiceWorker, fromDiskCache, fromPrefetchCache, status } = p.response
      Object.assign(r, { fromServiceWorker, fromDiskCache, fromPrefetchCache, status })
    }
    if (method === 'Network.responseReceivedExtraInfo') r.httpStatus = p.statusCode
    if (method === 'Network.loadingFinished') r.end = p.timestamp
    if (method === 'Network.loadingFailed') throw new Error(r.url + ': ' + p.errorText)
  }
  const requests = [...ids.values()]
  for (const s of host.sent) {
    const r =
      requests.find((x) => x.url === s.url && !x.server && x.httpStatus === s.status) ??
      requests.find((x) => x.url === s.url && !x.server && !x.fromDiskCache && !x.servedFromCache)
    assert.ok(r, 'unmatched server request ' + JSON.stringify([s, requests.filter((x) => x.url === s.url)]))
    r.server = s.status
    r.body = s.body
    r.step = s.step
  }
  const byKind = {}
  let depth = 0
  for (const r of requests) {
    r.source = classify(r, r.server)
    assert.ok(r.end >= r.start, 'unfinished transfer ' + r.url)
    if (r.source === 'worker') throw new Error('unexpected service worker in HTTP cache cohort')
    const f = host.files.get(r.url === host.route ? '/index.html' : r.url)
    r.kind = f.kind
    const stats = (byKind[r.kind] ??= {
      transfer: 0,
      requests: 0,
      local: 0,
      revalidated: 0,
      download: 0,
      worker: 0,
    })
    stats.transfer += r.body ?? 0
    if (r.server) stats.requests++
    stats[r.source]++
  }
  for (let step = 0; step <= host.step; step++)
    depth += serialDepth(requests.filter((r) => r.step === step && r.server).map((r) => [r.start, r.end]))
  return {
    requests,
    byKind,
    metrics: { transfer: host.sent.reduce((n, x) => n + x.body, 0), requests: host.sent.length, depth },
  }
}

function expected(files, spec) {
  // This oracle comes from the fixture, independently of generated filenames.
  const roles = {
    home: spec.route === 'home' ? 0 : null,
    orders: spec.route === 'orders' ? 0 : null,
    reports: spec.route === 'reports' ? 0 : null,
    dialog: 'dialog',
    excel: 'excel',
    panel: 'panel',
    details: 'nested',
  }
  const wanted = {}
  for (const f of files) {
    const steps = []
    for (const name of [
      f.kind === 'css' ? f.url.split('.')[0].slice(1) : '',
      ...(f.modules ?? []).map((m) => m.source),
    ]) {
      const feature = name.replace(/^src\//, '').replace(/\.(js|css)$/, '')
      let role = roles[feature]
      if (/\/rc-(button|spin|hooks)\//.test(name)) role = 'dialog'
      if (/\/rc-(select|tree|checkbox|virtual)\//.test(name)) role = 'pair'
      if (/\/rc-item\d+\//.test(name)) role = 'panel'
      if (role === undefined) continue
      const step = typeof role === 'string' ? spec.actions.indexOf(role) + 1 : role
      steps.push(typeof role === 'string' && !step ? Infinity : (step ?? Infinity))
    }
    // A mixed file is early if any exclusive part of it arrived early.
    const step = Math.max(0, ...steps)
    wanted[f.url] = Number.isFinite(step) ? step : null
  }
  return wanted
}

async function visit(tab, host, release, spec, pair, version, trace) {
  host.reset(release.files, spec.route)
  const scriptTime = async () =>
    (await tab.call('Performance.getMetrics')).metrics.find((x) => x.name === 'ScriptDuration').value * 1000
  const before = await scriptTime()
  if (trace)
    await tab.call('Tracing.start', {
      categories: 'devtools.timeline,v8,disabled-by-default-v8.compile',
      transferMode: 'ReportEvents',
    })
  let cursor = 0
  const tag = () => {
    while (cursor < tab.log.length) tab.log[cursor++].step = host.step
  }
  const metrics = { ready: await navigate(tab, host, spec, pair === 'orders' ? version : 'A') }
  for (const action of spec.actions) {
    tag()
    host.step++
    metrics[action] = await click(tab, action, pair === 'button' ? version : 'A')
  }
  const duration = (await scriptTime()) - before
  const events = trace ? await tab.finishTrace() : []
  await sleep(40)
  tag()
  assert.equal(host.pending, 0)
  const net = network(tab, host)
  const pid = events.find(
    (x) => x.name === 'EvaluateScript' && x.args?.data?.url?.startsWith(host.origin),
  )?.pid
  const cpu = events
    .filter((e) => e.pid === pid && e.ph === 'X' && /^v8[.]/i.test(e.name))
    .map(({ name, pid, tid, ts, dur, ph }) => ({ name, pid, tid, ts, dur, ph }))
  const inventory = release.inventory.map((f) => (f.kind === 'html' ? { ...f, url: host.route } : f))
  const accesses = net.requests.map(({ url, step }) => ({ url, step }))
  const allowed = expected(inventory, spec)
  const early = accesses.filter(({ url, step }) => allowed[url] === null || step < allowed[url])
  const required = new Set(accesses.map((r) => r.url))
  metrics.mapping = inventory
    .filter((f) => required.has(f.url) && ['entry', 'mapping'].includes(f.kind))
    .reduce((n, f) => n + f.gzip, 0)
  return {
    inventory,
    accesses,
    allowed,
    early,
    byKind: net.byKind,
    requests: net.requests,
    metrics: { ...metrics, ...net.metrics, ...cpuTimes(cpu, duration) },
    cpu,
  }
}

export async function measure(browser, host, releases, cell) {
  const spec = paths[cell.path]
  return browser.isolated(async (create) => {
    let old
    if (cell.mode === 'warm') {
      const page = await create()
      try {
        old = await visit(page, host, releases.a, spec, cell.pair, 'A', false)
      } finally {
        await page.close()
      }
    }
    const page = await create()
    try {
      const { inventory, accesses, allowed, early, ...next } = await visit(
        page,
        host,
        releases.b,
        spec,
        cell.pair,
        'B',
        true,
      )
      const record = old ? { old: old.accesses, next: accesses, expected: allowed } : undefined
      const diff = old ? compare(old.inventory, inventory, record) : undefined
      return {
        ...cell,
        ...next,
        early: [...(old?.early ?? []), ...early],
        origin: host.origin,
        record,
        diff,
        prior: old?.requests,
      }
    } finally {
      await page.close()
    }
  })
}
