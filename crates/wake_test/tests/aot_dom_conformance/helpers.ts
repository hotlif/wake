// Local assertions for reconciliation fixtures, using the public browser mount.
import { render as mount, type RenderOptions } from '@crab-dev/wake/test/browser'
import { flushSync, useCell, type Child, type Component } from '@crab-dev/aot-dom'
import { jsx } from '@crab-dev/aot-dom/jsx-runtime'
export { cleanup } from '@crab-dev/wake/test/browser'
export { expect, test } from '@crab-dev/wake/test'

function queries(root: ParentNode) {
  function queryByRole(role: string, {name}: {name?: string} = {}) {
    return Array.from(root.querySelectorAll(role)).find(el => !name || el.textContent.trim() === name) ?? null
  }
  return {
    queryByRole,
    getByRole(role: string, options?: {name?: string}) {
      const el = queryByRole(role, options)
      if (!el) throw new Error('Missing ' + role + ' ' + options?.name)
      return el
    },
    getByText(text: string) {
      const el = Array.from(root.querySelectorAll('*')).reverse().find(el => el.textContent.trim() === text)
      if (!el) throw new Error('Missing ' + text)
      return el
    },
  }
}
export const screen = queries(document)
export const fireEvent = {
  async click(element: Element) { element.dispatchEvent(new MouseEvent('click', { bubbles:true, cancelable:true })); flushSync() },
  async input(element: Element, init: {target: object}) { Object.assign(element, init.target); element.dispatchEvent(new InputEvent('input', {bubbles:true})); flushSync() },
}
export async function render(ui: Child, options?: RenderOptions) {
  const view = await mount(ui, options)
  return { ...view, ...queries(view.container) }
}

// Reuse the renderer's keyed reconciliation. Even an equal props object must commit:
// the user may have edited a controlled input since the previous render.
async function renderKeyed<T>(makeChild: (props: T) => Child, initialProps: T, options: RenderOptions) {
  let write: (rows: Child[]) => void
  function Host() {
    const [rows, setRows] = useCell([makeChild(initialProps)])
    write = setRows
    return rows
  }
  const view = await render(jsx(Host, {}), options)
  return { ...view, async updateProps(next: T) {
    if (!view.container.isConnected || !write) throw new Error('Cannot update an unmounted view')
    flushSync(() => write([makeChild(next)]))
  }}
}

export function renderComponent<T extends object>(Component: Component<T>, initialProps: T, options: RenderOptions = {}) {
  return renderKeyed(props => jsx(Component, props, 0), initialProps, options)
}

export async function renderHook<T, R>(callback: (input: T) => R, options: RenderOptions & {initialProps?: T} = {}) {
  const result: {current?: R} = {}
  let props = options.initialProps
  let generation = 0
  function Hook(input: object) { result.current = callback(input as T); return null }
  function ValueHook(input: {value: T | undefined}) { result.current = callback(input.value as T); return null }
  function child(next: T | undefined) {
    const prototype = next && typeof next === 'object' ? Object.getPrototypeOf(next) : undefined
    if (prototype === Object.prototype || prototype === null) return jsx(Hook, next as object, 0)
    // A scalar cannot expose live property reads. Preserve the old scalar callback
    // behavior while keeping a no-argument Hook mounted across rerender() calls.
    return jsx(ValueHook, { value: next }, next === undefined ? 0 : ++generation)
  }
  const rendered = await renderKeyed(child, props, options)
  return {
    result,
    async rerender(nextProps = props) { await rendered.updateProps(nextProps); props = nextProps },
    unmount: rendered.unmount,
  }
}
