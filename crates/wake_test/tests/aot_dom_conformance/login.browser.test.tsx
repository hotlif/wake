import { waitFor } from '@crab-dev/wake/test/browser'
import { test, expect } from '@crab-dev/wake/test'
import { useState } from '@crab-dev/aot-dom'
import { render } from './helpers'
function Login() {
  const [label, setLabel] = useState('Login')
  return <section><input /><button onClick={() => setLabel('Done')}>{label}</button></section>
}
test('native page', async () => {
  const { document, window, keyboard, mouse, container, rerender, unmount } = await render(<Login />)
  expect(window === globalThis).toBe(true)
  expect(document === window.document).toBe(true)
  expect(container.ownerDocument === document).toBe(true)
  const input = document.querySelector('input')!
  const button = container.querySelector('button')!
  expect(button.getBoundingClientRect().width > 0).toBe(true)
  let trusted = false
  button.addEventListener('click', event => { trusted = event.isTrusted })
  await mouse.click(input)
  const browser = globalThis as typeof globalThis & { __wakeBrowserOperationBinding(payload: string): void }
  const binding = browser.__wakeBrowserOperationBinding
  const batches: number[] = []
  browser.__wakeBrowserOperationBinding = payload => {
    const command = JSON.parse(payload)
    if (command.action === 'input') batches.push(command.events.length)
    binding(payload)
  }
  let enter = false
  input.addEventListener('keydown', event => {
    if (event.key === 'Enter') enter = event.isTrusted && !event.ctrlKey
  })
  try {
    const keys = keyboard.input('admin').ctrl.press('A').input('wake').press('Enter')
    await keys
    await keys
    await mouse.hover(button).click(button)
    expect(batches).toEqual([4, 2])
  } finally {
    browser.__wakeBrowserOperationBinding = binding
  }
  expect(enter).toBe(true)
  expect(input.value).toBe('wake')
  expect(trusted).toBe(true)
  expect(button.textContent).toBe('Done')
  await rerender(<p>Welcome</p>)
  expect(container.textContent).toBe('Welcome')
  expect(button.isConnected).toBe(false)
  await unmount()
  expect(container.isConnected).toBe(false)
})
test('caller container', async () => {
  const target = document.body.appendChild(document.createElement('article'))
  const view = await render(<Login />, { container: target })
  expect(view.container === target).toBe(true)
})
test('cleanup preserves the caller container', () => {
  expect(document.querySelector('article')!.childNodes.length).toBe(0)
})

test('native pointer buttons, modifiers, drag and wheel', async () => {
  const { mouse, keyboard, document } = await render(<div><button>From</button><button>To</button></div>)
  const [from, to] = document.querySelectorAll('button')
  let menu = false, dragged = false, wheel = false
  from.addEventListener('contextmenu', event => {
    event.preventDefault()
    menu = event.isTrusted && event.button === 2 && event.ctrlKey
  })
  to.addEventListener('mouseup', event => { dragged = event.isTrusted && event.button === 0 && !event.ctrlKey })
  to.addEventListener('wheel', event => { wheel = event.isTrusted && event.deltaY === 50 })
  await keyboard.down('Control')
  await mouse.rightClick(from)
  await keyboard.up('Control')
  expect(menu).toBe(true)
  await mouse.drag(from, to)
  expect(dragged).toBe(true)
  await mouse.scroll(0, 50)
  await waitFor(() => expect(wheel).toBe(true))
})

test('coordinates use viewport pixels and held inputs are shared between mounts', async () => {
  const { mouse, keyboard } = await render(<input />)
  const second = await render(<button>Menu</button>)
  expect(second.mouse === mouse && second.keyboard === keyboard).toBe(true)
  const button = second.container.querySelector('button')!
  const { x, y } = button.getBoundingClientRect()
  let menus = 0
  button.addEventListener('contextmenu', event => {
    event.preventDefault()
    if (event.isTrusted && event.button === 2) menus++
  })
  await mouse.click(x + 3, y + 3, { button: 'right' })
  await mouse.move(x + 4, y + 4).down('right').up('right')
  expect(menus).toBe(2)
  await keyboard.down('Shift')
  await mouse.down()
})

test('the next case starts with released keys and buttons', async () => {
  const { mouse, keyboard, container } = await render(<input />)
  const input = container.querySelector('input')!
  await mouse.click(input)
  await keyboard.input('abc').press('Backspace').shift.press('C')
  expect(input.value).toBe('abC')
})

test('modifier chains are local and preserve explicitly held keys', async () => {
  const { keyboard, mouse, container } = await render(<input />)
  const input = container.querySelector('input')!
  await mouse.click(input)
  const seen: boolean[][] = []
  input.addEventListener('keydown', e => {
    if (e.code === 'KeyS') {
      e.preventDefault()
      seen.push([e.ctrlKey, e.shiftKey])
    }
  })
  await keyboard.ctrl.shift.press('S').press('s')
  await keyboard.down('Shift').ctrl.shift.press('S').press('s').up('Shift')
  expect(seen).toEqual([[true, true], [false, false], [true, true], [false, true]])
})

test('a failed chain stops and releases temporary modifiers', async () => {
  const { keyboard, mouse, container } = await render(<input />)
  const input = container.querySelector('input')!
  await mouse.click(input)
  const prefix = keyboard.input('a')
  expect(input.value).toBe('')
  await prefix
  let failure = ''
  try {
    await prefix.input('b').ctrl.press('InvalidKey' as never).input('skipped')
  } catch (error) {
    failure = String(error)
  }
  expect(failure).toContain('Unknown key')
  await keyboard.press('c')
  expect(input.value).toBe('abc')
})

test('a shared prefix runs once and shift maps US punctuation', async () => {
  const { keyboard, container } = await render(<input />)
  const input = container.querySelector('input')!
  input.focus()
  const a = keyboard.input('a')
  await a.input('b')
  await a
  await a.input('c')
  expect(input.value).toBe('abc')
  await keyboard.shift.press('1').shift.press('/')
  expect(input.value).toBe('abc!?')
  const shared = keyboard.input('x')
  await Promise.all([shared.input('y'), shared.input('z')])
  expect(input.value).toBe('abc!?xyz')
})

test('failed chains release new holds and keep existing ones', async () => {
  const { keyboard, mouse, container } = await render(<input />)
  const input = container.querySelector('input')!
  input.focus()
  await keyboard.down('Control')
  let state: boolean[] = []
  input.addEventListener('keydown', e => { state = [e.ctrlKey, e.shiftKey] })
  try { await keyboard.down('Shift').up('Alt').up('Shift') } catch {}
  await keyboard.press('a')
  expect(state).toEqual([true, false])
  await keyboard.up('Control')
  let failure = ''
  try { await mouse.down().down() } catch (error) { failure = String(error) }
  expect(failure).toContain('Input step 2')
  await mouse.down().up()
})

test('blocked targets fail without clicking the overlay', async () => {
  const { mouse, container } = await render(<div><button><span>Target</span></button><aside /></div>)
  const button = container.querySelector('button')!
  const overlay = container.querySelector('aside')!
  overlay.style.cssText = 'position:fixed;inset:0;z-index:99'
  let hits = 0
  overlay.onclick = () => { hits++ }
  async function blocked(reason: string) {
    let failure = ''
    try { await mouse.click(button) } catch (error) { failure = String(error) }
    expect(failure).toContain(reason)
  }
  await blocked('obscured')
  expect(hits).toBe(0)
  overlay.remove()
  button.disabled = true
  await blocked('disabled')
  button.disabled = false
  button.style.pointerEvents = 'none'
  await blocked('pointer-events')
  button.style.pointerEvents = 'auto'
  await mouse.click(button)
})

test('leave pointer away from origin', async () => {
  const { mouse } = await render(<div />)
  await mouse.move(222, 111)
})

test('new test resets pointer coordinates', async () => {
  const { mouse, document } = await render(<div />)
  let pos: number[] = []
  document.addEventListener('mousedown', e => { pos = [e.clientX, e.clientY] }, { once: true })
  await mouse.down().up()
  expect(pos).toEqual([0, 0])
})

test('repeat, triple and middle click deliver trusted events', async () => {
  const { mouse, keyboard, container } = await render(<input />)
  const input = container.querySelector('input')!
  const hits: number[] = []
  for (const invalid of [mouse.click(input, { count: 0 }), keyboard.repeat('a', 1.5)]) {
    let failure = ''
    try { await invalid } catch (error) { failure = String(error) }
    expect(failure).toContain('count')
  }
  input.onclick = e => { if (e.isTrusted) hits.push(e.detail) }
  input.onauxclick = e => { if (e.isTrusted) hits.push(e.button) }
  await mouse.click(input, { count: 3 }).middleClick(input)
  expect(hits).toEqual([1, 2, 3, 1])
  // Linux middle-click can paste the primary selection into a text field.
  input.value = ''
  input.focus()
  await keyboard.input('abc').repeat('Backspace', 2)
  expect(input.value).toBe('a')
})

test('paste delivers trusted clipboard data and respects cancellation', async () => {
  const { keyboard, container } = await render(<input />)
  const input = container.querySelector('input')!
  input.focus()
  const pasted: string[] = []
  input.onpaste = e => {
    if (e.isTrusted) pasted.push(e.clipboardData!.getData('text/plain'))
    if (pasted.length === 2) e.preventDefault()
  }
  await keyboard.paste('蟹').paste('skip').input('!')
  expect(pasted).toEqual(['蟹', 'skip'])
  expect(input.value).toBe('蟹!')
})
