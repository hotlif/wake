import {
  createContext, ErrorBoundary, flushSync, keyed, useBeforeUpdate, useCell, useContext, useEffect, useList,
  useRef, useState, useSyncExternalStore, type Child,
} from '@crab-dev/aot-dom'
import {
  cleanup, expect, fireEvent, render, renderComponent, renderHook, screen, test, userEvent,
} from '@crab-dev/wake/test/dom'
import * as models from './useQuantity'
import { useLine as lineItem, useSnapshot, usePair, useNamedPair } from './rows/esm/index.mjs'
import { useQuote, useQuantity, useScaled } from './useQuantity'

test('compiled keyed selection follows the moved rows after an exchange', async () => {
  const renders = []
  function List() {
    const [items, , swap] = useList([1, 2, 3])
    const [selected, select] = useCell(1)
    const rows = keyed(items, {
      key: id => id, selected,
      render(id, active) {
        renders.push(id)
        return <li className={active ? 'active' : ''}>{id}</li>
      },
    })
    return <section>
      <button onClick={() => swap(0, 2)}>Swap</button>
      <button onClick={() => select(3)}>Select</button>
      <ul>{rows}</ul>
    </section>
  }
  const view = await render(<List />)
  const before = view.container.querySelectorAll('li')
  const buttons = view.container.querySelectorAll('button')
  await fireEvent.click(buttons[0])
  renders.length = 0
  await fireEvent.click(buttons[1])
  expect(renders).toEqual([3, 1])
  expect(view.container.querySelector('.active')).toBe(before[2])
  expect(before[0].className).toBe('')
  await view.unmount()
})

test('rewriting the original array after a row fails restores the list and keeps surviving nodes', async () => {
  const original = [<span key={1}>first</span>, <span key={2}>second</span>]
  let replace: (rows: Child[]) => void
  function Broken() { throw new Error('row failed') }
  function List() {
    const [rows, setRows] = useState<Child[]>(original)
    replace = setRows
    return <section>{rows}</section>
  }
  const view = await render(<List />)
  const second = view.container.querySelectorAll('span')[1]
  expect(() => flushSync(() => replace([<span key={2}>edited</span>, <Broken key={3} />]))).toThrow(/row failed/)
  replace(original)
  await Promise.resolve()
  expect(view.container.textContent).toBe('firstsecond')
  expect(view.container.querySelectorAll('span')[1]).toBe(second)
  await view.unmount()
})

test('a failed measurement preserves old DOM through other measurements and drains the microtask', async () => {
  const trace: string[] = []
  function Broken() {
    const [count, set] = useState(0)
    useBeforeUpdate(() => { throw new Error('measurement failed') })
    useEffect(() => () => { trace.push('released') }, [])
    return <button onClick={() => set(count + 1)}>{count}</button>
  }
  const view = await render(
    <ErrorBoundary fallback={error => <strong>{String(error)}</strong>}><Broken /></ErrorBoundary>
  )
  function Counter() {
    const [count, set] = useState(0)
    useBeforeUpdate(() => { trace.push(view.container.textContent ?? '') })
    return <button onClick={() => set(count + 1)}>{count}</button>
  }
  const peer = await render(<Counter />)
  const count = peer.getByRole('button')
  view.getByRole('button').click()
  count.click()
  await Promise.resolve()
  expect(view.container.textContent).toBe('Error: measurement failed')
  expect(count.textContent).toBe('1')
  expect(trace).toEqual(['0', 'released'])
  await fireEvent.click(count)
  expect(count.textContent).toBe('2')
  await view.unmount()
  await peer.unmount()
  expect(trace).toEqual(['0', 'released', 'Error: measurement failed'])
})

test('a failed effect fallback reaches the outer boundary while another root keeps updating', async () => {
  let releases = 0
  function Broken() {
    const [failed, fail] = useState(false)
    useEffect(() => () => { releases++ }, [])
    useEffect(() => { if (failed) throw new Error('effect failed') })
    return <button onClick={() => fail(true)}>Fail</button>
  }
  function Counter() {
    const [count, set] = useState(0)
    return <button onClick={() => set(count + 1)}>{count}</button>
  }
  const view = await render(
    <ErrorBoundary fallback={error => <strong>{String(error)}</strong>}>
      <ErrorBoundary fallback={error => { throw new Error('fallback failed after ' + String(error)) }}>
        <Broken />
      </ErrorBoundary>
    </ErrorBoundary>
  )
  const peer = await render(<Counter />)
  const fail = view.getByRole('button')
  const count = peer.getByRole('button')
  flushSync(() => { fail.click(); count.click() })
  expect(view.container.textContent).toBe('Error: fallback failed after Error: effect failed')
  expect(fail.isConnected).toBe(false)
  expect(releases).toBe(1)
  expect(count.textContent).toBe('1')
  await fireEvent.click(count)
  expect(peer.getByRole('button')).toBe(count)
  expect(count.textContent).toBe('2')
  await view.unmount()
  await peer.unmount()
  expect(releases).toBe(1)
})

test('a skipped effect resumes when the source of its compiled derivation changes again', async () => {
  const seen: number[] = []
  let replace: (items: number[]) => void
  function Totals() {
    const [items, setItems] = useState([0])
    replace = setItems
    const doubled = items.map(n => n * 2)
    useEffect(() => { if (items[0] === 1) throw new Error('effect failed') })
    useEffect(() => { seen.push(doubled[0]) })
    return <output>{items[0]}</output>
  }
  const view = await render(<Totals />)
  expect(() => flushSync(() => replace([1]))).toThrow(/effect failed/)
  expect(seen).toEqual([0])
  replace([2])
  await Promise.resolve()
  expect(view.container.textContent).toBe('2')
  expect(seen).toEqual([0, 4])
  await view.unmount()
})

test('ordinary collection expressions share work and retain matching rows across input and prop edits', async () => {
  let reads = 0
  let runs = 0
  const effects: number[] = []
  const products = [
    { id: 1, get name() { reads++; return 'tea' }, price: 3 },
    { id: 2, get name() { reads++; return 'cake' }, price: 5 },
  ]
  function Catalog({ items }: { items: typeof products }) {
    runs++
    const [keyword, setKeyword] = useState('')
    const [count, setCount] = useState(0)
    const filtered = items.filter(p => { return p.name.includes(keyword) })
    const total = filtered.reduce((sum, p) => sum + p.price, 0)
    useEffect(() => { effects.push(total) })
    return <section>
      <input value={keyword} onInput={e => setKeyword(e.currentTarget.value)} />
      <button onClick={() => setCount(count + 1)}>{count * 2}</button>
      <output>{filtered.length}/{total}</output>
      <ul>{filtered.map(p => <li key={p.id}>{p.id}</li>)}</ul>
    </section>
  }
  const view = await renderComponent(Catalog, { items: products })
  const first = view.container.querySelector('li')
  const output = view.container.querySelector('output')!
  expect(output.textContent).toBe('2/8')
  expect(reads).toBe(2)
  await fireEvent.click(view.container.querySelector('button')!)
  expect(reads).toBe(2)
  expect(effects).toEqual([8])
  await fireEvent.input(view.container.querySelector('input')!, { target: { value: 'te' } })
  expect(output.textContent).toBe('1/3')
  expect(view.container.querySelector('li')).toBe(first)
  expect(reads).toBe(4)
  await view.updateProps({ items: [{ id: 1, name: 'tea', price: 7 }] })
  expect(output.textContent).toBe('1/7')
  await view.updateProps({ items: [{ id: 1, name: 'tea', price: 7 }, { id: 3, name: 'teapot', price: 0 }] })
  expect(output.textContent).toBe('2/7')
  expect(view.container.querySelector('li')).toBe(first)
  expect(effects).toEqual([8, 3, 7])
  expect(runs).toBe(1)
  await view.unmount()
})

interface ButtonProps {
  loading?: boolean
  disabled?: boolean
  title?: string
  onClick?: () => void
}

function Button({ loading = false, disabled, ...rest }: ButtonProps) {
  const [count, setCount] = useState(0)
  function click() {
    setCount(count + 1)
    rest.onClick?.()
  }
  return <button {...rest} disabled={loading || disabled} onClick={click}>
    {loading ? 'Busy' : 'Save'} {count}
  </button>
}

test('updating props retains focus and local state, replaces callbacks and removes omitted props', async () => {
  const calls: string[] = []
  const view = await renderComponent(Button, {
    loading: false, title: 'first', onClick: () => calls.push('first'),
  })
  const button = view.getByRole('button')
  expect(button).toHaveTextContent('Save 0')
  expect(button).toHaveAttribute('title', 'first')
  const user = userEvent.setup()
  await user.click(button)
  button.focus()
  await view.updateProps({ loading: false, onClick: () => calls.push('next') })
  expect(button).toHaveTextContent('Save 1')
  expect(view.getByRole('button', { name: 'Save 1' })).toBe(button)
  expect(button).toHaveFocus()
  expect(button).not.toHaveAttribute('title')
  await user.click(button)
  expect(calls).toEqual(['first', 'next'])
  await view.updateProps({ loading: true })
  expect(view.getByRole('button', { name: 'Busy 2' })).toBe(button)
  expect(button).toBeDisabled()
  await view.updateProps({ disabled: true })
  expect(view.getByRole('button', { name: 'Save 2' })).toBe(button)
  expect(button).toBeDisabled()
  await view.updateProps({})
  expect(button).not.toBeDisabled()
  await user.click(button)
  expect(calls).toEqual(['first', 'next'])
  expect(button).toHaveTextContent('Save 3')
})

test('a plain click listener reads the latest handler and preserves the native receiver', async () => {
  type Handler = (this: HTMLButtonElement, event: MouseEvent) => string
  const calls: string[] = []
  function handler(label: string): Handler {
    return function (event) {
      calls.push(label)
      return this === event.currentTarget ? label : 'wrong receiver'
    }
  }
  function Actions() {
    const [readHandler, setHandler] = useCell<Handler>(() => handler('first'))
    function forward(this: HTMLButtonElement, event: MouseEvent) {
      this.title = readHandler().call(this, event)
    }
    return <div>
      <button onClick={forward}>Run</button>
      <button onClick={() => setHandler(() => handler('next'))}>Replace</button>
    </div>
  }
  const view = await render(<Actions />)
  const [run, replace] = view.container.querySelectorAll('button')
  await fireEvent.click(run)
  expect(run.title).toBe('first')
  await fireEvent.click(replace)
  expect(view.container.querySelector('button')).toBe(run)
  await fireEvent.click(run)
  expect(run.title).toBe('next')
  await view.unmount()
  run.click()
  expect(calls).toEqual(['first', 'next'])
})

const Mode = createContext('default')
const Profile = createContext({ name: 'default' })

function Summary() {
  const mode = useContext(Mode)
  const profile = useContext(Profile)
  return <output>{mode} {profile.name}</output>
}

function Providers(props: { mode: string; profile: { name: string } }) {
  return <Mode.Provider value={props.mode}>
    <Profile.Provider value={props.profile}><Summary /></Profile.Provider>
  </Mode.Provider>
}

test('both scalar and object context replacements reach an existing consumer', async () => {
  const view = await renderComponent(Providers, { mode: 'day', profile: { name: 'Ada' } })
  const output = view.container.querySelector('output')!
  expect(output).toHaveTextContent('day Ada')
  await view.updateProps({ mode: 'night', profile: { name: 'Lin' } })
  expect(view.container.querySelector('output')).toBe(output)
  expect(output).toHaveTextContent('night Lin')
})

test('early returns retain the active child and release only the branch being left', async () => {
  const releases: string[] = []
  function Spin() {
    useEffect(() => () => { releases.push('spin') }, [])
    return <span>Loading</span>
  }
  function List({ items }: { items: string[] }) {
    useEffect(() => () => { releases.push('list') }, [])
    return <ul><li>{items[0]}</li></ul>
  }
  function Results({ loading, items }: { loading: boolean; items: string[] }) {
    if (loading) return <Spin />
    if (!items.length) return null
    return <List items={items} />
  }
  const view = await renderComponent(Results, { loading: true, items: [] })
  const spinner = view.getByText('Loading')
  await view.updateProps({ loading: true, items: ['pending'] })
  expect(view.getByText('Loading')).toBe(spinner)
  expect(releases).toEqual([])
  await view.updateProps({ loading: false, items: [] })
  expect(view.container.childElementCount).toBe(0)
  expect(releases).toEqual(['spin'])
  await view.updateProps({ loading: false, items: ['one'] })
  const list = view.container.querySelector('ul')!
  expect(list).toHaveTextContent('one')
  await view.updateProps({ loading: false, items: ['two'] })
  expect(view.container.querySelector('ul')).toBe(list)
  expect(list).toHaveTextContent('two')
  expect(releases).toEqual(['spin'])
  await view.updateProps({ loading: true, items: ['two'] })
  expect(list.isConnected).toBe(false)
  expect(releases).toEqual(['spin', 'list'])
  await view.unmount()
  expect(releases).toEqual(['spin', 'list', 'spin'])
})

function Quantity() {
  const [value, setValue] = useQuantity(1)
  return <button onClick={() => setValue(value + 1)}>Quantity {value}</button>
}

test('an imported Hook tuple retains live values and callable setters', async () => {
  await render(<Quantity />)
  const button = screen.getByRole('button')
  expect(button).toHaveTextContent('Quantity 1')
  const user = userEvent.setup()
  await user.click(button)
  await user.click(button)
  expect(button).toHaveTextContent('Quantity 3')
  expect(screen.getByRole('button', { name: 'Quantity 3' })).toBe(button)
})

test('controlled inputs retain refs and their wrapper until cleanup', async () => {
  const life: string[] = []
  const refs: Array<HTMLInputElement | null> = []
  const edits: string[] = []
  function Wrapper({ children }: { children: Child }) {
    useEffect(() => {
      life.push('wrapper')
      return () => { life.push('release wrapper') }
    }, [])
    return <section>{children}</section>
  }
  function Field({ value }: { value: string }) {
    useEffect(() => {
      life.push('field')
      return () => { life.push('release field') }
    }, [])
    return <input ref={node => { refs.push(node) }} value={value}
      onInput={event => edits.push(event.currentTarget.value)} />
  }
  const initial = { value: 'saved' }
  const view = await renderComponent(Field, initial, { wrapper: Wrapper })
  const field = view.container.querySelector('input')!
  field.focus()
  await fireEvent.input(field, { target: { value: 'draft' } })
  expect(edits).toEqual(['draft'])
  await view.updateProps(initial)
  expect(field).toHaveValue('saved')
  await view.updateProps({ value: 'submitted' })
  expect(field).toHaveValue('submitted')
  expect(field).toHaveFocus()
  expect(refs).toHaveLength(1)
  expect(refs[0]).toBe(field)
  expect(life).toEqual(['wrapper', 'field'])
  await cleanup()
  await view.unmount()
  expect(life).toEqual(['wrapper', 'field', 'release field', 'release wrapper'])
  expect(refs).toHaveLength(2)
  expect(refs[1]).toBe(null)
  await expect(view.updateProps({ value: 'late' })).rejects.toThrow(/unmounted/)
})

test('renderHook keeps a single scope and exposes current object props through getters', async () => {
  let mounts = 0
  let cleanups = 0
  const hook = await renderHook(props => {
    mounts++
    const token = useRef(0)
    const quantity = useQuantity(props.value)
    useEffect(() => () => { cleanups++ }, [])
    return { token, quantity, get doubled() { return props.value * 2 } }
  }, { initialProps: { value: 4 } })
  const initial = hook.result.current
  initial.token.current++
  initial.quantity[1](7)
  expect(initial.doubled).toBe(8)
  await hook.rerender({ value: 6 })
  expect(hook.result.current).toBe(initial)
  expect(initial.doubled).toBe(12)
  expect(initial.quantity[0]).toBe(7)
  expect(initial.token.current).toBe(1)
  expect(mounts).toBe(1)
  expect(cleanups).toBe(0)
  await hook.unmount()
  await hook.unmount()
  expect(cleanups).toBe(1)
  await expect(hook.rerender({ value: 7 })).rejects.toThrow(/unmounted/)
})

test('no-argument Hook rerenders preserve refs until automatic cleanup', async () => {
  const hook = await renderHook(() => useRef(0))
  const ref = hook.result.current
  ref.current = 42
  await hook.rerender()
  expect(hook.result.current).toBe(ref)
  expect(hook.result.current.current).toBe(42)
})

test('derived values, automatic effects and Hook forwarding survive ordinary refactors', async () => {
  const seen: number[] = []
  let calls = 0
  function select(rows: number[], min: number) {
    return rows.filter(n => { return n > min })
  }
  const measure = { get separator() { calls++; return '/' } }
  function useLimit() {
    const [min, update] = useState(0)
    const next = min + 1
    useEffect(() => { seen.push(min) })
    return { min, next, update }
  }
  function List({ rows }: { rows: number[] }) {
    const model = useLimit()
    const { min, next, update } = model
    const short = rows.filter(n => { return n > min })
    const picked = select(rows, min)
    const label = [short.length, picked.length, next].join(measure.separator)
    return <button onClick={() => update(next)} title={label}>{label}</button>
  }
  const view = await renderComponent(List, { rows: [1, 2, 3] })
  const button = view.container.querySelector('button')!
  expect(button.textContent).toBe('3/3/1')
  expect(calls).toBe(1)
  await fireEvent.click(button)
  expect(button.textContent).toBe('2/2/2')
  expect(button.title).toBe('2/2/2')
  await view.updateProps({ rows: [1, 2] })
  expect(button.textContent).toBe('1/1/2')
  expect(calls).toBe(3)
  expect(seen).toEqual([0, 1])
  await view.unmount()
})

test('conditional returns retain the active branch and dispose it once on a switch', async () => {
  let disposals = 0
  function Item({ label }: { label: string }) {
    useEffect(() => () => { disposals++ }, [])
    return <b>{label}</b>
  }
  type Props = { active: boolean, label: string }
  const Short = ({ active, label }: Props) => active ? <Item label={label} /> : null
  function Choice({ active, label }: Props) {
    return active ? <Item label={label} /> : null
  }
  function Guard({ active, label }: Props) {
    if (active) { return <Item label={label} /> } else { return null }
  }
  function Status({ active, label }: Props) {
    switch (active) {
      case true: return <Item label={label} />
      default: return null
    }
  }
  for (const Component of [Short, Choice, Guard, Status]) {
    const before = disposals
    const view = await renderComponent(Component, { active: true, label: 'first' })
    const node = view.getByText('first')
    await view.updateProps({ active: true, label: 'second' })
    expect(view.getByText('second')).toBe(node)
    await view.updateProps({ active: false, label: 'third' })
    expect(node.isConnected).toBe(false)
    expect(disposals).toBe(before + 1)
    await view.updateProps({ active: true, label: 'again' })
    expect(view.getByText('again')).not.toBe(node)
    await view.unmount()
    expect(disposals).toBe(before + 2)
  }
})

test('external stores expose current values to JSX, derived values and event snapshots', async () => {
  let value = 2, released = 0
  let notify: () => void
  function subscribe(fn: () => void) { notify = fn; return () => { released++ } }
  function Price() {
    const price = useSyncExternalStore(subscribe, () => value)
    const label = String(price * 2)
    return <button onClick={() => { value++; notify() }}>{price}/{label}</button>
  }
  const view = await render(<Price />)
  const button = view.getByText('2/4')
  await fireEvent.click(button)
  expect(button.textContent).toBe('3/6')
  await view.unmount()
  expect(released).toBe(1)
})

test('plain const shares lazy objects across events, detached hooks and unrelated updates', async () => {
  const trace: string[] = []
  const identities: boolean[] = []
  let reads = 0
  const source = { get tax() { reads++; return 2 } }
  function format(price: number) { return { total: price + source.tax } }
  function App() {
    const { quote, update } = useQuote()
    const [count, set] = useState(0)
    const summary = format(quote.price)
    const pair = [summary, quote]
    useEffect(() => {
      const initial = quote.price
      trace.push('mount ' + initial)
      return () => { trace.push('release ' + initial) }
    }, [])
    useEffect(() => {
      const current = quote.price
      trace.push('price ' + current)
      return () => { trace.push('clear ' + current) }
    })
    return <button onClick={() => {
      const previous = pair
      set(count + 1)
      identities.push(previous === pair && pair[0] === summary && pair[1] === quote)
      if (count === 2) update(7)
    }}>{count}</button>
  }
  const view = await renderComponent(App, {})
  const button = view.container.querySelector('button')!
  expect(reads).toBe(0)
  await fireEvent.click(button)
  await fireEvent.click(button)
  expect(reads).toBe(1)
  expect(trace).toEqual(['mount 3', 'price 3', 'clear 3', 'price 7'])
  await fireEvent.click(button)
  expect(reads).toBe(2)
  expect(identities).toEqual([true, true, true])
  expect(button.textContent).toBe('3')
  await view.unmount()
  expect(trace).toEqual(['mount 3', 'price 3', 'clear 3', 'price 7', 'clear 7', 'release 3'])
})

test('live values survive patterns, captured helpers and precompiled Hook arguments', async () => {
  const trace: number[][] = []
  function Cart({ price }: { price: number }) {
    const [qty, set] = useState(1)
    const obj = { price, qty }
    const { price: amount = 5, ...rest } = obj
    const [units] = [qty]
    const plus = () => units + 1
    const extra = plus()
    const { initial, line } = lineItem(amount, units)
    const { product } = useScaled(amount, units)
    const { product: twice } = useScaled(amount)
    useEffect(() => { trace.push([amount, rest.qty, extra, initial, line.value, product, twice]) })
    return <button onClick={() => set(qty + 1)}>{line.value}/{extra}/{product}</button>
  }
  const view = await renderComponent(Cart, { price: 3 })
  const button = view.getByRole('button')
  await fireEvent.click(button)
  await view.updateProps({ price: 7 })
  expect(view.getByRole('button')).toBe(button)
  expect(button.textContent).toBe('14/3/14')
  expect(trace).toEqual([[3, 1, 2, 3, 3, 3, 6], [3, 2, 3, 3, 6, 6, 6], [7, 2, 3, 3, 14, 14, 14]])
  await view.unmount()
})

test('Hook forwarding preserves callbacks, rest arguments and literal defaults', async () => {
  const calls: number[] = []
  const fmt = (n: number) => { calls.push(n); return String(n) }
  function Demo({ n, factor, format }: { n: number, factor?: number, format: typeof fmt }) {
    const { product } = useScaled(n, factor)
    const { total, show } = models.useSummary(format, n, product)
    return <button onClick={() => show()}>{total}</button>
  }
  const view = await renderComponent(Demo, { n: 2, factor: 3, format: fmt })
  const button = view.getByRole('button')
  expect(button.textContent).toBe('8')
  await view.updateProps({ n: 4, factor: undefined, format: n => fmt(n * 10) })
  expect(button.textContent).toBe('12')
  expect(calls).toEqual([])
  await fireEvent.click(button)
  expect(calls).toEqual([120])
  await view.unmount()
})

test('Hook records and tuples cache each composite field independently across library builds', async () => {
  const log: unknown[][] = []
  function useDetail(value: number, other: number) {
    return { info: { value }, extra: [other] }
  }
  function App({ n, other }: { n: number, other: number }) {
    const model = useDetail(n, other)
    const { info, list, callback } = useSnapshot(n)
    const [left, right] = usePair(n)
    const [item, values] = useNamedPair(n)
    useEffect(() => {
      log.push([model.info, model.extra, info, list, callback, left, right, item, values])
    })
    return <output>{model.info.value}/{info.value}/{list[0]}/{left.value}/{right[0]}/{item.value}/{values[0]}</output>
  }
  const view = await renderComponent(App, { n: 1, other: 0 })
  const node = view.container.querySelector('output')!
  expect(node.textContent).toBe('1/1/1/1/1/1/1')
  await view.updateProps({ n: 1, other: 3 })
  expect(log.length).toBe(2)
  for (const i of [0, 2, 3, 4, 5, 6, 7, 8]) expect(log[1][i]).toBe(log[0][i])
  await view.updateProps({ n: 2, other: 3 })
  expect(node.textContent).toBe('2/2/2/2/2/2/2')
  expect(log.length).toBe(3)
  for (const i of [0, 2, 3, 5, 6, 7, 8]) expect(log[2][i]).not.toBe(log[1][i])
  expect(log[2][1]).toBe(log[1][1])
  expect(log[2][4]).toBe(log[0][4])
  expect((log[0][4] as () => number)()).toBe(2)
  await view.unmount()
})
