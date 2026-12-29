import { flushSync, useCell } from '@crab-dev/aot-dom';
import { test, expect } from '@crab-dev/wake/test';
import { render } from '@crab-dev/wake/test/browser';
import { useDemoSource } from '../demo-source';

test('opening a demo shares the in-flight source and keeps the result after closing', async () => {
  let calls = 0;
  let resolve!: (value: { default: string }) => void;
  const pending = new Promise<{ default: string }>(done => { resolve = done; });
  function Card() {
    const [open, setOpen] = useCell(false);
    const source = useDemoSource(() => { calls++; return pending; }, open);
    return <button onClick={() => setOpen(!open())}>{() => source.data()?.default || 'waiting'}</button>;
  }
  await render(<Card />);
  const button = document.querySelector('button')!;
  const toggle = () => flushSync(() => button.dispatchEvent(new Event('click', { bubbles: true })));
  expect(calls).toBe(0);
  toggle(); toggle(); toggle();
  expect(calls).toBe(1);
  resolve({ default: 'ready' });
  await pending;
  flushSync(() => {});
  expect(button.textContent).toBe('ready');
  toggle(); toggle();
  expect(calls).toBe(1);
  expect(document.querySelector('button')!).toBe(button);
});

test('a source failure can be retried without recreating the card', async () => {
  let calls = 0;
  let source!: ReturnType<typeof useDemoSource>;
  function Card() {
    source = useDemoSource(async () => {
      if (++calls === 1) throw new Error('unavailable');
      return { default: 'retried' };
    }, () => false);
    return <output>{() => source.error() || source.data()?.default}</output>;
  }
  await render(<Card />);
  await source.read();
  expect(source.error()).toContain('unavailable');
  await source.read();
  expect(source.error()).toBe('');
  expect(source.data()?.default).toBe('retried');
  expect(calls).toBe(2);
});
