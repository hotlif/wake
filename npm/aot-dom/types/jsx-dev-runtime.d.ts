import type { Component, JSX, Key } from './index.js'
export { Fragment, mergeProps, type JSX } from './index.js'
export { derive, hookArgs } from './jsx-runtime.js'
export function jsxDEV(
  type: keyof JSX.IntrinsicElements | Component<any>, props: unknown, key?: Key,
  staticChildren?: boolean, source?: { fileName: string; lineNumber: number; columnNumber: number },
  self?: unknown,
): JSX.Element
