import { createPortal, useLayoutEffect, keyed, mount, useCell } from '@crab-dev/aot-dom'
import { useProgressiveList } from '@crab-dev/aot-dom/scheduler'

const customers = ['Harbor Books', 'Maple Studio', 'Fern & Co.', 'Atlas Coffee', 'Willow House']
const statuses = ['Ready', 'In transit', 'Delivered']
const makeOrders = (size: number) => Array.from({ length: size }, (_, i) => ({
  id: i + 1, customer: customers[i % customers.length], status: statuses[i % 3],
  amount: '$' + (20 + (i * 37) % 991) + '.00',
}))
type Order = ReturnType<typeof makeOrders>[number]
const params = new URLSearchParams(location.search)
const batch = Number(params.get('batch'))
const clearBatch = Number(params.get('clearBatch'))

// Sections belong to stable ranges of order IDs. Filtering never transfers
// a surviving order to another parent, even as its position changes.
const capacity = Math.min(64, batch || 64, clearBatch || 64)
const sectionId = (id: number) => Math.floor((id - 1) / capacity)
const sectionsPerBatch = (n: number) => Math.floor(n / capacity)
type Section = { id: number, orders: readonly Order[] }
const key = (order: Order) => order.id
const sectionKey = (section: Section) => section.id

function Orders() {
  const list = useProgressiveList<Section>([], {
    key: sectionKey, batchSize: batch ? sectionsPerBatch(batch) : undefined,
  })
  const [selected, select] = useCell<number>()
  const notes = new Map<number, string>()
  let all: Section[] = []

  // Atomic moves keep the subtree connected. On the insertBefore path
  // reconnecting controls dominates and extra render turns cost more.
  const atomic = typeof Element.prototype.moveBefore === 'function'
  let restoring = false
  function setItems(next: readonly Section[], moving = false) {
    if (!batch) return list.set(next)
    // The fallback pays for disconnecting and reconnecting controls on
    // every exchange. Only pace it when it inherits an unrendered restore.
    const handoff = moving && restoring
    restoring = !atomic && next === all && next.length > 0 && list.items().length > 0
    // Full data loads and restores materialize controls inside each section.
    const options = !next.length && clearBatch ? { batchSize: sectionsPerBatch(clearBatch) }
      : moving && atomic ? { frameBudgetMs: 64 }
      : handoff ? { frameBudgetMs: 80 }
      : next === all && next.length ? { frameBudgetMs: 50 } : undefined
    void list.transition(next, options)
  }
  function load(count: number) {
    notes.clear()
    select(undefined)
    const orders = makeOrders(count)
    all = []
    for (let first = 0; first < count; first += capacity) {
      all.push({ id: sectionId(orders[first].id), orders: orders.slice(first, first + capacity) })
    }
    setItems(all)
  }
  function filter() {
    const next: Section[] = []
    for (const { id, orders } of all) {
      const ready = orders.filter(order => order.status === 'Ready')
      if (ready.length) next.push({ id, orders: ready })
    }
    setItems(next)
  }
  function reverse() {
    setItems([...list.items()].reverse().map(({ id, orders }) => ({ id, orders: [...orders].reverse() })), true)
  }

  // A section owns its controls for its entire lifetime. The browser's
  // content-visibility box can stay at a position while two bodies trade
  // places. Reuse only proven pairs, so longer cycles and membership
  // changes continue to use the regular keyed placement and focus rules.
  type Slot = { key: number, size: number, ref: { current: HTMLDivElement | null } }
  const parking = atomic && document.createDocumentFragment()
  const bodies = new Map<number, HTMLDivElement>()
  let previous: readonly Section[] = []
  let slots: Slot[] = []
  let serial = 0

  const placements: number[] = []
  function positions() {
    const items = list.items()
    placements.length = 0
    let indices: Map<number, number> | undefined
    slots = items.map(({ id, orders }, index) => {
      const size = orders.length
      const other = previous[index]
      if (other?.id === id) {
        const kept = slots[index]
        return kept.size === size ? kept : { ...kept, size }
      }
      // Resolve old positions lazily. Appending and resizing a group do not
      // require reindexing the prefix or reading any connected DOM nodes.
      if (other && !indices) {
        indices = new Map()
        for (let i = index; i < previous.length; i++) indices.set(previous[i].id, i)
      }
      const from = indices?.get(id)
      if (from === undefined) {
        placements.push(index)
        return { key: serial++, size, ref: { current: null } }
      }
      const exchange = other && items[from]?.id === other.id &&
        (batch || (slots[index].size === size && slots[from].size === items[from].orders.length))
      if (exchange) placements.push(index)
      const slot = slots[exchange ? index : from]
      return slot.size === size ? slot : { ...slot, size }
    })
    previous = items
    return slots
  }

  // Both keyed lists have committed before layout. Move connected bodies
  // atomically so the active editor retains its focus and selection.
  useLayoutEffect(() => {
    if (!atomic) {
      if (list.pending() || !restoring) return
      // Expire only the hint. Never postpone completion or write a list
      // from a frame callback. Cleanup also runs on replacement or unmount.
      const id = requestAnimationFrame(() => { restoring = false })
      return () => cancelAnimationFrame(id)
    }
    const items = list.items()
    for (const i of placements) {
      const body = bodies.get(items[i].id)!
      const host = slots[i].ref.current!
      if (body.isConnected) host.moveBefore(body, null)
      else host.appendChild(body)
    }
  })

  function SectionView(props: { section: Section, active: boolean }) {
    const rows = keyed(() => props.section.orders, {
      key, selected: () => props.active ? selected() : undefined,
      render: (order, active) => {
        return <div className={active ? 'order selected' : 'order'} role="listitem" data-id={order.id}>
          <button type="button" aria-pressed={active}>{'#' + order.id}</button>
          <span>{order.customer}</span><span>{order.status}</span><strong>{order.amount}</strong>
          <input aria-label={'Note for order ' + order.id} defaultValue={notes.get(order.id) ?? ''} />
        </div>
      },
    })
    // Without atomic moves, exchanging bodies would reconnect every
    // control. Let keyed placement pin the focused section directly.
    if (!parking) return <div className="section" role="presentation"
      style={{ height: 'calc(' + props.section.orders.length + ' * var(--order-height))' }}>{rows}</div>
    const id = props.section.id
    // The portal owns the whole subtree even after its root moves into
    // a visible slot. Disposal then removes the entire section at once.
    function register(body: HTMLDivElement | null) {
      if (body) bodies.set(id, body)
      else bodies.delete(id)
    }
    return createPortal(<div role="presentation" ref={register}>{rows}</div>, parking)
  }

  // Keep the logical list's bookkeeping anchors out of the visible list.
  // Portal children still belong to the component that rendered the section.
  function Contents() {
    const sections = keyed(list.items, {
      key: sectionKey,
      selected: () => {
        const id = selected()
        return id === undefined ? undefined : sectionId(id)
      },
      render: (section, active) => <SectionView section={section} active={active} />,
    })
    if (!atomic) return sections
    return createPortal(sections, document.createDocumentFragment())
  }

  const rows = atomic && keyed(positions, {
    key: slot => slot.key,
    render: slot => <div className="section" role="presentation" ref={slot.ref}
      style={{ height: 'calc(' + slot.size + ' * var(--order-height))' }} />,
  })
  return <main>
    <h1>Orders <output id="count">{() => list.items().reduce((n, section) => n + section.orders.length, 0)}</output></h1>
    <nav aria-label="Order actions">
      <button id="load" onClick={() => load(1000)}>Load 1,000</button>
      <button id="large" onClick={() => load(10000)}>Load 10,000</button>
      <button id="filter" onClick={filter}>Ready only</button>
      <button id="all" onClick={() => setItems(all)}>Show all</button>
      <button id="reverse" onClick={reverse}>Reverse</button>
      <button id="clear" onClick={() => load(0)}>Clear</button>
    </nav>
    <div className="columns"><span>Order</span><span>Customer</span><span>Status</span><span>Amount</span><span>Note</span></div>
    <div id="orders" role="list" tabIndex={0} aria-label="Orders" aria-busy={list.pending}
      onClick={event => {
        const button = event.target instanceof Element && event.target.closest('button')
        const id = button && button.closest<HTMLElement>('.order')?.dataset.id
        if (id) select(Number(id))
      }}
      onInput={event => {
        const input = event.target
        if (!(input instanceof HTMLInputElement)) return
        const id = input.closest<HTMLElement>('.order')?.dataset.id
        if (id) notes.set(Number(id), input.value)
      }}>
      <Contents />
      {rows}
    </div>
  </main>
}

mount(document.getElementById('root')!, <Orders />)
