import { mergeProps, type ComponentProps } from '@crab-dev/aot-dom'

declare const active: boolean
const conditional = mergeProps({ name: 8 }, () => active ? { name: 'live' } : null)
const name: number | string = conditional.name
// @ts-expect-error a later source can replace the number with a string
conditional.name.toFixed()
// @ts-expect-error skipping the later source keeps the original number
conditional.name.toUpperCase()

declare const overrides: { name?: string; icon?: string }
const optional = mergeProps({ name: 8, enabled: true }, overrides)
const enabled: true = optional.enabled
const maybeIcon: string | undefined = optional.icon
// @ts-expect-error an absent name falls back to the earlier number
const onlyOverride: string | undefined = optional.name
const cleared: undefined = mergeProps({ name: 8 }, { name: undefined }).name
const fixed: 'final' = mergeProps(conditional, overrides, { name: 'final' }).name

declare const variant: { kind: 'text'; value: string } | { kind: 'count'; value: number }
const input = mergeProps({ enabled: true }, variant, false)
if (input.kind === 'text') input.value.toUpperCase()
else input.value.toFixed()

declare const labels: Record<string, string>
const label = mergeProps({ count: 1 }, labels, { title: 'info' })
// @ts-expect-error an index signature does not guarantee the presence of this key
const labelAsString: string = label.count

const getters = mergeProps({ count: 0 }, false, null, undefined,
  active && { get count() { return 'live' as const } },
  () => active ? { title: 'current' as const } : undefined)
const count: 0 | 'live' = getters.count
const title: 'current' | undefined = getters.title
// @ts-expect-error skipped getters cannot promise a title
const definite: string = getters.title
// @ts-expect-error a direct conditional object can override the first count
const initial: 0 = getters.count

declare const sources: readonly { count: number }[]
const dynamic = mergeProps({ count: 'empty' }, ...sources)
const dynamicCount: number | 'empty' = dynamic.count
// @ts-expect-error a variable-length source list may be empty
const alwaysNumber: number = dynamic.count
const finalCount: 'last' = mergeProps(...sources, { count: 'last' }).count
declare const fields: readonly ({ title: string } | { count: number })[]
const combined = mergeProps(...fields)
if (combined.title) {
  // @ts-expect-error different array entries may have contributed both keys
  const absent: undefined = combined.count
}

const selected = ['a', 'b'] as const
const initialSelection: ComponentProps<'select'> = { multiple: true, defaultValue: selected }
const selectProps = mergeProps({ title: 'Selection' }, initialSelection,
  active && { multiple: true }, () => active ? { disabled: true } : undefined)
const form = <select {...selectProps} value={() => selected}>
  <option value="a">first</option>
  <option value="b">second</option>
</select>
const single = <select defaultValue={1}><option value={1}>one</option></select>
// @ts-expect-error a select default value must describe an option value or a list of values
const invalidDefault = <select defaultValue={false} />
const editable = <div contentEditable="plaintext-only" draggable="true" spellCheck="false" />
const child = <div contentEditable={false} draggable={active} spellCheck={() => false} />
// @ts-expect-error enumerated attributes only accept their supported tokens
const invalidDraggable = <div draggable="yes" />
