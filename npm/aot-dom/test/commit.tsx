import {
  bind, useBeforeUpdate, useEvent, useImperativeHandle, useLayoutEffect,
  useRef, useSyncExternalStore,
} from '@crab-dev/aot-dom'

const ref = useRef<{ focus(): void }>(null)
const width: number = useSyncExternalStore(notify => {
  window.addEventListener('resize', notify)
  return () => window.removeEventListener('resize', notify)
}, () => window.innerWidth)
useBeforeUpdate(() => { void width }, [width])
useLayoutEffect(() => { ref.current?.focus() }, [])
useImperativeHandle(ref, () => ({ focus() {} }), [])
const direct = useEvent((arg: number) => arg + 1)
const fromProps = useEvent(bind(() => (arg: number) => String(arg)))
const value: string = fromProps(direct(1))
// @ts-expect-error events preserve their arguments
direct('oops')
// @ts-expect-error the handle must match the target ref
useImperativeHandle(ref, () => ({ close() {} }))
// @ts-expect-error subscriptions must provide an unsubscribe function
useSyncExternalStore(() => {}, () => 1)
