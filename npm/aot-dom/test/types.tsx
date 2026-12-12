import { createContext, createPortal, ErrorBoundary, type Child, type Component, type JSX,
  mount, useCell, useContext, useEffect, useRef, useState } from '@crab-dev/aot-dom'
import { jsxStatic, jsxStaticAttrs, jsxText, mountStatic, mountText, textState } from '@crab-dev/aot-dom/static'
import { jsxBasicAttrs } from '@crab-dev/aot-dom/jsx-runtime'

jsxStaticAttrs('div', { id: 'app', 'data-value': 'ok', children: 'Ready' })
jsxBasicAttrs('button', { className: 'primary', 'aria-label': 'add', onClick: () => {} })
// @ts-expect-error Only fixed text attributes are accepted.
jsxStaticAttrs('div', { className: () => 'not fixed' })

mountText(document.body, jsxText(() => {
  const [count, set] = textState(0)
  return jsxText('button', { onClick: () => set(n => n + 1), children: count })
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
