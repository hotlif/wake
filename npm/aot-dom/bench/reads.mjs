import { Session } from 'node:inspector/promises'
import { mount, useCell, flushSync } from '../dist/index.mjs'
import { jsx } from '../dist/jsx-runtime.mjs'

async function measure() {
  // Measure the actual accessor without wrapping it: a wrapper could read arbitrary
  // state and must always be treated as a computed expression.
  const session = new Session()
  session.connect()
  const snapshot = async () => {
    const { result } = await session.post('Profiler.takePreciseCoverage')
    return result.find(script => script.url === new URL('../dist/reactivity.mjs', import.meta.url).href)?.functions ?? []
  }
  let left, right, setLeft, setRight
  let writes = 0
  const root = {
    ownerDocument: { createTextNode() { return { set data(_) { writes++ }, contains(node) { return node === this }, remove() {} } } },
    insertBefore() {},
  }
  function Counter() {
    ;[left, setLeft] = useCell(0)
    ;[right, setRight] = useCell(0)
    return [left, ...Array(128).fill(right), () => left() + right()]
  }
  const close = mount(root, jsx(Counter, {}))
  try {
    await session.post('Profiler.enable')
    await session.post('Profiler.startPreciseCoverage', { callCount: true })
    await snapshot()
    for (let i = 0; i < 5; i++) left()
    const accessor = (await snapshot()).find(fn => fn.functionName === 'read' && fn.ranges[0].count === 5)
    if (!accessor) throw new Error('Could not locate the getter by its five calibration calls')
    writes = 0
    for (let i = 1; i <= 512; i++) setLeft(i)
    flushSync()
    const reads = (await snapshot()).find(fn =>
      fn.ranges[0].startOffset === accessor.ranges[0].startOffset)?.ranges[0].count
    console.log({ changed: 'left', reads, writes })
    writes = 0
    setRight(1)
    flushSync()
    console.log({ changed: 'right', writes })
  } finally {
    session.disconnect()
    close()
  }
}

await measure()
