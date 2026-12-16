import "./styles.css";
import { Fragment, useCell, useEffect, useRef } from "@crab-dev/aot-dom";
import type * as UI from "@crab-dev/wake/docs";
import { siteConfig } from "@@wake/docs/config.tsx";
import { docsRouteHref } from "./routes.mjs";
export function DefaultRoot({ children }: UI.RootProps) {
  useEffect(() => {
    const margin = document.body.style.margin;
    document.body.style.margin = '0';
    return () => { document.body.style.margin = margin; };
  }, []);
  return <>{children}</>;
}
export function DefaultLayout({ header, navigation, mobileNavigation, tableOfContents, searchDialog, children }: UI.LayoutProps) {
  return <div className="docs-shell">
    <a className="skip-link" href="#wake-docs-content">{text('Skip to content', '跳到正文')}</a>
    <ReadingProgress />
    {header}<aside className="sidebar">{navigation}</aside>{mobileNavigation}
    <div className="content">{children}</div><aside className="toc-column">{tableOfContents}</aside>{searchDialog}
  </div>;
}
export function DefaultMobileNavigation({ open, setOpen, navigation, route }: UI.MobileNavigationProps) {
  const closeButton = useRef<HTMLButtonElement>(null);
  const suppressFocusRestore = useDialogFocus(() => open, closeButton);
  const previousPath = useRef(route.path);
  useEffect(() => { if (route.path !== previousPath.current) suppressFocusRestore(); previousPath.current = route.path; });
  if (!open) return null;
  return <div className="drawer-backdrop" onMouseDown={() => setOpen(false)}><aside id="wake-docs-drawer" className="drawer" role="dialog" aria-modal="true" aria-label={text('Documentation navigation', '文档导航')} onKeyDown={trapDialogFocus} onMouseDown={event => event.stopPropagation()}>
    <div className="drawer-head"><Logo onNavigate={() => { suppressFocusRestore(); setOpen(false); }} /><button ref={closeButton} type="button" className="icon-button" onClick={() => setOpen(false)} aria-label={text('Close navigation', '关闭导航')}>×</button></div>
    <div onClick={event => { if (event.defaultPrevented && (event.target as Element).closest('a[href]')) suppressFocusRestore(); }}>{navigation}</div>
  </aside></div>;
}
export function DefaultTableOfContents({ headings, activeId, variant }: UI.TableOfContentsProps) {
  const details = useRef<HTMLDetailsElement>(null);
  if (!headings.length) return null;
  const links = headings.map(heading => <a key={heading.id} href={heading.href} className={(heading.depth === 3 ? 'nested ' : '') + (heading.id === activeId ? 'active' : '')} aria-current={heading.id === activeId ? 'location' : undefined}>{heading.title}</a>);
  return variant === 'mobile'
    ? <details className="mobile-toc" ref={details}><summary><span>{text('On this page', '本页目录')}</span><small>{headings.length}</small></summary><nav aria-label={text('On this page', '本页目录')} onClick={() => details.current?.removeAttribute('open')}>{links}</nav></details>
    : <nav className="toc" aria-label={text('On this page', '本页目录')}><h2>{text('On this page', '本页目录')}</h2>{links}</nav>;
}
export function DefaultPageLoading() { return <div className="page-loading" role="status"><span aria-hidden="true" /><span className="sr-only">{text('Loading page…', '正在加载页面…')}</span></div>; }
export function DefaultPageError({ error, retry }: UI.PageErrorProps) { return <div className="frame-error" role="alert"><h1>{text('Page compilation failed', '页面编译失败')}</h1><pre>{error}</pre><button type="button" onClick={retry}>{text('Retry', '重试')}</button></div>; }
const isChinese = siteConfig.locale.toLowerCase().startsWith('zh');
export const text = (en: string, zh: string) => isChinese ? zh : en;
const docsHref = (slug: string) => docsRouteHref(siteConfig.basePath, slug) || '/';
function focusableElements(container: HTMLElement) {
  return Array.from(container.querySelectorAll(
    'a[href], button:not([disabled]), iframe, input:not([disabled]), select:not([disabled]), textarea:not([disabled]), [tabindex]:not([tabindex="-1"])',
  )).filter((element) => element.getAttribute("aria-hidden") !== "true" && element.getClientRects().length > 0) as HTMLElement[];
}

export function trapDialogFocus(event: KeyboardEvent & {currentTarget: HTMLElement}) {
  if (event.key !== "Tab") return;
  const focusable = focusableElements(event.currentTarget);
  if (!focusable.length) {
    event.preventDefault();
    event.currentTarget.focus();
    return;
  }
  const first = focusable[0];
  const last = focusable[focusable.length - 1];
  if (event.shiftKey && document.activeElement === first) {
    event.preventDefault();
    last.focus();
  } else if (!event.shiftKey && document.activeElement === last) {
    event.preventDefault();
    first.focus();
  }
}

export function useDialogFocus(open: () => boolean, initialFocus: { current: HTMLElement | null }) {
  const returnFocus = useRef<HTMLElement | null>(null);
  const shouldRestore = useRef(true);
  useEffect(() => {
    if (!open()) return;
    shouldRestore.current = true;
    returnFocus.current = document.activeElement instanceof HTMLElement ? document.activeElement : null;
    const previousOverflow = document.body.style.overflow;
    document.body.style.overflow = "hidden";
    const focusFrame = requestAnimationFrame(() => initialFocus.current?.focus());
    return () => {
      cancelAnimationFrame(focusFrame);
      document.body.style.overflow = previousOverflow;
      if (!shouldRestore.current) return;
      const target = returnFocus.current;
      requestAnimationFrame(() => { if (target?.isConnected) target.focus(); });
    };
  });
  return () => { shouldRestore.current = false; };
}

function statusText(status: string): string {
  if (!isChinese) return status;
  return ({ beta: "测试版", experimental: "实验性", deprecated: "已废弃", draft: "草稿" } as Record<string, string>)[status] || status;
}

function codeLanguageName(language: string): string {
  return ({ javascript: "JavaScript", typescript: "TypeScript", jsx: "JSX", tsx: "TSX", rust: "Rust", bash: "Shell", powershell: "PowerShell", python: "Python", sql: "SQL", json: "JSON", jsonc: "JSONC", toml: "TOML", yaml: "YAML", css: "CSS", scss: "SCSS", html: "HTML", mdx: "MDX", markdown: "Markdown", text: text("Text", "文本") } as Record<string, string>)[language] || language.toUpperCase();
}

export function Logo({ onNavigate }: { onNavigate?: () => void }) {
  return <a className="brand" href={docsHref("/")} onClick={onNavigate}>
    {siteConfig.logo ? <img src={siteConfig.logo} alt="" /> : <span className="brand-mark">W</span>}
    <span><strong>{siteConfig.title}</strong>{siteConfig.description && <small>{siteConfig.description}</small>}</span>
  </a>;
}

function ReadingProgress() {
  const progress = useRef<HTMLSpanElement>(null);
  const [showBackToTop, setShowBackToTop] = useCell(false);
  useEffect(() => {
    let frame = 0;
    const update = () => {
      const distance = Math.max(0, document.documentElement.scrollHeight - window.innerHeight);
      if (progress.current) progress.current.style.transform = "scaleX(" + (distance ? Math.min(1, window.scrollY / distance) : 0) + ")";
      const next = window.scrollY > Math.max(640, window.innerHeight * .75);
      setShowBackToTop((current) => current === next ? current : next);
    };
    const schedule = () => {
      cancelAnimationFrame(frame);
      frame = requestAnimationFrame(update);
    };
    const resize = new ResizeObserver(schedule);
    resize.observe(document.documentElement);
    update();
    window.addEventListener("scroll", schedule, { passive: true });
    window.addEventListener("resize", schedule);
    return () => {
      cancelAnimationFrame(frame);
      resize.disconnect();
      window.removeEventListener("scroll", schedule);
      window.removeEventListener("resize", schedule);
    };
  }, []);
  return <>
    <div className="reading-progress" aria-hidden="true"><span ref={progress} /></div>
    {() => showBackToTop() && <button type="button" className="back-to-top" aria-label={text("Back to top", "返回顶部")} onClick={() => window.scrollTo({ top: 0, behavior: window.matchMedia("(prefers-reduced-motion: reduce)").matches ? "auto" : "smooth" })}>↑</button>}
  </>;
}

export function DefaultCodeBlock({ language, code, title, children, copyStatus, copy }: UI.CodeBlockProps) {
  const lineCount = Math.max(1, code.split(/\r?\n/).length);
  const copyLabel = copyStatus === "copied" ? text("Copied", "已复制") : copyStatus === "error" ? text("Copy failed", "复制失败") : text("Copy", "复制");
  return <figure className="code-block" data-language={language} data-line-numbers={lineCount > 1 ? "true" : "false"}>
    <figcaption className="code-toolbar">
      <span className="code-identity">{title && <strong>{title}</strong>}<small>{codeLanguageName(language)}</small></span>
      <button type="button" className={copyStatus === "copied" ? "is-copied" : copyStatus === "error" ? "is-error" : ""} onClick={copy} aria-label={text("Copy code", "复制代码")} aria-live="polite">{copyLabel}</button>
    </figcaption>
    <pre tabIndex={0}><code>{children}</code></pre>
  </figure>;
}

export function DefaultPage({ page: meta, children, breadcrumbs: crumbs, previous, next }: UI.PageProps) {
  return <article className="mdx-page">
    <header className="page-header">
      <nav className="breadcrumbs" aria-label={text("Breadcrumb", "面包屑")}>{crumbs.map((crumb, index) => <Fragment key={crumb}><span>{crumb}</span>{index < crumbs.length - 1 && <i aria-hidden="true">/</i>}</Fragment>)}</nav>
      {(meta.status !== "stable" || meta.draft) && <div className="eyebrow"><StatusBadge status={meta.status} />{meta.draft && <span className="status status-draft">{statusText("draft")}</span>}</div>}
      <h1 tabIndex={-1}>{meta.title}</h1>
      {meta.description && <p className="page-description">{meta.description}</p>}
    </header>
    <div className="mdx-content">{children}</div>
    <nav className="page-pager" aria-label={text('Page navigation', '页面导航')}>
      {previous ? <a className="page-pager-link page-pager-previous" href={previous.href}><small>{text('Previous', '上一篇')}</small><strong>{previous.title}</strong></a> : <span />}
      {next && <a className="page-pager-link page-pager-next" href={next.href}><small>{text('Next', '下一篇')}</small><strong>{next.title}</strong></a>}
    </nav>
  </article>;
}

function StatusBadge({ status }: { status: string }) { return <span className={"status status-" + status}>{statusText(status)}</span>; }
export function DefaultNotFound() {
  const description = text("The requested documentation page could not be found.", "找不到请求的文档页面。");
  const title = text("Page not found", "页面不存在");
  return <div className="not-found"><span>404</span><h1 tabIndex={-1}>{title}</h1><p>{text("The document may have moved or is still being written.", "文档可能已移动，或仍在编写中。")}</p><a href={docsHref("/")}>{text("Back to documentation", "返回文档首页")}</a></div>;
}
