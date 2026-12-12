import { useEffect, useRef } from '@crab-dev/aot-dom';
import type * as UI from '@crab-dev/wake/docs';
import { ExampleContext } from './shared';

export function Root({ children, theme }: UI.RootProps) {
  return <ExampleContext.Provider value="shared-context"><div className="crab-root" data-theme={theme.resolved}>{children}</div></ExampleContext.Provider>;
}
export function Layout(props: UI.LayoutProps) {
  return <div className="crab-layout">{props.header}<aside>{props.navigation}</aside>
    <section>{props.children}</section><aside>{props.tableOfContents}</aside>{props.mobileNavigation}{props.searchDialog}</div>;
}
export function Header({ site, search, theme, mobileNavigation }: UI.HeaderProps) {
  return <header className="crab-header"><a href={site.homeHref}>{site.title}</a>
    <button onClick={() => mobileNavigation.setOpen(true)}>Navigation</button>
    <button onClick={() => search.setOpen(true)}>Search</button>
    <button onClick={() => theme.setTheme(theme.resolved === 'dark' ? 'light' : 'dark')}>Theme: {theme.resolved}</button>
  </header>;
}
export function Navigation({ groups, toggleSection, onNavigate, current }: UI.NavigationProps) {
  const link = (page: UI.PageLink) => <button key={page.slug} aria-current={page.slug === current ? 'page' : undefined} onClick={() => onNavigate(page.slug)}>{page.title}</button>;
  return <nav className="crab-navigation" aria-label="Documentation">{groups.map(group => <section key={group.id}>
    <h2>{group.title}</h2>{group.pages.map(link)}{group.sections.map(section => <div key={section.id}>
      <button aria-expanded={section.expanded} onClick={() => toggleSection(section.id)}>{section.title}</button>
      {section.expanded && section.pages.map(link)}
    </div>)}
  </section>)}</nav>;
}
export function MobileNavigation({ open, setOpen, navigation, route }: UI.MobileNavigationProps) {
  const dialog = useRef<HTMLDialogElement>(null);
  useEffect(() => {
    if (!open) return;
    dialog.current?.showModal();
    return () => dialog.current?.close();
  }, []);
  if (!open) return null;
  return <dialog ref={dialog} aria-label="Documentation" onCancel={() => setOpen(false)}>
    <button onClick={() => setOpen(false)}>Close</button>
    <div onClick={event => { if ((event.target as Element).closest("a,button[aria-current]")) route.focusContent(); }}>{navigation}</div>
  </dialog>;
}
export function SearchDialog({ search, route }: UI.SearchDialogProps) {
  const input = useRef<HTMLInputElement>(null);
  const dialog = useRef<HTMLDialogElement>(null);
  useEffect(() => {
    if (!search.open) return;
    const modal = dialog.current!;
    modal.showModal();
    input.current?.focus();
    return () => modal.close();
  }, []);
  if (!search.open) return null;
  const select = (slug: string) => {
    dialog.current?.close();
    search.select(slug);
    route.focusContent();
  };
  return <dialog ref={dialog} aria-label="Search documentation" onCancel={() => search.setOpen(false)}>
    <input ref={input} aria-label="Search documentation" value={search.query}
      onInput={event => search.setQuery(event.currentTarget.value)}
      onKeyDown={event => {
        if (event.key === 'ArrowDown' && search.results.length > 0) { event.preventDefault(); search.setActiveIndex(Math.min(search.activeIndex + 1, search.results.length - 1)); }
        if (event.key === 'ArrowUp') { event.preventDefault(); search.setActiveIndex(Math.max(search.activeIndex - 1, 0)); }
        if (event.key === 'Enter' && search.results[search.activeIndex]) { event.preventDefault(); select(search.results[search.activeIndex].slug); }
      }} />
    {search.loading && <p role="status">Loading search…</p>}{search.error && <p role="alert">{search.error}</p>}
    <ul>{search.results.map((result, index) => <li key={result.slug + index}><button
      aria-pressed={index === search.activeIndex} onClick={() => select(result.slug)}>{result.title}</button></li>)}</ul>
    <button onClick={() => search.setOpen(false)}>Cancel</button>
  </dialog>;
}
export function TableOfContents({ headings, activeId, variant }: UI.TableOfContentsProps) {
  return <nav className={'crab-toc crab-toc-' + variant} aria-label="On this page">{headings.map(heading => <a key={heading.id} href={heading.href} aria-current={heading.id === activeId ? 'location' : undefined}>{heading.title}</a>)}</nav>;
}
export function Page({ page, breadcrumbs, children, previous, next }: UI.PageProps) {
  return <article className="crab-page"><p>{breadcrumbs.join(' / ')}</p><h1>{page.title}</h1><p>{page.description}</p><div className="crab-content">{children}</div>
    <nav>{previous && <a href={previous.href}>{previous.title}</a>}{next && <a href={next.href}>{next.title}</a>}</nav>
  </article>;
}
export function Demo(props: UI.DemoProps) {
  const dialog = useRef<HTMLDialogElement>(null);
  useEffect(() => {
    if (props.fullscreen) dialog.current?.showModal();
    else dialog.current?.close();
  });
  return <section className="crab-demo"><h3>{props.title}</h3><p>{props.description}</p>
    {props.error && <p role="alert">{props.error}</p>}
    <div style={{ maxWidth: props.viewport === 'mobile' ? '390px' : props.viewport === 'tablet' ? '768px' : '100%' }}>
      {!props.fullscreen && props.preview}
    </div>
    <button onClick={() => props.setCodeOpen(!props.codeOpen)}>Source</button>
    <button onClick={() => props.setViewport(props.viewport === 'mobile' ? 'responsive' : 'mobile')}>Viewport: {props.viewport}</button>
    <button onClick={() => props.setFullscreen(true)}>Fullscreen</button>
    <button onClick={props.copy}>{props.copied ? 'Copied' : 'Copy'}</button>
    {props.codeOpen && <pre><code>{props.highlightedSource || props.source}</code></pre>}
    <dialog ref={dialog} aria-label={props.title} onCancel={() => props.setFullscreen(false)}>
      <button onClick={() => props.setFullscreen(false)}>Close</button>
      {props.fullscreen && props.preview}
    </dialog>
  </section>;
}
export function CodeBlock({ title, language, children, copy, copyStatus }: UI.CodeBlockProps) {
  return <figure className="crab-code"><figcaption>{title || language}<button onClick={copy}>{copyStatus === 'copied' ? 'Copied' : 'Copy code'}</button></figcaption><pre><code>{children}</code></pre></figure>;
}
export function ApiTable({ symbol, filter, setFilter, error, properties }: UI.ApiTableProps) {
  return <section><h2>{symbol}</h2><input aria-label="Filter properties" value={filter} onInput={event => setFilter(event.currentTarget.value)} />
    {error && <p role="alert">{error}</p>}
    <table><thead><tr><th>Property</th><th>Type</th><th>Description</th></tr></thead><tbody>{properties.map(prop => <tr key={prop.name}><td>{prop.name}</td><td>{prop.type_text}</td><td>{prop.description}</td></tr>)}</tbody></table>
  </section>;
}
export function PageLoading() { return <p role="status">Loading page…</p>; }
export function PageError({ error, retry }: UI.PageErrorProps) { return <div role="alert"><p>{error}</p><button onClick={retry}>Retry</button></div>; }
export function NotFound({ site }: UI.NotFoundProps) { return <section><h1>Page not found</h1><a href={site.homeHref}>Home</a></section>; }
