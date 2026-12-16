import "./demo.css";
import { bind, useCell, useEffect, useId, useRef, type CSSProperties } from "@crab-dev/aot-dom";
import type * as UI from "@crab-dev/wake/docs";
import { demoHost } from "@@wake/docs/runtime/app.tsx";
import { demoShell } from "@@wake/docs/config.tsx";
import { useDemoSource } from "./demo-source.ts";

const { demos, basePath, text, copyText, Slot, useCustomSlot, useDialogFocus, trapDialogFocus } = demoHost;
type DemoRecord = (typeof demos)[number];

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
  const [viewport, setViewport] = useCell<UI.Viewport>("responsive");
  const [error, setError] = useCell("");
  const [meta, setMeta] = useCell(defaultMeta);
  const [fullscreen, setFullscreen] = useCell(false);
  const [copied, setCopied] = useCell(false);
  const frameRef = useRef<HTMLIFrameElement>(null);
  // A custom slot can render source directly, without opening the built-in panel.
  const custom = useCustomSlot("Demo");
  const source = useDemoSource(demo.loadSource, () => codeOpen() || fullscreen() || (!!custom && visible()));

  useEffect(() => {
    if (!visible()) return;
    let active = true;
    demo.load().then(module => {
      if (!active) return;
      const nextMeta = { ...defaultMeta, ...(module.meta || {}) };
      setMeta(nextMeta);
      setViewport(nextMeta.viewport === "mobile" || nextMeta.viewport === "tablet" ? nextMeta.viewport : "responsive");
    }).catch(reason => { if (active) setError(String(reason)); });
    return () => { active = false; };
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
  const iframeUrl = basePath + demoShell + "?__wake_demo=" + encodeURIComponent(demo.id);
  const copy = async () => {
    const value = source.data() ?? await source.read();
    if (!value) return;
    try {
      await copyText(value.default);
      setCopied(true);
      window.setTimeout(() => setCopied(false), 1400);
    } catch (reason) { setError(text("Copy failed", "复制失败") + ": " + String(reason)); }
  };

  const preview = bind(() => visible() ? <iframe ref={frameRef} data-wake-demo
    title={bind(() => meta().title || demo.title)} src={iframeUrl}
    style={bind(() => ({ height: height() + "px", width: '100%', border: 0 }))}
    sandbox="allow-scripts allow-same-origin" /> : null, () => [visible()]);
  return <div ref={ref} data-wake-demo><Slot name="Demo" fallback={DefaultDemo}
    id={demo.id} live={{
      title: () => meta().title || demo.title, description: () => meta().description || "",
      background: () => meta().background, padding: () => meta().padding,
      loading: () => !error() && (meta() === defaultMeta || (!!custom && !source.data() && !source.error())),
      error: () => error() || (custom && source.error()) || null,
      source: () => source.data()?.default || "",
      highlightedSource: () => !custom && source.error()
        ? <span role="alert">{source.error()} <button onClick={source.read}>{text("Retry", "重试")}</button></span>
        : source.data()?.highlighted || null,
      sourceLanguage: () => source.data()?.language || "tsx",
      codeOpen, fullscreen, viewport, copied,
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

function DemoSource({ demo, id, labelledBy }: { demo: UI.DemoProps; id?: string; labelledBy?: string }) {
  return <pre id={id} className={"demo-code" + (id ? " demo-panel" : "")} role={id ? "region" : undefined}
    aria-labelledby={labelledBy} tabIndex={0} data-language={bind(() => demo.sourceLanguage)}
    data-line-numbers={bind(() => demo.source.includes("\n") ? "true" : "false")}>
    <code>{() => demo.highlightedSource || demo.source || text("Loading source…", "正在加载源码…")}</code>
  </pre>;
}

function DefaultDemo(props: UI.DemoProps) {
  const { preview: suppliedPreview, setCodeOpen, setFullscreen, setViewport, copy } = props;
  const fullscreenClose = useRef<HTMLButtonElement>(null);
  const domId = 'wake-demo-' + useId().replace(/:/g, '');
  const titleId = domId + '-title', previewPanelId = domId + '-preview', codeToggleId = domId + '-toggle', codePanelId = domId + '-code', playgroundTitleId = domId + '-playground';
  useDialogFocus(() => props.fullscreen, fullscreenClose);
  useEffect(() => {
    if (!props.fullscreen) return;
    const close = (event: KeyboardEvent) => { if (event.key === 'Escape') setFullscreen(false); };
    window.addEventListener('keydown', close);
    return () => window.removeEventListener('keydown', close);
  });
  const viewportOptions: Array<{ id: UI.Viewport; label: string; size: string }> = [
    { id: 'responsive', label: text('Desktop', '电脑'), size: text('Responsive', '自适应') },
    { id: 'tablet', label: text('Tablet', '平板'), size: '768 × 540' },
    { id: 'mobile', label: text('Mobile', '手机'), size: '390 × 700' },
  ];
  const preview = <div className={bind(() => "demo-stage demo-bg-" + props.background)} style={bind(() => ({ padding: props.padding === "none" ? 0 : props.padding === "sm" ? "12px" : props.padding === "lg" ? "32px" : "20px" }))}>
    <div className={bind(() => "demo-viewport demo-viewport-" + props.viewport)} data-viewport={bind(() => props.viewport)}>
      {() => props.viewport === "responsive" && <div className="demo-browser-chrome" aria-hidden="true"><span className="demo-window-dots"><i /><i /><i /></span><span className="demo-address-bar">localhost / preview</span><span className="demo-browser-menu">•••</span></div>}
      {() => props.viewport === "tablet" && <div className="demo-tablet-details" aria-hidden="true"><span className="demo-tablet-camera" /><span className="demo-tablet-button" /><span className="demo-tablet-port" /></div>}
      {() => props.viewport === "mobile" && <div className="demo-phone-details" aria-hidden="true"><span className="demo-phone-island" /><span className="demo-phone-volume-one" /><span className="demo-phone-volume-two" /><span className="demo-phone-power" /><span className="demo-phone-home" /></div>}
      <div className="demo-screen">
        {suppliedPreview}
        {() => props.loading && <div className="demo-skeleton" />}
        {() => props.error && <div className="demo-error" role="alert"><strong>{text("Demo error", "演示错误")}</strong><span>{props.error}</span></div>}
      </div>
    </div>
  </div>;
  return <div className="demo-card">
    <div id={previewPanelId} className="demo-panel" role="region" aria-label={text("Demo preview", "组件预览")} tabIndex={0}>
      {bind(() => !props.fullscreen && preview, () => [props.fullscreen])}
    </div>
    <div className="demo-titlebar">
      <div><strong id={titleId}>{() => props.title}</strong>{() => props.description && <span>{props.description}</span>}</div>
    </div>
    <div className="demo-toolbar">
      <div className="demo-device-tools" role="group" aria-label={text("Preview device", "预览设备")}>
        {viewportOptions.map((option) => <button className="demo-icon-button" aria-pressed={bind(() => props.viewport === option.id)} aria-label={option.label + " · " + option.size} data-tooltip={option.label + " · " + option.size} type="button" key={option.id} onClick={() => setViewport(option.id)}><i className={"viewport-icon viewport-icon-" + option.id} aria-hidden="true" /></button>)}
      </div>
      <div className="demo-toolbar-actions">
        <button className="demo-icon-button" id={codeToggleId} type="button" aria-label={bind(() => props.codeOpen ? text("Collapse source", "收起源码") : text("Expand source", "展开源码"))} aria-expanded={bind(() => props.codeOpen)} aria-controls={codePanelId} data-tooltip={bind(() => props.codeOpen ? text("Collapse source", "收起源码") : text("Expand source", "展开源码"))} onClick={() => setCodeOpen(!props.codeOpen)}><i className="demo-tool-icon demo-tool-icon-code" aria-hidden="true" /></button>
        {() => props.codeOpen && <button className="demo-icon-button" type="button" disabled={bind(() => !props.source)} onClick={copy} aria-label={text("Copy demo source", "复制演示源码")} data-tooltip={props.copied ? text("Copied", "已复制") : text("Copy", "复制")}><i className="demo-tool-icon demo-tool-icon-copy" aria-hidden="true" /></button>}
        <button className="demo-icon-button" type="button" aria-label={text("Open playground", "全屏预览")} data-tooltip={text("Open playground", "全屏预览")} aria-haspopup="dialog" onClick={() => setFullscreen(true)}><i className="demo-tool-icon demo-tool-icon-fullscreen" aria-hidden="true" /></button>
      </div>
    </div>
    {() => props.codeOpen && <DemoSource id={codePanelId} labelledBy={codeToggleId} demo={props} />}
    {bind(() => props.fullscreen && <div className="playground-backdrop" onMouseDown={() => setFullscreen(false)}>
      <div className="playground" role="dialog" aria-modal="true" aria-labelledby={playgroundTitleId} onKeyDown={trapDialogFocus} onMouseDown={(event) => event.stopPropagation()}>
        <div className="playground-bar"><strong id={playgroundTitleId}>{() => props.title}</strong><span>{text("Device preview and highlighted source", "设备预览与高亮源码")}</span><button ref={fullscreenClose} type="button" onClick={() => setFullscreen(false)}>{text("Close", "关闭")}</button></div>
        <div className="playground-body">{preview}<DemoSource demo={props} /></div>
      </div>
    </div>, () => [props.fullscreen])}
  </div>;
}
