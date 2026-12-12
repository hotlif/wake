import { mergeProps, mergeRefs, useRef } from '@crab-dev/aot-dom'

const merged = mergeProps({ name: 'left', value: 1 }, false, () => ({ value: 'last' }))
const name: string = merged.name
const value: string = merged.value
// @ts-expect-error the last source replaces an earlier value
const number: number = merged.value
const button = useRef<HTMLButtonElement>(null)
const ref = mergeRefs(button, null, node => { node?.focus() })
const component = <button ref={ref}>{name}{value}</button>
// @ts-expect-error strings cannot receive a button
mergeRefs<HTMLButtonElement>('wrong')
