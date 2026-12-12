import { bind, createContext, ErrorBoundary, useContext, type ComponentType, type DOMChild } from '@crab-dev/aot-dom';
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

/** A slot boundary owns presentation only. Controllers remain above this component. */
export function Slot({ name, fallback: Fallback, live, ...props }: {
  name: keyof DocsUI;
  fallback: ComponentType<any>;
  live?: Record<string, () => unknown>;
  [key: string]: any;
}) {
  const common = useCommon();
  const ui = useContext(RegistryContext);
  const hasDefaultAncestor = useContext(DefaultAncestorContext);
  const Custom = ui[name] as ComponentType<any> | undefined;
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

/** Protects the entire custom shell, including its own error renderer. */
export function UIErrorBoundary({ children }: { children: DOMChild }) {
  return <ErrorBoundary fallback={(error: unknown) =>
    <div role="alert"><h1>Wake Docs UI error</h1><pre>{String(error)}</pre><button onClick={() => location.reload()}>Retry</button></div>
  }>{children}</ErrorBoundary>;
}
