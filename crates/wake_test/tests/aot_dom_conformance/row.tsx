import { useState } from '@crab-dev/aot-dom'

export function Row(props: { id: string, title: string }) {
  const [selected, setSelected] = useState(false)
  const className = selected ? 'selected' : ''
  return <article className={className}>
    <p className="title">{props.title}</p>
    <section className="panel">
      <a onClick={() => setSelected(!selected)}>{props.id}</a>
      <span className="icon" aria-hidden="true" />
    </section>
    <p className="notes" />
  </article>
}

export function useLine(price: number, qty: number) {
  const [initial] = useState(price)
  const line = { value: price * qty }
  return { line, initial }
}

export function useSnapshot(value: number) {
  const model = { info: { value }, list: [value], callback: () => value }
  return model
}

export const usePair = (value: number) => [{ value }, [value]] as const

export function useNamedPair(value: number) {
  const pair = [{ value }, [value]] as const
  return pair
}
