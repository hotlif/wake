import { useEffect, useId, useRef } from "@crab-dev/aot-dom";
import type { NavigationProps, PageLink } from "@crab-dev/wake/docs";
import { activeLink, directoryFor, spaceFor } from "./spaces";

// Wake replaces the navigation slot on expansion. Each sidebar or drawer retains its own focus target.
const pendingFocus = new WeakMap<HTMLElement, string>();

// Keep article titles and search results descriptive while labels fit the sidebar.
const shortTitles: Record<string, string> = {
  "/start/support": "支持范围与限制",
  "/app/live-reload": "自动刷新",
  "/app/aliases-and-proxy": "别名与反向代理",
  "/app/assets": "静态资源",
  "/app/production-build": "生产构建",
  "/app/output": "构建产物",
  "/app/library": "库构建",
  "/app/ci": "持续集成",
  "/integration/overview": "集成概览",
  "/integration/node-api": "Node.js 调用",
  "/integration/build-pipeline": "构建流水线",
  "/integration/browser-preview": "浏览器内编译",
  "/integration/remote-delivery": "发布与回滚",
  "/reference/overview": "参考手册",
  "/reference/cli/dev": "wake dev",
  "/reference/cli/build": "wake build",
  "/reference/cli/bundle": "wake bundle",
  "/reference/cli/library": "wake library",
  "/reference/cli/lint": "wake lint",
  "/reference/cli/federation": "wake federation",
  "/reference/node-api/build": "构建",
  "/reference/node-api/dev-server": "开发服务器",
  "/reference/node-api/lint": "Lint",
  "/reference/node-api/federation": "Federation",
  "/reference/errors": "错误码",
};

type Props = Pick<NavigationProps, "groups" | "current" | "onNavigate" | "toggleSection" | "route">;

export function Navigation({ groups, current, onNavigate, toggleSection, route }: Props) {
  const root = useRef<HTMLElement>(null);
  const prefix = useId();
  const space = spaceFor(current);
  const active = activeLink(space, current);
  const directory = directoryFor(current);
  const belongs = (page: PageLink) => page.slug !== space.home && directoryFor(page.slug) === directory;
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
    <a key={page.slug} href={page.href} className={page.slug === space.home ? "wake-nav-home" : undefined}
      aria-current={chapter ? (active === page.slug ? "true" : undefined) : (current === page.slug ? "page" : undefined)}
      onClick={event => {
        if (event.button || event.ctrlKey || event.metaKey || event.shiftKey || event.altKey) return;
        event.preventDefault();
        onNavigate(page.slug);
      }}>{chapter ? page.title : shortTitles[page.slug] ?? page.title}</a>;

  return <nav className="wake-nav" ref={root} aria-label="文档导航">
    {link({ title: space.name, slug: space.home, href: route.href(space.home) })}
    <div className="wake-nav-chapters">
      {space.links.map(({ label, slug }) => link({ title: label, slug, href: route.href(slug) }, true))}
    </div>
    {groups.map(group => {
      const pages = group.pages.filter(belongs);
      const sections = group.sections.map(section => ({
        ...section, pages: section.pages.filter(belongs),
      })).filter(section => section.pages.length);
      if (!pages.length && !sections.length) return null;
      return <section key={group.id}>
        {pages.length > 0 && <div className="wake-nav-group">
          <h2>{group.id === "start" ? "开始使用" : group.title}</h2>
          {pages.map(page => link(page))}
        </div>}
        {sections.map(section => {
          const children = section.pages;
          if (section.active) return <div className="wake-nav-group" key={section.id}>
            <h2>{section.title}</h2>{children.map(page => link(page))}
          </div>;
          return <div className="wake-nav-group" key={section.id}>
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
