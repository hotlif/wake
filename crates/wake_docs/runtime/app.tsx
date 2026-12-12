import { DefaultRoot, DefaultLayout, DefaultHeader, DefaultNavigation, DefaultMobileNavigation, DefaultSearchDialog, DefaultTableOfContents, DefaultPage, DefaultDemo, DefaultCodeBlock, DefaultApiTable, DefaultPageLoading, DefaultPageError, DefaultNotFound } from "./defaults.tsx";
import './content.css';
import type * as UI from "@crab-dev/wake/docs";
import { Slot, UIProvider, UIErrorBoundary, useCommon } from "./ui.tsx";
import { navigationGroups, pageInfo, pageLink } from "./state.mjs";
import { bind, ErrorBoundary, useCell, useEffect, useRef, type DOMChild, type CSSProperties } from "@crab-dev/aot-dom";
import { apiDocs, demos, pages, developmentDemand } from "@@wake/docs/registry.ts";
import { Preview, siteConfig, resolveUI } from "@@wake/docs/config.tsx";
import { docsRouteHref, findPageForPath, routePathFromLocation } from "./routes.mjs";
import { createSearchIndex, searchDocs } from "./search.mjs";

type Theme = "light" | "dark" | "system";
type ResolvedTheme = "light" | "dark";
type DemoRecord = (typeof demos)[number];
type PageRecord = (typeof pages)[number];
type ViewportPreset = "responsive" | "tablet" | "mobile";

const isChinese = siteConfig.locale.toLowerCase().startsWith("zh");
const text = (english: string, chinese: string) => isChinese ? chinese : english;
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

function PageLoader({ page }: { page: PageRecord }) {
  const [loaded, setLoaded] = useCell<any>(null);
  const [error, setError] = useCell("");
  useEffect(() => {
    let active = true;
    loadPage(page).then(module => { if (active) setLoaded(module); })
      .catch(reason => { if (active) setError(String(reason)); });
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

const defaultMeta = {
  title: text("Demo", "演示"),
  description: "",
  height: "auto",
  viewport: "responsive",
  background: "surface",
  padding: "md",
  isolation: "iframe",
};

function normalizePath(value: string): string {
  const result: string[] = [];
  value.replace(/\\/g, "/").split("/").forEach((part) => {
    if (!part || part === ".") return;
    if (part === "..") result.pop();
    else result.push(part);
  });
  return result.join("/");
}

function resolveFromPage(pageFile: string, value: string): string {
  const base = pageFile.split("/").slice(0, -1).join("/");
  return normalizePath(base + "/" + value);
}

function wildcardMatch(value: string, pattern: string): boolean {
  const escaped = pattern.replace(/[.+^$(){}|[\]\\]/g, "\\$&").replace(/\*\*/g, "__WAKE_GLOBSTAR__").replace(/\*/g, "[^/]*").replace(/__WAKE_GLOBSTAR__/g, ".*");
  return new RegExp("^" + escaped + "$").test(value);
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

export function MdxPage({ meta, children }: { meta: PageRecord; children: DOMChild }) {
  useEffect(() => {
    updateDocumentMetadata(pageTitle(meta.title), meta.description || siteConfig.description);
    const ready = () => window.dispatchEvent(new CustomEvent("wake:page-ready", { detail: { slug: meta.slug, title: meta.title } }));
    ready();
    const frame = requestAnimationFrame(ready);
    return () => cancelAnimationFrame(frame);
  });
  const crumbs = [meta.group, meta.section, meta.title]
    .filter(Boolean)
    .filter((crumb, index, values) => values.indexOf(crumb) === index);
  const visiblePages = pages.filter((page) => !page.hidden);
  const index = visiblePages.findIndex((page) => page.slug === meta.slug);
  return <Slot name="Page" fallback={DefaultPage} page={pageInfo(meta, docsHref)} breadcrumbs={crumbs}
    previous={index > 0 ? pageLink(visiblePages[index - 1], docsHref) : null}
    next={index >= 0 && index + 1 < visiblePages.length ? pageLink(visiblePages[index + 1], docsHref) : null}>{children}</Slot>;
}

function useVisible<T extends HTMLElement>() {
  const ref = useRef<T>(null);
  const [visible, setVisible] = useCell(false);
  useEffect(() => {
    if (!ref.current || visible()) return;
    if (typeof IntersectionObserver === "undefined") { setVisible(true); return; }
    const observer = new IntersectionObserver((entries) => {
      if (entries.some((entry) => entry.isIntersecting)) {
        setVisible(true);
        observer.disconnect();
      }
    }, { rootMargin: "300px" });
    observer.observe(ref.current);
    return () => observer.disconnect();
  });
  return { ref, visible };
}

function DemoCard({ demo }: { demo: DemoRecord }) {
  const { ref, visible } = useVisible<HTMLDivElement>();
  const [codeOpen, setCodeOpen] = useCell(false);
  const [height, setHeight] = useCell(220);
  const [viewport, setViewport] = useCell<ViewportPreset>("responsive");
  const [error, setError] = useCell("");
  const [meta, setMeta] = useCell(defaultMeta);
  const [source, setSource] = useCell("");
  const [highlightedSource, setHighlightedSource] = useCell<DOMChild>(null);
  const [sourceLanguage, setSourceLanguage] = useCell("tsx");
  const [fullscreen, setFullscreen] = useCell(false);
  const [copied, setCopied] = useCell(false);
  const frameRef = useRef<HTMLIFrameElement>(null);

  useEffect(() => {
    if (!visible()) return;
    Promise.all([demo.load(), demo.loadSource()]).then(([module, sourceModule]) => {
      const nextMeta = { ...defaultMeta, ...(module.meta || {}) };
      setMeta(nextMeta);
      setViewport(nextMeta.viewport === "mobile" || nextMeta.viewport === "tablet" ? nextMeta.viewport : "responsive");
      setSource(sourceModule.default || "");
      // Wrap the callable JSX node so the setter stores it without invoking it.
      setHighlightedSource(() => sourceModule.highlighted || null);
      setSourceLanguage(sourceModule.language || "tsx");
    }).catch((reason) => setError(String(reason)));
  });
  useEffect(() => {
    const receive = (event: MessageEvent) => {
      if (event.source !== frameRef.current?.contentWindow || !event.data) return;
      if (event.data.type === "wake:resize") setHeight(Math.max(80, Number(event.data.height) || 220));
      if (event.data.type === "wake:error") setError(String(event.data.error || text("Demo failed", "演示运行失败")));
      if (event.data.type === "wake:ready") {
        const theme = document.documentElement.dataset.theme || "light";
        frameRef.current?.contentWindow?.postMessage({ type: "wake:theme", theme }, "*");
      }
    };
    window.addEventListener("message", receive);
    return () => window.removeEventListener("message", receive);
  }, []);
  const iframeUrl = siteConfig.basePath + "?__wake_demo=" + encodeURIComponent(demo.id);
  const copy = () => copyText(source()).then(() => {
    setCopied(true);
    window.setTimeout(() => setCopied(false), 1400);
  }).catch((reason) => setError(text("Copy failed", "复制失败") + ": " + String(reason)));

  const preview = bind(() => visible() ? <iframe ref={frameRef} data-wake-demo
    title={bind(() => meta().title || demo.title)} src={iframeUrl}
    style={bind(() => ({ height: height() + "px", width: '100%', border: 0 }))}
    sandbox="allow-scripts allow-same-origin" /> : null, () => [visible()]);
  return <div ref={ref} data-wake-demo><Slot name="Demo" fallback={DefaultDemo}
    id={demo.id} live={{
      title: () => meta().title || demo.title, description: () => meta().description || "",
      background: () => meta().background, padding: () => meta().padding,
      loading: () => !visible() || !source(), error: () => error() || null,
      source, highlightedSource, sourceLanguage, codeOpen, fullscreen, viewport, copied,
    }} {...{ setCodeOpen, setFullscreen, setViewport, copy }} preview={<>{preview}</>} /></div>;
}

export function Demo({ src, __wakePage }: { src: string; __wakePage: string }) {
  const id = resolveFromPage(__wakePage, src);
  const demo = demos.find((item) => normalizePath(item.id) === id);
  return demo ? <DemoCard demo={demo} /> : <div className="callout error">{text("Demo not found", "找不到演示")}: {src}</div>;
}

export function Demos({ glob, columns = 1, __wakePage }: { glob: string; columns?: number; __wakePage: string }) {
  const pattern = resolveFromPage(__wakePage, glob);
  const matches = demos.filter((item) => wildcardMatch(normalizePath(item.id), pattern));
  return <div className="demos-grid wake-docs-demos-grid" style={{ "--demo-columns": Math.max(1, Number(columns) || 1) } as CSSProperties}>
    {matches.map((demo) => <DemoCard key={demo.id} demo={demo} />)}
    {!matches.length && <div className="callout error">{text("No demos match", "没有匹配的演示")} {glob}</div>}
  </div>;
}

export function API({ source, symbol, __wakePage }: { source: string; symbol: string; component?: string; __wakePage: string }) {
  const key = __wakePage + "|" + source + "|" + symbol;
  const doc = (apiDocs as Record<string, any>)[key];
  const [filter, setFilter] = useCell("");

  const props = () => (doc?.props || []).filter((prop: any) => (prop.name + " " + prop.description + " " + prop.type_text).toLowerCase().includes(filter().toLowerCase()));
  return <Slot name="ApiTable" fallback={DefaultApiTable} symbol={symbol} description={doc?.description || ''}
    live={{ properties: props, filter }} total={doc?.props.length || 0} setFilter={setFilter}
    inherited={doc?.inherited || []} warnings={doc?.warnings || []}
    error={doc ? null : text('API data not found', '找不到 API 数据') + ': ' + symbol} />;
}

function useSearch(open: () => boolean, setOpen: (open: boolean) => void, go: (slug: string) => void): UI.SearchState {
  const [query, updateQuery] = useCell('');
  const [activeIndex, setActiveIndex] = useCell(0);
  const [corpus, setCorpus] = useCell<Record<string, string>>({});
  const [loading, setLoading] = useCell(false);
  const [error, setError] = useCell<string | null>(null);
  const loaded = useRef(false);
  useEffect(() => { if (open()) { updateQuery(''); setActiveIndex(0); } });
  useEffect(() => {
    if (!open() || loaded.current) return;
    let cancelled = false;
    setLoading(true); setError(null);
    import('@@wake/docs/search-corpus.ts').then(module => {
      if (!cancelled) { loaded.current = true; setCorpus(module.searchTextByPage); }
    }).catch(reason => { if (!cancelled) setError(String(reason)); })
      .finally(() => { if (!cancelled) setLoading(false); });
    return () => { cancelled = true; };
  });
  const index = createSearchIndex(pages, apiDocs, { section: text('Section', '章节'), prop: text('Prop', '属性') }, corpus());
  const results = searchDocs(index, query(), query().trim() ? 12 : 8).map((item: any) => ({ ...item, href: docsHref(item.slug) }));
  return {
    get open() { return open(); }, get query() { return query(); }, get results() { return results; },
    get activeIndex() { return activeIndex(); }, get loading() { return loading(); }, get error() { return error(); },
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

function TableOfContents({ page, variant = "desktop" }: { page: PageRecord; variant?: "desktop" | "mobile" }) {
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
    headings={pageInfo(page, docsHref)!.headings.filter((heading: UI.Heading) => heading.depth > 1 && heading.depth < 4)} activeId={active()}
    navigate={(id: string) => common.route.navigate(page.slug + '#' + encodeURIComponent(id))} />, () => [active()])}</>;
}

type DemoErrorBoundaryProps = {
  resetKey: number;
  onError: (reason: unknown) => void;
  children: DOMChild;
};

function PageErrorBoundary({ children }: { children: DOMChild }) {
  return <ErrorBoundary fallback={(reason: unknown) =>
    <Slot name="PageError" fallback={DefaultPageError} error={String(reason)} retry={() => location.reload()} />
  }>{children}</ErrorBoundary>;
}

function DemoErrorBoundary({ onError, children }: DemoErrorBoundaryProps) {
  return <ErrorBoundary fallback={(reason: unknown) => {
    onError(reason);
    return <div className="frame-error">{String((reason as any)?.stack || reason)}</div>;
  }}>{children}</ErrorBoundary>;
}

function DemoFrame({ id, resolved }: { id: string; resolved: ResolvedTheme }) {
  const demo = demos.find((item) => item.id === id);
  const [module, setModule] = useCell<any>(null);
  const [frameTheme, setFrameTheme] = useCell<ResolvedTheme>(resolved);
  const [args, setArgs] = useCell<Record<string, unknown>>({});
  const [argsRevision, setArgsRevision] = useCell(0);
  const [error, setError] = useCell("");
  useEffect(() => {
    if (!demo) return;
    setError("");
    demo.load().then((nextModule) => {
      setModule(nextModule);
      const initialArgs = nextModule.meta?.args;
      if (initialArgs && typeof initialArgs === "object" && !Array.isArray(initialArgs)) {
        try {
          setArgs(JSON.parse(JSON.stringify(initialArgs)));
        } catch {
          setArgs({});
        }
      }
    }).catch((reason) => setError(String(reason?.stack || reason)));
  });
  useEffect(() => {
    const send = (message: any) => window.parent.postMessage(message, "*");
    let pendingFrame = 0;
    const scheduleResize = () => {
      if (pendingFrame) return;
      pendingFrame = requestAnimationFrame(() => {
        pendingFrame = 0;
        send({ type: "wake:resize", height: Math.ceil(document.documentElement.scrollHeight) });
      });
    };
    let observedWidth = window.innerWidth;
    let observedHeight = window.innerHeight;
    let observedContentHeight = document.body.getBoundingClientRect().height;
    const resize = new ResizeObserver(() => {
      const width = window.innerWidth;
      const height = window.innerHeight;
      const contentHeight = document.body.getBoundingClientRect().height;
      const widthChanged = width !== observedWidth;
      const viewportDelta = height - observedHeight;
      const contentDelta = contentHeight - observedContentHeight;
      observedWidth = width;
      observedHeight = height;
      observedContentHeight = contentHeight;
      // The parent's response can grow a vh-sized Preview by the same amount.
      // A larger content delta still needs reporting when both changes coalesce.
      if (Math.abs(contentDelta) >= 1 && (
        widthChanged || viewportDelta === 0 || Math.abs(contentDelta) > Math.abs(viewportDelta) + 1
      )) scheduleResize();
    });
    resize.observe(document.body);
    scheduleResize();
    const receive = (event: MessageEvent) => {
      if (event.source !== window.parent || !event.data) return;
      if (event.data.type === "wake:theme" && (event.data.theme === "light" || event.data.theme === "dark")) {
        document.documentElement.dataset.theme = event.data.theme;
        setFrameTheme(event.data.theme);
      }
      if (event.data.type === "wake:args" && (!event.data.id || event.data.id === id)) {
        const nextArgs = event.data.args;
        if (nextArgs && typeof nextArgs === "object" && !Array.isArray(nextArgs)) {
          setArgs(nextArgs);
          setArgsRevision((current) => current + 1);
        }
      }
    };
    const onError = (event: ErrorEvent) => send({ type: "wake:error", error: event.error?.stack || event.message });
    const onUnhandledRejection = (event: PromiseRejectionEvent) => send({ type: "wake:error", error: event.reason?.stack || String(event.reason) });
    window.addEventListener("message", receive);
    window.addEventListener("error", onError);
    window.addEventListener("unhandledrejection", onUnhandledRejection);
    document.documentElement.dataset.theme = resolved;
    return () => {
      cancelAnimationFrame(pendingFrame);
      resize.disconnect();
      window.removeEventListener("message", receive);
      window.removeEventListener("error", onError);
      window.removeEventListener("unhandledrejection", onUnhandledRejection);
    };
  });
  useEffect(() => setFrameTheme(resolved));
  useEffect(() => {
    if (module()) window.parent.postMessage({ type: "wake:ready", id }, "*");
  });
  if (!demo) return <div className="frame-error">{text("Demo not found", "找不到演示")}: {id}</div>;
  return <>{bind(() => {
    if (error()) { window.parent.postMessage({ type: "wake:error", error: error() }, "*"); return <div className="frame-error">{error()}</div>; }
    if (!module()) return <div className="frame-loading">{text("Loading preview…", "正在加载预览…")}</div>;
    const Component = module().default;
    const reportError = (reason: unknown) => window.parent.postMessage({
      type: "wake:error",
      error: String((reason as any)?.stack || reason),
    }, "*");
    return <DemoErrorBoundary resetKey={argsRevision()} onError={reportError}>
      <div className="demo-frame-root" data-wake-default={siteConfig.customPreview ? undefined : 'Preview'}
        data-wake-custom={siteConfig.customPreview ? 'Preview' : undefined} data-theme={bind(frameTheme)}
        style={siteConfig.accentColor ? { '--wake-accent': siteConfig.accentColor } as CSSProperties : undefined}>
        <Preview>{siteConfig.customPreview ? <Component {...args()} /> : <div data-wake-demo><Component {...args()} /></div>}</Preview>
      </div>
    </DemoErrorBoundary>;
  }, () => [module(), argsRevision(), args(), error()])}</>;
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
  const searchState = useSearch(search, setSearch, go);
  const navigationState = useNavigation(() => currentPage()?.slug || "");
  const common: UI.CommonProps = {
    site: { title: siteConfig.title, description: siteConfig.description, locale: siteConfig.locale,
      logo: siteConfig.logo, repositoryUrl: siteConfig.repositoryUrl, basePath: siteConfig.basePath, homeHref: docsHref('/'), accentColor: siteConfig.accentColor },
    theme: { get theme() { return theme(); }, get resolved() { return resolved(); }, setTheme },
    route: { get path() { return path(); }, get page() { return pageInfo(currentPage(), docsHref); }, navigate: go, href: docsHref,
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
  const content = <main id="wake-docs-content" ref={contentRef} tabIndex={-1}>
    {bind(() => {
      const page = currentPage();
      return page ? <>
        <TableOfContents page={page} variant="mobile" />
        <PageErrorBoundary><PageLoader page={page} /></PageErrorBoundary>
      </> : <Slot name="NotFound" fallback={DefaultNotFound} />;
    }, () => [currentPage()])}
  </main>;
  return <UIProvider value={common} components={components}>
    {demoId ? <DemoFrame id={demoId} resolved={resolved()} /> : <Slot name="Root" fallback={DefaultRoot}>
      <p role="status" aria-live="polite" aria-atomic="true" style={{ position: 'absolute', width: '1px', height: '1px', overflow: 'hidden', clipPath: 'inset(50%)' }}>{() => announcement().message}</p>
      <Slot name="Layout" fallback={DefaultLayout}
        header={<Slot name="Header" fallback={DefaultHeader} search={searchState} mobileNavigation={{ get open() { return drawer(); }, setOpen: setDrawer }} />}
        navigation={navigation}
        mobileNavigation={<>{bind(() => <Slot name="MobileNavigation" fallback={DefaultMobileNavigation} open={drawer()} setOpen={setDrawer} navigation={navigation} />, () => [drawer()])}</>}
        tableOfContents={<>{bind(() => currentPage() ? <TableOfContents page={currentPage()!} /> : null, () => [currentPage()])}</>}
        searchDialog={<>{bind(() => <Slot name="SearchDialog" fallback={DefaultSearchDialog} search={searchState} />, () => [search()])}</>}>
        {content}
      </Slot>
    </Slot>}
  </UIProvider>;
}

export function App() { return <UIErrorBoundary><Application /></UIErrorBoundary>; }
