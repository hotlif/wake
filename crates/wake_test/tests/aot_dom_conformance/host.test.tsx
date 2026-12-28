import {
  createContext, keyed, useBeforeUpdate, useCell, useContextReader, useLayoutEffect,
  useRef, useState, type Child,
} from '@crab-dev/aot-dom'
import { expect, test } from '@crab-dev/wake/test'
import { fireEvent, render } from '@crab-dev/wake/test/dom'

test('adding a keyed sibling in place of a placeholder preserves an editor', async () => {
  function App() {
    const [show, set] = useState(false)
    return <section>
      <button onClick={() => set(true)}>Append</button>
      <div>{[<input key="draft" />, show ? <b key="label">Ready</b> : null]}</div>
    </section>
  }
  const view = await render(<App />)
  const editor = view.container.querySelector('input')!
  editor.value = 'draft'
  await fireEvent.click(view.getByRole('button'))
  expect(view.container.querySelector('input')).toBe(editor)
  expect(editor.value).toBe('draft')
  expect(view.container.querySelector('b')!.textContent).toBe('Ready')
})

test('a compiled immutable row keeps its host when a slot becomes a subtree', async () => {
  function App() {
    const [read, write] = useCell<{ id: number, label: Child }[]>([{ id: 1, label: 'one' }])
    return <section>
      <button onClick={() => write([{ id: 1, label: <i>two</i> }])}>Replace</button>
      {keyed(read, { key: item => item.id, render: item => <article><input /><span>{item.label}</span></article> })}
    </section>
  }
  const view = await render(<App />)
  const row = view.container.querySelector('article')!
  const editor = row.querySelector('input')!
  editor.value = 'draft'
  await fireEvent.click(view.getByRole('button'))
  expect(view.container.querySelector('article')).toBe(row)
  expect(row.querySelector('input')).toBe(editor)
  expect(editor.value).toBe('draft')
  expect(row.querySelector('i')!.textContent).toBe('two')
})

test('options provided by a component settle before layout', async () => {
  const seen: string[] = []
  function Options(props: { ready: boolean }) {
    return props.ready ? <><option value="a">A</option><option value="b">B</option></> : null
  }
  function App() {
    const [ready, set] = useState(false)
    const select = useRef<HTMLSelectElement>(null)
    useLayoutEffect(() => { seen.push(select.current!.value) }, () => [ready])
    return <section>
      <button onClick={() => set(true)}>Load</button>
      <select value="b" ref={select}><Options ready={ready} /></select>
    </section>
  }
  const view = await render(<App />)
  await fireEvent.click(view.getByRole('button'))
  expect(view.container.querySelector('select')!.value).toBe('b')
  expect(seen[seen.length - 1]).toBe('b')
})

test('a context consumer measures old DOM against the incoming value', async () => {
  const Theme = createContext('initial')
  const trace: string[] = []
  function Child() {
    const read = useContextReader(Theme)
    const node = useRef<HTMLElement>(null)
    useBeforeUpdate(() => { trace.push(read() + '/' + node.current!.textContent) }, () => [read()])
    useLayoutEffect(() => { trace.push(read() + '/' + node.current!.textContent) }, () => [read()])
    return <strong ref={node}>{read()}</strong>
  }
  function App() {
    const [theme, set] = useState('A')
    return <Theme.Provider value={theme}>
      <button onClick={() => set('B')}>Change</button>
      <Child />
    </Theme.Provider>
  }
  const view = await render(<App />)
  await fireEvent.click(view.getByRole('button'))
  expect(trace).toEqual(['A/A', 'B/A', 'B/B'])
})

test('removing spread aliases restores the original HTML and SVG targets', async () => {
  function App() {
    const [active, set] = useState(true)
    return <section>
      <button onClick={() => set(false)}>Remove</button>
      <p className="base" {...(active ? { class: 'top' } : {})} />
      <svg><path strokeWidth={2} {...(active ? { 'stroke-width': 4 } : {})} /></svg>
    </section>
  }
  const view = await render(<App />)
  const label = view.container.querySelector('p')!
  const path = view.container.querySelector('path')!
  expect(label.className).toBe('top')
  expect(path.getAttribute('stroke-width')).toBe('4')
  await fireEvent.click(view.getByRole('button'))
  expect(label.className).toBe('base')
  expect(path.getAttribute('stroke-width')).toBe('2')
})

test('a measured spread updates the same button once per click', async () => {
  const trace: string[] = []
  let reads = 0
  function App() {
    const [value, set] = useCell('a')
    const button = useRef<HTMLButtonElement>(null)
    const attrs = {
      get title() {
        if (++reads > 10) throw new Error('spread did not settle')
        return value()
      },
    }
    useBeforeUpdate(() => { trace.push('before ' + button.current!.title) })
    useLayoutEffect(() => { trace.push('after ' + button.current!.title) }, () => [value()])
    return <button {...attrs} ref={button} onClick={() => set(value() + '!')}>Update</button>
  }
  const view = await render(<App />)
  const button = view.getByRole('button')
  await fireEvent.click(button)
  await fireEvent.click(button)
  expect(view.getByRole('button')).toBe(button)
  expect(trace).toEqual(['after a', 'before a', 'after a!', 'before a!', 'after a!!'])
  expect(reads).toBe(3)
})
