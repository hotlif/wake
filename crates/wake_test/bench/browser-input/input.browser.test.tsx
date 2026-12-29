import { test, expect } from '@crab-dev/wake/test'
import { render } from '@crab-dev/wake/test/browser'

// Run with wake test --root crates/wake_test/bench/browser-input --reporter json
// Compare median case duration after three warmups, including render and cleanup.
for (let i = 0; i < 14; i++) {
  test(`input chain ${i}`, async () => {
    const { keyboard, container } = await render(<input />)
    const field = container.querySelector('input')!
    field.focus()
    await keyboard.input('admin').ctrl.press('A').input('root').press('Enter')
    expect(field.value).toBe('root')
  })
}
