import { mount, createTextCell, flushSync } from '@crab-dev/aot-dom'

export function render(transport) {
  const host = document.body.appendChild(document.createElement('section'))
  const root = host.attachShadow({mode:'open'})
  const count = createTextCell('-')
  const result = createTextCell('-')
  const rows = Array.from({length:100}, () => createTextCell('-'))
  function commit(patch) {
    if (patch.count !== undefined) count.set(patch.count)
    if (patch.result !== undefined) result.set(patch.result)
    if (patch.rows) patch.rows.forEach((value, i) => rows[i].set(value))
    flushSync()
  }
  function run(action, seed = 0) {
    const patch = transport.run({action, seed})
    if (patch.then) return patch.then(commit)
    commit(patch)
  }
  let pending
  const stop = mount(root, <div><input/><button onClick={() => { pending = run('click') }}>{count}</button>
    <output>{result}</output>{rows.map(value => <span>{value}</span>)}</div>)
  const button = root.querySelector('button')
  return {
    root, run, ready: run('init'),
    click() { button.click(); return pending },
    destroy() { stop(); transport.close(); host.remove() },
  }
}
