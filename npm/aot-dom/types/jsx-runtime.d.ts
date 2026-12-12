import type { Child, Component, JSX, Key } from './index.js'
export { Fragment, mergeProps, type JSX } from './index.js'
/** Compiler-only shared computation for ordinary collection expressions. */
export function derive<T>(compute: () => T): () => T
export function jsx<T extends keyof JSX.IntrinsicElements>(
  type: T, props: JSX.IntrinsicElements[T] | null, key?: Key,
): JSX.Element
export function jsx<P>(type: Component<P>, props: P, key?: Key): JSX.Element
export { jsx as jsxs }
/** Compiler-only factories for production entry modules. */
export const jsxHtml: typeof jsx
/** @internal Keyed local components with fixed property names. */
export const jsxRows: typeof jsx
type HostBranch = readonly [string, readonly (string | number)[], (HostBranch | readonly HostBranch[] | number)?]
export function jsxTemplate(spec: HostBranch, slots: object): JSX.Element
/** Compiler-only helper for closed, unkeyed mounts. */
export function jsxBasic(
  type: string | Component,
  props: { children?: Child; [event: `on${string}`]: (...args: any[]) => unknown },
): JSX.Element
/** @internal Closed mounts with literal string attributes and direct listeners. */
export function jsxBasicAttrs(
  type: string | Component,
  props: import('./static.js').FixedAttributes & Parameters<typeof jsxBasic>[1],
): JSX.Element

/** Compiler-only transport for live Hook inputs. */
export const hookArgs: {
  live(read: () => unknown): object
  invoke(hook: Function, receiver: unknown, ...args: unknown[]): unknown
  capture(hook: Function): (index: number, initial: unknown, fallback?: unknown, rest?: boolean) => unknown
}
