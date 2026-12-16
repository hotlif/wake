import "./navigation.css";
import { useEffect, useId, useRef } from "@crab-dev/aot-dom";
import type * as UI from "@crab-dev/wake/docs";
import { text } from "./defaults.tsx";

export function DefaultNavigation({ groups, current, toggleSection, onNavigate }: UI.NavigationProps) {
  const root = useRef<HTMLElement>(null);
  const prefix = useId().replace(/:/g, '');
  useEffect(() => { void current; root.current?.querySelector('[aria-current="page"]')?.scrollIntoView({ block: 'nearest' }); });
  const link = (page: UI.PageLink, nested = false) => <a key={page.slug} href={page.href} className={(page.slug === current ? 'active' : '') + (nested ? ' nested' : '')} aria-current={page.slug === current ? 'page' : undefined}
    onClick={event => { if (event.button === 0 && !event.metaKey && !event.ctrlKey && !event.shiftKey && !event.altKey) { event.preventDefault(); onNavigate(page.slug); } }}><span>{page.title}</span></a>;
  return <nav ref={root} className="sidebar-nav" aria-label={text('Documentation', '文档导航')}>
    {groups.map(group => <div className="nav-group" key={group.id}><h2>{group.title}</h2>{group.pages.map(page => link(page))}
      {group.sections.map(section => <div className="nav-section" key={section.id}>
        <button type="button" className="nav-section-toggle" aria-expanded={section.expanded} aria-controls={prefix + section.id} onClick={() => toggleSection(section.id)}><span>{section.title}</span><i aria-hidden="true">›</i></button>
        <div className="nav-section-pages" id={prefix + section.id} hidden={!section.expanded}>{section.pages.map(page => link(page, true))}</div>
      </div>)}
    </div>)}
  </nav>;
}
