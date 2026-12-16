import {
  useBeforeUpdate, useCell, useImperativeHandle, useLayoutEffect,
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
const [readHandler] = useCell(() => function (this: HTMLButtonElement, event: MouseEvent) {
  return this.title + event.type
})
function forward(this: HTMLButtonElement, event: MouseEvent): string {
  return readHandler().call(this, event)
}
const button = <button onClick={forward} />
// @ts-expect-error forwarding keeps the mouse event type
forward.call(document.createElement('button'), new KeyboardEvent('keydown'))
// @ts-expect-error the handle must match the target ref
useImperativeHandle(ref, () => ({ close() {} }))
// @ts-expect-error subscriptions must provide an unsubscribe function
useSyncExternalStore(() => {}, () => 1)
