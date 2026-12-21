import assert from 'node:assert/strict'
import { test } from 'node:test'
import { summarizeInput, presentation, verifyGpu, compositorFrame } from './input.mjs'

const sample = {
  trusted: true, restoring: true, busy: true, firstInput: 16, clickDuration: null,
  down: 40, click: 48, downQueue: 5, queue: 3, dom: 4, frame: 10, following: 26,
}

test('match the frame carrying the commit even when multiple frames present together and IDs recur', () => {
  const event = (name, ph, ts, args = {}) => ({ name, ph, ts, pid: 5, tid: 3, id2: { local: 'a' }, args })
  const frame = 'PipelineReporter'
  const swap = 'SwapEndToPresentationCompositorFrame'
  const report = (ts, frame_sequence) => event(frame, 'b', ts,
    { frame_reporter: { frame_sequence, state: 'STATE_PRESENTED_ALL' } })
  const start = event('Scheduler::BeginImplFrame', 'X', 110, {
    args: { frame_time_us: 100, sequence_number: 17, deadline_us: 16100 },
  })
  const submit = 'EndActivateToSubmitCompositorFrame'
  const records = [report(100, 17), start, event('Commit', 'b', 5900), event('Commit', 'e', 6100),
    event('Activation', 'e', 7100), event(submit, 'e', 16300), event(swap, 'b', 17000),
    event(swap, 'e', 32100), event(frame, 'e', 32100)]
  const read = events => compositorFrame(events, 5, 6000, 17000, 32100)
  const other = records.filter(e => e.name !== 'Commit').map(e => ({ ...e, tid: 8 }))
  const result = read([...records, ...other, report(32100, 19), report(1, 15),
    event(swap, 'e', 100), event(frame, 'e', 100)].reverse())
  assert.deepEqual(result, { sequence: 17, commitToActivation: 1.1, activationToSubmit: 9.2,
    commitLate: false, activationLate: false, submitLate: true })
  for (const record of records) assert.throws(() => read(records.filter(e => e !== record)))
  assert.throws(() => read([...records, ...records.map(e => ({ ...e, tid: 8 }))]))
  assert.throws(() => read([...records, start]))
  assert.throws(() => read(records.map(e => e === start ? { ...e, args: { args: {
    ...start.args.args, sequence_number: 18,
  } } } : e)))
})

test('keep below-threshold clicks in the denominator, not in duration percentiles', () => {
  const samples = Array.from({ length: 20 }, (_, i) => ({ ...sample, dom: i + 4,
    frame: i + 10, following: i + 26, clickDuration: i === 0 ? 32 : null }))
  const result = summarizeInput(samples)
  assert.equal(result.count, 20)
  assert.equal(result.dom.p95, 22)
  assert.equal(result.pressToDom.p95, 30)
  assert.equal(result.pressToFrame.p95, 36)
  assert.equal(result.clickReported, 1)
  assert.equal(result.clickWorstReported, 32)
  assert.equal(summarizeInput([sample]).clickWorstReported, null)
})

test('reject untrusted, late, mixed or incomplete observations', () => {
  for (const bad of [{ trusted: false }, { busy: false }, { restoring: false, busy: false },
    { firstInput: null }, { click: 39 }, { dom: 1 }, { following: NaN }, { clickDuration: -1 }]) {
    assert.throws(() => summarizeInput([sample, { ...sample, ...bad }]))
  }
})

test('GPU measurement requires hardware compositing and rasterization', () => {
  const gpu = { renderer: 'ANGLE (NVIDIA, Direct3D11)', compositing: 'enabled', rasterization: 'enabled' }
  verifyGpu(gpu)
  for (const bad of [{ renderer: 'Google SwiftShader' }, { renderer: 'Microsoft Basic Render Driver' },
    { renderer: '' }, { compositing: 'disabled_software' }, { rasterization: 'disabled_off' }]) {
    assert.throws(() => verifyGpu({ ...gpu, ...bad }))
  }
})

test('pair the trusted click with its own renderer trace even below the observer threshold', () => {
  const data = { interactionId: 7, type: 'click', timeStamp: 48, duration: 13,
    processingStart: 50, processingEnd: 51, commitFinishTime: 53 }
  const begin = { name: 'EventTiming', ph: 'b', ts: 88000, id: '0x1', pid: 10, tid: 4, args: { data } }
  const end = { ...begin, ph: 'e', ts: 101000, args: {} }
  const hit = { ...sample, entries: [{ entryType: 'first-input', interactionId: 7 }] }
  const trace = [{ ...end, ts: 12000 }, { ...end, pid: 17 }, begin, end]
  assert.deepEqual(presentation(hit, trace), { clickToPresentation: 13, pressToPresentation: 21,
    clickToCommit: 5, commitToPresentation: 8 })
  const late = { ...begin, args: { data: { ...data, commitFinishTime: 64 } } }
  assert.throws(() => presentation(hit, [late, end]), /commitFinishTime=64.*presentation=61/)
  for (const bad of [[begin], [begin, { ...end, ts: 110000 }], [begin, end, begin],
    [begin, { ...end, tid: 5 }], [begin, { ...end, pid: 1 }]]) {
    assert.throws(() => presentation(hit, bad))
  }
  for (const patch of [{ timeStamp: 40 }, { type: 'pointerup' }, { interactionId: 2 },
    { commitFinishTime: 0 }, { commitFinishTime: 64 }, { duration: NaN }]) {
    assert.throws(() => presentation(hit, [{ ...begin, args: { data: { ...data, ...patch } } }, end]))
  }
})

test('follow the original mouse event through display swap and keep overlapping raster work separate', () => {
  const hit = { ...sample, entries: [{ entryType: 'first-input', interactionId: 7 }] }
  const data = { interactionId: 7, type: 'click', timeStamp: 48, duration: 21,
    processingStart: 50, processingEnd: 51, commitFinishTime: 53 }
  const click = { name: 'EventTiming', ph: 'b', ts: 88000, id: '0x1', pid: 10, tid: 4, args: { data } }
  const end = { ...click, ph: 'e', ts: 109000, args: {} }
  const up = { name: 'InputLatency::MouseUp', ph: 'b', ts: 88000, id: '0x2', pid: 20, tid: 3 }
  const swap = { ...up, ph: 'e', ts: 98000 }
  const components = [
    ['COMPONENT_INPUT_EVENT_LATENCY_ORIGINAL', 88000],
    ['COMPONENT_INPUT_EVENT_LATENCY_RENDERER_SWAP', 94000],
    ['COMPONENT_DISPLAY_COMPOSITOR_RECEIVED_FRAME', 95000],
    ['COMPONENT_INPUT_EVENT_GPU_SWAP_BUFFER', 97000],
    ['COMPONENT_INPUT_EVENT_LATENCY_FRAME_SWAP', 98000],
  ].map(([component_type, time_us]) => ({ component_type, time_us }))
  const mouse = (component_info = components) => ({ ...up, args: { chrome_latency_info: { component_info } } })
  const task = { name: 'RasterTask', pid: 10, ts: 93000, ph: 'X', dur: 800 }
  const trace = [click, end, task, { ...task, ts: 93200 }, { ...task, pid: 20 }, { ...task, ts: 94000 }]
  const result = presentation(hit, [...trace, { ...mouse(), ts: 87999 }, mouse(), swap], true)
  assert.deepEqual(result, { clickToPresentation: 21, pressToPresentation: 29, clickToCommit: 5,
    commitToPresentation: 16, commitToRendererSwap: 1, rendererToDisplay: 1, displayToGpuSwap: 2,
    swap: 1, swapToPresentation: 11, rasterTasks: 2, rasterWork: 1.6 })
  for (const bad of [[], [mouse(), swap, mouse()], [mouse(), { ...swap, pid: 30 }],
    [mouse(), { ...swap, ts: 99000 }], [mouse(components.slice(1)), swap],
    [mouse(components.concat(components[2])), swap],
    [mouse(components.map((e, i) => i === 1 ? { ...e, time_us: 96000 } : e)), swap]]) {
    assert.throws(() => presentation(hit, [...trace, ...bad], true))
  }
})
