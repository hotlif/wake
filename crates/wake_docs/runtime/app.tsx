import { text, DefaultRoot, DefaultLayout, DefaultMobileNavigation, DefaultTableOfContents, DefaultPage, useDialogFocus, trapDialogFocus, DefaultCodeBlock, DefaultPageLoading, DefaultPageError, DefaultNotFound } from "./defaults.tsx";
import { DefaultHeader } from "./header.tsx";
import { DefaultNavigation } from "./navigation.tsx";
import './content.css';
import type * as UI from "@crab-dev/wake/docs";
import { deferredComponent, Slot, UIProvider, UIErrorBoundary, useCommon, useCustomSlot } from "./ui.tsx";
import { navigationGroups, pageInfo, pageLink } from "./state.mjs";
import { bind, ErrorBoundary, useCell, useEffect, useRef, type DOMChild } from "@crab-dev/aot-dom";
import { demos, pages, developmentDemand } from "@@wake/docs/registry.ts";
import { siteConfig, resolveUI } from "@@wake/docs/config.tsx";
import { docsRouteHref, findPageForPath, routePathFromLocation } from "./routes.mjs";

type Theme = "light" | "dark" | "system";
type ResolvedTheme = "light" | "dark";
type PageRecord = (typeof pages)[number] & { readonly hidden?: boolean };
type PageMeta = Pick<UI.PageInfo, "slug" | "title" | "description" | "status" | "draft"> & {
  readonly group: string;
  readonly section: string;
  readonly headings: readonly Omit<UI.Heading, "href">[];
};

const DemoFrame = deferredComponent(
  () => import("./demo-frame.tsx").catch(reason => {
    window.parent.postMessage({ type: "wake:error", error: String(reason) }, "*");
    throw reason;
  }),
  (_, error) => error ? <p role="alert">{error}</p> : <p role="status">{text("Loading preview…", "正在加载预览…")}</p>,
);
const SearchDialog = deferredComponent(
  () => import("./search-dialog.tsx"),
  ({ search }, error) => <div className="search-pending">
    {error ? <span role="alert">{error}</span> : <span role="status">{text("Loading search index…", "正在加载搜索索引…")}</span>}
    <button type="button" onClick={() => search.setOpen(false)}>{text("Close", "关闭")}</button>
  </div>,
);

function DefaultSearchDialog(props: UI.SearchDialogProps) {
  return props.search.open ? <SearchDialog {...props} /> : null;
}

const pageLoads = new Map<string, Promise<any>>();

function loadPage(page: PageRecord): Promise<any> {
  const cached = pageLoads.get(page.slug);
  if (cached) return cached;
  const pending = page.load().catch((reason) => {
    pageLoads.delete(page.slug);
    throw reason;
  });
  pageLoads.set(page.slug, pending);
  return pending;
}

function PageLoader({ page, onMeta }: { page: PageRecord; onMeta: (meta: PageMeta) => void }) {
  const [loaded, setLoaded] = useCell<any>(null);
  const [error, setError] = useCell("");
  useEffect(() => {
    let active = true;
    loadPage(page).then(module => {
      if (!active) return;
      onMeta(module.__wakeMeta);
      setLoaded(module);
    }).catch(reason => { if (active) setError(String(reason)); });
    return () => { active = false; };
  }, []);
  return <>{bind(() => {
    if (error()) return <Slot name="PageError" fallback={DefaultPageError} error={error()} retry={() => location.reload()} />;
    const Page = loaded()?.default;
    return Page ? <Page /> : <Slot name="PageLoading" fallback={DefaultPageLoading} />;
  }, () => [loaded(), error()])}</>;
}

function docsHref(slug: string): string {
  return docsRouteHref(siteConfig.basePath, slug) || "/";
}

function pageForPath(pathname: string): PageRecord | undefined {
  return findPageForPath(pages, pathname);
}

function internalPageLink(anchor: HTMLAnchorElement): { page: PageRecord; slug: string } | null {
  if (anchor.hasAttribute("download") || (anchor.target && anchor.target !== "_self")) return null;
  const url = new URL(anchor.href, window.location.href);
  if (url.origin !== window.location.origin || url.search) return null;
  const routePath = routePathFromLocation(siteConfig.basePath, url.pathname);
  if (!routePath) return null;
  const page = pageForPath(routePath.encoded);
  return page ? { page, slug: page.slug + url.hash } : null;
}

function resolvedTheme(theme: Theme): ResolvedTheme {
  if (theme !== "system") return theme;
  return window.matchMedia("(prefers-color-scheme: dark)").matches ? "dark" : "light";
}

function useTheme() {
  const [theme, setTheme] = useCell<Theme>(() => {
    try {
      const saved = localStorage.getItem("wake-docs-theme");
      if (saved === "light" || saved === "dark" || saved === "system") return saved;
    } catch {
      // Storage can be disabled by browser privacy policies. The configured theme remains usable.
    }
    return siteConfig.defaultTheme as Theme;
  });
  const [resolved, setResolved] = useCell<ResolvedTheme>(() => resolvedTheme(theme()));
  useEffect(() => {
    const media = window.matchMedia("(prefers-color-scheme: dark)");
    const update = () => setResolved(resolvedTheme(theme()));
    update();
    media.addEventListener("change", update);
    return () => media.removeEventListener("change", update);
  });
  useEffect(() => {
    try { localStorage.setItem("wake-docs-theme", theme()); } catch { /* Keep theme changes session-local. */ }
    document.documentElement.lang = siteConfig.locale;
    document.documentElement.dataset.theme = resolved();

    document.querySelectorAll("iframe[data-wake-demo]").forEach((frame) => {
      (frame as HTMLIFrameElement).contentWindow?.postMessage({ type: "wake:theme", theme: resolved() }, "*");
    });
  });
  return { theme, resolved, setTheme };
}

function appPath(): string {
  const routePath = routePathFromLocation(siteConfig.basePath, window.location.pathname);
  return (routePath?.encoded || "/__wake-invalid-route__") + window.location.hash;
}

function pageTitle(title: string): string {
  return !title || title === siteConfig.title ? siteConfig.title : title + " · " + siteConfig.title;
}

function updateDocumentMetadata(title: string, description: string) {
  document.title = title;
  let metadata = document.querySelector<HTMLMetaElement>('meta[name="description"]');
  if (!metadata) {
    metadata = document.createElement("meta");
    metadata.name = "description";
    document.head.appendChild(metadata);
  }
  metadata.content = description;
}

function copyText(value: string): Promise<void> {
  if (navigator.clipboard?.writeText) return navigator.clipboard.writeText(value);
  const textarea = document.createElement("textarea");
  textarea.value = value;
  textarea.setAttribute("readonly", "");
  textarea.style.position = "fixed";
  textarea.style.opacity = "0";
  document.body.appendChild(textarea);
  textarea.select();
  try {
    return document.execCommand("copy") ? Promise.resolve() : Promise.reject(new Error("copy unavailable"));
  } catch (reason) {
    return Promise.reject(reason);
  } finally {
    textarea.remove();
  }
}

// Standalone dev pages share the host registry and UI contexts through the app adapter.
// The host must not import the card renderer back into the initial bundle.
export const apiHost = { Slot, text };
export const demoHost = { demos, basePath: siteConfig.basePath, text, copyText, Slot, useCustomSlot, useDialogFocus, trapDialogFocus };

export function CodeBlock({ language, code, title, children }: { language: string; code: string; title?: string; children: DOMChild }) {
  const [copyStatus, setCopyStatus] = useCell<"idle" | "copied" | "error">("idle");
  const copy = () => copyText(code).then(() => {
    setCopyStatus("copied");
    window.setTimeout(() => setCopyStatus("idle"), 1600);
  }).catch(() => {
    setCopyStatus("error");
    window.setTimeout(() => setCopyStatus("idle"), 1600);
  });
  return <>{bind(() => <Slot name="CodeBlock" fallback={DefaultCodeBlock} {...{ language, code, title, children, copyStatus: copyStatus(), copy }} />, () => [copyStatus()])}</>;
}

export function MdxPage({ meta, children }: { meta: PageMeta; children: DOMChild }) {
  useEffect(() => {
    // Rebase only known docs pages. Leave assets, downloads and live demos alone.
    if (siteConfig.basePath !== "/") {
      const links = document.querySelectorAll<HTMLAnchorElement>('#wake-docs-content .mdx-content a[href^="/"]:not([download])');
      for (const link of links) {
        if (link.closest("[data-wake-demo]") || link.getAttribute("href")?.startsWith("//")) continue;
        if (link.origin !== window.location.origin || routePathFromLocation(siteConfig.basePath, link.pathname)) continue;
        const page = pageForPath(link.pathname);
        if (page) link.setAttribute("href", docsHref(page.slug) + link.search + link.hash);
      }
    }
    updateDocumentMetadata(pageTitle(meta.title), meta.description || siteConfig.description);
    const ready = () => window.dispatchEvent(new CustomEvent("wake:page-ready", { detail: { slug: meta.slug, title: meta.title } }));
    ready();
    const frame = requestAnimationFrame(ready);
    return () => cancelAnimationFrame(frame);
  });
  const crumbs = [meta.group, meta.section, meta.title]
    .filter(Boolean)
    .filter((crumb, index, values) => values.indexOf(crumb) === index);
  const visiblePages = pages.filter((page: PageRecord) => !page.hidden);
  const index = visiblePages.findIndex((page) => page.slug === meta.slug);
  return <Slot name="Page" fallback={DefaultPage} page={pageInfo(meta, docsHref)} breadcrumbs={crumbs}
    previous={index > 0 ? pageLink(visiblePages[index - 1], docsHref) : null}
    next={index >= 0 && index + 1 < visiblePages.length ? pageLink(visiblePages[index + 1], docsHref) : null}>{children}</Slot>;
}

function useSearch(open: () => boolean, setOpen: (open: boolean) => void, go: (slug: string) => void): UI.SearchState {
  const [query, updateQuery] = useCell('');
  const [activeIndex, setActiveIndex] = useCell(0);
  const [matcher, setMatcher] = useCell<ReturnType<typeof import("./search.mjs").createMatcher> | null>(null);
  const [error, setError] = useCell<string | null>(null);
  const loaded = useRef(false);
  useEffect(() => { if (open()) { updateQuery(''); setActiveIndex(0); } });
  useEffect(() => {
    if (!open() || loaded.current) return;
    let cancelled = false;
    setError(null);
    const labels = { section: text('Section', '章节'), prop: text('Prop', '属性') };
    // Load the small ranking engine in parallel with the corpus. Title matches
    // remain selectable while the full text and API properties are in flight.
    const engine = import("./search.mjs").then(module => {
      if (!cancelled) setMatcher(module.createMatcher(pages, labels, docsHref));
      return module;
    });
    Promise.all([engine, import('@@wake/docs/search-corpus.ts')]).then(([module, corpus]) => {
      if (cancelled) return;
      setMatcher(module.createMatcher(pages, labels, docsHref, corpus));
      loaded.current = true;
    }).catch(reason => { if (!cancelled) setError(String(reason)); });
    return () => { cancelled = true; };
  });
  const results = matcher()?.find(query()) ?? [];
  return {
    get open() { return open(); }, get query() { return query(); }, get results() { return results; },
    get activeIndex() { return activeIndex(); }, get loading() { return open() && !error() && !matcher()?.complete; }, get error() { return error(); },
    setOpen, setActiveIndex,
    shortcut: /Mac|iPhone|iPad/.test(navigator.platform) ? '⌘K' : 'Ctrl K',
    setQuery(value) { updateQuery(value); setActiveIndex(0); },
    select(slug) { go(slug); setOpen(false); },
  };
}

function useNavigation(current: () => string) {
  const [expandedByUser, setExpanded] = useCell<Set<string>>(() => {
    try { const saved = JSON.parse(sessionStorage.getItem('wake-docs-user-expanded-sections') || '[]');
      return new Set(Array.isArray(saved) ? saved.filter(value => typeof value === 'string') : []);
    } catch { return new Set(); }
  });
  useEffect(() => {
    try { sessionStorage.setItem('wake-docs-user-expanded-sections', JSON.stringify([...expandedByUser()])); } catch {}
  });
  return { expandedByUser, groups: () => navigationGroups(pages, expandedByUser(), current(), docsHref), current,
    toggleSection(id: string) { setExpanded(current => { const next = new Set(current); if (next.has(id)) next.delete(id); else next.add(id); return next; }); },
  };
}

function TableOfContents({ page, variant }: { page: UI.PageInfo; variant: "desktop" | "mobile" }) {
  const common = useCommon();
  const headings = page.headings.filter((heading) => heading.depth > 1 && heading.depth < 4);
  const [active, setActive] = useCell(headings[0]?.id || "");
  useEffect(() => {
    let frame = 0;
    const update = () => {
      const visible = headings.map((heading) => ({ id: heading.id, top: document.getElementById(heading.id)?.getBoundingClientRect().top ?? Infinity })).filter((heading) => heading.top <= 132);
      setActive(visible[visible.length - 1]?.id || headings[0]?.id || "");
    };
    const schedule = () => {
      cancelAnimationFrame(frame);
      frame = requestAnimationFrame(update);
    };
    update();
    window.addEventListener("scroll", schedule, { passive: true });
    return () => {
      cancelAnimationFrame(frame);
      window.removeEventListener("scroll", schedule);
    };
  });
  return <>{bind(() => <Slot name="TableOfContents" fallback={DefaultTableOfContents} variant={variant}
    headings={headings} activeId={active()}
    navigate={(id: string) => common.route.navigate(page.slug + '#' + encodeURIComponent(id))} />, () => [active()])}</>;
}

function PageErrorBoundary({ children }: { children: DOMChild }) {
  return <ErrorBoundary fallback={(reason: unknown) =>
    <Slot name="PageError" fallback={DefaultPageError} error={String(reason)} retry={() => location.reload()} />
  }>{children}</ErrorBoundary>;
}

function Application() {
  const components = resolveUI();
  const { theme, resolved, setTheme } = useTheme();
  const [path, setPath] = useCell(appPath);
  const [search, setSearch] = useCell(false);
  const [drawer, setDrawer] = useCell(false);
  const [announcement, setAnnouncement] = useCell({ key: 0, message: "" });
  const contentRef = useRef<HTMLElement>(null);
  const pendingNavigation = useRef<{ route: string; hash: string; focus: boolean } | null>(window.location.hash ? {
    route: appPath().split("#")[0],
    hash: window.location.hash.slice(1),
    focus: false,
  } : null);


  const finishNavigation = (slug: string, title: string) => {
    const pending = pendingNavigation.current;
    const route = slug.split("#")[0].replace(/\/$/, "") || "/";
    if (!pending || (pending.route.replace(/\/$/, "") || "/") !== route) return;
    pendingNavigation.current = null;
    requestAnimationFrame(() => {
      let target: HTMLElement | null = null;
      if (pending.hash) {
        try { target = document.getElementById(decodeURIComponent(pending.hash)); } catch { target = document.getElementById(pending.hash); }
      }
      if (target) {
        target.scrollIntoView({ block: "start" });
      } else {
        window.scrollTo({ top: 0, behavior: "instant" as ScrollBehavior });
        target = contentRef.current?.querySelector<HTMLElement>("h1") || contentRef.current;
      }
      if (pending.focus && target) {
        if (!target.hasAttribute("tabindex")) target.setAttribute("tabindex", "-1");
        target.focus({ preventScroll: true });
        setAnnouncement((current) => ({ key: current.key + 1, message: text("Opened " + title, "已打开“" + title + "”") }));
      }
    });
  };

  const go = (slug: string) => {
    const [rawRoute, rawHash = ""] = slug.split("#", 2);
    const route = rawRoute.replace(/\/$/, "") || "/";
    const targetPage = pageForPath(route);
    pendingNavigation.current = { route, hash: rawHash, focus: true };
    const next = docsHref(route) + (rawHash ? "#" + rawHash : "");
    if (window.location.pathname + window.location.hash !== next) history.pushState(null, "", next);
    if (targetPage) void loadPage(targetPage).catch(() => {});
    const currentRoute = path().split("#")[0].replace(/\/$/, "") || "/";
    if (currentRoute === route) {
      setPath(appPath());
      finishNavigation(route, targetPage?.title || siteConfig.title);
    } else {
      setPath(appPath());
    }
  };

  useEffect(() => {
    const update = () => {
      const nextPath = appPath();
      const route = nextPath.split("#")[0].replace(/\/$/, "") || "/";
      const targetPage = pageForPath(route);
      const currentRoute = path().split("#")[0].replace(/\/$/, "") || "/";
      pendingNavigation.current = { route, hash: window.location.hash.slice(1), focus: true };
      setPath(nextPath);
      if (currentRoute === route) finishNavigation(route, targetPage?.title || siteConfig.title);
    };
    const keys = (event: KeyboardEvent) => {
      if ((event.metaKey || event.ctrlKey) && event.key.toLowerCase() === "k") { event.preventDefault(); setSearch(true); }
      if (event.key === "Escape") { setSearch(false); setDrawer(false); }
    };
    window.addEventListener("popstate", update);
    window.addEventListener("keydown", keys);
    return () => { window.removeEventListener("popstate", update); window.removeEventListener("keydown", keys); };
  }, []);
  useEffect(() => {
    const ready = (event: Event) => {
      const detail = (event as CustomEvent<{ slug: string; title: string }>).detail;
      if (detail) finishNavigation(detail.slug, detail.title);
    };
    window.addEventListener("wake:page-ready", ready);
    return () => window.removeEventListener("wake:page-ready", ready);
  }, []);
  useEffect(() => {
    const anchorFor = (event: Event) => event.target instanceof Element ? event.target.closest<HTMLAnchorElement>("a[href]") : null;
    const preload = (event: Event) => {
      if (developmentDemand) return;
      const anchor = anchorFor(event);
      if (!anchor) return;
      const link = internalPageLink(anchor);
      if (link) void loadPage(link.page).catch(() => {});
    };
    const click = (event: MouseEvent) => {
      if (event.defaultPrevented || event.button !== 0 || event.metaKey || event.ctrlKey || event.shiftKey || event.altKey) return;
      const anchor = anchorFor(event);
      if (!anchor) return;
      const link = internalPageLink(anchor);
      if (!link) return;
      event.preventDefault();
      go(link.slug);
    };
    document.addEventListener("click", click);
    document.addEventListener("pointerover", preload, { passive: true });
    document.addEventListener("focusin", preload);
    return () => {
      document.removeEventListener("click", click);
      document.removeEventListener("pointerover", preload);
      document.removeEventListener("focusin", preload);
    };
  }, []);
  const demoId = new URLSearchParams(window.location.search).get("__wake_demo");
  const currentPage = () => pageForPath(path().split("#")[0].replace(/\/$/, "") || "/");
  const [loadedMeta, setLoadedMeta] = useCell<PageMeta | null>(null);
  const currentInfo = () => pageInfo(currentPage(), docsHref, loadedMeta());
  const searchState = useSearch(search, setSearch, go);
  const navigationState = useNavigation(() => currentPage()?.slug || "");
  const common: UI.CommonProps = {
    site: { title: siteConfig.title, description: siteConfig.description, locale: siteConfig.locale,
      logo: siteConfig.logo, repositoryUrl: siteConfig.repositoryUrl, basePath: siteConfig.basePath, homeHref: docsHref('/'), accentColor: siteConfig.accentColor },
    theme: { get theme() { return theme(); }, get resolved() { return resolved(); }, setTheme },
    route: { get path() { return path(); }, get page() { return currentInfo(); }, navigate: go, href: docsHref,
      focusContent() {
        const target = contentRef.current?.querySelector<HTMLElement>('h1') || contentRef.current;
        if (target) { target.tabIndex = -1; target.focus({ preventScroll: true }); }
      },
    },
  };
  useEffect(() => {
    if (!currentPage() && !demoId) updateDocumentMetadata('404 · ' + siteConfig.title, text('The requested documentation page could not be found.', '找不到请求的文档页面。'));
  });
  const navigate = (slug: string) => { go(slug); setDrawer(false); };
  const navigation = <>{bind(() => <Slot name="Navigation" fallback={DefaultNavigation}
    groups={navigationState.groups()} current={navigationState.current()}
    toggleSection={navigationState.toggleSection} onNavigate={navigate} />,
    () => [navigationState.current(), navigationState.expandedByUser()])}</>;
  // Updating either outline must not remount the loader that owns the page request.
  const outline = (variant: "desktop" | "mobile") => <>{bind(() => {
    const page = currentInfo();
    return page?.headings.length ? <TableOfContents key={page.slug} page={page} variant={variant} /> : null;
  }, () => [currentPage(), loadedMeta()])}</>;
  const content = <main id="wake-docs-content" ref={contentRef} tabIndex={-1}>
    {outline("mobile")}
    {bind(() => {
      const page = currentPage();
      return page ? <PageErrorBoundary key={page.slug}><PageLoader page={page} onMeta={setLoadedMeta} /></PageErrorBoundary>
        : <Slot name="NotFound" fallback={DefaultNotFound} />;
    }, () => [currentPage()])}
  </main>;
  return <UIProvider value={common} components={components}>
    {demoId ? <DemoFrame id={demoId} resolved={resolved()} /> : <Slot name="Root" fallback={DefaultRoot}>
      <p role="status" aria-live="polite" aria-atomic="true" style={{ position: 'absolute', width: '1px', height: '1px', overflow: 'hidden', clipPath: 'inset(50%)' }}>{() => announcement().message}</p>
      <Slot name="Layout" fallback={DefaultLayout}
        header={<Slot name="Header" fallback={DefaultHeader} search={searchState} mobileNavigation={{ get open() { return drawer(); }, setOpen: setDrawer }} />}
        navigation={navigation}
        mobileNavigation={<>{bind(() => <Slot name="MobileNavigation" fallback={DefaultMobileNavigation} open={drawer()} setOpen={setDrawer} navigation={navigation} />, () => [drawer()])}</>}
        tableOfContents={outline("desktop")}
        searchDialog={<>{bind(() => <Slot name="SearchDialog" fallback={DefaultSearchDialog} search={searchState} />, () => [search()])}</>}>
        {content}
      </Slot>
    </Slot>}
  </UIProvider>;
}

export function App() { return <UIErrorBoundary><Application /></UIErrorBoundary>; }
