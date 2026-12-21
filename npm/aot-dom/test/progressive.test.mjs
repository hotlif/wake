import assert from 'node:assert/strict'
import { test } from '@crab-dev/wake/test'
import { ErrorBoundary, flushSync, keyed, mount, useCell, useLayoutEffect } from '../dist/index.mjs'
import { jsx } from '../dist/jsx-runtime.mjs'
import { useProgressiveList } from '../dist/scheduler.mjs'

const data = Array.from({ length: 7 }, (_, id) => ({ id, label: String(id) }))
const key = item => item.id

// Deliberately retain cancelled callbacks to simulate a host delivering stale work.
async function fixture(run, effect = () => {}, batchSize = 2, frameBudgetMs = undefined) {
  const root = document.createElement('main')
  const queue = [], delays = []
  const schedule = globalThis.setTimeout, cancel = globalThis.clearTimeout
  let list, stop
  function App() {
    list = useProgressiveList(data, { key, batchSize, frameBudgetMs })
    useLayoutEffect(() => { effect(list, list.items(), queue.length) })
    return keyed(list.items, { key, render: item => jsx('button', { children: item.label }) })
  }
  try {
    globalThis.setTimeout = (fn, delay) => { queue.push(fn); delays.push(delay); return queue.length }
    globalThis.clearTimeout = () => {}
    stop = mount(root, jsx(App, {}))
    const step = () => {
      assert.ok(queue.length)
      queue.shift()()
      assert.equal(root.textContent, list.items().map(x => x.label).join(''))
      assert.equal(root.children.length, list.items().length)
      assert.equal(new Set(list.items().map(key)).size, list.items().length)
    }
    const drain = () => {
      for (let i = 0; queue.length && i < 30; i++) step()
      assert.equal(queue.length, 0)
    }
    const deliver = () => queue.shift()()
    await run({ root, list, step, drain, stop, deliver, delays })
  } finally {
    globalThis.setTimeout = schedule
    globalThis.clearTimeout = cancel
    stop?.()
  }
}

test('progressive clear yields complete batches and only finish drains future work', () => fixture(async ({ root, list, step, drain }) => {
  const done = list.transition([])
  assert.equal(list.pending(), true)
  flushSync()
  assert.equal(root.textContent, '0123456')
  step()
  assert.equal(root.textContent, '01234')
  list.finish()
  assert.equal(root.textContent, '')
  assert.equal(list.pending(), false)
  assert.equal(await done, 'completed')
  drain()
  assert.equal(flushSync(() => { list.set(data); return 42 }), 42)
  assert.equal(root.textContent, '0123456')
}))

test('partial reverse retains every key and control while cancellation freezes the published snapshot', () => fixture(async ({ root, list, step, drain }) => {
  const nodes = [...root.children]
  const done = list.transition([...data].reverse())
  step()
  // Swap the outer pair without shifting every untouched row.
  assert.equal(root.textContent, '6123450')
  for (const [i, item] of list.items().entries()) assert.equal(root.children[i], nodes[item.id])
  const snapshot = list.items()
  list.cancel()
  drain()
  assert.equal(await done, 'cancelled')
  assert.equal(list.items(), snapshot)
  const next = [...data].reverse()
  const retry = list.transition(next)
  drain()
  assert.equal(await retry, 'completed')
  assert.equal(list.items(), next)
  assert.deepEqual([...root.children], nodes.reverse())
}))

test('permutations keep untouched positions stable and refresh replacement records', () => fixture(async ({ list, root, step, drain }) => {
  const nodes = [...root.children]
  const target = [2, 0, 1, 3, 6, 5, 4].map(id => ({ id, label: String.fromCharCode(65 + id) }))
  const result = list.transition(target)
  step()
  assert.equal(root.children[1], nodes[1])
  assert.equal(root.children[2], nodes[0])
  drain()
  assert.equal(await result, 'completed')
  assert.equal(root.textContent, 'CABDGFE')
  assert.deepEqual([...root.children], target.map(x => nodes[x.id]))
}))

test('a reverse publishes both replacement records per exchange without a second patch pass', () =>
  fixture(async ({ list, root, step }) => {
    const nodes = [...root.children]
    const target = [...data].reverse().map(x => ({ id: x.id, label: String.fromCharCode(65 + x.id) }))
    const result = list.transition(target)
    for (const text of ['G12345A', 'GF234BA', 'GFE3CBA', 'GFEDCBA']) {
      step()
      assert.equal(root.textContent, text)
      const records = list.items()
      for (let i = 0; i < records.length; i++) {
        if (records[i] !== data[i]) assert.equal(records[i], target[i])
      }
    }
    assert.equal(list.pending(), false)
    assert.equal(await result, 'completed')
    assert.deepEqual([...root.children], nodes.reverse())
  }))

test('an unchanged prefix never consumes an edit batch on append, truncate or insertion', () =>
  fixture(async ({ list, root, step }) => {
    const tail = [{ id: 7, label: '7' }, { id: 8, label: '8' }, { id: 9, label: '9' }]
    const append = list.transition([...data, ...tail])
    step()
    assert.equal(root.textContent, '012345678')
    step()
    assert.equal(list.pending(), false)
    assert.equal(await append, 'completed')
    const truncate = list.transition(data)
    step()
    assert.equal(root.textContent, '01234567')
    step()
    assert.equal(await truncate, 'completed')
    const insert = list.transition([...data.slice(0, 4), ...tail, ...data.slice(4)])
    step()
    assert.equal(root.textContent, '012378456')
    step()
    assert.equal(list.pending(), false)
    assert.equal(await insert, 'completed')
  }))

test('a host scheduling failure rejects and releases pending state', () => fixture(async ({ list }) => {
  globalThis.setTimeout = () => { throw Error('no timer') }
  let failure
  try { await list.transition([]) } catch (error) { failure = error }
  assert.equal(failure?.message, 'no timer')
  assert.equal(list.pending(), false)
}))

test('newer transitions and ordinary writes retire stale deliveries even after a partial delete', () => fixture(async ({ root, list, step, drain }) => {
  const old = list.transition([])
  step()
  const next = list.transition([data[3], { id: 1, label: 'x' }, data[6], data[5]])
  assert.equal(await old, 'cancelled')
  drain()
  assert.equal(await next, 'completed')
  assert.equal(root.textContent, '3x65')
  const stale = list.transition([])
  list.set(data)
  assert.equal(list.items(), data)
  assert.equal(root.textContent, '3x65')
  await Promise.resolve()
  assert.equal(root.textContent, '0123456')
  drain()
  assert.equal(await stale, 'cancelled')
}))

test('invalid targets cannot cancel valid work and unmount prevents further publications', () => fixture(async ({ root, list, step, deliver, stop }) => {
  const done = list.transition([])
  assert.throws(() => list.transition([...data, data[0]]), /Duplicate key/)
  assert.throws(() => list.transition([{ id: null }]), /list key/)
  assert.throws(() => list.set([{ id: {} }]), /list key/)
  step()
  assert.equal(root.textContent, '01234')
  stop()
  assert.equal(list.pending(), false)
  deliver()
  assert.equal(await done, 'cancelled')
  assert.equal(root.children.length, 0)
  assert.equal(await list.transition(data), 'cancelled')
}))

test('one-edit batches handle insertions, permutations, removals and SameValueZero keys', () =>
  fixture(async ({ list, step, drain, root }) => {
    const target = [...data].reverse()
    const reverse = list.transition(target)
    step()
    assert.equal(root.textContent, '6012345')
    drain()
    assert.equal(await reverse, 'completed')
    const replace = list.transition([{ id: NaN, label: 'x' }, ...data.slice(1, 3)])
    assert.throws(() => list.transition([{ id: NaN }, { id: NaN }]), /Duplicate key/)
    drain()
    assert.equal(await replace, 'completed')
    assert.equal(root.textContent, 'x12')
  }, undefined, 1))

test('invalid batch sizes and duplicate initial keys fail during setup', () => {
  for (const batchSize of [0, -1, NaN, Infinity, 1.5]) {
    assert.throws(() => useProgressiveList([], { key, batchSize }), /batchSize/)
  }
  assert.throws(() => useProgressiveList([data[0], data[0]], { key }), /Duplicate key/)
  assert.throws(() => useProgressiveList(data, { key, frameBudgetMs: 0 }), /frameBudgetMs/)
})

test('mixed updates replan from the published order for odd and even batch sizes', async () => {
  for (const size of [1, 2, 3, 4, 7, 8]) {
    await fixture(async ({ list, root, drain }) => {
      for (const order of ['3620514', '0415326', '0123456', '340', '5432601', '', '51234']) {
        const target = [...order].map(i => data[Number(i)])
        const finished = list.transition(target)
        drain()
        assert.equal(await finished, 'completed')
        assert.equal(list.items(), target)
        assert.equal(root.textContent, order)
      }
    }, undefined, size)
  }
})

test('planning inside a layout effect does not subscribe it to the list', async () => {
  const root = document.createElement('div')
  let count = 0, list, result
  function App() {
    const [enabled] = useCell(true)
    list = useProgressiveList(data, { key })
    useLayoutEffect(() => {
      // An effect with no reactive inputs uses the ordinary fallback refresh.
      if (enabled() && ++count === 1) result = list.transition([])
    })
    return () => list.items().length
  }
  const stop = mount(root, jsx(App, {}))
  try {
    list.finish()
    assert.equal(await result, 'completed')
    assert.equal(root.textContent, '0')
    assert.equal(count, 1)
  } finally { stop() }
})

test('a per-request batch size applies only to that request and validates before superseding', () =>
  fixture(async ({ list, root, step, drain }) => {
    const clear = list.transition([], { batchSize: 4 })
    step()
    assert.equal(root.textContent, '012')
    assert.throws(() => list.transition(data, { batchSize: 0 }), /batchSize/)
    drain()
    assert.equal(await clear, 'completed')
    const restore = list.transition(data)
    step()
    assert.equal(root.textContent, '01')
    drain()
    assert.equal(await restore, 'completed')
  }))

test('finish surfaces synchronous commit errors and ignores the stale timer', () => fixture(async ({ list, deliver }) => {
  const bad = { id: 8, get label() { throw Error('bad finish') } }
  const failure = list.transition([bad]).catch(error => error.message)
  assert.throws(() => list.finish(), /bad finish/)
  deliver()
  assert.equal(await failure, 'bad finish')
  assert.equal(list.pending(), false)
}))

// A single synchronous flush may enter another list from layout, or drain
// unrelated roots. Check the public throw and each request independently.
function triggerRoot(effect) {
  let trigger
  function Trigger() {
    const [read, write] = useCell(false)
    trigger = () => write(true)
    useLayoutEffect(() => { if (read()) effect() })
    return null
  }
  const stop = mount(document.createElement('div'), jsx(Trigger, {}))
  return { trigger, stop }
}

test('nested finish rejects the request when rendering fails after the inner flush returns', () =>
  fixture(async ({ list, root, deliver }) => {
    const failure = Error('nested row')
    const bad = { id: 9, get label() { throw failure } }
    const other = triggerRoot(() => list.finish())
    try {
      const result = list.transition([bad]).catch(e => e)
      assert.throws(() => flushSync(other.trigger), e => e === failure)
      assert.equal(await result, failure)
      assert.equal(list.pending(), false)
      deliver()
      flushSync(() => list.set(data.slice()))
      assert.equal(root.textContent, '0123456')
    } finally { other.stop() }
  }))

test('a partial batch can finish itself without outrunning a later layout failure in the same root', async () => {
  const failure = Error('last layout')
  const seen = []
  await fixture(async ({ list, deliver, root }) => {
    const result = list.transition([]).catch(e => e)
    deliver()
    assert.equal(await result, failure)
    assert.deepEqual(seen, [7, 5, 0])
    assert.equal(root.textContent, '')
    assert.equal(list.pending(), false)
  }, (list, items) => {
    seen.push(items.length)
    if (items.length === 5) list.finish()
    if (!items.length) throw failure
  })
})

test('foreign errors surface to finish without rejecting a successful list', () =>
  fixture(async ({ list, root, drain }) => {
    const failure = Error('foreign layout')
    const other = triggerRoot(() => { throw failure })
    try {
      other.trigger()
      const result = list.transition([data[0]]).catch(e => e)
      assert.throws(list.finish, e => e === failure)
      assert.equal(await result, 'completed')
      drain()
      assert.equal(root.textContent, '0')
    } finally { other.stop() }
  }))

test('the first global failure and the list root failure can be different even for a falsy throw', () =>
  fixture(async ({ list, deliver }) => {
    const other = triggerRoot(() => { throw Error('unrelated') })
    try {
      other.trigger()
      const result = list.transition([]).catch(e => [e])
      assert.throws(list.finish, /unrelated/)
      assert.deepEqual(await result, [undefined])
      deliver()
      assert.equal(list.pending(), false)
    } finally { other.stop() }
  }, (_, items) => { if (!items.length) throw undefined }))

test('foreign errors in a timer batch do not orphan its continuation', () =>
  fixture(async ({ list, deliver, root, drain }) => {
    const other = triggerRoot(() => { throw Error('foreign timer') })
    try {
      other.trigger()
      const result = list.transition([]).catch(e => e)
      assert.throws(deliver, /foreign timer/)
      assert.equal(list.pending(), true)
      assert.equal(root.textContent, '01234')
      drain()
      assert.equal(await result, 'completed')
    } finally { other.stop() }
  }))

for (const action of ['cancel', 'set', 'replace', 'unmount']) {
  test('nested completion remains cancellable until the outer commit ends: ' + action, () =>
    fixture(async ({ list, stop, drain, root, deliver }) => {
      let replacement
      const other = triggerRoot(() => {
        list.finish()
        list.finish()
        if (action === 'cancel') list.cancel()
        if (action === 'set') list.set([data[1]])
        if (action === 'replace') replacement = list.transition([data[2]])
        if (action === 'unmount') stop()
      })
      try {
        const old = list.transition([data[0]])
        flushSync(other.trigger)
        flushSync()
        if (action === 'unmount') deliver()
        else drain()
        assert.equal(await old, 'cancelled')
        if (replacement) assert.equal(await replacement, 'completed')
        assert.equal(list.pending(), false)
        assert.equal(root.textContent, { cancel: '0', set: '1', replace: '2', unmount: '' }[action])
      } finally { other.stop() }
    }))
}

test('a boundary that handles a child failure leaves the parent list successful', async () => {
  let list
  const root = document.createElement('main')
  function App() {
    list = useProgressiveList([], { key })
    const rows = keyed(list.items, { key, render: () => { throw Error('caught') } })
    return ErrorBoundary({ children: rows, fallback: error => error.message })
  }
  const stop = mount(root, jsx(App, {}))
  try {
    const done = list.transition(data)
    list.finish()
    assert.equal(await done, 'completed')
    assert.equal(root.textContent, 'caught')
  } finally { stop() }
})

test('one outer commit settles each nested list using its own root, including shared roots', async () => {
  const failure = Error('shared layout')
  const lists = []
  function Group({ count }) {
    for (let i = 0; i < count; i++) lists.push(useProgressiveList([], { key }))
    if (count === 2) useLayoutEffect(() => {
      if (lists[0].items().length) throw failure
    })
    return null
  }
  const first = mount(document.createElement('main'), jsx(Group, { count: 2 }))
  const second = mount(document.createElement('main'), jsx(Group, { count: 1 }))
  const other = triggerRoot(() => {
    for (const list of lists) list.finish()
  })
  try {
    const results = lists.map(list => list.transition(data).catch(e => e))
    assert.throws(() => flushSync(other.trigger), e => e === failure)
    assert.deepEqual(await Promise.all(results), [failure, failure, 'completed'])
    assert.ok(lists.every(list => !list.pending()))
  } finally { other.stop(); second(); first() }
})

test('an error after cancellation escapes the timer rather than disappearing into a settled promise', async () => {
  let replacement
  await fixture(async ({ list, deliver, drain, root }) => {
    const old = list.transition([])
    assert.throws(deliver, /after cancellation/)
    assert.equal(await old, 'cancelled')
    drain()
    assert.equal(await replacement, 'completed')
    assert.equal(root.textContent, '2')
  }, (list, items) => {
    if (items.length !== 5) return
    replacement = list.transition([data[2]])
    throw Error('after cancellation')
  })
})

test('a timer reports its own failure to the promise and still surfaces another root error', () =>
  fixture(async ({ list, deliver }) => {
    const other = triggerRoot(() => { throw Error('also failed') })
    try {
      const result = list.transition([]).catch(e => e.message)
      other.trigger()
      assert.throws(deliver, /also failed/)
      assert.equal(await result, 'list failed')
      assert.equal(list.pending(), false)
    } finally { other.stop() }
  }, (_, items) => { if (items.length === 5) throw Error('list failed') }))

test('failed initial mount releases its outstanding request', async () => {
  const root = document.createElement('div')
  let request
  function Broken() {
    const list = useProgressiveList(data, { key })
    request = list.transition([])
    throw Error('failed mount')
  }
  assert.throws(() => mount(root, jsx(Broken, {})), /failed mount/)
  assert.equal(await request, 'cancelled')
})

test('an aborted mount cannot complete a nested finish before its effects have run', async () => {
  let request
  function Broken() {
    const list = useProgressiveList([], { key })
    request = list.transition(data)
    list.finish()
    throw Error('abort mount')
  }
  assert.throws(() => mount(document.createElement('main'), jsx(Broken, {})), /abort mount/)
  assert.equal(await request, 'cancelled')
})

test('a fast permutation can overlap its next wait but cannot lend that timing to a new request', async () => {
  const seen = []
  const now = Date.now
  let clock = 1
  try {
    Date.now = () => clock
    await fixture(async ({ list, drain }) => {
      for (const target of [[...data].reverse(), data]) {
        const done = list.transition(target)
        drain()
        assert.equal(await done, 'completed')
      }
    }, (_, items, queued) => {
      seen.push(queued)
      clock += seen.length % 3 === 0 ? 20 : 2
    })
  } finally { Date.now = now }
  // The first batch of either direction gives other queued timers a turn.
  assert.deepEqual(seen, [0, 0, 1, 0, 0, 1, 0])
})

test('adaptive permutations overlap the continuation from the first exchange', async () => {
  const saved = [globalThis.requestAnimationFrame, globalThis.cancelAnimationFrame, Date.now]
  let clock = 0
  const seen = []
  try {
    globalThis.requestAnimationFrame = () => 1
    globalThis.cancelAnimationFrame = () => {}
    Date.now = () => clock
    await fixture(async ({ list, drain }) => {
      const done = list.transition([...data].reverse(), { frameBudgetMs: 64 })
      drain()
      assert.equal(await done, 'completed')
    }, (_, items, queued) => {
      seen.push(queued)
      clock += 12
    })
  } finally {
    ;[globalThis.requestAnimationFrame, globalThis.cancelAnimationFrame, Date.now] = saved
  }
  assert.deepEqual(seen, [0, 1, 1, 0])
})

test('a short exchange followed by a long rendering gap does not prequeue the next exchange', async () => {
  const now = Date.now
  const seen = []
  let clock = 0
  try {
    Date.now = () => clock
    await fixture(async ({ list, step, drain }) => {
      const done = list.transition([...data].reverse())
      step()
      clock += 24
      step()
      drain()
      assert.equal(await done, 'completed')
    }, (_, items, queued) => { seen.push(queued) })
  } finally { Date.now = now }
  assert.deepEqual(seen, [0, 0, 0, 0])
})

test('cancelling an overlapping exchange keeps both ends and retires the queued callback', async () => {
  const now = Date.now
  try {
    Date.now = () => 1
    await fixture(async ({ list, root, step, drain }) => {
      const original = [...root.children]
      const result = list.transition([...data].reverse())
      step()
      step()
      assert.equal(list.pending(), false)
      drain()
      assert.equal(await result, 'cancelled')
      assert.equal(root.textContent, '6523410')
      for (const [i, item] of list.items().entries()) assert.equal(root.children[i], original[item.id])
    }, (list, items, queued) => {
      if (queued && items[1] === data[5]) list.cancel()
    })
  } finally { Date.now = now }
})

test('slow appends and fixed removals leave the continuation until after layout effects', async () => {
  const seen = []
  const now = Date.now
  let clock = 0
  try {
    Date.now = () => clock
    await fixture(async ({ list, drain }) => {
      const result = list.transition([])
      drain()
      assert.equal(await result, 'completed')
      const restore = list.transition(data)
      drain()
      assert.equal(await restore, 'completed')
    }, (_, items, queued) => {
      seen.push([items.length, queued])
      clock += items.length === 4 ? 20 : 2
    })
  } finally { Date.now = now }
  assert.deepEqual(seen, [[7, 0], [5, 0], [3, 0], [1, 0], [0, 0], [2, 0], [4, 1], [6, 0], [7, 0]])
})

test('a layout effect can cancel a prequeued append and stale callbacks cannot publish', async () => {
  await fixture(async ({ list, drain, root }) => {
    flushSync(() => list.set([]))
    const result = list.transition(data)
    drain()
    assert.equal(await result, 'cancelled')
    assert.equal(root.textContent, '0123')
  }, (list, items) => { if (items.length === 4) list.cancel() })
})

test('a failed continuation leaves the last committed prefix and permits a retry', async () => {
  const now = Date.now
  try {
    Date.now = () => 1
    await fixture(async ({ list, root, step, drain }) => {
      flushSync(() => list.set([]))
      const done = list.transition(data).catch(error => error.message)
      step()
      const schedule = globalThis.setTimeout
      globalThis.setTimeout = () => { throw Error('cannot continue') }
      step()
      globalThis.setTimeout = schedule
      assert.equal(await done, 'cannot continue')
      assert.equal(root.textContent, '01')
      assert.equal(list.pending(), false)
      const retry = list.transition(data)
      drain()
      assert.equal(await retry, 'completed')
      assert.equal(root.textContent, '0123456')
    })
  } finally { Date.now = now }
})

test('layout effects may supersede a running batch without reviving its timer', async () => {
  let newer
  await fixture(async ({ list, root, drain }) => {
    const old = list.transition([])
    drain()
    assert.equal(await old, 'cancelled')
    assert.equal(await newer, 'completed')
    assert.equal(root.textContent, '3')
  }, (list, items) => {
    if (items.length === 5) newer = list.transition([data[3]])
  })
})

test('an exception in a batch rejects only its request and permits an immediate repair', () => fixture(async ({ list, deliver, root }) => {
  const bad = { id: 7, get label() { throw Error('bad row') } }
  const result = list.transition([bad])
  for (let i = 0; list.pending() && i < 10; i++) deliver()
  let failure
  try { await result } catch (error) { failure = error }
  assert.equal(failure?.message, 'bad row')
  assert.equal(list.pending(), false)
  flushSync(() => list.set(data))
  assert.equal(root.textContent, '0123456')
}))

// Advance the clock *after* the timer has returned. A fast JS commit can
// still be followed by expensive style, layout or paint before the next task.
async function frames(run, budget = 32, writeCost = 0) {
  const saved = [globalThis.requestAnimationFrame, globalThis.cancelAnimationFrame, Date.now]
  const perf = Object.getOwnPropertyDescriptor(globalThis, 'performance')
  const events = new Map()
  const pending = new Map()
  let clock = 1000, id = 0
  try {
    Object.defineProperty(globalThis, 'performance', {
      configurable: true, value: { eventCounts: events, now: () => clock },
    })
    globalThis.requestAnimationFrame = fn => { pending.set(id, fn); return id++ }
    globalThis.cancelAnimationFrame = handle => { pending.delete(handle) }
    Date.now = () => clock
    const frame = delay => {
      assert.equal(pending.size, 1)
      const [handle, callback] = pending.entries().next().value
      pending.delete(handle)
      callback(clock)
      clock += delay
    }
    const queued = []
    await fixture(args => run({ ...args, frame, pending, queued, events, elapse: delay => { clock += delay } }),
      (_, items, count) => { queued.push(count); clock += writeCost }, 8, budget)
    assert.equal(pending.size, 0)
  } finally {
    ;[globalThis.requestAnimationFrame, globalThis.cancelAnimationFrame, Date.now] = saved
    if (perf) Object.defineProperty(globalThis, 'performance', perf)
    else delete globalThis.performance
  }
}
const many = Array.from({ length: 48 }, (_, id) => ({ id, label: String(id) }))

test('a second exchange shares the remaining window and the next estimate counts only issued edits', () =>
  frames(async ({ list, step, frame, elapse, drain }) => {
    flushSync(() => list.set(many))
    const reverse = [...many].reverse()
    const changed = () => list.items().filter((item, i) => item === reverse[i]).length
    const result = list.transition(reverse)
    step()
    elapse(16)
    step()
    assert.equal(changed(), 8)
    step()
    assert.equal(changed(), 12)
    frame(48) // 12 edits over 64 ms project to 6, not 8, for the next 32 ms.
    step()
    assert.equal(changed(), 18)
    drain()
    assert.equal(await result, 'completed')
  }))

test('an overdrawn refresh still progresses and suspended frames only limit one continuation', () =>
  frames(async ({ list, step, elapse, drain, pending }) => {
    flushSync(() => list.set(many.map(item => ({ ...item }))))
    const changed = () => list.items().filter((item, i) => item === many[i]).length
    const result = list.transition(many)
    step()
    step() // one extra turn
    elapse(80)
    step()
    assert.equal(changed(), 6)
    step()
    assert.equal(changed(), 10)
    list.finish()
    assert.equal(pending.size, 0)
    drain()
    assert.equal(list.items(), many)
    assert.equal(await result, 'completed')
  }))

test('a frame arriving during the extra turn releases the full allowance', () =>
  frames(async ({ list, step, elapse, frame, drain }) => {
    flushSync(() => list.set(many))
    const result = list.transition([...many].reverse())
    step()
    elapse(16)
    step()
    frame(1)
    step()
    assert.equal(list.items()[7], many.at(-8))
    drain()
    assert.equal(await result, 'completed')
  }))

test('page input cannot add a delay to the one extra refresh turn', () =>
  frames(async ({ list, step, delays, elapse, events, drain }) => {
    flushSync(() => list.set(many.map(item => ({ ...item }))))
    const result = list.transition(many)
    step()
    const initial = list.items()
    events.set('pointerdown', 1)
    elapse(5)
    step()
    assert.equal(list.items(), initial)
    assert.equal(delays.at(-1), 0)
    // Even with no frame delivery only one timer turn is held.
    step()
    assert.notEqual(list.items(), initial)
    drain()
    assert.equal(await result, 'completed')
  }, 60))

test('refreshes do not consult ambient event counters', () =>
  frames(async ({ list, step, delays, drain }) => {
    Object.defineProperty(performance, 'eventCounts', { get() { throw Error('page input probe') } })
    for (let i = 0; i < 2; i++) {
      flushSync(() => list.set(many.map(item => ({ ...item }))))
      const result = list.transition(many)
      step()
      step()
      assert.equal(delays.at(-1), 0)
      drain()
      assert.equal(await result, 'completed')
    }
  }, 30))

test('a late refresh never adds a timer delay and an immediate exchange starts fresh', () =>
  frames(async ({ list, step, delays, elapse, drain, pending }) => {
    flushSync(() => list.set(many.map(item => ({ ...item }))))
    const result = list.transition(many)
    step()
    elapse(18)
    step()
    assert.equal(delays.at(-1), 0)
    list.finish()
    assert.equal(await result, 'completed')
    assert.equal(pending.size, 0)
    const reverse = list.transition([...many].reverse())
    assert.equal(delays.at(-1), 0)
    step() // stale continuation
    assert.equal(list.items(), many)
    step()
    assert.equal(list.items()[0], many.at(-1))
    drain()
    assert.equal(await reverse, 'completed')
  }, 60))

test('a cancelled deferred refresh cannot wake up in the next request', () =>
  frames(async ({ list, step, delays, pending, drain, frame, elapse, events }) => {
    flushSync(() => list.set(many.map(item => ({ ...item }))))
    const result = list.transition(many)
    step()
    events.set('click', 1)
    elapse(3)
    step()
    assert.equal(delays.at(-1), 0)
    const retained = list.items()
    const next = list.transition([...many].reverse())
    assert.equal(await result, 'cancelled')
    assert.equal(pending.size, 0)
    assert.equal(delays.at(-1), 0)
    step()
    assert.equal(list.items(), retained)
    step()
    assert.equal(list.items()[0], many.at(-1))
    frame(100)
    step()
    assert.equal(list.items()[5], many.at(-6))
    assert.equal(list.items()[6], retained[6])
    drain()
    assert.equal(await next, 'completed')
  }, 30))

test('membership changes cannot borrow the exchange timer even with equal lengths', () =>
  frames(async ({ list, step, queued, drain }) => {
    flushSync(() => list.set(many))
    const next = [...many].reverse().map((item, i) => i < 16 ? { ...item, id: i + 100 } : item)
    const result = list.transition(next)
    step()
    assert.equal(list.items().length, 40)
    assert.equal(queued.at(-1), 0)
    drain()
    assert.equal(await result, 'completed')
    assert.equal(list.items(), next)
  }))

test('a refresh reserves time only in the first window and caps projected write cost', () =>
  frames(async ({ list, step, frame, delays, drain }) => {
    flushSync(() => list.set(many.map(item => ({ ...item }))))
    const result = list.transition(many)
    const changed = () => list.items().filter((item, i) => item === many[i]).length
    step()
    assert.equal(changed(), 4)
    frame(34) // 10 ms write, 34 ms outside the write. Six items fit in half the target.
    step()
    assert.equal(changed(), 10)
    step()
    assert.equal(delays.at(-1), 0)
    assert.equal(changed(), 10)
    frame(70) // A severe overrun still backs off.
    step()
    assert.equal(changed(), 14)
    drain()
    assert.equal(await result, 'completed')
  }, 32, 10))

test('an exchange with a cheap write keeps throughput across a single expensive render', () =>
  frames(async ({ list, step, frame, drain }) => {
    flushSync(() => list.set(many))
    const reversed = [...many].reverse()
    const result = list.transition(reversed)
    step()
    frame(45)
    step()
    assert.equal(list.items()[7], reversed[7])
    assert.equal(list.items()[8], many[8])
    drain()
    assert.equal(await result, 'completed')
  }, 32, 8))

test('a busy frame gets one extra turn, then timers must progress even if frames are suspended', () =>
  frames(async ({ list, step, elapse, pending, drain }) => {
    flushSync(() => list.set([]))
    const result = list.transition(many)
    step()
    const first = list.items()
    elapse(30)
    step()
    assert.equal(list.items(), first)
    assert.equal(pending.size, 1)
    elapse(30)
    step()
    assert.ok(list.items().length > first.length)
    drain()
    assert.equal(await result, 'completed')
  }))

test('a multi-batch refresh probes with half a batch and yields once before repeating it', () =>
  frames(async ({ list, frame, step, drain }) => {
    flushSync(() => list.set(many.map(item => ({ ...item, label: '-' }))))
    const updated = () => list.items().filter((item, i) => item === many[i]).length
    const result = list.transition(many)
    step()
    assert.equal(updated(), 4)
    frame(80)
    step()
    assert.equal(updated(), 8)
    // One 20 ms commit fits the 32 ms target. Repeating it would overrun.
    frame(20)
    step()
    assert.equal(updated(), 15)
    step()
    assert.equal(updated(), 15)
    // Suspended frame callbacks cannot stop the next timer.
    step()
    assert.equal(updated(), 22)
    drain()
    assert.equal(await result, 'completed')
  }))

test('refresh separates synchronous work from the rest of a frame and forgets it on cancellation', () =>
  frames(async ({ list, frame, step, drain }) => {
    const old = many.map(item => ({ ...item, label: '-' }))
    const updated = () => list.items().filter((item, i) => item === many[i]).length
    flushSync(() => list.set(old))
    const first = list.transition(many)
    step()
    frame(40)
    step()
    // A short write with a substantial gap avoids repeating a full
    // render for every half batch. A severe overrun still backs off.
    assert.equal(updated(), 10)
    frame(60)
    step()
    assert.equal(updated(), 14)
    list.cancel()
    drain()
    assert.equal(await first, 'cancelled')
    flushSync(() => list.set(old))
    const next = list.transition(many)
    step()
    assert.equal(updated(), 4)
    frame(8)
    step()
    assert.equal(updated(), 12)
    drain()
    assert.equal(await next, 'completed')
  }))

test('a sparse refresh fitting the cap stays a single commit', () =>
  frames(async ({ list, step }) => {
    flushSync(() => list.set(many.map((item, i) => i % 6 ? item : { ...item })))
    const result = list.transition(many)
    step()
    assert.equal(list.items(), many)
    assert.equal(await result, 'completed')
  }))

test('a 40 ms window with a 12 ms synchronous write keeps the smaller batch', () =>
  frames(async ({ list, frame, step, drain }) => {
    flushSync(() => list.set(many.map(item => ({ ...item }))))
    const result = list.transition(many)
    step()
    frame(28)
    step()
    assert.equal(list.items().filter((item, i) => item === many[i]).length, 8)
    drain()
    assert.equal(await result, 'completed')
  }, 32, 12))

test('an early refresh timer cannot publish after finish or escape a failed write', () =>
  frames(async ({ list, step, deliver, drain, pending }) => {
    flushSync(() => list.set(many.map(item => ({ ...item }))))
    const first = list.transition(many)
    step()
    list.finish()
    assert.equal(list.items(), many)
    assert.equal(await first, 'completed')
    assert.equal(pending.size, 0)
    drain()
    const broken = many.map(item => ({ ...item }))
    Object.defineProperty(broken[0], 'label', { get() { throw Error('broken refresh') } })
    const rejected = list.transition(broken).catch(error => error.message)
    deliver()
    assert.equal(await rejected, 'broken refresh')
    assert.equal(list.pending(), false)
    assert.equal(pending.size, 0)
    flushSync(() => list.set(many))
    drain()
  }))

test('growth, exchanges and membership changes retain the original throughput window', () =>
  frames(async ({ list, frame, step, drain }) => {
    for (const source of [[], [...many].reverse(), many.map(item => ({ ...item, id: item.id + 100 }))]) {
      flushSync(() => list.set(source))
      const result = list.transition(many)
      step()
      frame(20)
      step()
      const previous = list.items()
      step()
      assert.notEqual(list.items(), previous)
      drain()
      assert.equal(await result, 'completed')
    }
  }))

test('render feedback reduces a growing batch after a slow frame and recovers below the cap', () =>
  frames(async ({ list, frame, pending, step, drain }) => {
    flushSync(() => list.set([]))
    const result = list.transition(many)
    step()
    assert.equal(list.items().length, 8)
    frame(80)
    assert.equal(list.items().length, 8)
    step()
    const small = list.items().length - 8
    assert.ok(small > 0 && small < 8)
    frame(10)
    step()
    const larger = list.items().length - 8 - small
    assert.ok(larger > small && larger <= 8)
    // A background tab with a suspended frame still completes via timers.
    drain()
    assert.equal(await result, 'completed')
    assert.equal(list.items(), many)
    assert.equal(pending.size, 0)
  }))

test('leave room for rendering when one batch already spent most of the frame target', () =>
  frames(async ({ list, frame, step, drain }) => {
    flushSync(() => list.set([]))
    const result = list.transition(many)
    step()
    frame(28)
    step()
    assert.equal(list.items().length, 16)
    step()
    assert.equal(list.items().length, 16)
    // A cheap sample allows another timer to use the same frame again.
    frame(9)
    step()
    step()
    assert.equal(list.items().length, 32)
    drain()
    assert.equal(await result, 'completed')
  }))

test('a slow frame with two commits limits the next window before shrinking individual batches', () =>
  frames(async ({ list, frame, pending, step, drain }) => {
    flushSync(() => list.set([]))
    const result = list.transition(many)
    step()
    step()
    assert.equal(list.items().length, 16)
    // Two full batches in 60 ms fit a 32 ms target individually.
    frame(60)
    step()
    assert.equal(list.items().length, 24)
    step()
    assert.equal(list.items().length, 24)
    assert.equal(pending.size, 1)
    // A single slow commit must still reduce the batch size.
    frame(64)
    step()
    assert.equal(list.items().length, 28)
    drain()
    assert.equal(await result, 'completed')
  }))

test('feedback cannot publish, survive finish, or interfere with a superseding request', () =>
  frames(async ({ list, pending, step, drain, stop, deliver }) => {
    const first = list.transition(many)
    step()
    const late = pending.values().next().value
    assert.equal(typeof late, 'function')
    for (const frameBudgetMs of [0, -1, NaN, Infinity]) {
      assert.throws(() => list.transition([], { frameBudgetMs }), /frameBudgetMs/)
    }
    const replacement = list.transition([])
    assert.equal(await first, 'cancelled')
    assert.equal(pending.size, 0)
    late(2000)
    drain()
    assert.equal(await replacement, 'completed')
    const finished = list.transition(many)
    step()
    list.finish()
    assert.equal(await finished, 'completed')
    assert.equal(list.items(), many)
    assert.equal(pending.size, 0)
    drain()
    const abandoned = list.transition([])
    step()
    assert.equal(pending.size, 1)
    stop()
    assert.equal(await abandoned, 'cancelled')
    deliver()
  }))

test('varying the allowance keeps exchange pairs whole, mixed keys unique and deletion bounded', () =>
  frames(async ({ list, frame, pending, step }) => {
    flushSync(() => list.set(many))
    for (const target of [[...many].reverse(), many.filter(x => x.id % 3 === 0), many, []]) {
      const result = list.transition(target, { frameBudgetMs: 20 })
      let steps = 0
      while (list.pending()) {
        const before = list.items()
        step()
        if (target.length === 0) assert.ok(before.length - list.items().length <= 8)
        if (list.pending()) frame(++steps % 2 ? 200 : 5)
        assert.ok(steps < 64)
      }
      assert.equal(await result, 'completed')
      assert.equal(list.items(), target)
      assert.equal(pending.size, 0)
    }
  }))

test('a request override expires, and one-item caps never grow into a pair', () =>
  frames(async ({ list, step, frame, drain }) => {
    flushSync(() => list.set([]))
    const override = list.transition(many, { frameBudgetMs: 100 })
    step()
    frame(80)
    step()
    assert.equal(list.items().length, 16)
    drain()
    assert.equal(await override, 'completed')
    const defaults = list.transition([])
    step()
    frame(80)
    step()
    assert.ok(list.items().length > 32)
    drain()
    assert.equal(await defaults, 'completed')
    const single = list.transition(data, { batchSize: 1 })
    for (let i = 1; i <= data.length; i++) {
      step()
      assert.equal(list.items().length, i)
      if (list.pending()) frame(i % 2 ? 120 : 1)
    }
    assert.equal(await single, 'completed')
  }))

test('a failed continuation cancels the outstanding probe and rejects just its request', () =>
  frames(async ({ list, pending, step, drain }) => {
    const schedule = globalThis.setTimeout
    const failed = list.transition(many).catch(error => error.message)
    globalThis.setTimeout = () => { throw Error('offline timer') }
    try { step() } finally { globalThis.setTimeout = schedule }
    assert.equal(await failed, 'offline timer')
    assert.equal(list.pending(), false)
    assert.equal(pending.size, 0)
    const next = list.transition([])
    drain()
    assert.equal(await next, 'completed')
  }))

test('unavailable frame APIs leave the timer and cap intact', () =>
  frames(async ({ list, pending, step, drain }) => {
    globalThis.requestAnimationFrame = undefined
    flushSync(() => list.set([]))
    const result = list.transition(many)
    step()
    assert.equal(list.items().length, 8)
    assert.equal(pending.size, 0)
    drain()
    assert.equal(await result, 'completed')
  }))
