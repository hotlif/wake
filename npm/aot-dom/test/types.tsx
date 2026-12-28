import { createContext, createPortal, createTextCell, ErrorBoundary, type Child, type Component, type JSX, type TextCell,
  keyed, mount, useCell, useContext, useEffect, useList, useRef, useState } from '@crab-dev/aot-dom'
import { domTemplate, jsxStatic, jsxStaticAttrs, jsxText, mountDirect, mountStatic, mountText, textState } from '@crab-dev/aot-dom/static'
import { jsxBasicAttrs, jsxRecord, jsxTemplate } from '@crab-dev/aot-dom/jsx-runtime'

const shape = ['p', ['className', 0], 1] as const
for (const template of [jsxTemplate, jsxRecord]) {
  template(shape, { get s0() { return 'live' }, s1: () => 'value' })
  template(shape, { s0: '', s1: 'data' }, true)
  // @ts-expect-error the compiler proof is boolean
  template(shape, { s1: 'data' }, 'true')
}
jsxStatic('svg', { children: jsxStaticAttrs('circle', { id: 'dot' }) })
// @ts-expect-error closed trees require known tags
jsxStatic('unknown-tag', null)

jsxStaticAttrs('div', { id: 'app', 'data-value': 'ok', children: 'Ready' })
jsxBasicAttrs('button', { className: 'primary', 'aria-label': 'add', onClick: () => {} })
// @ts-expect-error Only fixed text attributes are accepted.
jsxStaticAttrs('div', { className: () => 'not fixed' })

const compiledCard = domTemplate([0, 0, 1], [() => [() => 1], 0, 'span', 1, 0])
mountDirect(document.body, compiledCard, [4])
// @ts-expect-error Compiled templates require a matching scalar binding plan.
mountText(document.body, compiledCard)
mountText(document.body, jsxText(() => {
  const [count, set] = textState(0)
  return jsxText('button', { onclick: () => set(n => n + 1), children: count })
}, {}))
// @ts-expect-error Direct bindings require scalar state.
textState({ count: 0 })

const staticTitle = jsxStatic('h1', { children: ['Title', 0] })
mountStatic(document.body, jsxStatic('main', { children: [staticTitle, ['text']] }))()
// @ts-expect-error the static compiler ABI cannot receive arbitrary dynamic children
jsxStatic('p', { children: () => 'text' })
// @ts-expect-error ordinary JSX is outside the static compiler ABI
mountStatic(document.body, <span />)

const theme = createContext('light')
const caption: TextCell = createTextCell('first')
caption.set(caption() + '!')
const heading = <h1>{caption}</h1>
// @ts-expect-error A text cell cannot replace its node with a subtree.
caption.set(heading)
const rows = () => [{ id: 1, label: 'first' }] as const
const [readList, writeList, swapList] = useList<number>([1, 2])
writeList(previous => previous.concat(3))
swapList(0, 1)
// @ts-expect-error List snapshots are read-only.
readList()[1] = 3
// @ts-expect-error A swap takes two numeric positions.
swapList('0', 1)
const list: JSX.Element = keyed(rows, {
  key: row => row.id,
  selected: () => 1 as const,
  render: (row, selected) => <li className={selected ? 'active' : ''}>{row.label}</li>,
})
// @ts-expect-error Row keys must be stable scalar values.
keyed(rows, { key: row => row, render: row => <li>{row.label}</li> })
// @ts-expect-error Row views must return JSX.
keyed(rows, { key: row => row.id, render: row => row.label })
const Badge: Component<{ text: string }> = props => <b>{props.text}</b>
function Counter({ children }: { children?: Child }) {
  const [value, set] = useState(0)
  const [read, write] = useCell(() => 0)
  const ref = useRef<HTMLInputElement>(null)
  const label: string = String(read())
  // @ts-expect-error a derived string is a value
  label()
  const name: string = useContext(theme)
  useEffect(() => { if (value) ref.current?.focus() })
  useEffect(() => () => write(n => n + 1), [])
  // @ts-expect-error useEffect tracks reads, manual lists are invalid
  useEffect(() => {}, [value])
  // @ts-expect-error dependency readers belong to layout APIs
  useEffect(() => {}, () => [read()])
  return <section data-theme={name} style={{ '--scale': 1 }}>
    <input ref={ref} value={label} onInput={event => write(+event.currentTarget.value)} />
    <button disabled={value < 0} onClick={e => { e.preventDefault(); set(n => n + 1) }}>{value}</button>
    <Badge text="text" key="hello" />
    <svg viewBox="0 0 1 2"><path d="M0,0"/></svg>
    {children}{read}
  </section>
}
const child: JSX.Element = <theme.Provider value="dark">
  <ErrorBoundary fallback={error => <div>{String(error)}</div>}>
    <Counter>{createPortal('text', document.body)}</Counter>
  </ErrorBoundary>
</theme.Provider>
const close: () => void = mount(document.body, child)
close()
// @ts-expect-error event handler must be callable
const badEvent = <input onInput="bad" />
// @ts-expect-error no implicit props on ordinary function components
const badProps = <Badge text={false} />
// @ts-expect-error a primitive cannot be a container
mount(1, child)
