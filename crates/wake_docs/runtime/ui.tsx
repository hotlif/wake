import { bind, useCell, useEffect, createContext, ErrorBoundary, useContext, type ComponentType, type DOMChild } from '@crab-dev/aot-dom';
import type { CommonProps, DocsUI } from '@crab-dev/wake/docs';

const CommonContext = createContext<CommonProps | null>(null);
const RegistryContext = createContext<DocsUI>({});
const DefaultAncestorContext = createContext(false);
export function UIProvider({ value, components = {}, children }: { value: CommonProps; components?: DocsUI; children: DOMChild }) {
  return <CommonContext.Provider value={value}><RegistryContext.Provider value={components}>{children}</RegistryContext.Provider></CommonContext.Provider>;
}
export function useCommon(): CommonProps {
  const value = useContext(CommonContext);
  if (!value) throw new Error('Wake Docs UI requires the application controller');
  return value;
}
export function useCustomSlot(name: keyof DocsUI) {
  return useContext(RegistryContext)[name];
}

/** A slot boundary owns presentation only. Controllers remain above this component. */
export function Slot({ name, fallback: Fallback, live, ...props }: {
  name: keyof DocsUI;
  fallback: ComponentType<any>;
  live?: Record<string, () => unknown>;
  [key: string]: any;
}) {
  const common = useCommon();
  const Custom = useCustomSlot(name) as ComponentType<any> | undefined;
  const hasDefaultAncestor = useContext(DefaultAncestorContext);
  const Component = Custom || Fallback;
  // Rest props are projected anew on each read. Store the live bindings separately
  // so both renderers receive the same readers for the lifetime of this slot.
  const bindings: Record<string, unknown> = {};
  if (live) for (const [key, read] of Object.entries(live)) {
    bindings[key] = bind(read);
  }
  return Custom
    ? <DefaultAncestorContext.Provider value={false}><span data-wake-custom={name} data-wake-reset={hasDefaultAncestor ? '' : undefined}
        style={hasDefaultAncestor ? { all: 'initial', display: 'contents' } : { display: 'contents' }}><Component {...common} {...props} {...bindings} /></span></DefaultAncestorContext.Provider>
    : <DefaultAncestorContext.Provider value={true}><span data-wake-default={name} data-theme={bind(() => common.theme.resolved)}
        style={{ display: 'contents', ...(common.site.accentColor ? { '--wake-accent': common.site.accentColor } : {}) }}><Component {...common} {...props} {...bindings} /></span></DefaultAncestorContext.Provider>;
}

/** Only the selected default slot or preview frame starts its import. */
export function deferredComponent<P extends object>(
  load: () => Promise<{ default: ComponentType<P> }>,
  fallback: (props: P, error?: string) => DOMChild,
) {
  let ready: ComponentType<P> | undefined;
  return function Deferred(props: P) {
    const Cached = ready;
    if (Cached) return <Cached {...props} />;
    const [state, setState] = useCell<{ component?: ComponentType<P>; error?: string }>({});
    useEffect(() => {
      let active = true;
      load().then(module => {
        ready = module.default;
        if (active) setState({ component: ready });
      }).catch(reason => { if (active) setState({ error: String(reason) }); });
      return () => { active = false; };
    }, []);
    return <>{bind(() => {
      const { component: Component, error } = state();
      return Component ? <Component {...props} /> : fallback(props, error);
    }, () => [state()])}</>;
  };
}

/** Protects the entire custom shell, including its own error renderer. */
export function UIErrorBoundary({ children }: { children: DOMChild }) {
  return <ErrorBoundary fallback={(error: unknown) =>
    <div role="alert"><h1>Wake Docs UI error</h1><pre>{String(error)}</pre><button onClick={() => location.reload()}>Retry</button></div>
  }>{children}</ErrorBoundary>;
}
