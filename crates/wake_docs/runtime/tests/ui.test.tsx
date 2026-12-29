import { bind, createContext, flushSync, useCell, useContext } from '@crab-dev/aot-dom';
import { test, expect, afterEach } from '@crab-dev/wake/test';
import { render } from '@crab-dev/wake/test/browser';
import type { CommonProps, HeaderProps } from '@crab-dev/wake/docs';
import { deferredComponent, Slot, UIProvider, UIErrorBoundary } from '../ui';
import { ui } from './config';

const common: CommonProps = {
  site: { title: 'Test docs', description: '', locale: 'en', basePath: '/', homeHref: '/' },
  theme: { theme: 'light', resolved: 'light', setTheme() {} },
  route: { path: '/', page: null, navigate() {}, href: slug => slug, focusContent() {} },
};
afterEach(() => { for (const key of Object.keys(ui)) delete ui[key as keyof typeof ui]; });

function byText(text: string) {
  return Array.from(document.body.querySelectorAll("*")).reverse().find(el => el.textContent?.trim() === text)!;
}

test('a closed lazy slot ignores late completion and reuses the component with fresh props', async () => {
  const Loaded = ({ title }: { title: string }) => <h2>{title}</h2>;
  let resolve!: (value: { default: typeof Loaded }) => void;
  const pending = new Promise<{ default: typeof Loaded }>(done => { resolve = done; });
  let calls = 0;
  const Panel = deferredComponent(() => { calls++; return pending; }, () => <p role="status">Loading</p>);
  expect(calls).toBe(0);
  const view = await render(<Panel title="Previous" />);
  expect(document.querySelector('[role="status"], output')!.textContent).toBe('Loading');
  await view.rerender(<div />);
  resolve({ default: Loaded });
  await pending;
  flushSync(() => {});
  expect(document.querySelector('h1,h2,h3,h4,h5,h6')).toBeNull();
  await view.rerender(<Panel title="Current" />);
  expect(document.querySelector('h1,h2,h3,h4,h5,h6')!.textContent).toBe('Current');
  expect(calls).toBe(1);
});

test('omitted, overridden and deliberately hidden slots use one controller value', async () => {
  const seen: unknown[] = [];
  const Default = ({ site }: HeaderProps) => <h1>Default {site.title}</h1>;
  const Custom = (props: HeaderProps) => { seen.push(props.route); return <h1>Custom {props.site.title}</h1>; };
  const tree = () => <UIProvider value={common} components={ui}><Slot name="Header" fallback={Default} /></UIProvider>;
  const view = await render(tree());
  expect(document.querySelector('h1,h2,h3,h4,h5,h6')!.textContent).toBe('Default Test docs');
  ui.Header = Custom;
  await view.rerender(tree());
  expect(document.querySelector('h1,h2,h3,h4,h5,h6')!.textContent).toBe('Custom Test docs');
  expect(seen[0]).toBe(common.route);
  ui.Header = () => null;
  await view.rerender(tree());
  expect(document.querySelector('h1,h2,h3,h4,h5,h6')).toBeNull();
});

test('a custom Root provider reaches a nested custom Page through a default parent', async () => {
  const Context = createContext('missing');
  ui.Root = ({ children }) => <Context.Provider value="shared">{children}</Context.Provider>;
  ui.Page = ({ children }) => <section><p>{useContext(Context)}</p>{children}</section>;
  await render(<UIProvider value={common} components={ui}><Slot name="Root" fallback={() => null}>
    <Slot name="Layout" fallback={({ children }) => <main>{children}</main>}>
      <Slot name="Page" fallback={() => null}><b>Content</b></Slot>
    </Slot>
  </Slot></UIProvider>);
  expect(byText('shared').textContent).toBe('shared');
  expect(byText('Content').closest('[data-wake-custom="Page"]')).not.toBeNull();
  expect(byText('Content').closest('[data-wake-custom="Page"]')?.hasAttribute('data-wake-reset')).toBe(true);
  expect(byText('Content').closest('[data-wake-custom="Root"]')?.hasAttribute('data-wake-reset')).toBe(false);
});

test('custom rendering errors are visible and do not invoke the default renderer', async () => {
  let fallbackCalls = 0;
  ui.Header = () => { throw new Error('custom-header-failed'); };
  await render(<UIErrorBoundary><UIProvider value={common} components={ui}><Slot name="Header" fallback={() => { fallbackCalls++; return <p>Default</p>; }} /></UIProvider></UIErrorBoundary>);
  expect(document.querySelector('[role="alert"]')!.textContent).toContain('custom-header-failed');
  expect(fallbackCalls).toBe(0);
});

test('live slot props update the current DOM without remounting the input', async () => {
  ui.ApiTable = props => <section>
    <input aria-label="Filter" value={bind(() => props.filter)}
      onInput={event => props.setFilter(event.currentTarget.value)} />
    <p>{() => props.filter.toUpperCase()}</p>
    <output role="status">{() => props.symbol + ': ' + props.properties.map(property => property.name).join(', ')}</output>
  </section>;
  function Controller() {
    const [filter, setFilter] = useCell('');
    const properties = () => ['name', 'size'].filter(name => name.includes(filter())).map(name => ({
      name, description: '', type_text: 'string', required: false, deprecated: false,
    }));
    return <UIProvider value={common} components={ui}>
      <Slot name="ApiTable" fallback={() => null} symbol="ButtonProps" live={{ properties, filter }} setFilter={setFilter} />
    </UIProvider>;
  }
  await render(<Controller />);
  expect(document.querySelector('[role="status"], output')!.textContent).toBe('ButtonProps: name, size');
  const input = document.querySelector('input')! as HTMLInputElement;
  input.focus();
  input.value = 'name';
  flushSync(() => input.dispatchEvent(new Event('input', { bubbles: true })));
  expect(byText('NAME').textContent).toBe('NAME');
  expect(document.querySelector('[role="status"], output')!.textContent).toBe('ButtonProps: name');
  expect(document.querySelector('input')!).toBe(input);
  expect(document.activeElement).toBe(input);
});
