import { keyed } from '@crab-dev/aot-dom'
import { useProgressiveList, type ProgressiveList } from '@crab-dev/aot-dom/scheduler'

const key = (item: { id: number }) => item.id
const list = useProgressiveList([{ id: 1 }], { key })
// @ts-expect-error widening a writable list would allow strings through set and transition
const widened: ProgressiveList<{ id: number | string }> = list
const result: Promise<'completed' | 'cancelled'> = list.transition([], { batchSize: 100 })
useProgressiveList([{ id: 1 }], { key, frameBudgetMs: 32 }).transition([], { frameBudgetMs: 24 })
// @ts-expect-error the frame target is in milliseconds
list.transition([], { frameBudgetMs: 'auto' })
// @ts-expect-error transitions cannot change the identity function
list.transition([], { key })
keyed(list.items, { key, render: item => <span>{item.id}</span> })
// @ts-expect-error snapshots are immutable
list.items().push({ id: 2 })
// @ts-expect-error rows need a stable key
useProgressiveList([1], { batchSize: 1 })
// @ts-expect-error key must be a supported primitive
useProgressiveList([1], { key: id => ({ id }) })
// @ts-expect-error ordinary writes share the row type
list.set([{ id: 'wrong' }])
