/** Version of the installed runtime, for host share scopes. */
export const version: string
/** A JSX value is an inert, reusable mount operation. */
declare const elementBrand: unique symbol
export interface Mountable { readonly [elementBrand]: true; readonly key?: Key }
/** Recognize JSX and portals without invoking a child accessor. */
export function isMountable(value: unknown): value is Mountable
/** Extend one JSX editor's live props, preserving its component type and key. */
export function mapElement<T extends object>(
  child: Mountable,
  map: (type: string | Component<never>, props: Readonly<Record<string, unknown>>) => T & { key?: never },
): Mountable
export type Child = Mountable | Node | string | number | bigint | boolean | null | undefined
  | readonly Child[] | (() => Child)
export type DOMChild = Child
/** List keys are unique under Map's SameValueZero comparison. */
export type Key = string | number | bigint
/** A string reader that can update its text nodes without changing the surrounding record. */
export interface TextCell {
  (): string
  set(value: string): void
}
export function createTextCell(initial: string): TextCell
/** Render immutable records. The view depends only on the record and its selection state. */
export function keyed<T, K extends Key>(read: () => readonly T[], options: {
  key: (item: T) => K
  render: (item: T, selected: boolean) => Mountable
  selected?: () => K | null | undefined
}): Mountable
export type Component<P = {}> = (props: P) => Child
export type ComponentType<P = {}> = Component<P>
export function memo<P>(component: Component<P>, equal: (previous: Readonly<P>, next: Readonly<P>) => boolean): Component<P>
export type CSSProperties = Readonly<Record<string, string | number | null | undefined>>
export type SetStateAction<T> = T | ((previous: T) => T)
export type Dispatch<T> = (value: T) => void
export type Setter<T> = Dispatch<SetStateAction<T>>
export type Cleanup = () => void
export type Dependencies = readonly unknown[] | (() => readonly unknown[])
export type Effect = () => void | Cleanup
export interface Ref<T> { current: T }
export type RefTarget<T> = Ref<T | null> | ((node: T | null) => void | Cleanup)
export type PropsSource = object | false | null | undefined | (() => object | false | null | undefined)
type SourceProps<S> = S extends () => infer T ? SourceProps<T> : S extends object ? S : {}
type SourceKeys<S> = S extends unknown ? keyof S : never
// Distinguish omission from an explicitly allowed undefined in either
// exactOptionalPropertyTypes mode.
type PresentValue<S, K extends keyof S> =
  Record<K, undefined> extends Pick<S, K> ? S[K] : Required<Pick<S, K>>[K]
type SourceValue<S, K> = S extends unknown ? K extends keyof S ? PresentValue<S, K> : never : never
type RequiredKeys<S> = { [K in keyof S]-?: {} extends Pick<S, K> ? never : K }[keyof S]
// Keep explicit keys next to index signatures. Map the accumulated view as
// a whole so independent conditional sources don't multiply union branches.
type FallbackProps<L, R, Replaced extends PropertyKey = never> = {
  [K in keyof (L & {}) as K extends Replaced ? never : K]: (L & {})[K] | SourceValue<R, K>
}
// A skipped source or a variable-length list may supply no keys at all.
type OptionalOverlay<L, R> = FallbackProps<L, R> & {
  [K in Exclude<SourceKeys<R>, keyof L>]?: SourceValue<R, K>
}
// Only a required key (even one set to undefined) always hides its fallback.
type Overlay<L, R, Keys extends PropertyKey = SourceKeys<R>> =
  [Keys] extends [never] ? L : {} extends R ? OptionalOverlay<L, R> :
  R extends unknown
    ? FallbackProps<L, R, RequiredKeys<R>>
      & Pick<R, RequiredKeys<R> | Exclude<keyof R, keyof L>>
      & Partial<Record<Exclude<Keys, keyof L | keyof R>, never>>
    : never
type MergedProps<S extends readonly unknown[], Result = {}> =
  S extends readonly [infer First, ...infer Rest]
    ? MergedProps<Rest, Overlay<Result, SourceProps<First>>>
    : S extends readonly [...infer Before, infer Last]
      ? Overlay<MergedProps<Before, Result>, SourceProps<Last>>
      : number extends S['length'] ? OptionalOverlay<Result, SourceProps<S[number]>> : Result
export function mergeProps<const S extends readonly PropsSource[]>(...sources: S): MergedProps<S>
export function mergeRefs<T>(...refs: readonly (RefTarget<T> | null | undefined | false)[]): (node: T | null) => Cleanup
export interface Context<T> {
  readonly defaultValue: T
  readonly Provider: Component<{ value: T | Binding<T>; children?: Child }>
}
declare const bindingBrand: unique symbol
export interface Binding<T> {
  (): T
  readonly [bindingBrand]: true
}
/** The Wake compiler lowers reads in this authoring form to calls to the underlying getter. */
export function useState<T>(initial: T | (() => T)): [T, Setter<T>]
export function useState<T = undefined>(): [T | undefined, Setter<T | undefined>]
/** Explicit getter form, also available to code that has not gone through Wake. */
export function useCell<T>(initial: T | (() => T)): [() => T, Setter<T>]
export function useCell<T = undefined>(): [() => T | undefined, Setter<T | undefined>]
/** Immutable list snapshots. Swapping equal or out-of-range positions has no effect. */
export function useList<T>(initial: readonly T[]): [
  read: () => readonly T[], write: Setter<readonly T[]>, swap: (a: number, b: number) => void,
]
export function useRef<T>(initial: T): Ref<T>
export function useRef<T>(initial: T | null): Ref<T | null>
export function useRef<T = undefined>(): Ref<T | undefined>
export function useBeforeUpdate(fn: Effect, deps?: Dependencies): void
export function useLayoutEffect(fn: Effect, deps?: Dependencies): void
/** Tracks synchronous reads. Return cleanup to release the previous effect before rerun or disposal. */
export function useEffect(fn: Effect): void
/** Runs once after mount, even if the callback reads reactive values. */
export function useEffect(fn: Effect, deps: readonly []): void
export function useImperativeHandle<T>(
  ref: RefTarget<T> | null | undefined, create: () => T, deps?: Dependencies,
): void
export function useSyncExternalStore<T>(
  subscribe: (notify: () => void) => Cleanup, getSnapshot: () => T,
): T
/** @internal Explicit snapshot reader emitted for precompiled libraries. */
export function useExternalStoreReader<T>(
  subscribe: (notify: () => void) => Cleanup, getSnapshot: () => T,
): () => T
export function useId(): string
export function bind<T>(read: () => T, deps?: Dependencies, stateOnly?: boolean): Binding<T>
export function createContext<T>(defaultValue: T): Context<T>
export function useContext<T>(context: Context<T>): T
export function useContextReader<T>(context: Context<T>): () => T
export function createPortal(child: Child, container: Element | DocumentFragment): Mountable
export function mount(container: Element | DocumentFragment, child: Child): Cleanup
export function flushSync(): void
export function flushSync<T>(fn: () => T): T
export function Fragment(props: { children?: Child }): Child
export function ErrorBoundary(props: { children?: Child; fallback: (error: unknown) => Child }): Mountable

export type * from './dom-types.js'

export namespace JSX {
  type Element = Mountable
  type ElementType = keyof IntrinsicElements | Component<never>
  interface ElementChildrenAttribute { children: {} }
  interface IntrinsicAttributes { key?: Key }
  type LibraryManagedAttributes<C, P> = {
    [K in keyof P]: [P[K]] extends [null | undefined] ? P[K]
      : Extract<P[K], Function> extends never ? P[K] | Binding<P[K]> : P[K]
  }
  type IntrinsicElements = import('./dom-types.js').IntrinsicElements
}
