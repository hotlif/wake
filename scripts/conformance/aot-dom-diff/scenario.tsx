import { bind, flushSync, mount, useBeforeUpdate, useCell, useLayoutEffect } from '@crab-dev/aot-dom'
import { jsx } from '@crab-dev/aot-dom/jsx-runtime'

// The manual entry substitutes only the host expression below. Keep the
// component, input sequence, lifecycle observers and DOM probes identical.
export async function replay(binding, updates, dropFirstWrite) {
  const root = document.createElement('main')
  const phases = [], steps = [], writes = []
  let setValue, reads = 0
  function App() {
    const [value, set] = useCell('a')
    setValue = set
    useBeforeUpdate(() => { phases.push('before ' + root.firstElementChild.title) })
    useLayoutEffect(() => { phases.push('layout ' + root.firstElementChild.title) }, () => [value()])
    function read() {
      if (++reads > 50) throw new Error('getter read limit')
      return value()
    }
    const attrs = binding === 'getter' ? { get title() { return read() } } : { title: bind(read) }
    return <span {...attrs} />
  }
  const stop = mount(root, jsx(App, {}))
  const node = root.firstElementChild
  const setAttribute = node.setAttribute
  node.setAttribute = function (name, value) {
    if (dropFirstWrite && name === 'title' && value === 'b') return
    if (name === 'title') writes.push(value)
    return setAttribute.call(this, name, value)
  }
  function record() {
    steps.push({ dom: root.innerHTML, retained: root.firstElementChild === node, reads, writes: writes.length })
  }
  try {
    record()
    for (const { sync, values } of updates) {
      const write = () => { for (const value of values) setValue(value) }
      if (sync) flushSync(write)
      else {
        write()
        await Promise.resolve()
      }
      record()
    }
  } catch (error) {
    if (error.message !== 'getter read limit') throw error
    record()
    return { steps, phases, writes, error: error.message }
  } finally { stop() }
  return { steps, phases, writes, released: root.childNodes.length === 0 }
}

// Count only enumeration of the literal defaults, excluding template metadata.
export function replayDefaults(layered = false) {
  const root = document.createElement('main')
  let change, stop, enumerations = 0
  function App() {
    const [label, set] = useCell('first')
    change = set
    if (layered) {
      return <button id="old" {...{'id': 'save', 'data-kind': 'covered'}} data-kind="save"
        {...{'aria-label': 'Save', title: 'covered'}} title={label} onClick={() => set('clicked')} />
    }
    return <span {...{id: 'row', title: 'covered'}} title={label} />
  }
  const keys = Object.keys
  try {
    Object.keys = object => {
      if (Object.getOwnPropertyDescriptor(object, 'title')?.value === 'covered'
        || Object.getOwnPropertyDescriptor(object, 'data-kind')?.value === 'covered') enumerations++
      return keys(object)
    }
    stop = mount(root, jsx(App, {}))
    const node = root.firstElementChild
    const initial = node.title
    flushSync(() => change('second'))
    const updated = node.title
    if (layered) flushSync(() => node.click())
    return {
      initial, id: node.id, updated, retained: node === root.firstElementChild, enumerations,
      ...(layered && { clicked: node.title, kind: node.getAttribute('data-kind'), aria: node.getAttribute('aria-label') }),
    }
  } finally {
    Object.keys = keys
    stop?.()
  }
}
