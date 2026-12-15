import { bind, ErrorBoundary, useCell, useEffect, type DOMChild, type CSSProperties } from "@crab-dev/aot-dom";
import { demos } from "@@wake/docs/registry.ts";
import { Preview, siteConfig } from "@@wake/docs/config.tsx";
import { text } from "./defaults.tsx";

type ResolvedTheme = "light" | "dark";
type DemoErrorBoundaryProps = {
  resetKey: number;
  onError: (reason: unknown) => void;
  children: DOMChild;
};

function DemoErrorBoundary({ onError, children }: DemoErrorBoundaryProps) {
  return <ErrorBoundary fallback={(reason: unknown) => {
    onError(reason);
    return <div className="frame-error">{String((reason as any)?.stack || reason)}</div>;
  }}>{children}</ErrorBoundary>;
}

export default function DemoFrame({ id, resolved }: { id: string; resolved: ResolvedTheme }) {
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
