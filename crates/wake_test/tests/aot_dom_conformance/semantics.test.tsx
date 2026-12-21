import { useCell, useEffect, useState } from '@crab-dev/aot-dom'
import { expect, test } from '@crab-dev/wake/test'
import { fireEvent, render } from '@crab-dev/wake/test/dom'
import { useState as fromBarrel } from './hooks'
import { api, start } from './barrel'

const rows = [1, 2, 3]

test('named synchronous predicates track explicit readers as well as inline callbacks', async () => {
  function Filter() {
    const [min, set] = useCell(1)
    function keep(n: number) { return n > min() }
    return <button onClick={() => set(2)}>{rows.filter(keep).length}/{rows.filter(n => n > min()).length}</button>
  }
  const view = await render(<Filter />)
  const button = view.getByRole('button')
  await fireEvent.click(button)
  expect(button.textContent).toBe('1/1')
})

test('reading a dynamic key does not subscribe to factory arguments', async () => {
  const calls: number[] = []
  function factory(n: number, set: (next: number) => void) {
    calls.push(n)
    return () => set(n + 1)
  }
  function App() {
    const [id] = useState(1)
    const [n, set] = useState(0)
    return <button key={id} onClick={factory(n, set)}>{n}</button>
  }
  const view = await render(<App />)
  const button = view.getByRole('button')
  await fireEvent.click(button)
  await fireEvent.click(button)
  expect(calls).toEqual([0])
  expect(button.textContent).toBe('1')
  expect(view.getByRole('button')).toBe(button)
})

test('inline and extracted synchronous collection callbacks see the same live reads', async () => {
  function Filter() {
    const [min, set] = useState(1)
    const visible = rows.filter(n => n > min).length
    return <button onClick={() => set(2)}>{rows.filter(n => n > min).length}/{visible}</button>
  }
  const view = await render(<Filter />)
  const button = view.getByRole('button')
  expect(button.textContent).toBe('2/2')
  await fireEvent.click(button)
  expect(button.textContent).toBe('1/1')
})

test('state reads survive explicit re-exports, local aliases and multiple hops', async () => {
  function Counter() {
    const [a, setA] = fromBarrel(1)
    const [b, setB] = start(3)
    return <button onClick={() => { setA(a + 1); setB(b + 1) }}>{a + 1}/{b + 1}</button>
  }
  const view = await render(<Counter />)
  const button = view.getByRole('button')
  expect(button.textContent).toBe('2/4')
  await fireEvent.click(button)
  expect(button.textContent).toBe('3/5')
})

test('a forwarded namespace distinguishes value hooks from explicit readers', async () => {
  function Pair() {
    const [a, set] = api.useState(1)
    const [read, write] = api.useCell(2)
    return <button onClick={() => { set(a + 1); write(read() + 1) }}>{a + read()}</button>
  }
  const view = await render(<Pair />)
  const button = view.getByRole('button')
  expect(button.textContent).toBe('3')
  await fireEvent.click(button)
  expect(button.textContent).toBe('5')
})

test('writable parameter destructuring keeps a local binding', async () => {
  function Page({ x }: { x: number }) {
    x = x || 1
    return <b>{x}</b>
  }
  const view = await render(<Page x={0} />)
  expect(view.container.textContent).toBe('1')
})

test('a mutated parameter rest object keeps local edits', async () => {
  function Page({ label, ...rest }: { label: string, id: string }) {
    rest.id = 'new'
    return <b>{label}/{rest.id}</b>
  }
  const view = await render(<Page label="row" id="old" />)
  expect(view.container.textContent).toBe('row/new')
})

test('free calls of extracted functions stay unbound, including optional calls', async () => {
  const receivers: unknown[] = []
  function save(this: unknown) { receivers.push(this) }
  function Forward({ onSave }: { onSave: () => void }) {
    return <button onClick={() => { onSave(); onSave?.() }}>Save</button>
  }
  function Method(props: { onSave: () => void }) {
    return <button onClick={() => props.onSave()}>Method</button>
  }
  const view = await render(<section><Forward onSave={save} /><Method onSave={save} /></section>)
  await fireEvent.click(view.getByRole('button', { name: 'Save' }))
  await fireEvent.click(view.getByRole('button', { name: 'Method' }))
  expect(receivers.length).toBe(3)
  expect(receivers[0]).toBe(undefined)
  expect(receivers[1]).toBe(undefined)
  expect((receivers[2] as { onSave: unknown }).onSave).toBe(save)
})

test('an event callback factory runs once per mount and keeps its initial inputs', async () => {
  const calls: number[] = []
  function factory(value: number, set: (n: number) => void) {
    calls.push(value)
    return () => set(value + 1)
  }
  function Counter() {
    const [n, set] = useState(0)
    return <button onClick={factory(n, set)}>{n}</button>
  }
  const view = await render(<Counter />)
  const button = view.getByRole('button')
  await fireEvent.click(button)
  await fireEvent.click(button)
  expect(calls).toEqual([0])
  expect(button.textContent).toBe('1')
})

test('an explicit event reader can replace its listener without remounting', async () => {
  const calls: string[] = []
  function App() {
    const [handler, write] = useCell(() => () => { calls.push('first') })
    const read = handler
    return <section>
      <button onClick={read()}>Run</button>
      <button onClick={() => write(() => () => { calls.push('second') })}>Replace</button>
    </section>
  }
  const view = await render(<App />)
  const button = view.getByRole('button', { name: 'Run' })
  await fireEvent.click(button)
  await fireEvent.click(view.getByRole('button', { name: 'Replace' }))
  await fireEvent.click(button)
  expect(calls).toEqual(['first', 'second'])
  expect(view.getByRole('button', { name: 'Run' })).toBe(button)
})

test('an unused result does not suppress an aliased setter', async () => {
  function Counter() {
    const [n, set] = useState(0)
    const change = set
    const unused = change(n + 1)
    return <output>{n}</output>
  }
  const view = await render(<Counter />)
  expect(view.container.textContent).toBe('1')
})

test('changing a key inside a retained branch replaces the old instance exactly once', async () => {
  const releases: number[] = []
  function Row(props: { id: number, next: () => void }) {
    const initial = props.id
    useEffect(() => {
      const mounted = initial
      return () => { releases.push(mounted) }
    }, [])
    return <button onClick={props.next}>{props.id}</button>
  }
  function App() {
    const [n, set] = useState(1)
    return n > 0 ? <Row key={n} id={n} next={() => set(n + 1)} /> : null
  }
  const view = await render(<App />)
  const before = view.getByRole('button')
  await fireEvent.click(before)
  const after = view.getByRole('button')
  expect(after === before).toBe(false)
  expect(after.textContent).toBe('2')
  expect(releases).toEqual([1])
  await view.unmount()
  expect(releases).toEqual([1, 2])
})

test('a stable computed key preserves a node until the identity changes', async () => {
  function App() {
    const [n, set] = useState(0)
    return n >= 0 && <button key={Math.floor(n / 2)} onClick={() => set(n + 1)}>{n}</button>
  }
  const view = await render(<App />)
  const first = view.getByRole('button')
  await fireEvent.click(first)
  expect(view.getByRole('button')).toBe(first)
  await fireEvent.click(first)
  expect(view.getByRole('button') === first).toBe(false)
  expect(view.getByRole('button').textContent).toBe('2')
})
