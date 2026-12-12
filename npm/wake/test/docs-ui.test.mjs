import { test, expect } from '@crab-dev/wake/test';
import { defineDocsUI } from '../dist/docs.mjs';

test('UI registration preserves component identity and only defaults omitted slots', () => {
  const Header = () => null;
  const ui = defineDocsUI({ Header });
  expect(ui.Header).toBe(Header);
  expect(ui.Layout).toBeUndefined();
  expect(Object.isFrozen(ui)).toBe(true);
});

test('invalid UI registrations fail explicitly', () => {
  for (const value of [null, [], true, { Unknown: () => null }, { Header: null }, { Header: 42 }, { Header: 'header' }]) {
    expect(() => defineDocsUI(value)).toThrow(/Wake Docs UI/);
  }
  expect(() => defineDocsUI({ get Header() { throw new Error('getter executed'); } })).toThrow(/Wake Docs UI/);
});

test('only functions can supply UI slots, including for branded objects', () => {
  for (const component of [{ [Symbol('component')]: true }, { render() {} }, { default: () => null }]) {
    expect(() => defineDocsUI({ Header: component })).toThrow(/AOT DOM/);
  }
});
