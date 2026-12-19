import { useEffect, useId, useRef } from "@crab-dev/aot-dom";
import type { NavigationProps, PageLink } from "@crab-dev/wake/docs";

export const chapters = [
  { label: "指南", slug: "/start/next-steps" },
  { label: "AOT DOM", slug: "/app/aot-dom-intro" },
  { label: "测试", slug: "/testing/overview" },
  { label: "集成", slug: "/integration/overview" },
  { label: "Wake Docs", slug: "/wake-docs/overview" },
  { label: "参考", slug: "/reference/overview" },
];

export function chapterFor(slug: string) {
  if (slug.startsWith("/integration/")) return "集成";
  if (slug.startsWith("/wake-docs/")) return "Wake Docs";
  if (slug.startsWith("/app/aot-dom") || slug.startsWith("/styles/")) return "AOT DOM";
  if (slug.startsWith("/testing/")) return "测试";
  if (slug.startsWith("/reference/")) return "参考";
  return "指南";
}

// Wake replaces the navigation slot on expansion. Each sidebar or drawer retains its own focus target.
const pendingFocus = new WeakMap<HTMLElement, string>();

type Props = Pick<NavigationProps, "groups" | "current" | "onNavigate" | "toggleSection" | "route">;

export function Navigation({ groups, current, onNavigate, toggleSection, route }: Props) {
  const root = useRef<HTMLElement>(null);
  const prefix = useId();
  const active = chapterFor(current);
  useEffect(() => {
    const nav = root.current;
    const panel = nav?.closest("aside");
    if (!nav || !panel) return;
    const section = pendingFocus.get(panel);
    if (section) {
      pendingFocus.delete(panel);
      const buttons = nav.querySelectorAll<HTMLButtonElement>("button[data-section]");
      Array.from(buttons).find(button => button.dataset.section === section)?.focus({ preventScroll: true });
    } else {
      nav.querySelector('[aria-current="page"]')?.scrollIntoView?.({ block: "nearest" });
    }
  }, []);

  const link = (page: PageLink, chapter = false) =>
    <a key={page.slug} href={page.href}
      aria-current={chapter ? (active === page.title ? "true" : undefined) : (current === page.slug ? "page" : undefined)}
      onClick={event => {
        if (event.button || event.ctrlKey || event.metaKey || event.shiftKey || event.altKey) return;
        event.preventDefault();
        onNavigate(page.slug);
      }}>{page.title}</a>;

  return <nav className="wake-nav" ref={root} aria-label="文档导航">
    <div className="wake-nav-chapters">
      {chapters.map(({ label, slug }) => link({ title: label, slug, href: route.href(slug) }, true))}
    </div>
    {groups.map(group => {
      const pages = group.pages.filter(page => page.slug !== "/" && chapterFor(page.slug) === active);
      const sections = group.sections.map(section => ({
        ...section, pages: section.pages.filter(page => chapterFor(page.slug) === active),
      })).filter(section => section.pages.length);
      if (!pages.length && !sections.length) return null;
      return <section key={group.id}>
        <h2>{group.title}</h2>
        {pages.map(page => link(page))}
        {sections.map(section => {
          const children = section.pages;
          if (section.active) return <div key={section.id}>
            <h2>{section.title}</h2>{children.map(page => link(page))}
          </div>;
          return <div key={section.id}>
            <button type="button" data-section={section.id} aria-controls={prefix + section.id} aria-expanded={section.expanded}
              onClick={event => {
                const panel = event.currentTarget.closest("aside");
                if (panel) pendingFocus.set(panel, section.id);
                toggleSection(section.id);
              }}>{section.title}</button>
            <div id={prefix + section.id} className="wake-nav-nested" hidden={!section.expanded}>
              {children.map(page => link(page))}
            </div>
          </div>;
        })}
      </section>;
    })}
  </nav>;
}
