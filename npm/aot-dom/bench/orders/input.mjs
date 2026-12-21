import assert from 'node:assert/strict'

export function summarizeInput(samples) {
  const count = samples.length
  assert.ok(count > 0)
  const clicks = []
  const intervals = samples.map(s => {
    assert.equal(s.trusted, true)
    assert.equal(s.restoring, samples[0].restoring)
    assert.equal(s.busy, s.restoring)
    const press = s.click - s.down
    assert.ok(press >= 0)
    assert.ok(s.queue <= s.dom && s.dom <= s.frame && s.frame <= s.following)
    if (s.clickDuration !== null) {
      assert.ok(Number.isFinite(s.clickDuration) && s.clickDuration >= 0)
      clicks.push(s.clickDuration)
    }
    return { ...s, pressToDom: press + s.dom, pressToFrame: press + s.frame }
  })
  const result = { count, clickReported: clicks.length, clickWorstReported: clicks.length ? Math.max(...clicks) : null }
  const keys = ['firstInput', 'downQueue', 'queue', 'dom', 'frame', 'following', 'pressToDom', 'pressToFrame']
  if (samples.some(s => s.clickToPresentation !== undefined)) {
    keys.push('clickToPresentation', 'pressToPresentation', 'clickToCommit', 'commitToPresentation')
  }
  if (samples.some(s => s.swapToPresentation !== undefined)) {
    keys.push('commitToRendererSwap', 'rendererToDisplay', 'displayToGpuSwap', 'swap', 'swapToPresentation',
      'rasterTasks', 'rasterWork')
  }
  if (samples.some(s => s.compositor)) {
    for (const key of ['commitLate', 'activationLate', 'submitLate']) {
      assert.ok(samples.every(s => typeof s.compositor?.[key] === 'boolean'))
      result[key] = samples.filter(s => s.compositor[key]).length
    }
    for (const key of ['commitToActivation', 'activationToSubmit']) {
      for (const interval of intervals) interval[key] = interval.compositor[key]
      keys.push(key)
    }
  }
  for (const key of keys) {
    const values = intervals.map(s => s[key]).sort((a, b) => a - b)
    assert.ok(values.every(value => Number.isFinite(value) && value >= 0))
    const rank = p => Number(values[Math.ceil(count * p) - 1].toFixed(2))
    result[key] = { p50: rank(0.5), p95: rank(0.95), worst: rank(1) }
  }
  return result
}

// Keep hit testing outside the measured interval. The first order survives
// filtering at the same coordinates. Use a fresh document for first-input.
export async function selectWithMouse(page, restoring, delay = 0) {
  const point = await page.evaluate(async restoring => {
    const list = document.getElementById('orders')
    const frame = () => new Promise(resolve => requestAnimationFrame(resolve))
    const busy = () => list.getAttribute('aria-busy') === 'true'
    if (restoring) {
      document.getElementById('filter').click()
      await Promise.resolve()
      for (let i = 0; busy() && i < 900; i++) await frame()
      if (busy() || list.querySelectorAll('.order').length !== 3334) throw Error('filter')
    }
    const button = list.querySelector('[data-id="1"] button')
    const rect = button.getBoundingClientRect()
    await frame()
    await frame()
    const entries = []
    const capture = records => {
      for (const { entryType, name, interactionId, startTime, duration, processingStart, processingEnd } of records) {
        if (!['pointerdown', 'pointerup', 'click'].includes(name)) continue
        entries.push({ entryType, name, interactionId, startTime, duration, processingStart, processingEnd })
      }
    }
    const observer = new PerformanceObserver(records => capture(records.getEntries()))
    for (const type of ['first-input', 'event']) observer.observe({ type, durationThreshold: 16 })
    const sample = { entries }
    button.addEventListener('pointerdown', event => {
      sample.down = event.timeStamp
      sample.downQueue = performance.now() - sample.down
      sample.busy = busy()
    }, { once: true })
    button.addEventListener('click', event => {
      sample.trusted = event.isTrusted
      sample.click = event.timeStamp
      sample.queue = performance.now() - sample.click
    }, { once: true })
    const changes = new MutationObserver(() => {
      if (button.getAttribute('aria-pressed') !== 'true') return
      changes.disconnect()
      sample.dom = performance.now() - sample.click
      requestAnimationFrame(() => {
        sample.frame = performance.now() - sample.click
        requestAnimationFrame(() => { sample.following = performance.now() - sample.click })
      })
    })
    changes.observe(button, { attributes: true, attributeFilter: ['aria-pressed'] })
    window.readSelection = async () => {
      for (let i = 0; (busy() || sample.following == null) && i < 900; i++) await frame()
      await frame()
      await frame()
      // The GPU can present later than the second frame callback.
      for (let i = 0; i < 60 && !entries.some(e => e.entryType === 'first-input'); i++) await frame()
      capture(observer.takeRecords())
      observer.disconnect()
      if (busy() || !sample.trusted || document.activeElement !== button ||
          !button.parentNode.classList.contains('selected') || list.querySelectorAll('.selected').length !== 1 ||
          list.querySelectorAll('.order').length !== 10000) throw Error('invalid selection')
      return sample
    }
    return { x: rect.x + rect.width / 2, y: rect.y + rect.height / 2 }
  }, restoring)
  await page.mouse.move(point.x, point.y)
  if (restoring) await page.evaluate(() => document.getElementById('all').click())
  if (delay) await new Promise(resolve => setTimeout(resolve, delay))
  await page.mouse.down()
  await page.mouse.up()
  const sample = await page.evaluate(() => window.readSelection())
  assert.equal(sample.busy, restoring)
  assert.ok(Number.isFinite(sample.following))
  // Unreported events below Chrome's threshold have unknown durations.
  // first-input covers pointerdown even when there are no event entries.
  const first = sample.entries.find(e => e.entryType === 'first-input')
  assert.equal(first?.name, 'pointerdown')
  assert.ok(first.interactionId > 0)
  assert.ok(Math.abs(first.startTime - sample.down) < 1)
  const click = sample.entries.find(e => e.name === 'click' && e.interactionId === first.interactionId && Math.abs(e.startTime - sample.click) < 1)
  return { restoring, delay, ...sample, firstInput: first.duration, clickDuration: click?.duration ?? null }
}

export function verifyGpu(gpu) {
  assert.ok(gpu.renderer && !/swiftshader|llvmpipe|basic render|software|warp\b/i.test(gpu.renderer))
  assert.equal(gpu.compositing, 'enabled')
  assert.equal(gpu.rasterization, 'enabled')
}

// A display swap may present several reporters together. Match the one
// carrying this main-thread commit. Local async IDs can be recycled as
// soon as a reporter closes, including at the same timestamp.
export function compositorFrame(events, pid, commit, swap, presented) {
  const renderer = events.filter(e => e.pid === pid)
  const matches = []
  for (const end of renderer) {
    if (end.name !== 'PipelineReporter' || end.ph !== 'e' || end.ts !== presented || !end.id2?.local) continue
    const track = renderer.filter(e => e.tid === end.tid && e.id2?.local === end.id2.local)
    const starts = track.filter(e => e.name === end.name && e.ph === 'b' && e.ts < end.ts)
    const from = Math.max(...starts.map(e => e.ts))
    if (from > commit || !starts.length) continue
    const parts = track.filter(e => e.ph === 'b' ? e.ts >= from && e.ts < presented : e.ts > from && e.ts <= presented)
    const phase = (name, ph) => parts.filter(e => e.name === name && e.ph === ph)
    const commits = phase('Commit', 'b').filter(e => e.ts <= commit)
    if (!commits.length || !phase('Commit', 'e').some(e => e.ts >= commit)) continue
    const reporters = starts.filter(e => e.ts === from)
    assert.equal(reporters.length, 1)
    const report = reporters[0].args.frame_reporter
    assert.ok(report.state === 'STATE_PRESENTED_ALL' || report.state === 'STATE_PRESENTED_PARTIAL')
    function time(name, ph = 'e') {
      const hits = phase(name, ph)
      assert.equal(hits.length, 1, name)
      return hits[0].ts
    }
    const activation = time('Activation')
    const submit = time('EndActivateToSubmitCompositorFrame')
    assert.ok(time('Commit', 'b') <= commit && commit <= time('Commit') && time('Commit') <= activation &&
      activation <= submit && submit <= swap)
    const endpoint = 'SwapEndToPresentationCompositorFrame'
    assert.equal(time(endpoint, 'b'), swap)
    assert.equal(time(endpoint), presented)
    const sequence = report.frame_sequence
    assert.ok(Number.isSafeInteger(sequence))
    const frames = renderer.filter(e => e.name === 'Scheduler::BeginImplFrame' && e.tid === end.tid &&
      e.args.args?.sequence_number === sequence && e.args.args.frame_time_us === from)
    assert.equal(frames.length, 1, 'Missing or ambiguous frame deadline')
    const deadline = frames[0].args.args.deadline_us
    assert.ok(Number.isSafeInteger(deadline) && deadline > from)
    matches.push({ sequence, commitToActivation: (activation - commit) / 1000,
      activationToSubmit: (submit - activation) / 1000, commitLate: commit > deadline,
      activationLate: activation > deadline, submitLate: submit > deadline })
  }
  assert.equal(matches.length, 1, 'Missing or ambiguous compositor frame')
  return matches[0]
}

// EventTiming trace records retain unrounded durations even when the
// PerformanceObserver threshold filters the click. Require a real commit
// and a matching end in the same renderer, not just a frame callback.
export function presentation(sample, events, pipeline = false) {
  const first = sample.entries.find(e => e.entryType === 'first-input')
  assert.ok(sample.trusted && first?.interactionId > 0)
  const begins = events.filter(e => {
    const data = e.args?.data
    return e.name === 'EventTiming' && e.ph === 'b' && data?.type === 'click' &&
      data.interactionId === first.interactionId && Math.abs(data.timeStamp - sample.click) < 1
  })
  assert.equal(begins.length, 1, 'Expected a single click for this interaction')
  const [begin] = begins
  const { duration, timeStamp, processingStart, processingEnd, commitFinishTime } = begin.args.data
  const ends = events.filter(e => e.name === 'EventTiming' && e.ph === 'e' && e.id === begin.id &&
    e.pid === begin.pid && e.tid === begin.tid && e.ts >= begin.ts)
  assert.equal(ends.length, 1, 'Missing or ambiguous click endpoint')
  assert.ok(Math.abs((ends[0].ts - begin.ts) / 1000 - duration) < 0.01)
  assert.ok(timeStamp <= processingStart && processingStart <= processingEnd &&
    processingEnd <= commitFinishTime && commitFinishTime <= timeStamp + duration,
    `Invalid click timeline timeStamp=${timeStamp} processingStart=${processingStart} processingEnd=${processingEnd} ` +
    `commitFinishTime=${commitFinishTime} presentation=${timeStamp + duration}`)
  const clickToCommit = commitFinishTime - timeStamp
  const result = { clickToPresentation: duration, pressToPresentation: sample.click - sample.down + duration,
    clickToCommit, commitToPresentation: duration - clickToCommit }
  if (!pipeline) return result

  // MouseUp runs in the browser process. Its original timestamp shares
  // the trace clock with click, but neither its PID nor its ID does.
  const mouse = events.filter(e => e.name === 'InputLatency::MouseUp' && e.ph === 'b' && e.ts === begin.ts)
  assert.equal(mouse.length, 1, 'Missing or ambiguous mouse release')
  const [up] = mouse
  const info = up.args.chrome_latency_info
  assert.ok(up.id && !info.is_coalesced)
  function time(name) {
    const hits = info.component_info.filter(c => c.component_type === name)
    assert.equal(hits.length, 1, name)
    assert.ok(Number.isSafeInteger(hits[0].time_us))
    return hits[0].time_us
  }
  assert.equal(time('COMPONENT_INPUT_EVENT_LATENCY_ORIGINAL'), begin.ts)
  const commit = begin.ts + Math.round(clickToCommit * 1000)
  const renderer = time('COMPONENT_INPUT_EVENT_LATENCY_RENDERER_SWAP')
  const display = time('COMPONENT_DISPLAY_COMPOSITOR_RECEIVED_FRAME')
  const start = time('COMPONENT_INPUT_EVENT_GPU_SWAP_BUFFER')
  const finish = time('COMPONENT_INPUT_EVENT_LATENCY_FRAME_SWAP')
  const swaps = events.filter(e => e.name === up.name && e.ph === 'e' && e.id === up.id &&
    e.pid === up.pid && e.tid === up.tid && e.ts >= up.ts)
  assert.equal(swaps.length, 1)
  assert.equal(swaps[0].ts, finish)
  assert.ok(commit <= renderer && renderer <= display && display <= start && start <= finish && finish <= ends[0].ts)
  if (pipeline === 'frames') result.compositor = compositorFrame(events, begin.pid, commit, finish, ends[0].ts)
  const tasks = events.filter(e => e.name === 'RasterTask' && e.ph === 'X' && e.pid === begin.pid &&
    e.ts >= commit && e.ts < renderer)
  assert.ok(tasks.every(e => Number.isFinite(e.dur) && e.dur >= 0))
  return { ...result, commitToRendererSwap: (renderer - commit) / 1000, rendererToDisplay: (display - renderer) / 1000,
    displayToGpuSwap: (start - display) / 1000, swap: (finish - start) / 1000,
    swapToPresentation: (ends[0].ts - finish) / 1000, rasterTasks: tasks.length,
    rasterWork: tasks.reduce((sum, e) => sum + e.dur, 0) / 1000 }
}

export async function measurePresentation(page, restoring, pair, pipeline = false) {
  const session = await page.context().newCDPSession(page)
  const events = []
  const frames = pipeline === 'frames'
  const phases = new Set(['PipelineReporter', 'Commit', 'Activation', 'EndActivateToSubmitCompositorFrame',
    'SwapEndToPresentationCompositorFrame'])
  session.on('Tracing.dataCollected', ({ value }) => {
    for (const e of value) {
      if (e.name === 'EventTiming' && (e.ph === 'e' || e.args?.data?.type === 'click')) events.push(e)
      if (pipeline && (e.name === 'InputLatency::MouseUp' || e.name === 'RasterTask')) events.push(e)
      if (frames && (e.name === 'Scheduler::BeginImplFrame' ||
          phases.has(e.name) && e.cat.includes('devtools.timeline.frame'))) events.push(e)
    }
  })
  // Spread input over a nominal refresh interval. Both builds receive
  // the same driver delays. They are outside the measured interval.
  const delay = [0, 8, 4, 12, 2, 10, 6, 14][pair % 8]
  const categories = pipeline ? 'devtools.timeline,latencyInfo,cc' : 'devtools.timeline'
  await session.send('Tracing.start', { categories: frames ? categories + ',disabled-by-default-devtools.timeline.frame' : categories })
  let sample
  try {
    sample = await selectWithMouse(page, restoring, delay)
  } finally {
    const done = new Promise(resolve => session.once('Tracing.tracingComplete', resolve))
    await session.send('Tracing.end')
    await done
    await session.detach()
  }
  return { ...sample, ...presentation(sample, events, pipeline), events }
}
